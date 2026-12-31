#[path = "player_actions/actions.rs"]
mod actions;
mod admin;
pub(crate) mod notices;
pub(crate) use notices::{deny_login, kick, transport_auth_key};
mod auth;
#[path = "house_actions/barricades.rs"]
mod barricades;
mod chat;
mod chunks;
#[path = "house_actions/clothing.rs"]
mod clothing;
#[path = "simulation/combat.rs"]
mod combat;
#[path = "house_actions/construction.rs"]
mod construction;
#[path = "player_actions/crafting.rs"]
mod crafting;
#[path = "house_actions/curtains.rs"]
mod curtains;
mod delivery;
#[path = "player_actions/factions.rs"]
mod factions;
#[path = "player_actions/firearms.rs"]
mod firearms;
#[path = "player_actions/fitness.rs"]
mod fitness;
#[path = "simulation/forage_zones.rs"]
mod forage_zones;
#[path = "simulation/foraging.rs"]
mod foraging;
#[path = "player_actions/hotbar.rs"]
mod hotbar;
#[path = "house_actions/house.rs"]
mod house;
#[path = "house_actions/house_replay.rs"]
mod house_replay;
#[path = "player_actions/inventory.rs"]
mod inventory;
#[path = "player_actions/medical.rs"]
mod medical;
mod player_sync;
#[path = "player_actions/safehouses.rs"]
mod safehouses;
#[path = "house_actions/survival.rs"]
mod survival;
#[path = "player_actions/trading.rs"]
mod trading;
#[path = "simulation/utilities.rs"]
mod utilities;
#[path = "simulation/vehicle_controls.rs"]
mod vehicle_controls;
#[path = "simulation/vehicle_projection.rs"]
mod vehicle_projection;
#[path = "simulation/vehicles.rs"]
mod vehicles;
mod world_objects;
#[path = "simulation/zombies.rs"]
mod zombies;

use actions::ScheduledActionKind;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use barricade_core::{ChannelId, OnlineId, PeerId, Reliability, WorldPos};
use barricade_formats::{ItemCatalog, LootTables};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, WireEnvelope, packet_id};
use barricade_raknet::{DisconnectReason, OutboundPacket};
use tracing::{debug, info, warn};

use crate::ServerError;
use crate::chunks::ChunkProvider;
use crate::config::{PvpSettings, ServerConfig};
use crate::item_factory::ItemFactory;
use crate::session::{SessionManager, SessionState};
use crate::storage::StorageError;
use crate::world::{ContainerKey, DoorKey, DoorState, ItemId, WorldState};

fn tagged(def: &barricade_formats::ItemDef, tag: &str) -> bool {
    def.property("Tags").is_some_and(|s| {
        s.split(';').any(|t| {
            t.trim()
                .rsplit(':')
                .next()
                .is_some_and(|t| t.eq_ignore_ascii_case(tag))
        })
    })
}

const INTERACTION_REACH_SQUARES: f64 = 12.0;
const CHUNK_GRID_WIDTH: u8 = 13;
const MIN_CHUNK_GRID_WIDTH: u8 = 12;
const MAX_CHUNK_GRID_WIDTH: u8 = 20;
const FIRST_PM_CHAT_ID: i32 = 100;

#[derive(Debug)]
pub enum ServerCommand {
    Send(OutboundPacket),
    Disconnect {
        peer: PeerId,
        reason: DisconnectReason,
    },
}

struct PendingTransfer {
    peer: PeerId,
    online_id: OnlineId,
    session_generation: u64,
    transaction_id: u8,
    moves: Vec<(ItemId, ContainerKey, ContainerKey)>,
    entries: Vec<ItemTransfer>,
    done: GamePacketFrame,
    due_at: Instant,
}

struct PendingTimedAction {
    peer: PeerId,
    online_id: OnlineId,
    session_generation: u64,
    transaction_id: u8,
    reserved_item: Option<ItemId>,
    kind: ScheduledActionKind,
    due_at: Instant,
}

struct PmChatRoom {
    chat_id: i32,
    peer_a: PeerId,
    peer_b: PeerId,
}

pub(crate) struct ProtocolHandler {
    accounts: crate::auth::AccountStore,
    admin_users: Vec<String>,
    crafting: crafting::CraftingState,
    construction: construction::ConstructionState,
    corpse_views: combat::CorpseViews,
    auth_policy: crate::auth::AuthPolicy,
    login_jobs: crate::auth::LoginJobs,
    outfits: Option<barricade_formats::OutfitCatalog>,
    chunks: Box<dyn ChunkProvider>,
    loot_tables_override: Option<LootTables>,
    spawn: WorldPos,
    max_players: i32,
    pub(crate) pvp: PvpSettings,
    day_seconds: u32,
    tick_rate_hz: u32,
    minutes_per_page: f32,
    stats_decrease: f32,
    remove_zombie_loot: bool,
    started: Instant,
    bootstrap: Vec<GamePacketFrame>,
    resources: Vec<Vec<Vec<GamePacketFrame>>>,
    role_resources: [Vec<Vec<GamePacketFrame>>; 2],
    pending_data: HashMap<PeerId, (DataSection, usize)>,
    pending_chunks: HashMap<PeerId, Vec<ZipRequest>>,
    items: ItemFactory,
    foraging: foraging::ForageState,
    pending_transactions: Vec<PendingTransfer>,
    pending_actions: Vec<PendingTimedAction>,
    pending_house: Vec<house::PendingHouse>,
    clothing_rules: clothing::ClothingRules,
    reserved_items: HashSet<ItemId>,
    trades: trading::Trades,
    pub(super) character_catalog: Option<barricade_formats::CharacterCatalog>,
    pm_chats: HashMap<i32, PmChatRoom>,
    next_pm_chat_id: i32,
    zombies: Option<zombies::Replication>,
}

#[derive(Debug)]
pub(crate) enum DispatchError {
    Invalid(ProtocolError),
    AccessDenied(String),
    Denied(&'static str),
}

impl From<ProtocolError> for DispatchError {
    fn from(error: ProtocolError) -> Self {
        Self::Invalid(error)
    }
}

pub(crate) fn player_relevant(world: &WorldState, viewer: OnlineId, subject: OnlineId) -> bool {
    world
        .player(subject)
        .and_then(|player| world.subscribers_for_chunk(player.chunk()))
        .is_some_and(|ids| ids.contains(&viewer))
}

pub(super) fn broadcast(
    sessions: &SessionManager,
    world: &WorldState,
    square: barricade_core::SquareCoord,
    frame: GamePacketFrame,
    out: &mut Vec<ServerCommand>,
) {
    if let Some(subscribers) = world.subscribers_for_chunk(square.chunk_coord()) {
        for s in sessions
            .in_world()
            .filter(|s| subscribers.contains(&s.online_id))
        {
            out.push(game(s.peer_id, frame.clone()));
        }
    }
}

fn door_sync(
    world: &WorldState,
    key: DoorKey,
    door: &DoorState,
    parts: Vec<NetObjectRef>,
) -> SyncIsoObjectPacket {
    SyncIsoObjectPacket {
        square: key.square,
        object_index: world.wire_object_index(key.square, door.object_index),
        is_open: door.is_open,
        locked: door.is_locked,
        locked_by_key: false,
        was_trying_toggle_locked_door: false,
        was_trying_toggle_barricaded_door: false,
        health: door.health,
        last_player_online_id: door.last_actor.map_or(-1, |id| id.0),
        parts,
    }
}

fn resource_frames(parts: Vec<WorldDataChunk>) -> Result<Vec<Vec<GamePacketFrame>>, ProtocolError> {
    let mut windows = Vec::new();
    let mut frames = Vec::new();
    for part in parts {
        frames.push(part.encode()?);
        if part.ends_window() {
            windows.push(std::mem::take(&mut frames));
        }
    }
    if !frames.is_empty() {
        windows.push(frames);
    }
    Ok(windows)
}

impl ProtocolHandler {
    fn build_equip_sync(
        &self,
        online_id: OnlineId,
        primary_id: Option<ItemId>,
        secondary_id: Option<ItemId>,
        world: &WorldState,
    ) -> Result<EquipSync, ProtocolError> {
        let hand = |id: Option<ItemId>| -> Result<_, ProtocolError> {
            let Some(item) = id.and_then(|id| world.get_item(id)) else {
                return Ok(HandStatus::Empty);
            };
            Ok(self
                .items
                .encode_wire_item_blob(item, world)?
                .map_or(HandStatus::Empty, HandStatus::item))
        };
        let primary = hand(primary_id)?;
        let secondary = match (primary_id, secondary_id) {
            (Some(p), Some(s)) if p == s && !matches!(primary, HandStatus::Empty) => {
                HandStatus::SameAsPrimary
            }
            _ => hand(secondary_id)?,
        };
        Ok(EquipSync {
            online_id,
            primary,
            secondary,
        })
    }

    pub fn new(
        config: &ServerConfig,
        chunks: Box<dyn ChunkProvider>,
        spawn: WorldPos,
        world: &mut WorldState,
    ) -> Result<Self, ServerError> {
        let vehicles = config.vehicle_catalog()?;
        if !vehicles.is_empty() {
            info!(vehicles = vehicles.len(), "loaded vehicle catalog");
        }
        let catalog = if let Some(root) = &config.game_dir {
            let report = ItemCatalog::load_dir(&root.join("media/scripts"))?;
            info!(
                files = report.files_scanned,
                items = report.catalog.len(),
                warnings = report.warnings.len(),
                "loaded item catalog"
            );
            report.catalog
        } else {
            ItemFactory::fallback_catalog()?
        };
        let ordered_base: Vec<String> = catalog
            .stock_42_23_order()
            .into_iter()
            .filter(|ft| catalog.get(ft).is_some_and(|def| def.module == "Base"))
            .map(str::to_owned)
            .collect();
        if ordered_base.is_empty() {
            return Err(crate::config::ConfigError::Invalid(
                "no Base items found under game_dir/media/scripts",
            )
            .into());
        }
        world
            .reconcile_world_dictionary(ordered_base.iter().map(String::as_str))
            .map_err(StorageError::from)?;
        let mut items = ItemFactory::from_catalog_and_world_dict(
            catalog,
            world.world_dict(),
            world.next_dict_info_id(),
        )?;
        if let Some(game) = config.game_dir.as_deref() {
            items
                .load_clothing_choices(game)
                .map_err(StorageError::from)?;
        }
        world.configure_safehouses(config.safehouses);
        let (sandbox, pvp) = world.configure_sandbox(config)?;
        let minutes_per_page = sandbox
            .get_f32("MinutesPerPage")
            .or_else(|| {
                config
                    .sandbox
                    .get("MinutesPerPage")
                    .and_then(|v| v.parse::<f32>().ok())
            })
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(2.0);
        let day_seconds = if config.game_dir.is_none()
            && !config.sandbox.contains_key("DayLength")
            && config.day_length_seconds != 3600
        {
            config.day_length_seconds
        } else {
            match sandbox.get_i32("DayLength") {
                Some(1) => 900,
                Some(2) => 1800,
                Some(3) => 3600,
                Some(4) => 5400,
                Some(n @ 5..=27) => (n as u32 - 3) * 3600,
                Some(28) => 60,
                Some(29) => 120,
                Some(30) => 300,
                _ => config.day_length_seconds,
            }
        };
        let stats_decrease = match sandbox.get_i32("StatsDecrease") {
            Some(1) => 2.0,
            Some(2) => 1.6,
            Some(4) => 0.8,
            Some(5) => 0.65,
            _ => 1.0,
        };
        info!(preset = %sandbox.preset, options = sandbox.wire_entries().len(), day_seconds, stats_decrease, "loaded sandbox");
        let wire_sandbox: Vec<_> = sandbox.wire_entries().collect();
        let safehouse_options = [
            ("Faction", "true".to_owned()),
            ("FactionDaySurvivedToCreate", "0".to_owned()),
            ("FactionPlayersRequiredForTag", "1".to_owned()),
            (
                "PlayerSafehouse",
                config.safehouses.player_safehouse.to_string(),
            ),
            (
                "AdminSafehouse",
                config.safehouses.admin_safehouse.to_string(),
            ),
            (
                "SafehouseAllowTrepass",
                config.safehouses.allow_trespass.to_string(),
            ),
            (
                "SafehouseAllowLoot",
                config.safehouses.allow_loot.to_string(),
            ),
            (
                "SafehouseAllowRespawn",
                config.safehouses.allow_respawn.to_string(),
            ),
            (
                "SafehouseAllowNonResidential",
                config.safehouses.allow_non_residential.to_string(),
            ),
            (
                "SafeHouseRemovalTime",
                config.safehouses.removal_time_hours.to_string(),
            ),
            (
                "WarSafehouseHitPoints",
                config.safehouses.hit_points.to_string(),
            ),
        ];
        let server_options: Vec<_> = safehouse_options
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let details_for = |role: &WireRole| {
            connection_details_with_options(
                &config.server_name,
                config.max_players,
                items.next_dict_info_id(),
                items.wire_dict_entries()?,
                ConnectionOptions {
                    preset: &sandbox.preset,
                    sandbox: &wire_sandbox,
                    pvp: pvp.enabled,
                    do_lua_checksum: config.do_lua_checksum,
                    role,
                    safety_system: pvp.safety,
                    safety_disconnect_delay: pvp.disconnect_delay,
                    server_options: &server_options,
                },
            )
        };
        let details = details_for(&WireRole::user())?;
        let role_resources = [
            resource_frames(WorldDataChunk::split(
                DataSection::ConnectionDetails,
                details_for(&admin::wire_role(crate::auth::AccountRole::Moderator))?,
            )?)?,
            resource_frames(WorldDataChunk::split(
                DataSection::ConnectionDetails,
                details_for(&admin::wire_role(crate::auth::AccountRole::Admin))?,
            )?)?,
        ];
        let bootstrap = ServerBootstrapChunk::vanilla()
            .filter(|region| config.game_dir.is_none() || region.index == 1)
            .map(|mut region| {
                if config.game_dir.is_some() {
                    let point = region
                        .points
                        .first_mut()
                        .and_then(|(_, points)| points.first_mut())
                        .ok_or(ProtocolError::InvalidField("empty spawn region"))?;
                    *point = [
                        spawn.x.floor().into(),
                        spawn.y.floor().into(),
                        spawn.z.into(),
                    ];
                }
                region.encode()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut resources = Vec::new();
        for id in 0..=DataSection::PlayerVisited as u8 {
            let section = DataSection::try_from(id)?;
            let bytes = if section == DataSection::ConnectionDetails {
                details.clone()
            } else {
                initial_resource(section)?
            };
            resources.push(resource_frames(WorldDataChunk::split(section, bytes)?)?);
        }
        let outfits = config
            .game_dir
            .as_deref()
            .map(|dir| barricade_formats::OutfitCatalog::load_from_game_dir(dir, items.catalog()))
            .transpose()?;
        let accounts =
            crate::auth::AccountStore::open(&config.save_dir).map_err(StorageError::from)?;
        let auth_policy = config.auth_policy()?;
        let enabled = config.vehicles_enabled && sandbox.get_bool("EnableVehicles").unwrap_or(true);
        let spawn_enabled = sandbox.get_i32("CarSpawnRate") != Some(1);
        let handler = Self {
            accounts,
            admin_users: config.admin_users.clone(),
            crafting: crafting::CraftingState::load(config.game_dir.as_deref())?,
            construction: construction::ConstructionState::load(config.game_dir.as_deref())?,
            corpse_views: Default::default(),
            auth_policy,
            login_jobs: Default::default(),
            outfits,
            chunks,
            loot_tables_override: None,
            max_players: config.max_players as i32,
            pvp,
            day_seconds,
            tick_rate_hz: config.tick_rate_hz,
            minutes_per_page,
            stats_decrease,
            remove_zombie_loot: sandbox.get_bool("RemoveZombieLoot").unwrap_or(false),
            spawn,
            started: Instant::now(),
            bootstrap,
            resources,
            role_resources,
            pending_data: HashMap::new(),
            pending_chunks: HashMap::new(),
            items,
            foraging: foraging::ForageState::load(config.game_dir.as_deref())?,
            pending_transactions: Vec::new(),
            pending_actions: Vec::new(),
            pending_house: Vec::new(),
            clothing_rules: clothing::ClothingRules::load(config.game_dir.as_deref())?,
            reserved_items: HashSet::new(),
            trades: Default::default(),
            character_catalog: config
                .game_dir
                .as_deref()
                .filter(|dir| {
                    dir.join("media/scripts/generated/characters/character_professions.txt")
                        .is_file()
                })
                .map(barricade_formats::CharacterCatalog::load_from_game_dir)
                .transpose()?,
            pm_chats: HashMap::new(),
            next_pm_chat_id: FIRST_PM_CHAT_ID,
            zombies: config
                .zombies_enabled
                .then(|| zombies::Replication::new(config.max_active_zombies, sandbox)),
        };
        world
            .configure_vehicles(vehicles, enabled, spawn_enabled, |name| {
                handler
                    .items
                    .is_mintable(name)
                    .then(|| handler.items.default_condition(name))
            })
            .map_err(StorageError::from)?;
        Ok(handler)
    }

    fn resource_windows(
        &self,
        session: &crate::session::PeerSession,
        section: DataSection,
    ) -> Result<&Vec<Vec<GamePacketFrame>>, ProtocolError> {
        if section == DataSection::ConnectionDetails && session.account_verified {
            match session.account_role {
                crate::auth::AccountRole::Moderator => return Ok(&self.role_resources[0]),
                crate::auth::AccountRole::Admin => return Ok(&self.role_resources[1]),
                crate::auth::AccountRole::User => {}
            }
        }
        self.resources
            .get(section as usize)
            .ok_or(ProtocolError::InvalidField("resource section"))
    }

    pub(crate) fn set_chunk_provider(&mut self, provider: impl ChunkProvider + 'static) {
        self.chunks = Box::new(provider);
    }

    pub(crate) fn combat_channel(
        &mut self,
    ) -> Option<tokio::sync::mpsc::Sender<crate::ZombieEvent>> {
        self.zombies
            .as_mut()
            .map(zombies::Replication::combat_channel)
    }

    pub(crate) fn set_loot_tables(&mut self, tables: Option<LootTables>) {
        self.loot_tables_override = tables;
    }

    /// Cancels all pending transactions and timed actions owned by `peer`, releases every held
    /// item reservation, and notifies remaining Whisper PM partners with `0x010F PlayerLeaveChat`.
    pub(crate) fn on_peer_disconnected(
        &mut self,
        peer: PeerId,
        sessions: &SessionManager,
        world: &mut WorldState,
    ) -> Vec<ServerCommand> {
        if let Some(zombies) = &mut self.zombies {
            zombies.disconnect(peer);
        }
        self.pending_data.remove(&peer);
        self.pending_chunks.remove(&peer);
        self.disconnect_house(peer);
        self.cancel_construction(peer, None);
        self.corpse_views.disconnect(peer);
        self.cancel_craft(peer, None);
        for tx in self
            .pending_transactions
            .extract_if(.., |tx| tx.peer == peer)
        {
            for (id, _, _) in tx.moves {
                self.reserved_items.remove(&id);
            }
        }
        for action in self
            .pending_actions
            .extract_if(.., |action| action.peer == peer)
        {
            if let Some(item) = action.reserved_item {
                self.reserved_items.remove(&item);
            }
        }
        if let Some(session) = sessions.get(peer) {
            self.foraging.disconnect(session.online_id);
        }
        let mut out = self.close_chats(peer, sessions);
        out.extend(self.disconnect_trade(peer, sessions, world));
        match self.release_peer_vehicle(sessions, world, peer) {
            Ok(commands) => out.extend(commands),
            Err(error) => warn!(?error, "vehicle disconnect sync"),
        }
        out
    }

    /// Commits every due `0x0078` item transfer and `0x007A` timed action on each server tick.
    pub(crate) fn poll_pending(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();

        out.extend(self.poll_logins(sessions, world));
        self.flush_chunks(sessions, world, &mut out);

        let due_tx: Vec<_> = self
            .pending_transactions
            .extract_if(.., |tx| tx.due_at <= now)
            .collect();
        for pending in due_tx {
            for (id, _, _) in &pending.moves {
                self.reserved_items.remove(id);
            }
            if let Err(err) = self.commit_transfer(pending, sessions, world, &mut out) {
                debug!(?err, "failed committing timed item transaction");
            }
        }

        let due_actions: Vec<_> = self
            .pending_actions
            .extract_if(.., |action| action.due_at <= now)
            .collect();
        for action in due_actions {
            if matches!(&action.kind, ScheduledActionKind::Fitness(_)) {
                self.poll_fitness(action, now, sessions, world, &mut out);
                continue;
            }
            if matches!(&action.kind, ScheduledActionKind::Maintenance(_)) {
                self.poll_maintenance_action(action, now, sessions, world, &mut out);
                continue;
            }
            if let Some(id) = action.reserved_item {
                self.reserved_items.remove(&id);
            }
            if let Err(err) = self.commit_timed_action(action, sessions, world, &mut out) {
                debug!(?err, "failed committing timed action");
            }
        }

        self.poll_crafting(now, sessions, world, &mut out);
        self.poll_construction(now, sessions, world, &mut out);
        self.poll_trades(now, sessions, world, &mut out);
        if let Err(error) = self.poll_safehouses(sessions, world, &mut out) {
            warn!(%error, "failed to sync safehouses");
        }
        self.tick_world_life(sessions, world, &mut out);
        self.poll_cooking(now, sessions, world, &mut out);
        self.poll_house(now, sessions, world, &mut out);
        if let Some(zombies) = &mut self.zombies {
            let elapsed = now.saturating_duration_since(self.started);
            if let Err(error) =
                zombies.tick(elapsed, sessions, world, self.chunks.as_ref(), &mut out)
            {
                warn!(%error, "failed to encode zombie update");
            }
        }
        let elapsed = now.saturating_duration_since(self.started).as_millis() as u64;
        if let Err(error) = self.bleed_players(sessions, world, elapsed, &mut out) {
            warn!(%error,"failed to sync bleeding");
        }
        out
    }

    pub fn dispatch(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        envelope: WireEnvelope,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use packet_id::*;
        let invalid = || ProtocolError::InvalidField("login sequence");
        let session = sessions.get_mut(peer).ok_or_else(invalid)?;
        let frame = match envelope {
            WireEnvelope::Game(frame) => frame,
            WireEnvelope::ZNetControl {
                id: ZNET_CLIENT_HELLO,
                payload,
            } if session.state == SessionState::Handshaking => {
                ZNetClientHello::decode(&payload)?;
                session.state = SessionState::Authenticating;
                return Ok(vec![send(peer, ZNetServerConfig::default().encode()?)]);
            }
            WireEnvelope::ZNetControl { .. } => return Err(invalid().into()),
        };
        let body = &frame.payload;
        let online_id = session.online_id;
        if session.character.dead && !matches!(frame.id, TIME_SYNC | PING | SCOREBOARD_UPDATE) {
            return Ok(Vec::new());
        }
        let reply = match frame.id {
            BUILD_ACTION => return self.handle_build_action(sessions, world, peer, body),
            REQUEST_TRADING
            | ACCEPT_TRADING
            | REJECT_TRADING
            | TRADING_UI_ADD_ITEM
            | TRADING_UI_REMOVE_ITEM
            | TRADING_UI_UPDATE_STATE => {
                return self.handle_trade(sessions, world, peer, frame);
            }
            FACTION_INVITE
            | FACTION_ACCEPT
            | FACTION_REMOVE_MEMBER
            | FACTION_CHANGE_OWNER
            | FACTION_CHANGE_TAG
            | FACTION_CHANGE_TITLE
            | FACTION_DISBAND
            | FACTION_CREATE
            | FACTION_STATS => {
                return self.handle_faction_packet(sessions, world, peer, frame.id, body);
            }
            SAFEHOUSE_INVITE
            | SAFEHOUSE_ACCEPT
            | SAFEHOUSE_CHANGE_MEMBER
            | SAFEHOUSE_CHANGE_OWNER
            | SAFEHOUSE_CHANGE_RESPAWN
            | SAFEHOUSE_CHANGE_TITLE
            | SAFEHOUSE_RELEASE
            | SAFEHOUSE_CLAIM => {
                return self.handle_safehouse_packet(sessions, world, peer, frame);
            }
            FORAGE_REQUEST_ZONE | FORAGE_SPOT | GLOBAL_MOD_DATA | GLOBAL_MOD_DATA_REQUEST => {
                return self.handle_forage_packet(sessions, world, peer, frame);
            }
            VEHICLE_REQUEST
            | VEHICLE_PHYSICS_RELIABLE
            | VEHICLE_PHYSICS_UNRELIABLE
            | VEHICLE_ENTER
            | VEHICLE_EXIT
            | VEHICLE_SWITCH_SEAT
            | VEHICLE_PASSENGER_POSITION
            | VEHICLE_PASSENGER_REQUEST => {
                return self.handle_vehicles(sessions, world, peer, frame);
            }
            WORLD_SOUND
            | PLAYER_HIT
            | ZOMBIE_HIT_PLAYER
            | ZOMBIE_HIT_THUMPABLE
            | ATTACK_COLLISION_CHECK
            | PLAYER_EMPTY_SHOT
            | REMOVE_CORPSE_FROM_MAP => {
                return self.handle_combat(
                    sessions,
                    world,
                    peer,
                    frame,
                    self.started.elapsed().as_millis() as u64,
                );
            }
            ZOMBIE_REQUEST
            | ZOMBIE_SIMULATION_RELIABLE
            | ZOMBIE_SIMULATION_UNRELIABLE
            | ZOMBIE_STAGGER
            | ZOMBIE_FALL
            | THUMP => {
                let Some(zombies) = &mut self.zombies else {
                    return Ok(Vec::new());
                };
                return Ok(zombies.receive(sessions, peer, frame)?);
            }
            PING => {
                let PingProbePacket::Request { address } = PingProbePacket::decode(body)? else {
                    return Err(ProtocolError::InvalidField("ping request").into());
                };
                PingProbePacket::Reply {
                    address,
                    connections: sessions.len() as i32,
                    max_players: self.max_players,
                }
                .encode()?
            }
            CHECKSUM | LOGIN | LOAD_PLAYER_PROFILE | LOGIN_QUEUE_REQUEST | REQUEST_DATA
            | CREATE_PLAYER | PLAYER_CONNECT | LOGIN_QUEUE_DONE => {
                return self.handle_auth(sessions, world, peer, frame);
            }
            ISO_REGION_CLIENT_REQUEST_FULL_UPDATE
            | GLOBAL_OBJECTS
            | REQUEST_ZIP_LIST
            | CANCEL_ZIP_LIST
            | CHUNK_OBJECT_STATE_REQUEST => {
                return self.handle_chunks(sessions, world, peer, frame);
            }
            PLAYER_DATA_REQUEST
            | PLAYER_XP
            | CHANGE_SAFETY
            | HUMAN_VISUAL
            | SYNC_CLOTHING
            | SYNC_VISUALS
            | EQUIP
            | STATE
            | PLAYER_UPDATE_RELIABLE
            | PLAYER_UPDATE_UNRELIABLE => {
                return self.handle_player_sync(sessions, world, peer, frame);
            }
            CHEATS => return self.handle_cheats(sessions, world, peer, frame),
            CLIMATE_MANAGER => return self.handle_admin_climate(sessions, world, peer, frame),
            RECEIVE_COMMAND
            | NETWORK_USER_ACTION
            | BAN_UNBAN_USER_ACTION
            | TELEPORT_USER_ACTION
            | TELEPORT_TO_HIM_USER_ACTION => {
                return self.handle_admin(sessions, world, peer, frame);
            }
            GAME_CHARACTER_ATTACHED_ITEM => {
                return self.handle_hotbar_sync(peer, body, sessions, world);
            }
            GENERAL_ACTION => {
                let cancel = GeneralActionPacket::decode(body)?;
                if cancel.state == 0 && cancel.player_ref == 0 {
                    self.cancel_action(peer, cancel.transaction_id);
                    self.cancel_construction(peer, Some(cancel.transaction_id));
                    return Ok(self.cancel_house(peer, cancel.transaction_id)?);
                }
                return Ok(Vec::new());
            }
            NET_TIMED_ACTION => {
                if let Some(request) = MoveableActionRequest::decode(body)? {
                    return self.handle_moveable_action(sessions, world, peer, request);
                }
                return self.handle_timed_action(sessions, world, peer, online_id, body);
            }
            CLIENT_COMMAND => {
                if let Some(out) = self.handle_admin_health_command(sessions, world, peer, body)? {
                    return Ok(out);
                }
                return self.handle_client_command(sessions, world, online_id, body);
            }
            SYNC_ISO_OBJECT => {
                return self.handle_sync_iso_object(sessions, world, peer, online_id, body);
            }
            SMASH_WINDOW => {
                return self.handle_smash_window(sessions, world, peer, online_id, body);
            }
            ADD_BROKEN_GLASS => {
                return self.handle_add_broken_glass(sessions, world, online_id, body);
            }
            ITEM_TRANSACTION => {
                return self.handle_transfer(sessions, world, peer, online_id, body);
            }
            REQUEST_ITEMS_FOR_CONTAINER => {
                let mut request = RequestItemsForContainerPacket::decode(body)?;
                debug!(peer_id = peer.0, ?request, "RequestItemsForContainer");
                let mut out = Vec::new();
                if request.player_id == 0
                    && let Some(key) = self.container_key(world, &request.container, online_id)
                    && can_access(world, online_id, key)
                {
                    if let ContainerId::InventoryContainer { player_id, .. } =
                        &mut request.container
                    {
                        if *player_id != 0 {
                            return Ok(out);
                        }
                        *player_id = online_id.0;
                    }
                    if matches!(key, ContainerKey::GroundSquare(_)) {
                        self.send_ground_items(&mut out, peer, world, key)?;
                    } else {
                        self.send_items(&mut out, peer, request.container, world, key)?;
                    }
                }
                return Ok(out);
            }
            PLAYER_START_PM_CHAT => {
                return self.handle_start_pm_chat(sessions, peer, body);
            }
            CHAT_MESSAGE_FROM_PLAYER => {
                return self.handle_chat_message(sessions, world, peer, online_id, body);
            }
            SCOREBOARD_UPDATE => {
                ScoreboardUpdate::decode(body)?;
                let players = sessions
                    .in_world()
                    .filter_map(|s| s.username.as_ref())
                    .map(|name| (name.clone(), name.clone(), 0))
                    .collect();
                ScoreboardUpdate::Reply(players).encode()?
            }
            RADIO_SERVER_DATA => {
                RadioServerData::decode(body)?;
                RadioServerData::Reply(Vec::new()).encode()?
            }
            FISHING_DATA => {
                FishingData::decode(body)?;
                FishingData::Reply([63196, 55481, 0, 0]).encode()?
            }
            TIME_SYNC => {
                let request = SyncClockPacket::decode(body)?;
                SyncClockPacket {
                    client_ns: request.client_ns,
                    server_ns: self.server_ns()?,
                }
                .encode()?
            }
            _ => return Ok(Vec::new()),
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
    }

    fn server_ns(&self) -> Result<i64, ProtocolError> {
        i64::try_from(self.started.elapsed().as_nanos())
            .map_err(|_| ProtocolError::InvalidField("server clock"))
    }
}
fn within_reach(world: &WorldState, actor: OnlineId, key: ContainerKey) -> bool {
    let Some(player) = world.player(actor) else {
        return false;
    };
    let Some(root) = world.container_root(key) else {
        return false;
    };
    let square = match root {
        ContainerKey::PlayerInventory(_) => return true,
        ContainerKey::WorldContainer { square, .. }
        | ContainerKey::GroundSquare(square)
        | ContainerKey::DeadBody { square, .. }
        | ContainerKey::VehiclePart { square, .. } => square,
        ContainerKey::OfflinePlayer(_) | ContainerKey::Bag(_) => return false,
    };
    let dx = f64::from(player.pos.x) - (f64::from(square.x) + 0.5);
    let dy = f64::from(player.pos.y) - (f64::from(square.y) + 0.5);
    square.z == player.pos.z && dx.hypot(dy) <= INTERACTION_REACH_SQUARES
}

fn can_access(world: &WorldState, id: OnlineId, key: ContainerKey) -> bool {
    if !world.safehouse_can_access(id, key) {
        return false;
    }
    let Some(root) = world.container_root(key) else {
        return false;
    };
    match root {
        ContainerKey::PlayerInventory(owner) => id == owner,
        ContainerKey::DeadBody { square, .. } => {
            world.known_container(root)
                && within_reach(world, id, key)
                && world
                    .subscribers_for_chunk(square.chunk_coord())
                    .is_some_and(|ids| ids.contains(&id))
        }
        ContainerKey::WorldContainer { square, .. } | ContainerKey::GroundSquare(square) => world
            .subscribers_for_chunk(square.chunk_coord())
            .is_some_and(|ids| ids.contains(&id)),
        ContainerKey::VehiclePart { square, .. } => {
            world.vehicle_cargo_access(id, root)
                && within_reach(world, id, root)
                && world
                    .subscribers_for_chunk(square.chunk_coord())
                    .is_some_and(|ids| ids.contains(&id))
        }
        ContainerKey::OfflinePlayer(_) | ContainerKey::Bag(_) => false,
    }
}

pub(crate) fn game(peer: PeerId, frame: GamePacketFrame) -> ServerCommand {
    send(peer, WireEnvelope::Game(frame))
}

/// Sends a game frame on `ReliableOrdered` channel 0 so it stays strictly ordered behind
/// `0x0007 ConnectedPlayer` during world entry.
pub(super) fn game_ordered_ch0(peer: PeerId, frame: GamePacketFrame) -> ServerCommand {
    ServerCommand::Send(OutboundPacket {
        peer,
        channel: ChannelId(0),
        reliability: Reliability::ReliableOrdered,
        payload: WireEnvelope::Game(frame).encode(),
    })
}

fn send(peer: PeerId, envelope: WireEnvelope) -> ServerCommand {
    let (reliability, channel) = match &envelope {
        WireEnvelope::Game(frame) => delivery::packet_delivery_policy(frame.id),
        WireEnvelope::ZNetControl { .. } => (Reliability::ReliableOrdered, ChannelId(0)),
    };
    ServerCommand::Send(OutboundPacket {
        peer,
        channel,
        reliability,
        payload: envelope.encode(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::FlatWorldChunkProvider;
    use crate::common::TestDir;
    use crate::world::ItemRecord;

    #[test]
    fn axe_carries_the_hand_weapon_bit_header() {
        let config = ServerConfig::default();
        let pos = WorldPos {
            x: 0.5,
            y: 0.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let handler =
            ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), pos, &mut world)
                .unwrap();
        let record = ItemRecord {
            food_fraction: 1.0,
            id: ItemId(1),
            full_type: "Base.Axe".into(),
            condition: 13,
            location: ContainerKey::PlayerInventory(OnlineId(0)),
        };
        let frame = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![
                handler
                    .items
                    .encode_wire_item(&record, &world)
                    .unwrap()
                    .unwrap(),
            ],
        }
        .encode()
        .unwrap();
        // weapon.txt:10697/10699: range and maximum damage are non-default.
        assert_eq!(&frame.payload[9..13], &25u32.to_be_bytes());
        assert_eq!(&frame.payload[26..30], &0x11u32.to_be_bytes());
        assert_eq!(&frame.payload[30..34], &1.2f32.to_be_bytes());
        assert_eq!(&frame.payload[34..38], &2.0f32.to_be_bytes());
    }

    #[test]
    fn native_bootstrap_uses_selected_spawn_and_cached_catalog() {
        let dir = TestDir::new();
        let scripts = dir.0.join("media/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let file = scripts.join("items.txt");
        let presets = dir.0.join("media/lua/shared/Sandbox");
        std::fs::create_dir_all(&presets).unwrap();
        std::fs::write(
            dir.0.join("media/sandbox-options.txt"),
            "option DayLength { type = enum, numValues = 30, default = 3, }",
        )
        .unwrap();
        std::fs::write(
            presets.join("Apocalypse.lua"),
            "return { Version = 6, DayLength = 5 }",
        )
        .unwrap();
        std::fs::write(&file, "module Base { item SyntheticItem { Weight = 1, } }").unwrap();
        // This synthetic game root still needs the required outfit input. No
        // zombies are spawned by this test; the valid empty catalog is sufficient.
        let clothing = dir.0.join("media/clothing");
        std::fs::create_dir_all(clothing.join("clothingItems")).unwrap();
        std::fs::write(
            clothing.join("clothing.xml"),
            "<outfitManager></outfitManager>",
        )
        .unwrap();
        let config = ServerConfig {
            game_dir: Some(dir.0.clone()),
            ..ServerConfig::default()
        };
        let spawn = WorldPos {
            x: 43.5,
            y: 58.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let handler =
            ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), spawn, &mut world)
                .unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(handler.items.registry_id("Base.SyntheticItem"), Some(0));
        let region = ServerBootstrapChunk::decode(&handler.bootstrap[0].payload).unwrap();
        assert_eq!(region.points[0].1, [[43.0, 58.0, 0.0]]);
        assert!(
            handler.resources[0][0]
                .iter()
                .any(|frame| frame.payload.windows(13).any(|s| s == b"SyntheticItem"))
        );
    }
}
