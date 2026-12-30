mod actions;
mod auth;
mod chat;
mod chunks;
mod inventory;
mod player_sync;
mod world_objects;
mod zombies;

use actions::ScheduledActionKind;
use inventory::container_key;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use world_objects::door_sync;

use barricade_core::{ChannelId, OnlineId, PeerId, Reliability, WorldPos};
use barricade_formats::{ItemCatalog, LootTables};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, WireEnvelope, packet_id};
use barricade_raknet::{DisconnectReason, OutboundPacket};
use tracing::{debug, info, warn};

use crate::ServerError;
use crate::chunks::ChunkProvider;
use crate::config::ServerConfig;
use crate::item_factory::ItemFactory;
use crate::session::{SessionManager, SessionState};
use crate::storage::StorageError;
use crate::world::{ContainerKey, ItemId, WorldState};

const INTERACTION_REACH_SQUARES: f64 = 12.0;
const CHUNK_GRID_WIDTH: u8 = 13;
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
    item_id: ItemId,
    from: ContainerKey,
    to: ContainerKey,
    transfer: ItemTransfer,
    duration_ms: i64,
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
    chunks: Box<dyn ChunkProvider>,
    loot_tables_override: Option<LootTables>,
    spawn: WorldPos,
    max_players: i32,
    started: Instant,
    bootstrap: Vec<GamePacketFrame>,
    items: ItemFactory,
    pending_transactions: Vec<PendingTransfer>,
    pending_actions: Vec<PendingTimedAction>,
    reserved_items: HashSet<ItemId>,
    pm_chats: HashMap<i32, PmChatRoom>,
    next_pm_chat_id: i32,
    zombies: Option<zombies::Replication>,
}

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

impl ProtocolHandler {
    pub fn new(
        config: &ServerConfig,
        chunks: Box<dyn ChunkProvider>,
        spawn: WorldPos,
        world: &mut WorldState,
    ) -> Result<Self, ServerError> {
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
        let items = ItemFactory::from_catalog_and_world_dict(
            catalog,
            world.world_dict(),
            world.next_dict_info_id(),
        )?;
        let details = connection_details_for_server(
            &config.server_name,
            config.max_players,
            items.next_dict_info_id(),
            items.wire_dict_entries()?,
        )?;
        let mut bootstrap = ServerBootstrapChunk::vanilla()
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
        for part in WorldDataChunk::split(DataSection::ConnectionDetails, details)? {
            bootstrap.push(part.encode()?);
        }
        bootstrap.push(
            GameTimePacket {
                fast_forward: false,
                time_of_day: 9.0,
                nights_survived: 0,
            }
            .encode()?,
        );
        Ok(Self {
            chunks,
            loot_tables_override: None,
            max_players: config.max_players as i32,
            spawn,
            started: Instant::now(),
            bootstrap,
            items,
            pending_transactions: Vec::new(),
            pending_actions: Vec::new(),
            reserved_items: HashSet::new(),
            pm_chats: HashMap::new(),
            next_pm_chat_id: FIRST_PM_CHAT_ID,
            zombies: config.zombies_enabled.then(zombies::Replication::default),
        })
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
    ) -> Vec<ServerCommand> {
        if let Some(zombies) = &mut self.zombies {
            zombies.disconnect(peer);
        }
        for tx in self
            .pending_transactions
            .extract_if(.., |tx| tx.peer == peer)
        {
            self.reserved_items.remove(&tx.item_id);
        }
        for action in self
            .pending_actions
            .extract_if(.., |action| action.peer == peer)
        {
            if let Some(item) = action.reserved_item {
                self.reserved_items.remove(&item);
            }
        }
        self.close_chats(peer, sessions)
    }

    /// Commits every due `0x0078` item transfer and `0x007A` timed action on each server tick.
    pub(crate) fn poll_pending(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();

        let due_tx: Vec<_> = self
            .pending_transactions
            .extract_if(.., |tx| tx.due_at <= now)
            .collect();
        for pending in due_tx {
            self.reserved_items.remove(&pending.item_id);
            if let Err(err) = self.commit_transfer(pending, sessions, world, &mut out) {
                debug!(?err, "failed committing timed item transaction");
            }
        }

        let due_actions: Vec<_> = self
            .pending_actions
            .extract_if(.., |action| action.due_at <= now)
            .collect();
        for action in due_actions {
            if let Some(id) = action.reserved_item {
                self.reserved_items.remove(&id);
            }
            if let Err(err) = self.commit_timed_action(action, sessions, world, &mut out) {
                debug!(?err, "failed committing timed action");
            }
        }

        if let Some(zombies) = &mut self.zombies {
            let elapsed = now.saturating_duration_since(self.started);
            if let Err(error) = zombies.tick(elapsed, sessions, world, &mut out) {
                warn!(%error, "failed to encode zombie update");
            }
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
        let reply = match frame.id {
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
            LOGIN | LOAD_PLAYER_PROFILE | LOGIN_QUEUE_REQUEST | REQUEST_DATA | CREATE_PLAYER
            | PLAYER_CONNECT | LOGIN_QUEUE_DONE => {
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
            | HUMAN_VISUAL
            | SYNC_CLOTHING
            | SYNC_VISUALS
            | EQUIP
            | STATE
            | PLAYER_UPDATE_RELIABLE
            | PLAYER_UPDATE_UNRELIABLE => {
                return self.handle_player_sync(sessions, world, peer, frame);
            }
            GENERAL_ACTION => {
                let cancel = GeneralActionPacket::decode(body)?;
                if cancel.state == 0 && cancel.player_ref == 0 {
                    self.cancel_action(peer, cancel.transaction_id);
                }
                return Ok(Vec::new());
            }
            NET_TIMED_ACTION => {
                return self.handle_timed_action(sessions, world, peer, online_id, body);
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
                let request = RequestItemsForContainerPacket::decode(body)?;
                debug!(peer_id = peer.0, ?request, "RequestItemsForContainer");
                let mut out = Vec::new();
                if request.player_id == 0
                    && let Some(key) = container_key(&request.container, online_id)
                    && can_access(world, online_id, key)
                {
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
    let square = match key {
        ContainerKey::PlayerInventory(_) => return true,
        ContainerKey::WorldContainer { square, .. } | ContainerKey::GroundSquare(square) => square,
        ContainerKey::OfflinePlayer(_) => return false,
    };
    let dx = f64::from(player.pos.x) - (f64::from(square.x) + 0.5);
    let dy = f64::from(player.pos.y) - (f64::from(square.y) + 0.5);
    dx.hypot(dy) <= INTERACTION_REACH_SQUARES
}

fn can_access(world: &WorldState, id: OnlineId, key: ContainerKey) -> bool {
    match key {
        ContainerKey::PlayerInventory(owner) => id == owner,
        ContainerKey::WorldContainer { square, .. } | ContainerKey::GroundSquare(square) => world
            .subscribers_for_chunk(square.chunk_coord())
            .is_some_and(|ids| ids.contains(&id)),
        ContainerKey::OfflinePlayer(_) => false,
    }
}

pub(crate) fn game(peer: PeerId, frame: GamePacketFrame) -> ServerCommand {
    send(peer, WireEnvelope::Game(frame))
}

fn send(peer: PeerId, envelope: WireEnvelope) -> ServerCommand {
    use packet_id::*;
    let (reliability, channel) = match &envelope {
        WireEnvelope::Game(frame) => match frame.id {
            PING | ZOMBIE_LIST | ZOMBIE_SYNCHRONIZATION_UNRELIABLE => (Reliability::Unreliable, 0),
            PLAYER_UPDATE_UNRELIABLE => (Reliability::UnreliableSequenced, 5),
            PLAYER_STATS => (Reliability::ReliableOrdered, 12),
            SPAWN_REGION
            | SENT_CHUNK
            | REQUEST_DATA
            | PLAYER_TIMEOUT
            | SYNC_CLOCK
            | SERVER_QUIT
            | PLAYER_LEAVE_CHAT
            | RADIO_SERVER_DATA
            | FISHING_DATA
            | TIME_SYNC
            | ACCESS_DENIED
            | KICKED
            | ZOMBIE_SYNCHRONIZATION_RELIABLE
            | ZOMBIE_DELETE_ON_CLIENT
            | THUMP
            | ZOMBIE_CONTROL
            | SLOW_FACTOR => (Reliability::Reliable, 0),
            _ => (Reliability::ReliableOrdered, 0),
        },
        WireEnvelope::ZNetControl { .. } => (Reliability::ReliableOrdered, 0),
    };
    ServerCommand::Send(OutboundPacket {
        peer,
        channel: ChannelId(channel),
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
            items: vec![handler.items.encode_wire_item(&record).unwrap().unwrap()],
        }
        .encode()
        .unwrap();
        assert_eq!(&frame.payload[9..13], &17u32.to_be_bytes());
        assert_eq!(&frame.payload[26..30], &[0; 4]);
    }

    #[test]
    fn native_bootstrap_uses_selected_spawn_and_cached_catalog() {
        let dir = TestDir::new();
        let scripts = dir.0.join("media/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let file = scripts.join("items.txt");
        std::fs::write(&file, "module Base { item SyntheticItem { Weight = 1, } }").unwrap();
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
            handler
                .bootstrap
                .iter()
                .any(|frame| frame.payload.windows(13).any(|s| s == b"SyntheticItem"))
        );
    }
}
