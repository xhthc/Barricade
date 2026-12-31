use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, TARGET_BUILD, WireEnvelope, packet_id};
use std::time::Instant;
use tracing::{debug, info, warn};

use super::{DispatchError, ProtocolHandler, ServerCommand, game, game_ordered_ch0, send};
use crate::auth::{Admission, Attempt, CompletedLogin};
use crate::session::{LoadingStage, PeerSession, SessionManager, SessionState};
use crate::world::WorldState;

impl ProtocolHandler {
    fn send_window(
        &mut self,
        session: &mut PeerSession,
        world: &WorldState,
        section: DataSection,
        start: usize,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let windows = self.resource_windows(session, section)?;
        let peer = session.peer_id;
        let window = windows
            .get(start)
            .ok_or(ProtocolError::InvalidField("resource window"))?;
        out.extend(window.iter().cloned().map(|frame| game(peer, frame)));
        if start + 1 < windows.len() {
            self.pending_data.insert(peer, (section, start + 1));
        } else if section == DataSection::ConnectionDetails {
            out.push(game(peer, world.clock_packet().encode()?));
        } else if section == DataSection::PlayerVisited {
            session.loading = LoadingStage::PreSpawn;
        } else {
            session.loading = LoadingStage::Request(section as u8 + 1);
        }
        Ok(())
    }

    fn finish_login(
        &mut self,
        sessions: &mut SessionManager,
        world: &WorldState,
        peer: PeerId,
        name: String,
        proof: Admission,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        if sessions.iter().any(|s| {
            s.username
                .as_ref()
                .is_some_and(|used| used.eq_ignore_ascii_case(&name))
        }) {
            return Err(DispatchError::AccessDenied("AlreadyConnected".into()));
        }
        let session = sessions
            .get_mut(peer)
            .ok_or(ProtocolError::InvalidField("missing login peer"))?;
        let (mut role, verified) = self
            .accounts
            .complete(&self.auth_policy, &name, proof)
            .map_err(|why| DispatchError::AccessDenied(why.into()))?;
        // The operator's explicit allowlist never grants authority to a guest. Reuse
        // the persistent verifier-backed role transaction, which rejects empty credentials.
        if verified
            && self
                .admin_users
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&name))
            && role != crate::auth::AccountRole::Admin
        {
            self.accounts
                .set_role(&name, crate::auth::AccountRole::Admin)
                .map_err(|_| DispatchError::AccessDenied("AdminCredentialRequired".into()))?;
            role = crate::auth::AccountRole::Admin;
            tracing::info!(
                peer_id = peer.0,
                "configured authenticated administrator promoted"
            );
        }
        let canonical = self.accounts.display_name(&name).unwrap_or(&name);
        session.username = Some(canonical.to_owned());
        session.account_role = role;
        session.account_verified = verified;
        session.checksum_verified = !self.auth_policy.requires_checksum();
        session.state = SessionState::LoadingWorld;
        info!(peer_id=peer.0,build=%TARGET_BUILD,"login accepted; sending spawn regions and connection details");
        let mut out = self
            .bootstrap
            .iter()
            .cloned()
            .map(|frame| game(peer, frame))
            .collect();
        self.send_window(session, world, DataSection::ConnectionDetails, 0, &mut out)?;
        Ok(out)
    }

    pub(super) fn poll_logins(
        &mut self,
        sessions: &mut SessionManager,
        world: &WorldState,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();
        for CompletedLogin {
            peer,
            generation,
            name,
            admission,
        } in self.login_jobs.finished()
        {
            if !sessions.get(peer).is_some_and(|s| {
                s.session_generation == generation
                    && matches!(
                        s.state,
                        SessionState::Authenticating | SessionState::Handshaking
                    )
                    && s.username.is_none()
            }) {
                continue;
            }
            match self.finish_login(sessions, world, peer, name, admission) {
                Ok(commands) => out.extend(commands),
                Err(error) => {
                    if let Some(session) = sessions.get_mut(peer) {
                        session.state = SessionState::Disconnecting;
                    }
                    let reason = match error {
                        DispatchError::AccessDenied(reason) => reason,
                        _ => "AccessDenied".into(),
                    };
                    info!(peer_id = peer.0, "account login rejected");
                    out.extend(super::deny_login(peer, reason));
                }
            }
        }
        out
    }

    pub(super) fn handle_auth(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use packet_id::*;
        let invalid = || ProtocolError::InvalidField("auth");
        let session = sessions.get_mut(peer).ok_or_else(invalid)?;
        let body = &frame.payload;
        let online_id = session.online_id;
        if let Some(&(section, offset)) = self.pending_data.get(&peer) {
            let mut out = Vec::new();
            if frame.id == REQUEST_DATA && WorldDataRequest::decode(body)?.is_window_ack(section) {
                self.pending_data.remove(&peer);
                self.send_window(session, world, section, offset, &mut out)?;
            }
            return Ok(out);
        }
        let reply = match frame.id {
            LOGIN => {
                // Stock clients with voiceEnable=false omit the RakVoice 0x2c handshake.
                if !matches!(
                    session.state,
                    SessionState::Handshaking | SessionState::Authenticating
                ) {
                    return Err(invalid().into());
                }
                let login = LoginRequest::decode(body)?;
                if login.client_version != TARGET_BUILD.to_string() {
                    warn!(
                        peer_id = peer.0, expected = %TARGET_BUILD, received = ?login.client_version,
                        "client build mismatch"
                    );
                    return Err(DispatchError::AccessDenied(format!(
                        "ClientVersionMismatch##{}##{TARGET_BUILD}",
                        login.client_version
                    )));
                }
                if login.auth_type != 1 {
                    return Err(DispatchError::AccessDenied("AccessDenied".into()));
                }
                let name = login.username;
                let generation = session.session_generation;
                if self.login_jobs.contains(peer, generation) {
                    return Err(DispatchError::AccessDenied("AlreadyConnected".into()));
                }
                let attempt = self
                    .accounts
                    .prepare(&self.auth_policy, &name, login.password)
                    .map_err(|why| DispatchError::AccessDenied(why.into()))?;
                return match attempt {
                    Attempt::Ready(proof) => self.finish_login(sessions, world, peer, name, proof),
                    Attempt::Verify(work) => {
                        self.login_jobs
                            .submit(peer, generation, name, work)
                            .map_err(|why| DispatchError::AccessDenied(why.into()))?;
                        session.state = SessionState::Authenticating;
                        Ok(Vec::new())
                    }
                };
            }
            CHECKSUM => {
                if !self.auth_policy.requires_checksum()
                    || session.checksum_verified
                    || session.state != SessionState::LoadingWorld
                    || session.loading != LoadingStage::Request(DataSection::PlayerVisited as u8)
                {
                    return Err(DispatchError::AccessDenied("AccessDenied".into()));
                }
                let ok = matches!(ChecksumPacket::decode(body,ChecksumSender::Client),Ok(ChecksumPacket::Totals { lua,script,animation })
                    if self.auth_policy.matches_totals(&lua,&script,&animation));
                if !ok {
                    return Err(DispatchError::AccessDenied("AccessDenied".into()));
                }
                session.checksum_verified = true;
                ChecksumPacket::Result {
                    lua: true,
                    script: true,
                    animation: true,
                }
                .encode()?
            }
            LOAD_PLAYER_PROFILE => {
                let slot = LoadPlayerProfileRequest::decode(body)?.slot;
                if session.state != SessionState::LoadingWorld
                    || session.loading != LoadingStage::Profile(slot)
                {
                    return Err(invalid().into());
                }
                let name = session.username.as_deref().ok_or_else(invalid)?;
                if slot == 0
                    && let Some(profile) = world.profile(name)
                    && let Some(saved) = &profile.character
                {
                    if saved.world_version != 253 {
                        return Err(DispatchError::Denied("unsupported saved character version"));
                    }
                    session.character.clone_from(saved);
                    let mut stats = session.player_stats_packet();
                    let mut player =
                        CreatePlayerResponse::decode_saved(slot, &saved.character_blob, &stats)
                            .map_err(|_| DispatchError::Denied("invalid saved character"))?;
                    if !player.display_name.eq_ignore_ascii_case(name) {
                        return Err(DispatchError::Denied("saved character account mismatch"));
                    }
                    player.restore_moodles(&mut stats);
                    let pos = profile.last_pos;
                    self.clothing_rules.reconcile_legacy(&mut player, saved)?;
                    player.resolve_starter_alarms(|id| self.items.is_alarm_watch(id))?;
                    player.bind_session(online_id, pos)?;
                    if !saved.dead {
                        session
                            .character
                            .restore_traits(self.character_catalog.as_ref(), &player)?;
                        session.parts = player.body_state()?;
                        let missing = crate::combat::overall(&session.parts) - profile.health;
                        if missing > 0.001 {
                            crate::combat::general_damage(&mut session.parts, missing);
                            player.set_body_state(&session.parts)?;
                        }
                    }
                    let mut joined_profile = player.clone();
                    if !saved.dead {
                        for (&slot, attached) in &saved.hotbar {
                            let record = world.get_item(attached.item).ok_or_else(invalid)?;
                            if !profile.inventory_items.contains(&attached.item)
                                || record.location != profile.offline_key
                            {
                                return Err(DispatchError::Denied("invalid saved hotbar item"));
                            }
                            let item = self
                                .items
                                .encode_wire_item(record, world)?
                                .ok_or(DispatchError::Denied("unsupported saved hotbar item"))?
                                .with_hotbar_slot(slot, &attached.slot_type, &attached.model)?;
                            joined_profile.add_saved_inventory_item(item.to_raw_blob()?)?;
                        }
                    }
                    let response = LoadPlayerProfileResponse::Present {
                        slot,
                        x: pos.x,
                        y: pos.y,
                        z: f32::from(pos.z),
                        saved_world_version: saved.world_version,
                        dead: saved.dead,
                        split_username: saved.split_username.clone(),
                        character_blob: joined_profile.encode_saved(&stats)?.into(),
                    }
                    .encode()?;
                    if !saved.dead {
                        if session.parts.iter().any(|p| p.needs_wound_tick()) {
                            session.next_bleed_ms =
                                Some(self.started.elapsed().as_millis() as u64 + 1000);
                        }
                        session.appearance = Some(player);
                    } else {
                        session.character = Default::default();
                    }
                    session.loading = LoadingStage::Profile(1);
                    response
                } else {
                    session.loading = LoadingStage::Queue;
                    LoadPlayerProfileResponse::Missing { slot }.encode()?
                }
            }
            LOGIN_QUEUE_REQUEST => {
                if session.loading != LoadingStage::Queue
                    || LoginStage02::decode(body)? != LoginStage02::Request
                {
                    return Err(invalid().into());
                }
                session.loading = LoadingStage::Request(1);
                LoginStage02::ConnectionImmediate.encode()?
            }
            REQUEST_DATA => match WorldDataRequest::decode(body)? {
                WorldDataRequest::Request(section) => {
                    if section == DataSection::PlayerVisited
                        && self.auth_policy.requires_checksum()
                        && !session.checksum_verified
                    {
                        return Err(DispatchError::AccessDenied("AccessDenied".into()));
                    }
                    if session.loading != LoadingStage::Request(section as u8) {
                        return Err(invalid().into());
                    }
                    let mut replies = Vec::new();
                    self.send_window(session, world, section, 0, &mut replies)?;
                    debug!(peer_id = peer.0, ?section, "sent requested data");
                    return Ok(replies);
                }
                _ => return Ok(Vec::new()), // Echo or stale ACK without an open window.
            },
            CREATE_PLAYER => {
                if session.loading != LoadingStage::PreSpawn
                    || session.appearance.is_some()
                    || session.state != SessionState::LoadingWorld
                {
                    return Err(invalid().into());
                }
                let mut request = CreatePlayerRequest::decode(body)?;
                if request.slot != 0 {
                    return Err(invalid().into());
                }
                session
                    .character
                    .initialize_traits(self.character_catalog.as_ref(), &mut request)?;
                let pos = session.spawn_pos(world, self.spawn);
                let mut player = CreatePlayerResponse::from_request(
                    &request,
                    i32::from(online_id.0) + 1,
                    pos,
                    session.username.as_deref().ok_or_else(invalid)?,
                    |name| self.items.registry_id(name),
                )?;
                player.resolve_worn(|id| self.items.worn_metadata(id))?;
                player.resolve_starter_alarms(|id| self.items.is_alarm_watch(id))?;
                session.character.initialize_perks(&mut player)?;
                let created = if session.character.has_live_physiology() {
                    player.encode_with_stats(&session.character.stats_packet(online_id))?
                } else {
                    player.encode()?
                };
                let result = vec![
                    game(peer, created),
                    game(peer, MetaDataPacket.encode()?),
                    game(peer, world.climate_packet().encode()?),
                ];
                info!(
                    peer_id = peer.0,
                    ?pos,
                    worn = player.worn.len(),
                    "CreatePlayer"
                );
                debug!(peer_id = peer.0, slots = ?player.worn, "starting inventory");
                session
                    .character
                    .split_username
                    .clone_from(&player.display_name);
                session.appearance = Some(player);
                return Ok(result);
            }
            PLAYER_CONNECT => {
                if self.auth_policy.requires_checksum() && !session.checksum_verified {
                    return Err(DispatchError::AccessDenied("AccessDenied".into()));
                }
                let connect = PlayerConnectRequest::decode(body)?;
                let player = session.appearance.as_ref().ok_or_else(invalid)?;
                if session.state != SessionState::LoadingWorld
                    || session.loading != LoadingStage::PreSpawn
                    || connect.slot != player.slot
                    || !(super::MIN_CHUNK_GRID_WIDTH..=super::MAX_CHUNK_GRID_WIDTH)
                        .contains(&connect.chunk_grid_width)
                {
                    return Err(invalid().into());
                }
                let username = session.username.clone().ok_or_else(invalid)?;
                let pos = player.pos;
                let mut out: Vec<_> = initial_chat()?.into_iter().map(|f| game(peer, f)).collect();
                let role = super::admin::wire_role(session.account_role);
                let mut local =
                    ConnectedPlayerPacket::local(connect.slot, online_id, pos, &username);
                local.role = role.clone();
                out.push(game(peer, local.encode()?));
                out.push(game(peer, PlayerRolePacket { online_id, role }.encode()?));
                out.push(game(
                    peer,
                    ServerMapPacket::for_grid(connect.slot, pos, connect.chunk_grid_width)?
                        .encode()?,
                ));
                out.push(game(peer, world.climate_packet().encode()?));
                out.push(game(peer, world.clock_packet().encode()?));
                out.push(game(peer, MetaDataPacket.encode()?));
                let mut newcomer =
                    ConnectedPlayerPacket::remote(online_id, pos, &username, player)?;
                newcomer.role = super::admin::wire_role(session.account_role);
                newcomer.attachments = session.connected_attachments(world)?;
                let newcomer = newcomer.encode()?;
                if let Some(profile) = world.profile(&username) {
                    let resumed = !session.character.character_blob.is_empty();
                    if resumed {
                        // Send initial PlayerStats on ch 0 so it cannot race ahead of 0x0007 ConnectedPlayer.
                        out.push(game_ordered_ch0(
                            peer,
                            session.player_stats_packet().encode()?,
                        ));
                    }
                    let loaded_hotbar: Vec<_> = session
                        .character
                        .hotbar
                        .values()
                        .map(|attached| attached.item)
                        .collect();
                    self.send_items_except(
                        &mut out,
                        peer,
                        ContainerId::PlayerInventory(online_id.0),
                        world,
                        profile.offline_key,
                        &loaded_hotbar,
                    )?;
                    let character = &session.character;
                    if character.primary_hand.is_some() || character.secondary_hand.is_some() {
                        let equip = self.build_equip_sync(
                            online_id,
                            character.primary_hand,
                            character.secondary_hand,
                            world,
                        )?;
                        out.push(game(peer, equip.encode()?));
                    }
                }
                let newcomer_clothing = Self::clothing_frame(session, &session.parts)?;
                out.push(game(peer, newcomer_clothing.clone()));
                if !world.spawn_player(online_id, peer, username, pos) {
                    return Err(invalid().into());
                }
                world.refresh_chunk_interest(online_id);
                let player = world.player(online_id).ok_or_else(invalid)?;
                if let Err(error) = self.sync_chunks(
                    &mut out,
                    peer,
                    world,
                    &player.loaded_chunks,
                    None,
                    super::chunks::TerrainSync::Fresh,
                ) {
                    world.despawn_player(online_id);
                    return Err(error);
                }
                for other in sessions.in_world() {
                    let entity = world.player(other.online_id).ok_or_else(invalid)?;
                    let mut existing = ConnectedPlayerPacket::remote(
                        other.online_id,
                        entity.pos,
                        &entity.username,
                        other.appearance.as_ref().ok_or_else(invalid)?,
                    )?;
                    existing.role = super::admin::wire_role(other.account_role);
                    existing.attachments = other.connected_attachments(world)?;
                    out.push(game(peer, existing.encode()?));
                    out.push(game(peer, Self::clothing_frame(other, &other.parts)?));
                    out.push(game(other.peer_id, newcomer.clone()));
                    out.push(game(other.peer_id, newcomer_clothing.clone()));
                }
                let session = sessions.get_mut(peer).ok_or_else(invalid)?;
                session.chunk_grid_width = connect.chunk_grid_width;
                session.state = SessionState::InWorld;
                session.was_in_world = true;
                session.last_stats_tick = world.tick();
                session.last_movement_tx = Some(Instant::now());
                session.last_movement_packet =
                    Some(stationary_player_update(online_id, pos).encode()?);
                info!(
                    peer_id = peer.0,
                    online_id = online_id.0,
                    ?pos,
                    "PlayerConnect: InWorld"
                );
                self.resync_survival(sessions, world, online_id, &mut out)?;
                self.sync_safehouses(peer, world, &mut out)?;
                self.sync_factions_on_connect(sessions, world, peer, &mut out)?;
                return Ok(out);
            }
            LOGIN_QUEUE_DONE => {
                if session.appearance.is_none()
                    || session.state != SessionState::LoadingWorld
                    || session.loading != LoadingStage::PreSpawn
                {
                    return Err(invalid().into());
                }
                KeepAlivePing::decode(body)?;
                KeepAlivePing { loading_time_ms: 0 }.encode()?
            }
            _ => return Ok(Vec::new()),
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
    }
}
fn stationary_player_update(online_id: OnlineId, pos: WorldPos) -> PlayerUpdateReliable {
    PlayerUpdateReliable {
        player_slot: online_id.0,
        prediction_type: 0,
        pos,
        direction: 0.0,
        move_direction: 0.0,
        speed: 0.0,
        distance: 0,
        path: None,
        state_flags: 0x4000,
        variables: Vec::new(),
        disconnected: false,
        hit_vehicle_id: -1,
    }
}
