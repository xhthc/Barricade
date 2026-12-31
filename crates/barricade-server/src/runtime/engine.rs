use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

use barricade_core::{OnlineId, PeerId, ServerTick, WorldPos};
use barricade_protocol::packets::{PlayerTimeoutPacket, ServerQuitPacket};
use barricade_protocol::{
    IncomingPacketPolicy, PacketId, PacketRegistry, ProtocolError, WireEnvelope,
};
use barricade_raknet::{DisconnectReason, PeerEvent};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time;
use tracing::{debug, error, info};

use crate::ServerError;
use crate::auth::steam::{
    AuthProof, AuthProvider, AuthResult, NoSteamBackend, NoSteamLoopbackAuth, SteamTicketAuth,
};
use crate::chunks::{ChunkProvider, FlatWorldChunkProvider, NativeMapChunkProvider};
use crate::config::ServerConfig;
pub use crate::handler::ServerCommand;
use crate::handler::{DispatchError, ProtocolHandler, deny_login, game, kick, transport_auth_key};
use crate::rate_limit::{PeerRateLimiter, RateLimitVerdict};
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::storage::{StorageError, WorldStore};
use crate::world::{ServerClock, WorldState, snapshot};
#[path = "engine/direct.rs"]
mod direct;
#[path = "engine/outlet.rs"]
mod outlet;
pub use direct::DispatchStats;
pub use outlet::Outlet;

const MAX_PROTOCOL_VIOLATIONS: u64 = 3;
pub(crate) const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
const SILENT_PLAYER_CHECK_INTERVAL: Duration = Duration::from_millis(250);
const SILENT_PLAYER_HEARTBEAT: Duration = Duration::from_secs(2);

type PendingSave = Option<JoinHandle<Result<(), StorageError>>>;

#[derive(Debug, Default)]
pub struct EngineStats {
    pub ticks_executed: u64,
    pub outbound: DispatchStats,
    pub admitted_peers: u64,
    pub rejected_peers: u64,
    pub accepted_packets: u64,
    pub malformed_packets: u64,
    pub rate_limited_drops: u64,
    pub unknown_packet_ids: HashMap<PacketId, u64>,
}

#[derive(Debug)]
pub struct EngineSummary {
    pub stats: EngineStats,
    pub final_tick: ServerTick,
    pub peers_at_shutdown: HashMap<PeerId, OnlineId>,
    pub unsent_commands: usize,
    pub save_error: Option<StorageError>,
}

pub struct ServerEngine {
    transport_auth: Box<dyn AuthProvider>,
    started_at: Instant,
    config: ServerConfig,
    registry: PacketRegistry,
    protocol: ProtocolHandler,
    sessions: SessionManager,
    world: WorldState,
    stats: EngineStats,
}

/// Validate the actual transport before opening account/world files or a network socket.
pub(crate) fn stock_transport_auth(
    config: &ServerConfig,
) -> Result<Box<dyn AuthProvider>, crate::config::ConfigError> {
    use crate::config::ConfigError;
    if config.steam_auth_required {
        let provider = SteamTicketAuth::new(NoSteamBackend).map_err(|_| {
            ConfigError::Invalid(
                "SteamAuthNotConfigured: this transport cannot authenticate Steam tickets",
            )
        })?;
        return Ok(Box::new(provider));
    }
    let local = NoSteamLoopbackAuth::for_bind(config.bind_addr, config.allow_insecure_nosteam_bind)
        .map_err(|_| ConfigError::Invalid("NoSteam requires a loopback bind; use --allow-insecure-nosteam-bind only on a trusted network"))?;
    Ok(Box::new(local))
}

impl ServerEngine {
    pub fn new(config: ServerConfig) -> Result<Self, ServerError> {
        let transport_auth = stock_transport_auth(&config)?;
        if !config.bind_addr.ip().is_loopback() {
            tracing::warn!(addr = %config.bind_addr, "INSECURE NOSTEAM BIND: remote peers have no verified Steam identity");
        }
        config.validate()?;
        info!(server = %config.server_name, world = %config.world_name, "starting server");
        let mut world = match WorldStore::new(&config.save_dir).load()? {
            Some(loaded) => {
                if loaded.world_name != config.world_name {
                    return Err(StorageError::InvalidData(
                        "configured world name differs from snapshot",
                    )
                    .into());
                }
                let world = loaded.world;
                info!(
                    world = %loaded.world_name,
                    tick = world.tick().0,
                    doors = world.doors().len(),
                    items = world.items().len(),
                    profiles = world.profiles().len(),
                    seeded_chunks = world.seeded_loot_chunks().len(),
                    world_dict = world.world_dict().len(),
                    "loaded world"
                );
                world
            }
            None => WorldState::with_seed(config.world_seed),
        };
        let (chunks, spawn): (Box<dyn ChunkProvider>, _) = if let Some(root) = &config.game_dir {
            let map = NativeMapChunkProvider::from_game_dir(root, "Muldraugh, KY")?;
            let spawn = map.spawn(root)?;
            info!(?spawn, "Muldraugh spawn");
            (Box::new(map), spawn)
        } else {
            (
                Box::new(FlatWorldChunkProvider),
                WorldPos {
                    x: 10695.5,
                    y: 9383.5,
                    z: 0,
                },
            )
        };
        let protocol = ProtocolHandler::new(&config, chunks, spawn, &mut world)?;
        Ok(Self {
            started_at: Instant::now(),
            transport_auth,
            registry: PacketRegistry::build_42_23_default(!config.strict_unknown_packets),
            protocol,
            sessions: SessionManager::new(config.max_players)?,
            config,
            world,
            stats: EngineStats::default(),
        })
    }

    pub fn registry_mut(&mut self) -> &mut PacketRegistry {
        &mut self.registry
    }

    pub fn world_mut(&mut self) -> &mut WorldState {
        &mut self.world
    }

    pub(crate) fn attach_combat(&mut self) -> Option<mpsc::Sender<crate::ZombieEvent>> {
        self.protocol.combat_channel()
    }

    pub(crate) fn set_chunk_provider(&mut self, provider: impl ChunkProvider + 'static) {
        self.protocol.set_chunk_provider(provider);
    }

    pub(crate) fn set_loot_tables(&mut self, tables: Option<barricade_formats::LootTables>) {
        self.protocol.set_loot_tables(tables);
    }

    fn save_if_dirty(&mut self, save: &mut PendingSave) -> Result<(), StorageError> {
        for session in self.sessions.iter_mut() {
            session.checkpoint(&mut self.world)?;
        }
        if self.world.is_dirty() {
            // Freeze the authoritative state between ticks; checksum and sync off the runtime thread.
            let payload = snapshot::encode(&self.world, &self.config.world_name)?;
            let store = WorldStore::new(&self.config.save_dir);
            *save = Some(spawn_blocking(move || {
                store.write_snapshot(payload.as_slice())
            }));
            self.world.mark_saved();
        }
        Ok(())
    }

    fn autosave_result(&mut self, result: Result<(), StorageError>) {
        if let Err(error) = result {
            self.world.mark_dirty();
            error!(%error, "autosave failed; will retry");
        }
    }

    /// A transport handle sends directly; a channel can receive the same command stream for replay.
    pub async fn run(
        mut self,
        mut rx_events: mpsc::Receiver<PeerEvent>,
        output: impl Into<Outlet>,
        mut shutdown: watch::Receiver<bool>,
    ) -> EngineSummary {
        let mut outlet = output.into();
        let mut clock = ServerClock::new(self.config.tick_rate_hz);
        let autosave = Duration::from_secs(self.config.autosave_interval_secs);
        let mut last_save = Instant::now();
        let mut last_silent_check = Instant::now();
        let mut save = None;
        while !*shutdown.borrow_and_update() {
            let accepts_events = outlet.accepts_input(rx_events.capacity());
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() { break; }
                }
                result = finish_save(&mut save), if save.is_some() => self.autosave_result(result),
                _ = clock.tick() => {
                    self.world.advance_tick();
                    self.stats.ticks_executed += 1;
                    let now = Instant::now();
                    let mut due = self.protocol.poll_pending(now, &mut self.sessions, &mut self.world);
                    let logouts = self.finish_combat_logouts(now);
                    outlet.extend(logouts, None);
                    self.protocol.advance_stats(&mut self.sessions, &self.world, self.world.tick(), self.config.tick_rate_hz, &mut due);
                    for command in &due {
                        if let ServerCommand::Send(packet) = command
                            && let Some(session) = self.sessions.get_mut(packet.peer)
                        {
                            session.metrics.tx_packets += 1;
                            session.metrics.tx_bytes = session
                                .metrics
                                .tx_bytes
                                .saturating_add(packet.payload.len() as u64);
                        }
                    }
                    outlet.extend(due, None);
                    if now.duration_since(last_silent_check) >= SILENT_PLAYER_CHECK_INTERVAL {
                        last_silent_check = now;
                        let beats = self.poll_silent_player_heartbeats(now);
                        outlet.extend(beats, None);
                    }
                    if !autosave.is_zero() && save.is_none() && last_save.elapsed() >= autosave {
                        last_save = now;
                        let result = self.save_if_dirty(&mut save);
                        self.autosave_result(result);
                    }
                }
                open = outlet.progress() => { if !open { break; } }
                event = rx_events.recv(), if accepts_events => {
                    let Some(event) = event else { break };
                    if let Some(commands) = self.handle_event(event, Instant::now()) {
                        outlet.extend(commands, Some(&self.world));
                    }
                }
            }
        }
        drop(rx_events);
        self.autosave_result(finish_save(&mut save).await);
        self.drain(outlet).await
    }

    fn handle_event(&mut self, event: PeerEvent, now: Instant) -> Option<Vec<ServerCommand>> {
        match event {
            PeerEvent::Connected {
                peer,
                addr,
                client_guid,
                mtu,
            } => {
                if self.sessions.get(peer).is_some() {
                    return None;
                }
                if self.sessions.is_full() {
                    self.stats.rejected_peers += 1;
                    return Some(deny_login(peer, "ServerFull".into()));
                }
                let limiter = PeerRateLimiter::new(
                    self.config.max_packets_per_sec,
                    self.config.rate_limit_burst,
                    self.config.rate_limit_disconnect_strikes,
                    now,
                );
                self.sessions.admit_peer(
                    peer,
                    addr,
                    client_guid,
                    mtu,
                    self.world.tick(),
                    limiter,
                )?;
                let session = self.sessions.get_mut(peer)?;
                let key = transport_auth_key(session);
                let elapsed = now.saturating_duration_since(self.started_at);
                if self
                    .transport_auth
                    .begin_auth_session(key, AuthProof::NoSteam, elapsed)
                    .is_err()
                {
                    self.sessions.remove_peer(peer);
                    self.stats.rejected_peers += 1;
                    return Some(deny_login(peer, "AccessDenied".into()));
                }
                let (result, commands) = self.protocol.poll_transport_auth(
                    self.transport_auth.as_mut(),
                    session,
                    elapsed,
                );
                if result != AuthResult::NoSteam {
                    self.transport_auth.end_auth_session(key);
                    self.sessions.remove_peer(peer);
                    self.stats.rejected_peers += 1;
                    return Some(if commands.is_empty() {
                        deny_login(peer, "AccessDenied".into())
                    } else {
                        commands
                    });
                }
                self.stats.admitted_peers += 1;
                None
            }
            PeerEvent::Disconnected { peer, reason } => {
                debug!(peer_id = peer.0, ?reason, "peer disconnected");
                let s = self.sessions.get_mut(peer)?;
                if s.logout_until.is_some() {
                    return None;
                }
                let pvp = self.protocol.pvp;
                if pvp.enabled
                    && pvp.safety
                    && pvp.disconnect_delay > 0
                    && s.was_in_world
                    && !s.character.dead
                    && s.safety_cooldown.is_some_and(|until| now < until)
                {
                    s.logout_until =
                        Some(now + Duration::from_secs(u64::from(pvp.disconnect_delay)));
                    s.state = SessionState::Disconnecting;
                    return Some(self.protocol.on_peer_disconnected(
                        peer,
                        &self.sessions,
                        &mut self.world,
                    ));
                }
                self.handle_disconnect(peer)
            }
            PeerEvent::Payload {
                peer,
                channel,
                payload,
                ..
            } => {
                let session = self.sessions.get_mut(peer)?;
                if session.state == SessionState::Disconnecting {
                    return None;
                }
                session.last_activity_tick = self.world.tick();
                session.metrics.rx_packets += 1;
                session.metrics.rx_bytes = session
                    .metrics
                    .rx_bytes
                    .saturating_add(payload.len() as u64);
                // Every attempt costs one token, including invalid envelopes and unknown IDs.
                let verdict = session.rate_limiter.check(now, 1);
                if verdict != RateLimitVerdict::Allow {
                    return rate_limited(session, &mut self.stats, verdict);
                }
                if !channel.is_valid() {
                    return violation(session, &mut self.stats);
                }
                let Ok(envelope) = WireEnvelope::decode(payload) else {
                    return violation(session, &mut self.stats);
                };
                let frame = match &envelope {
                    WireEnvelope::Game(frame) => frame,
                    WireEnvelope::ZNetControl { id, .. } => {
                        debug!(peer_id = peer.0, control_id = id, state = ?session.state, "ZNet control");
                        return self.dispatch(peer, envelope);
                    }
                };
                let in_world = session.state == SessionState::InWorld;
                let authenticated = in_world || session.state == SessionState::LoadingWorld;
                let policy = self.registry.validate_incoming(
                    frame.id,
                    frame.payload.len(),
                    authenticated,
                    in_world,
                );
                match policy {
                    IncomingPacketPolicy::Allowed(desc) => {
                        debug!(
                            peer_id = peer.0, packet = desc.name, len = frame.payload.len(),
                            state = ?session.state, "incoming game packet"
                        );
                        if desc.rate_cost > 1 {
                            let verdict = session.rate_limiter.check(now, desc.rate_cost - 1);
                            if verdict != RateLimitVerdict::Allow {
                                return rate_limited(session, &mut self.stats, verdict);
                            }
                        }
                        return self.dispatch(peer, envelope);
                    }
                    IncomingPacketPolicy::UnknownObserved
                    | IncomingPacketPolicy::Rejected(ProtocolError::UnknownPacketId(_)) => {
                        session.metrics.unknown_packets += 1;
                        *self.stats.unknown_packet_ids.entry(frame.id).or_default() += 1;
                        if matches!(policy, IncomingPacketPolicy::Rejected(_)) {
                            debug!(?peer, id = %frame.id, len = frame.payload.len(), "unknown packet");
                            return violation(session, &mut self.stats);
                        }
                        info!(
                            peer_id = peer.0,
                            online_id = session.online_id.0,
                            packet_id = %frame.id,
                            payload_len = frame.payload.len(),
                            payload_hex = %hex_preview(&frame.payload),
                            "unknown game packet"
                        );
                    }
                    IncomingPacketPolicy::Rejected(error) => {
                        debug!(peer_id = peer.0, %error, id = %frame.id, state = ?session.state, "rejected packet");
                        return violation(session, &mut self.stats);
                    }
                }
                None
            }
        }
    }

    fn dispatch(&mut self, peer: PeerId, envelope: WireEnvelope) -> Option<Vec<ServerCommand>> {
        let result = self
            .protocol
            .dispatch(&mut self.sessions, &mut self.world, peer, envelope);
        match result {
            Ok(commands) => {
                self.stats.accepted_packets += 1;
                for command in &commands {
                    if let ServerCommand::Send(packet) = command
                        && let Some(session) = self.sessions.get_mut(packet.peer)
                    {
                        session.metrics.tx_packets += 1;
                        session.metrics.tx_bytes = session
                            .metrics
                            .tx_bytes
                            .saturating_add(packet.payload.len() as u64);
                    }
                }
                (!commands.is_empty()).then_some(commands)
            }
            Err(DispatchError::Invalid(error)) => {
                debug!(peer_id = peer.0, %error, "invalid packet");
                violation(self.sessions.get_mut(peer)?, &mut self.stats)
            }
            Err(DispatchError::AccessDenied(reason)) => {
                self.stats.rejected_peers += 1;
                info!(peer_id = peer.0, reason, "login rejected");
                self.sessions.get_mut(peer)?.state = SessionState::Disconnecting;
                Some(deny_login(peer, reason))
            }
            Err(DispatchError::Denied(reason)) => Some(kick(
                self.sessions.get_mut(peer)?,
                DisconnectReason::Kicked,
                reason,
            )),
        }
    }

    fn finish_combat_logouts(&mut self, now: Instant) -> Vec<ServerCommand> {
        let expired: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| {
                s.logout_until
                    .is_some_and(|end| now >= end || s.character.dead)
            })
            .map(|s| s.peer_id)
            .collect();
        let mut out = Vec::new();
        for peer in expired {
            if let Some(commands) = self.handle_disconnect(peer) {
                out.extend(commands);
            }
        }
        out
    }

    fn handle_disconnect(&mut self, peer: PeerId) -> Option<Vec<ServerCommand>> {
        let (was_in_world, online_id, generation) = {
            let session = self.sessions.get(peer)?;
            (
                session.was_in_world,
                session.online_id,
                session.session_generation,
            )
        };
        let mut commands = Vec::new();
        // Cancel pending transactions/actions, release item locks, and close PM chats (0x010F).
        let teardown_cmds = if self.sessions.get(peer)?.logout_until.is_none() {
            self.protocol
                .on_peer_disconnected(peer, &self.sessions, &mut self.world)
        } else {
            Vec::new()
        };
        for cmd in teardown_cmds {
            if let ServerCommand::Send(ref packet) = cmd
                && let Some(target_session) = self.sessions.get_mut(packet.peer)
            {
                target_session.metrics.tx_packets += 1;
                target_session.metrics.tx_bytes = target_session
                    .metrics
                    .tx_bytes
                    .saturating_add(packet.payload.len() as u64);
            }
            commands.push(cmd);
        }
        // Broadcast 0x0069 PlayerTimeout to all remaining InWorld peers BEFORE recycling OnlineId.
        if was_in_world && let Ok(frame) = (PlayerTimeoutPacket { online_id }).encode() {
            let recipients: Vec<PeerId> = self
                .sessions
                .in_world()
                .filter(|s| s.peer_id != peer)
                .map(|s| s.peer_id)
                .collect();
            for target_peer in recipients {
                let cmd = game(target_peer, frame.clone());
                if let ServerCommand::Send(ref packet) = cmd
                    && let Some(target_session) = self.sessions.get_mut(target_peer)
                {
                    target_session.metrics.tx_packets += 1;
                    target_session.metrics.tx_bytes = target_session
                        .metrics
                        .tx_bytes
                        .saturating_add(packet.payload.len() as u64);
                }
                commands.push(cmd);
            }
        }
        debug!(
            peer_id = peer.0,
            online_id = online_id.0,
            generation,
            was_in_world,
            notified = commands.len(),
            "disconnect teardown complete"
        );
        self.remove_peer(peer);
        (!commands.is_empty()).then_some(commands)
    }

    fn poll_silent_player_heartbeats(&mut self, now: Instant) -> Vec<ServerCommand> {
        let mut stale = Vec::new();
        for session in self.sessions.iter_mut() {
            if session.state != SessionState::InWorld {
                continue;
            }
            let Some(last_tx) = session.last_movement_tx else {
                continue;
            };
            if now.duration_since(last_tx) < SILENT_PLAYER_HEARTBEAT {
                continue;
            }
            let Some(update) = session.last_movement_packet.clone() else {
                continue;
            };
            session.last_movement_tx = Some(now);
            stale.push((session.online_id, update));
        }
        if stale.is_empty() {
            return Vec::new();
        }
        let mut commands = Vec::new();
        for (sender, frame) in stale {
            ProtocolHandler::relay_player(
                &self.sessions,
                &self.world,
                sender,
                frame,
                &mut commands,
            );
        }
        for command in &commands {
            if let ServerCommand::Send(packet) = command
                && let Some(viewer) = self.sessions.get_mut(packet.peer)
            {
                viewer.metrics.tx_packets += 1;
                viewer.metrics.tx_bytes = viewer
                    .metrics
                    .tx_bytes
                    .saturating_add(packet.payload.len() as u64);
            }
        }
        commands
    }

    fn remove_peer(&mut self, peer: PeerId) -> Option<PeerSession> {
        let mut session = self.sessions.remove_peer(peer)?;
        self.transport_auth
            .end_auth_session(transport_auth_key(&session));
        if let Err(error) = session.checkpoint(&mut self.world) {
            error!(%error, peer_id = peer.0, "keeping previous character snapshot");
        }
        self.world.despawn_player(session.online_id);
        Some(session)
    }

    async fn drain(mut self, mut outlet: Outlet) -> EngineSummary {
        let peers_at_shutdown: HashMap<_, _> = self
            .sessions
            .iter()
            .map(|s| (s.peer_id, s.online_id))
            .collect();
        let mut commands = Vec::new();
        // Broadcast 0x006C ServerQuit to all connected InWorld peers before RakNet disconnects.
        let in_world_peers: Vec<PeerId> = self.sessions.in_world().map(|s| s.peer_id).collect();
        if !in_world_peers.is_empty()
            && let Ok(quit_frame) = ServerQuitPacket.encode()
        {
            for peer in in_world_peers {
                commands.push(game(peer, quit_frame.clone()));
            }
        }
        for &peer in peers_at_shutdown.keys() {
            if let Some(session) = self.remove_peer(peer)
                && session.state != SessionState::Disconnecting
            {
                commands.push(ServerCommand::Disconnect {
                    peer,
                    reason: DisconnectReason::Kicked,
                });
            }
        }
        outlet.extend(commands, None);
        let deadline = time::Instant::now() + SHUTDOWN_GRACE;
        while outlet.pending() > 0 {
            if !matches!(
                time::timeout_at(deadline, outlet.progress()).await,
                Ok(true)
            ) {
                break;
            }
        }
        let unsent_commands = outlet.pending();
        self.stats.outbound = outlet.into_stats();
        let mut save = None;
        let save_error = match self.save_if_dirty(&mut save) {
            Ok(()) => finish_save(&mut save).await.err(),
            Err(error) => Some(error),
        };
        EngineSummary {
            save_error,
            stats: self.stats,
            final_tick: self.world.tick(),
            peers_at_shutdown,
            unsent_commands,
        }
    }
}

async fn finish_save(save: &mut PendingSave) -> Result<(), StorageError> {
    if let Some(worker) = save {
        // Keep the handle in place when another select! branch wins.
        let result = worker.await;
        *save = None;
        result??;
    }
    Ok(())
}

fn hex_preview(payload: &[u8]) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        for byte in payload.iter().take(16) {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    })
}

fn rate_limited(
    session: &mut PeerSession,
    stats: &mut EngineStats,
    verdict: RateLimitVerdict,
) -> Option<Vec<ServerCommand>> {
    session.metrics.rate_limited_drops += 1;
    stats.rate_limited_drops += 1;
    if matches!(verdict, RateLimitVerdict::Disconnect { .. }) {
        return Some(kick(
            session,
            DisconnectReason::RateLimited,
            "Packet rate limit exceeded",
        ));
    }
    None
}

fn violation(session: &mut PeerSession, stats: &mut EngineStats) -> Option<Vec<ServerCommand>> {
    session.metrics.malformed_packets += 1;
    stats.malformed_packets += 1;
    if session.metrics.malformed_packets >= MAX_PROTOCOL_VIOLATIONS {
        return Some(kick(
            session,
            DisconnectReason::ProtocolViolation,
            "The server received an invalid request",
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::{ChannelId, ChunkCoord, Reliability, WorldPos};
    use barricade_protocol::{AuthPolicy, DirectionPolicy, PacketDescriptor};

    #[test]
    fn discovery_preview_preserves_leading_zeros_and_stops_at_16_bytes() {
        assert_eq!(hex_preview(&[]).to_string(), "");
        assert_eq!(hex_preview(&[0, 1, 0xab]).to_string(), "0001ab");
        assert_eq!(hex_preview(&[0xff; 17]).to_string(), "ff".repeat(16));
    }

    #[test]
    fn safety_disconnect_delay_keeps_the_target_vulnerable_until_expiry() {
        let dir = crate::common::TestDir::new();
        let mut engine = ServerEngine::new(ServerConfig {
            save_dir: dir.0.clone(),
            sandbox: [
                ("PVP".into(), "true".into()),
                ("SafetyDisconnectDelay".into(), "2".into()),
            ]
            .into(),
            ..Default::default()
        })
        .unwrap();
        let peer = PeerId(1);
        let id = engine
            .sessions
            .admit_peer(
                peer,
                ([127, 0, 0, 1], 42).into(),
                1,
                1400,
                engine.world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        let session = engine.sessions.get_mut(peer).unwrap();
        session.state = SessionState::InWorld;
        session.was_in_world = true;
        let pos = WorldPos {
            x: 1.0,
            y: 1.0,
            z: 0,
        };
        assert!(engine.world.spawn_player(id, peer, "target".into(), pos));
        let toggle = barricade_protocol::GamePacketFrame {
            id: barricade_protocol::packet_id::CHANGE_SAFETY,
            payload: vec![0; 12].into(),
        };
        engine.dispatch(peer, WireEnvelope::Game(toggle));
        let now =
            engine.sessions.get(peer).unwrap().safety_cooldown.unwrap() - Duration::from_secs(1);
        engine.handle_event(
            PeerEvent::Disconnected {
                peer,
                reason: DisconnectReason::TimedOut,
            },
            now,
        );
        engine.finish_combat_logouts(now + Duration::from_millis(1999));
        let s = engine.sessions.get_mut(peer).unwrap();
        assert_eq!(s.state, SessionState::Disconnecting);
        s.take_damage(&mut engine.world, 3.0).unwrap();
        assert_eq!(engine.world.player_health(id), Some(97.0));
        engine.finish_combat_logouts(now + Duration::from_secs(2));
        assert!(engine.world.player(id).is_none());
        assert!(engine.sessions.is_empty());
    }

    #[test]
    fn session_phase_gates_packets_and_disconnect_removes_world_membership() {
        let dir = crate::common::TestDir::new();
        let mut engine = ServerEngine::new(ServerConfig {
            save_dir: dir.0.clone(),
            ..ServerConfig::default()
        })
        .unwrap();
        engine
            .registry_mut()
            .register(PacketDescriptor::new(
                PacketId(0xfedc),
                "synthetic",
                DirectionPolicy::Bidirectional,
                AuthPolicy::InWorldOnly,
                0,
            ))
            .unwrap();
        let peer = PeerId(1);
        let now = Instant::now();
        engine.handle_event(
            PeerEvent::Connected {
                peer,
                addr: ([127, 0, 0, 1], 1234).into(),
                client_guid: 5,
                mtu: 1400,
            },
            now,
        );
        let id = engine.sessions.get(peer).unwrap().online_id;
        let chunk = ChunkCoord { x: 0, y: 0 };
        let pos = WorldPos {
            x: 1.0,
            y: 2.0,
            z: 0,
        };
        assert!(engine.world.spawn_player(id, peer, "test".into(), pos));
        assert!(engine.world.set_chunk_interest(id, chunk, true));
        for state in [
            SessionState::Authenticating,
            SessionState::LoadingWorld,
            SessionState::InWorld,
        ] {
            engine.sessions.get_mut(peer).unwrap().state = state;
            let mut updates = Vec::new();
            for tick in 1..200 {
                engine.protocol.advance_stats(
                    &mut engine.sessions,
                    &engine.world,
                    ServerTick(tick),
                    20,
                    &mut updates,
                );
            }
            assert!(updates.is_empty());
            engine.protocol.advance_stats(
                &mut engine.sessions,
                &engine.world,
                ServerTick(200),
                20,
                &mut updates,
            );
            if state == SessionState::InWorld {
                let [ServerCommand::Send(stats)] = updates.as_slice() else {
                    panic!("expected one stats update")
                };
                assert_eq!(&stats.payload[..3], &[0x86, 0, 0xa8]);
                assert_eq!(stats.peer, peer);
                assert_eq!(stats.channel, ChannelId(12));
                let character = &mut engine.sessions.get_mut(peer).unwrap().character;
                character.hunger = 1.0;
                character.health_from_food_timer = 1.0;
                updates.clear();
                for tick in 201..450 {
                    engine.protocol.advance_stats(
                        &mut engine.sessions,
                        &engine.world,
                        ServerTick(tick),
                        20,
                        &mut updates,
                    );
                }
                assert_eq!(
                    updates.len(),
                    1,
                    "send timer expiry once, then stay quiet at saturation"
                );
            } else {
                assert!(updates.is_empty());
            }
            engine.world.advance_tick();
            let event = PeerEvent::Payload {
                peer,
                channel: ChannelId(1),
                reliability: Reliability::Reliable,
                payload: vec![0x86, 0xfe, 0xdc].into(),
            };
            assert!(engine.handle_event(event, now).is_none());
            assert_eq!(
                engine.stats.accepted_packets,
                u64::from(state == SessionState::InWorld)
            );
        }
        let session = engine.sessions.get(peer).unwrap();
        assert_eq!(session.last_activity_tick, ServerTick(3));
        assert_eq!(session.metrics.rx_packets, 3);
        assert_eq!(session.metrics.rx_bytes, 9);
        assert_eq!(session.metrics.malformed_packets, 2);
        engine.handle_event(
            PeerEvent::Disconnected {
                peer,
                reason: DisconnectReason::TimedOut,
            },
            now,
        );
        assert!(engine.sessions.is_empty());
        assert!(engine.world.player(id).is_none());
        assert!(engine.world.subscribers_for_chunk(chunk).is_none());
    }
}
