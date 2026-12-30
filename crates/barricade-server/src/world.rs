use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};
use std::time::Duration;

use barricade_core::{ChunkCoord, OnlineId, PeerId, ServerTick, SquareCoord, WorldPos};
use barricade_formats::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedRoom, ExtractedStove,
    ExtractedWindow, ItemCatalog, LootTables,
};
use barricade_protocol::packets::PlayerStatsPacket;
use thiserror::Error;
use tokio::time::{self, Interval, MissedTickBehavior};

use crate::config::DEFAULT_WORLD_SEED;

pub(crate) mod barricades;
mod character;
pub(crate) mod curtains;
mod house_objects;
mod storage_codec;
pub(crate) mod survival;
pub use barricades::{MapObjectSpec, TreeSpec};
pub(crate) use house_objects::{AppendedObject, HouseObjectKey};
pub use survival::SurvivalState;
mod damage;
mod doors;
mod transfers;
pub(crate) use damage::{CorpsePose, CorpseRecord, HealthChange};
pub(crate) mod snapshot;
#[cfg(test)]
mod tests;

/// `WorldDictionary` `DictionaryInfo` flag bit: modded entry (`0x01`).
pub const WORLD_DICT_FLAG_MODDED: u8 = 0x01;
/// `WorldDictionary` `DictionaryInfo` flag bit: exists as vanilla (`0x02`).
pub const WORLD_DICT_FLAG_VANILLA: u8 = 0x02;
/// `WorldDictionary` `DictionaryInfo` flag bit: obsolete (`0x04`).
pub const WORLD_DICT_FLAG_OBSOLETE: u8 = 0x04;
/// `WorldDictionary` `DictionaryInfo` flag bit: removed/tombstoned (`0x08`).
pub const WORLD_DICT_FLAG_REMOVED: u8 = 0x08;

/// Persisted `WorldDictionary` mapping entry stored inside `world.barricadedb` v4+.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldDictEntry {
    pub id: i16,
    pub full_type: String,
    pub flags: u8,
}

/// Default upper bound on procedurally rolled items per world container.
pub const DEFAULT_MAX_LOOT_PER_CONTAINER: usize = 4;

/// Borrowed chunk-level and per-square room lookup data passed during chunk loot seeding.
pub struct ChunkRoomInfo<'a> {
    pub rooms: &'a [ExtractedRoom],
    pub square_rooms: &'a HashMap<SquareCoord, String>,
}

/// Borrowed catalog and loot tables passed when seeding newly registered map chunks.
pub struct LootSeedContext<'a> {
    pub tables: &'a LootTables,
    pub catalog: &'a ItemCatalog,
    /// None excludes unknown, tombstoned and unsupported item types.
    pub mint_condition: &'a dyn Fn(&str) -> Option<u16>,
    pub max_items_per_container: usize,
}

pub struct ServerClock {
    interval: Interval,
}

impl ServerClock {
    pub(crate) fn new(tick_rate_hz: u32) -> Self {
        let period = Duration::from_nanos(1_000_000_000 / u64::from(tick_rate_hz));
        let mut interval = time::interval_at(time::Instant::now() + period, period);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self { interval }
    }

    pub async fn tick(&mut self) {
        self.interval.tick().await;
    }
}

pub type ChunkInterest = HashSet<ChunkCoord>;

#[derive(Debug)]
pub struct PlayerEntity {
    pub online_id: OnlineId,
    pub peer_id: PeerId,
    pub username: String,
    pub pos: WorldPos,
    pub loaded_chunks: ChunkInterest,
}

impl PlayerEntity {
    pub(crate) fn chunk(&self) -> ChunkCoord {
        SquareCoord {
            x: self.pos.x.floor() as i32,
            y: self.pos.y.floor() as i32,
            z: self.pos.z,
        }
        .chunk_coord()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DoorKey {
    pub square: SquareCoord,
    pub north: bool,
}

impl DoorKey {
    // v1 saves knew only the two edges. Index zero is the floor in the flat world.
    fn default_index(self) -> u8 {
        if self.north { 1 } else { 2 }
    }
}

impl Ord for DoorKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |d: &Self| (d.square.x, d.square.y, d.square.z, d.north);
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for DoorKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoorState {
    pub object_index: u8,
    pub health: i32,
    pub is_open: bool,
    pub is_locked: bool,
    pub revision: u64,
    pub last_actor: Option<OnlineId>,
    pub double_door_index: Option<u8>,
    pub garage_door_index: Option<u8>,
}

impl DoorState {
    /// A zero-health door is a persisted removal, not a door left open.
    pub(crate) fn destroyed(&self) -> bool {
        self.health == 0
    }
}

impl Default for DoorState {
    fn default() -> Self {
        Self {
            object_index: 0,
            health: 500,
            is_open: false,
            is_locked: false,
            revision: 0,
            last_actor: None,
            double_door_index: None,
            garage_door_index: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DoorToggleResult {
    pub key: DoorKey,
    pub is_open: bool,
    pub revision: u64,
    pub notify_players: Vec<OnlineId>,
}

/// Result of toggling a single door, 4-part `DoubleDoor`, or N-part `GarageDoor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorGroupToggleResult {
    pub primary_key: DoorKey,
    pub primary_door: DoorState,
    /// Non-empty for multi-part `GarageDoor` (`[initiating, prev..., next...]`); empty for single/double.
    pub garage_parts: Vec<(SquareCoord, i16)>,
    pub notify_players: Vec<OnlineId>,
}

/// Square + 0-based `IsoGridSquare.objects` index identifying a window, stove, or light switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectKey {
    pub square: SquareCoord,
    pub object_index: u8,
}

impl ObjectKey {
    fn from_map(square: SquareCoord, index: u16) -> Option<Self> {
        Some(Self {
            square,
            object_index: u8::try_from(index).ok()?,
        })
    }
}

impl Ord for ObjectKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let k = |o: &Self| (o.square.x, o.square.y, o.square.z, o.object_index);
        k(self).cmp(&k(other))
    }
}

impl PartialOrd for ObjectKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct StoveState {
    pub activated: bool,
    pub seconds_timer: i32,
    pub max_temperature: f32,
    pub revision: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LightSwitchState {
    pub activated: bool,
    pub light_room: bool,
    pub room_id: i64,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub north: bool,
    pub is_open: bool,
    pub is_locked: bool,
    pub perma_locked: bool,
    pub destroyed: bool,
    pub glass_removed: bool,
    pub health: i32,
    pub revision: u64,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            north: false,
            is_open: false,
            is_locked: false,
            perma_locked: false,
            destroyed: false,
            glass_removed: false,
            health: 50,
            revision: 0,
        }
    }
}

impl WindowState {
    fn destroy(&mut self) {
        self.destroyed = true;
        self.health = 0;
        self.is_open = false;
        self.is_locked = false;
    }
}

/// Placement metadata for a live `IsoWorldInventoryObject` lying on a ground square (`0x0081`/`0x0084`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundObjectMeta {
    pub square: SquareCoord,
    pub object_index: i32,
    pub xoff: f32,
    pub yoff: f32,
    pub zoff: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerKey {
    PlayerInventory(OnlineId),
    WorldContainer {
        square: SquareCoord,
        index: u16,
    },
    GroundSquare(SquareCoord),
    Bag(ItemId),
    VehiclePart {
        square: SquareCoord,
        vehicle_id: i16,
        part_index: i16,
    },
    /// `0x01`: index in the square's static moving objects, independent of body ID.
    DeadBody {
        square: SquareCoord,
        index: i16,
    },
    /// Local profile slot. Snapshots always encode the username instead.
    OfflinePlayer(usize),
}

impl Ord for ContainerKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |container: Self| match container {
            Self::PlayerInventory(id) => (0, i32::from(id.0), 0, 0, 0),
            Self::WorldContainer { square, index } => {
                (1, square.x, square.y, square.z, u64::from(index))
            }
            Self::GroundSquare(square) => (2, square.x, square.y, square.z, 0),
            Self::OfflinePlayer(slot) => (3, 0, 0, 0, slot as u64),
            Self::DeadBody { square, index } => (4, square.x, square.y, square.z, index as u64),
            Self::Bag(id) => (5, 0, 0, 0, id.0),
            Self::VehiclePart {
                square,
                vehicle_id,
                part_index,
            } => (
                6,
                square.x,
                square.y,
                square.z,
                (u64::from(vehicle_id as u16) << 16) | u64::from(part_index as u16),
            ),
        };
        key(*self).cmp(&key(*other))
    }
}

impl PartialOrd for ContainerKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl ContainerKey {
    pub(crate) fn object(square: SquareCoord, object: u8, slot: u8) -> Self {
        // Preserve the v1 object index for primary containers.
        Self::WorldContainer {
            square,
            index: u16::from_le_bytes([object, slot]),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ItemRecord {
    pub id: ItemId,
    pub full_type: String,
    pub condition: u16,
    pub location: ContainerKey,
    /// Remaining portion; new items and pre-v5 records start at 1.0.
    pub food_fraction: f32,
}

impl ItemRecord {
    pub const DEFAULT_CONDITION: u16 = 100;
}

#[derive(Debug, PartialEq, Eq)]
pub struct ItemTransferResult {
    pub item_id: ItemId,
    pub from: ContainerKey,
    pub to: ContainerKey,
    pub world_revision: u64,
}

/// The three values written by ISAttachItemHotbar.perform, plus the owned item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotbarAttachment {
    pub item: ItemId,
    pub slot_type: String,
    pub model: String,
}

/// Server-owned character state plus the versioned `IsoPlayer.save` stream for 0x0004.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterSnapshot {
    pub hunger: f32,
    pub thirst: f32,
    pub calories: f32,
    pub proteins: f32,
    pub lipids: f32,
    pub carbohydrates: f32,
    pub unhappiness: f32,
    pub boredom: f32,
    pub health_from_food_timer: f32,
    pub primary_hand: Option<ItemId>,
    pub secondary_hand: Option<ItemId>,
    pub worn_items: BTreeMap<String, (ItemId, String)>,
    pub hotbar: BTreeMap<u8, HotbarAttachment>,
    pub worn_visuals: BTreeMap<ItemId, barricade_protocol::packets::SyncClothingItem>,
    pub survival: SurvivalState,
    pub world_version: i32,
    pub dead: bool,
    pub split_username: String,
    pub character_blob: Vec<u8>,
}

impl CharacterSnapshot {
    pub(crate) fn stats_packet(&self, online_id: OnlineId) -> PlayerStatsPacket {
        let mut pkt = PlayerStatsPacket::healthy_default(online_id);
        self.survival.apply_stats(&mut pkt);
        pkt.stats[1] = self.boredom.clamp(0.0, 100.0);
        pkt.stats[7] = self.hunger.clamp(0.0, 1.0);
        pkt.stats[19] = self.thirst.clamp(0.0, 1.0);
        pkt.stats[20] = self.unhappiness.clamp(0.0, 100.0);
        pkt.nutrition = [
            self.calories,
            self.proteins,
            self.lipids,
            self.carbohydrates,
            80.0,
        ];
        pkt.health_from_food_timer = self.health_from_food_timer.max(0.0);
        pkt
    }
}

#[derive(Debug)]
pub struct PlayerProfile {
    pub username: String,
    pub last_pos: WorldPos,
    pub health: f32,
    pub inventory_items: BTreeSet<ItemId>,
    pub character: Option<CharacterSnapshot>,
    pub(crate) offline_key: ContainerKey,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorldError {
    #[error("unknown player: {0:?}")]
    UnknownPlayer(OnlineId),
    #[error("locked door: {0:?}")]
    DoorLocked(DoorKey),
    #[error("invalid square: {0:?}")]
    InvalidSquare(SquareCoord),
    #[error("invalid item type")]
    InvalidItemType,
    #[error("invalid saved character")]
    InvalidCharacter,
    #[error("invalid damage or target")]
    InvalidDamage,
    #[error("invalid food fraction")]
    InvalidFoodFraction,
    #[error("zero or duplicate item ID: {0:?}")]
    InvalidItemId(ItemId),
    #[error("item not found: {0:?}")]
    ItemNotFound(ItemId),
    #[error("{item_id:?} is in {actual:?}, expected {expected:?}")]
    ItemLocationMismatch {
        item_id: ItemId,
        expected: ContainerKey,
        actual: ContainerKey,
    },
    #[error("source and destination are the same")]
    SameContainer,
    #[error("inventory is offline or belongs to another player")]
    InventoryUnavailable,
    #[error("item ID or revision exhausted")]
    CounterExhausted,
}

#[derive(Debug)]
pub struct WorldState {
    sandbox: Option<barricade_formats::SandboxConfig>,
    tick: ServerTick,
    world_revision: u64,
    next_item_id: u64,
    world_seed: u64,
    dirty: bool,
    world_dict: Vec<WorldDictEntry>,
    next_dict_info_id: i16,
    players: HashMap<OnlineId, PlayerEntity>,
    chunk_subscribers: HashMap<ChunkCoord, HashSet<OnlineId>>,
    registered_chunks: HashSet<ChunkCoord>,
    seeded_loot_chunks: BTreeSet<(i32, i32)>,
    containers: HashMap<ContainerKey, String>,
    doors: BTreeMap<DoorKey, DoorState>,
    stoves: BTreeMap<ObjectKey, StoveState>,
    light_switches: BTreeMap<ObjectKey, LightSwitchState>,
    windows: BTreeMap<ObjectKey, WindowState>,
    square_object_counts: HashMap<SquareCoord, u16>,
    ground_objects: HashMap<ItemId, GroundObjectMeta>,
    house_objects: house_objects::HouseObjects,
    curtains: curtains::CurtainsState,
    barricades: barricades::BarricadeStore,
    survival_items: BTreeMap<ItemId, survival::SurvivalItem>,
    profiles: BTreeMap<String, PlayerProfile>,
    profile_names: Vec<String>,
    items: BTreeMap<ItemId, ItemRecord>,
    ammo: BTreeMap<ItemId, u16>,
    corpses: Vec<Option<CorpseRecord>>,
    corpse_ids: HashMap<SquareCoord, Vec<i16>>,
    container_index: BTreeMap<ContainerKey, BTreeSet<ItemId>>,
}

impl Default for WorldState {
    fn default() -> Self {
        Self {
            sandbox: None,
            tick: ServerTick(0),
            world_revision: 0,
            next_item_id: 1,
            world_seed: DEFAULT_WORLD_SEED,
            dirty: false,
            world_dict: Vec::new(),
            next_dict_info_id: 0,
            players: HashMap::new(),
            chunk_subscribers: HashMap::new(),
            registered_chunks: HashSet::new(),
            seeded_loot_chunks: BTreeSet::new(),
            containers: HashMap::new(),
            doors: BTreeMap::new(),
            stoves: BTreeMap::new(),
            light_switches: BTreeMap::new(),
            windows: BTreeMap::new(),
            square_object_counts: HashMap::new(),
            ground_objects: HashMap::new(),
            house_objects: Default::default(),
            curtains: Default::default(),
            barricades: Default::default(),
            survival_items: BTreeMap::new(),
            profiles: BTreeMap::new(),
            profile_names: Vec::new(),
            items: BTreeMap::new(),
            ammo: BTreeMap::new(),
            corpses: Vec::new(),
            corpse_ids: HashMap::new(),
            container_index: BTreeMap::new(),
        }
    }
}

pub(crate) fn valid_pos(pos: WorldPos) -> bool {
    pos.x.is_finite() && pos.y.is_finite() && SquareCoord::is_valid_z(pos.z)
}

pub(super) fn profile_key(username: &str) -> String {
    username.to_ascii_lowercase()
}

fn advance_revision(revision: &mut u64) -> Result<(), WorldError> {
    *revision = revision
        .checked_add(1)
        .ok_or(WorldError::CounterExhausted)?;
    Ok(())
}

impl WorldState {
    pub(crate) fn with_seed(world_seed: u64) -> Self {
        Self {
            world_seed,
            ..Self::default()
        }
    }

    pub(crate) fn world_seed(&self) -> u64 {
        self.world_seed
    }

    fn next_item_id(&self) -> u64 {
        self.next_item_id
    }

    fn restore_counters(&mut self, tick: ServerTick, revision: u64, next_item_id: u64, seed: u64) {
        self.tick = tick;
        self.world_revision = revision;
        self.next_item_id = next_item_id;
        self.world_seed = seed;
        self.dirty = false;
    }

    fn restore_dictionary(&mut self, next_id: i16, entries: Vec<WorldDictEntry>) -> bool {
        let mut ids = HashSet::with_capacity(entries.len());
        let mut names = HashSet::with_capacity(entries.len());
        if entries.iter().any(|entry| {
            !(0..next_id).contains(&entry.id)
                || !ids.insert(entry.id)
                || !names.insert(&entry.full_type)
        }) {
            return false;
        }
        self.next_dict_info_id = next_id;
        self.world_dict = entries;
        true
    }

    pub(crate) fn mark_saved(&mut self) {
        self.dirty = false;
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn profiles(&self) -> impl ExactSizeIterator<Item = &PlayerProfile> {
        self.profiles.values()
    }

    pub(crate) fn stoves(&self) -> impl ExactSizeIterator<Item = (&ObjectKey, &StoveState)> {
        self.stoves.iter()
    }

    pub(crate) fn light_switches(
        &self,
    ) -> impl ExactSizeIterator<Item = (&ObjectKey, &LightSwitchState)> {
        self.light_switches.iter()
    }

    pub(crate) fn windows(&self) -> impl ExactSizeIterator<Item = (&ObjectKey, &WindowState)> {
        self.windows.iter()
    }

    pub fn world_revision(&self) -> u64 {
        self.world_revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn changed(&mut self) {
        self.world_revision = self.world_revision.saturating_add(1);
        self.dirty = true;
    }

    pub fn tick(&self) -> ServerTick {
        self.tick
    }

    pub(crate) fn configure_sandbox(
        &mut self,
        config: &crate::config::ServerConfig,
    ) -> Result<
        (
            &barricade_formats::SandboxConfig,
            crate::config::PvpSettings,
        ),
        crate::ServerError,
    > {
        let (sandbox, pvp) = config.load_sandbox()?;
        Ok((self.sandbox.insert(sandbox), pvp))
    }

    /// Active settings, including utility shutoff days, are reloaded at each startup.
    // korsai-ignore[pub-without-workspace-user]: public WorldState inspection API for consumers of ServerEngine::world_mut.
    pub fn sandbox(&self) -> Option<&barricade_formats::SandboxConfig> {
        self.sandbox.as_ref()
    }

    pub(crate) fn sandbox_f32(&self, key: &str) -> Option<f32> {
        self.sandbox.as_ref()?.get_f32(key)
    }

    fn door_has_house_attachments(&self, key: ObjectKey) -> bool {
        self.has_barricade(key) || self.curtains.sheets.contains_key(&key)
    }

    fn removed_door_indices(&self, square: SquareCoord) -> [Option<u8>; 2] {
        let mut removed = [false, true].map(|north| {
            self.doors
                .get(&DoorKey { square, north })
                .filter(|door| door.destroyed())
                .map(|door| door.object_index)
        });
        removed.sort_unstable();
        removed
    }

    pub(super) fn removed_before(&self, square: SquareCoord, base: i32) -> i32 {
        self.removed_door_indices(square)
            .into_iter()
            .flatten()
            .filter(|index| i32::from(*index) < base)
            .count() as i32
            + self.tree_removed_before(square, base)
    }

    pub(crate) fn wire_object_index(&self, square: SquareCoord, base: u8) -> i16 {
        i16::from(base) - self.removed_before(square, i32::from(base)) as i16
    }

    pub(crate) fn base_object_index(&self, square: SquareCoord, live: u8) -> Option<u8> {
        let mut base = live;
        // Fixed-point inverse of the compacted native object index.
        loop {
            let previous = base;
            let count = self.removed_before(square, i32::from(base) + 1);
            base = live.checked_add(u8::try_from(count).ok()?)?;
            if base == previous {
                break;
            }
        }
        if self
            .square_object_counts
            .get(&square)
            .is_some_and(|count| u16::from(base) >= *count)
        {
            return None;
        }
        Some(base)
    }

    pub(crate) fn zombie_attack_settings(&self) -> (i32, i32) {
        let option = |key| self.sandbox().and_then(|cfg| cfg.get_i32(key));
        (
            option("ZombieLore.Strength").unwrap_or(2),
            option("ZombieLore.Transmission").unwrap_or(1),
        )
    }

    pub fn advance_tick(&mut self) -> ServerTick {
        self.tick = self.tick.next();
        self.dirty = true;
        self.tick
    }

    pub fn player(&self, id: OnlineId) -> Option<&PlayerEntity> {
        self.players.get(&id)
    }

    pub fn profile(&self, username: &str) -> Option<&PlayerProfile> {
        self.profiles.get(&profile_key(username))
    }

    fn add_profile(
        &mut self,
        username: String,
        last_pos: WorldPos,
        character: Option<CharacterSnapshot>,
        health: f32,
    ) {
        let offline_key = ContainerKey::OfflinePlayer(self.profile_names.len());
        self.profile_names.push(username.clone());
        self.profiles.insert(
            profile_key(&username),
            PlayerProfile {
                username,
                last_pos,
                health,
                inventory_items: BTreeSet::new(),
                character,
                offline_key,
            },
        );
    }

    pub fn spawn_player(
        &mut self,
        online_id: OnlineId,
        peer_id: PeerId,
        username: String,
        pos: WorldPos,
    ) -> bool {
        if !valid_pos(pos)
            || username.trim().is_empty()
            || username.len() > u16::MAX as usize
            || self.players.contains_key(&online_id)
            || self
                .players
                .values()
                .any(|player| player.username.eq_ignore_ascii_case(&username))
        {
            return false;
        }
        let key = profile_key(&username);
        let (canonical_username, pos) = if let Some(profile) = self.profiles.get_mut(&key) {
            if profile.health == 0.0 {
                profile.health = 100.0;
            }
            let canonical = profile.username.clone();
            let pos = profile.last_pos;
            let offline_key = profile.offline_key;
            self.rebind_inventory(offline_key, ContainerKey::PlayerInventory(online_id));
            (canonical, pos)
        } else {
            self.add_profile(username.clone(), pos, None, 100.0);
            self.changed();
            (username, pos)
        };
        self.players.insert(
            online_id,
            PlayerEntity {
                online_id,
                peer_id,
                username: canonical_username,
                pos,
                loaded_chunks: HashSet::new(),
            },
        );
        true
    }

    pub fn despawn_player(&mut self, id: OnlineId) -> Option<PlayerEntity> {
        let player = self.players.remove(&id)?;
        if let Some(profile) = self.profile(&player.username) {
            self.rebind_inventory(ContainerKey::PlayerInventory(id), profile.offline_key);
        }
        for &chunk in &player.loaded_chunks {
            self.unsubscribe(id, chunk);
        }
        Some(player)
    }

    fn rebind_inventory(&mut self, from: ContainerKey, to: ContainerKey) {
        if let Some(ids) = self.container_index.remove(&from) {
            for id in &ids {
                if let Some(item) = self.items.get_mut(id) {
                    item.location = to;
                }
            }
            self.container_index.insert(to, ids);
        }
    }

    pub fn update_player_pos(&mut self, id: OnlineId, pos: WorldPos) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !valid_pos(pos) {
            return false;
        }
        if pos != player.pos {
            let key = profile_key(&player.username);
            let Some(profile) = self.profiles.get_mut(&key) else {
                return false;
            };
            profile.last_pos = pos;
            player.pos = pos;
            self.changed();
        }
        true
    }

    pub fn set_chunk_interest(
        &mut self,
        id: OnlineId,
        chunk: ChunkCoord,
        interested: bool,
    ) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if interested {
            player.loaded_chunks.insert(chunk);
            self.chunk_subscribers.entry(chunk).or_default().insert(id)
        } else if player.loaded_chunks.remove(&chunk) {
            self.unsubscribe(id, chunk);
            true
        } else {
            false
        }
    }

    pub(crate) fn refresh_chunk_interest(&mut self, id: OnlineId) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let center = player.chunk();
        let mut wanted = HashSet::with_capacity(13 * 13);
        for y in center.y - 6..=center.y + 6 {
            for x in center.x - 6..=center.x + 6 {
                wanted.insert(ChunkCoord { x, y });
            }
        }
        let removed: Vec<_> = player.loaded_chunks.difference(&wanted).copied().collect();
        for chunk in removed {
            self.set_chunk_interest(id, chunk, false);
        }
        for chunk in wanted {
            self.set_chunk_interest(id, chunk, true);
        }
    }

    fn unsubscribe(&mut self, id: OnlineId, chunk: ChunkCoord) {
        if let Some(subscribers) = self.chunk_subscribers.get_mut(&chunk) {
            subscribers.remove(&id);
            if subscribers.is_empty() {
                self.chunk_subscribers.remove(&chunk);
            }
        }
    }

    pub fn subscribers_for_chunk(&self, chunk: ChunkCoord) -> Option<&HashSet<OnlineId>> {
        self.chunk_subscribers.get(&chunk)
    }

    pub fn is_loot_chunk_seeded(&self, coord: ChunkCoord) -> bool {
        self.seeded_loot_chunks.contains(&(coord.x, coord.y))
    }

    pub fn mark_loot_chunk_seeded(&mut self, coord: ChunkCoord) -> bool {
        if self.seeded_loot_chunks.insert((coord.x, coord.y)) {
            self.changed();
            return true;
        }
        false
    }

    pub fn seeded_loot_chunks(&self) -> impl ExactSizeIterator<Item = ChunkCoord> + '_ {
        self.seeded_loot_chunks
            .iter()
            .map(|&(x, y)| ChunkCoord { x, y })
    }

    /// Returns the persisted `WorldDictionary` entries (`full_type <-> i16` + flags).
    #[must_use]
    pub fn world_dict(&self) -> &[WorldDictEntry] {
        &self.world_dict
    }

    /// Returns the next monotonically allocated `WorldDictionary` short ID.
    #[must_use]
    pub fn next_dict_info_id(&self) -> i16 {
        self.next_dict_info_id
    }

    /// Reconciles the persisted `WorldDictionary` against the currently loaded script items.
    ///
    /// - Fresh worlds or upgraded v1/v2/v3 worlds assign IDs `0..N` in `ordered_full_types` order.
    /// - Existing v4 worlds **never** renumber persisted IDs, tombstone absent entries with
    ///   `WORLD_DICT_FLAG_REMOVED` (`0x08`), reinstate non-obsolete reappearing entries, and
    ///   append newly discovered items at `next_dict_info_id++` (failing cleanly before `32_767`).
    pub fn reconcile_world_dictionary<'a>(
        &mut self,
        ordered_full_types: impl IntoIterator<Item = &'a str>,
    ) -> Result<bool, WorldError> {
        let mut live_ordered: Vec<&str> = Vec::new();
        let mut live_set: HashSet<&str> = HashSet::new();
        for raw in ordered_full_types {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > u16::MAX as usize {
                return Err(WorldError::InvalidItemType);
            }
            if live_set.insert(trimmed) {
                live_ordered.push(trimmed);
            }
        }

        let existing_types: HashSet<&str> = self
            .world_dict
            .iter()
            .map(|entry| entry.full_type.as_str())
            .collect();
        let new_items: Vec<&str> = live_ordered
            .iter()
            .copied()
            .filter(|ft| !existing_types.contains(ft))
            .collect();

        // Guard before mutating: Build 42.23.0 stops allocating before i16::MAX (32_767).
        let base_next =
            usize::try_from(self.next_dict_info_id).map_err(|_| WorldError::CounterExhausted)?;
        let Some(final_next) = base_next.checked_add(new_items.len()) else {
            return Err(WorldError::CounterExhausted);
        };
        if final_next > i16::MAX as usize {
            return Err(WorldError::CounterExhausted);
        }

        let mut changed = false;
        for entry in &mut self.world_dict {
            if live_set.contains(entry.full_type.as_str()) {
                if (entry.flags & WORLD_DICT_FLAG_REMOVED) != 0
                    && (entry.flags & WORLD_DICT_FLAG_OBSOLETE) == 0
                {
                    entry.flags &= !WORLD_DICT_FLAG_REMOVED;
                    changed = true;
                }
            } else if (entry.flags & WORLD_DICT_FLAG_REMOVED) == 0 {
                entry.flags |= WORLD_DICT_FLAG_REMOVED;
                changed = true;
            }
        }

        for ft in new_items {
            let id = self.next_dict_info_id;
            self.world_dict.push(WorldDictEntry {
                id,
                full_type: ft.to_owned(),
                flags: WORLD_DICT_FLAG_VANILLA,
            });
            self.next_dict_info_id += 1;
            changed = true;
        }

        if changed {
            self.changed();
        }
        Ok(changed)
    }

    #[cfg(test)]
    pub(crate) fn register_chunk(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        spawn: WorldPos,
    ) -> Result<(), WorldError> {
        self.register_chunk_with_loot(coord, doors, containers, &[], spawn, None)?;
        Ok(())
    }

    pub fn register_chunk_with_loot(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        rooms: &[ExtractedRoom],
        spawn: WorldPos,
        loot: Option<&LootSeedContext<'_>>,
    ) -> Result<usize, WorldError> {
        let empty = HashMap::new();
        self.register_chunk_with_square_rooms(
            coord,
            doors,
            containers,
            ChunkRoomInfo {
                rooms,
                square_rooms: &empty,
            },
            spawn,
            loot,
        )
    }

    fn roll_loot(
        &self,
        ctx: &LootSeedContext<'_>,
        container: &ExtractedContainer,
        room: &str,
    ) -> Vec<String> {
        let seed = container_loot_seed(self.world_seed, container);
        let kind = &container.container_type;
        let limit = ctx.max_items_per_container;
        if let Some(cfg) = self.sandbox() {
            ctx.tables
                .roll_with_modifiers(room, kind, seed, limit, ctx.catalog, |k| cfg.get_f32(k))
        } else {
            ctx.tables
                .roll_container_loot(room, kind, seed, limit, ctx.catalog)
        }
    }

    pub fn register_chunk_with_square_rooms(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        room_info: ChunkRoomInfo<'_>,
        spawn: WorldPos,
        loot: Option<&LootSeedContext<'_>>,
    ) -> Result<usize, WorldError> {
        // Arbitrary out-of-map requests must not grow the registration set.
        if (doors.is_empty() && containers.is_empty()) || !self.registered_chunks.insert(coord) {
            return Ok(0);
        }
        for door in doors {
            if let Ok(index) = u8::try_from(door.obj_index) {
                let key = DoorKey {
                    square: door.square,
                    north: door.north,
                };
                self.register_door_with_meta(
                    key,
                    index,
                    false,
                    false,
                    door.double_door_index,
                    door.garage_door_index,
                );
            }
        }
        let origin = SquareCoord {
            x: spawn.x.floor() as i32,
            y: spawn.y.floor() as i32,
            z: spawn.z,
        };
        let mut nearest = None;
        let mut registered_containers = Vec::with_capacity(containers.len());
        for container in containers {
            let (Ok(object), Ok(slot)) = (
                u8::try_from(container.obj_index),
                u8::try_from(container.index),
            ) else {
                continue;
            };
            let square = container.square;
            let key = ContainerKey::object(square, object, slot);
            self.containers
                .insert(key, container.container_type.clone());
            if square.z == origin.z && square.chunk_coord() == origin.chunk_coord() {
                let distance =
                    square.x.abs_diff(origin.x).pow(2) + square.y.abs_diff(origin.y).pow(2);
                if nearest.is_none_or(|best| (distance, key) < best) {
                    nearest = Some((distance, key));
                }
            }
            registered_containers.push((key, container));
        }

        if registered_containers.is_empty() || self.is_loot_chunk_seeded(coord) {
            return Ok(0);
        }

        if let Some(ctx) = loot {
            let mut minted = 0usize;
            for (key, container) in &registered_containers {
                let room_name = match_container_room_exact(
                    container,
                    room_info.square_rooms,
                    room_info.rooms,
                    Some(ctx.tables),
                );
                let mut container_minted = 0usize;
                for full_type in self.roll_loot(ctx, container, room_name) {
                    let Some(cond) = (ctx.mint_condition)(&full_type) else {
                        continue;
                    };
                    self.mint_item(full_type, cond, *key)?;
                    minted += 1;
                    container_minted += 1;
                }
                tracing::debug!(
                    ?coord,
                    ?key,
                    room = room_name,
                    container = %container.container_type,
                    minted = container_minted,
                    "seeded container loot"
                );
            }
            // Keep M1 starter Axe + Bandage present in the spawn nightstand alongside rolled loot.
            if coord == origin.chunk_coord()
                && let Some((_, key)) = nearest
            {
                for starter in ["Base.Axe", "Base.Bandage"] {
                    if let Some(cond) = (ctx.mint_condition)(starter)
                        && !self
                            .container_items(key)
                            .any(|item| item.full_type == starter)
                    {
                        self.mint_item(starter, cond, key)?;
                        minted += 1;
                    }
                }
            }
            self.mark_loot_chunk_seeded(coord);
            return Ok(minted);
        }

        if self.next_item_id == 1
            && self.items.is_empty()
            && let Some((_, key)) = nearest
        {
            for name in ["Base.Axe", "Base.Bandage"] {
                self.mint_item(name, ItemRecord::DEFAULT_CONDITION, key)?;
            }
            self.mark_loot_chunk_seeded(coord);
            tracing::info!(?key, "seeded starter items");
            return Ok(2);
        }
        Ok(0)
    }

    pub(crate) fn known_container(&self, key: ContainerKey) -> bool {
        if let ContainerKey::DeadBody { square, index } = key {
            return self.corpse_at(square, index).is_some();
        }
        // Synthetic and pre-map saves can already contain items in a world container.
        self.containers.contains_key(&key) || self.container_index.contains_key(&key)
    }

    pub(crate) fn occupied_containers(&self) -> impl Iterator<Item = ContainerKey> + '_ {
        self.container_index.keys().copied()
    }

    /// Map registration must not reset a door restored from a snapshot.
    pub fn register_door(&mut self, key: DoorKey, is_open: bool, is_locked: bool) {
        self.register_door_object(key, key.default_index(), is_open, is_locked);
    }

    pub fn register_door_object(
        &mut self,
        key: DoorKey,
        object_index: u8,
        is_open: bool,
        is_locked: bool,
    ) -> bool {
        self.register_door_with_meta(key, object_index, is_open, is_locked, None, None)
    }

    pub fn register_door_with_meta(
        &mut self,
        key: DoorKey,
        object_index: u8,
        is_open: bool,
        is_locked: bool,
        double_door_index: Option<u8>,
        garage_door_index: Option<u8>,
    ) -> bool {
        if !SquareCoord::is_valid_z(key.square.z) || object_index > i8::MAX as u8 {
            return false;
        }
        if let Some(existing) = self.doors.get_mut(&key) {
            if existing.object_index == object_index {
                if existing.double_door_index.is_none() {
                    existing.double_door_index = double_door_index;
                }
                if existing.garage_door_index.is_none() {
                    existing.garage_door_index = garage_door_index;
                }
            }
            return false;
        }
        let door = DoorState {
            object_index,
            is_open,
            is_locked,
            double_door_index,
            garage_door_index,
            ..DoorState::default()
        };
        if !self.restore_door(key, door) {
            return false;
        }
        self.changed();
        true
    }

    fn restore_door(&mut self, key: DoorKey, door: DoorState) -> bool {
        if self.object_slot_available(ObjectKey {
            square: key.square,
            object_index: door.object_index,
        }) && let Entry::Vacant(slot) = self.doors.entry(key)
        {
            slot.insert(door);
            return true;
        }
        false
    }

    /// Registers interactive windows, stoves, light switches, and per-square static object counts
    /// extracted from a synthesized chunk without overwriting already-mutated runtime state.
    pub fn register_chunk_interactables(
        &mut self,
        windows: Vec<ExtractedWindow>,
        stoves: Vec<ExtractedStove>,
        light_switches: Vec<ExtractedLightSwitch>,
        square_object_counts: HashMap<SquareCoord, u16>,
    ) {
        for (sq, cnt) in square_object_counts {
            self.square_object_counts.entry(sq).or_insert(cnt);
        }
        for win in windows {
            if let Some(key) = ObjectKey::from_map(win.square, win.obj_index) {
                self.register_window(key, win.north, win.perma_locked);
            }
        }
        for stove in stoves {
            if let Some(key) = ObjectKey::from_map(stove.square, stove.obj_index) {
                self.register_stove(key);
            }
        }
        for ls in light_switches {
            if let Some(key) = ObjectKey::from_map(ls.square, ls.obj_index) {
                self.register_light_switch(key, ls.light_room, ls.room_id);
            }
        }
    }

    pub fn stove_state(&self, key: ObjectKey) -> Option<&StoveState> {
        self.stoves.get(&key)
    }

    pub fn light_switch_state(&self, key: ObjectKey) -> Option<&LightSwitchState> {
        self.light_switches.get(&key)
    }

    pub fn window_state(&self, key: ObjectKey) -> Option<&WindowState> {
        self.windows.get(&key)
    }

    pub(crate) fn register_stove(&mut self, key: ObjectKey) -> bool {
        self.restore_stove(key, StoveState::default())
    }

    pub(crate) fn register_light_switch(
        &mut self,
        key: ObjectKey,
        light_room: bool,
        room_id: i64,
    ) -> bool {
        self.restore_light_switch(
            key,
            LightSwitchState {
                light_room,
                room_id,
                ..LightSwitchState::default()
            },
        )
    }

    pub(crate) fn register_window(
        &mut self,
        key: ObjectKey,
        north: bool,
        perma_locked: bool,
    ) -> bool {
        self.restore_window(
            key,
            WindowState {
                north,
                perma_locked,
                ..WindowState::default()
            },
        )
    }

    fn object_slot_available(&self, key: ObjectKey) -> bool {
        SquareCoord::is_valid_z(key.square.z)
            && key.object_index <= i8::MAX as u8
            && !self.stoves.contains_key(&key)
            && !self.light_switches.contains_key(&key)
            && !self.windows.contains_key(&key)
            && self.door_for_object(key.square, key.object_index).is_none()
    }

    fn restore_stove(&mut self, key: ObjectKey, state: StoveState) -> bool {
        self.object_slot_available(key) && self.stoves.insert(key, state).is_none()
    }

    fn restore_light_switch(&mut self, key: ObjectKey, state: LightSwitchState) -> bool {
        self.object_slot_available(key) && self.light_switches.insert(key, state).is_none()
    }

    fn restore_window(&mut self, key: ObjectKey, state: WindowState) -> bool {
        self.object_slot_available(key) && self.windows.insert(key, state).is_none()
    }

    fn sorted_chunk_subscribers(&self, square: SquareCoord) -> Vec<OnlineId> {
        let mut notify: Vec<_> = self
            .subscribers_for_chunk(square.chunk_coord())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        notify.sort_unstable();
        notify
    }

    pub fn toggle_stove(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(StoveState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let stove = self
            .stoves
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut stove.revision)?;
        stove.activated = !stove.activated;
        if stove.activated && stove.max_temperature <= 0.0 {
            stove.max_temperature = 200.0;
        }
        let snapshot = *stove;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    pub fn toggle_light_switch(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(LightSwitchState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let ls = self
            .light_switches
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut ls.revision)?;
        ls.activated = !ls.activated;
        let snapshot = *ls;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    pub fn toggle_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        if win.perma_locked || win.destroyed {
            return Err(WorldError::InvalidSquare(key.square));
        }
        advance_revision(&mut win.revision)?;
        win.is_locked = false;
        win.is_open = !win.is_open;
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` stove settings update (clamping `max_temperature`
    /// to `0.0..=500.0` and `seconds_timer >= 0`).
    pub fn sync_stove(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        activated: bool,
        seconds_timer: i32,
        max_temperature: f32,
    ) -> Result<(StoveState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let stove = self
            .stoves
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut stove.revision)?;
        stove.activated = activated;
        stove.seconds_timer = seconds_timer.max(0);
        stove.max_temperature = if max_temperature.is_finite() {
            max_temperature.clamp(0.0, 500.0)
        } else {
            0.0
        };
        let snapshot = *stove;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` light switch state update.
    pub fn sync_light_switch(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        activated: bool,
    ) -> Result<(LightSwitchState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let ls = self
            .light_switches
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut ls.revision)?;
        ls.activated = activated;
        let snapshot = *ls;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` window state update while enforcing server-owned
    /// invariants (`perma_locked` cannot be cleared; destroyed windows stay destroyed and closed).
    pub fn sync_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        open: bool,
        locked: bool,
        destroyed: bool,
        glass_removed: bool,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut win.revision)?;
        if destroyed {
            win.destroy();
        }
        if win.destroyed {
            if glass_removed {
                win.glass_removed = true;
            }
        } else if !win.perma_locked {
            win.is_open = open;
            win.is_locked = if open { false } else { locked };
        }
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Smashes an intact window (`remove_glass = false`) or clears broken glass from an already
    /// smashed window (`remove_glass = true`).
    pub fn smash_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        remove_glass: bool,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        if remove_glass != win.destroyed || win.glass_removed {
            return Err(WorldError::InvalidSquare(key.square));
        }
        advance_revision(&mut win.revision)?;
        if remove_glass {
            win.glass_removed = true;
        } else {
            win.destroy();
        }
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Toggles a single door, a 4-part `DoubleDoor` (syncing hinge 1 or 4, `has_parts = false`),
    /// or an N-part `GarageDoor` (syncing initiating part + ordered `NetObject` list).
    pub fn toggle_door_group(
        &mut self,
        key: DoorKey,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        if !SquareCoord::is_valid_z(key.square.z) {
            return Err(WorldError::InvalidSquare(key.square));
        }
        let existing = self.door_state(key).copied();
        if let Some(door) = existing {
            if door.health <= 0 {
                return Err(WorldError::InvalidSquare(key.square));
            }
            if let Some(seg) = door.double_door_index {
                return self.toggle_double_door(key, door, seg, actor);
            }
            if let Some(seg) = door.garage_door_index {
                return self.toggle_garage_door(key, door, seg, actor);
            }
        }
        let single = self.toggle_door(key, actor)?;
        let primary_door = self
            .door_state(key)
            .copied()
            .ok_or(WorldError::InvalidSquare(key.square))?;
        Ok(DoorGroupToggleResult {
            primary_key: key,
            primary_door,
            garage_parts: Vec::new(),
            notify_players: single.notify_players,
        })
    }

    fn toggle_double_door(
        &mut self,
        key: DoorKey,
        door: DoorState,
        seg: u8,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        let part = ((seg.saturating_sub(1)) % 4) as usize; // 0..4 for parts 1..4
        let is_open_now = door.is_open || seg >= 5;
        let offsets = double_door_offsets(key.north, is_open_now);
        let anchor_x = key.square.x - offsets[part].0;
        let anchor_y = key.square.y - offsets[part].1;

        let mut members: Vec<(usize, DoorKey)> = Vec::new();
        for (idx, &(dx, dy)) in offsets.iter().enumerate() {
            let member_key = DoorKey {
                square: SquareCoord {
                    x: anchor_x + dx,
                    y: anchor_y + dy,
                    z: key.square.z,
                },
                north: key.north,
            };
            if self
                .door_state(member_key)
                .is_some_and(|d| d.health > 0 && d.double_door_index.is_some())
            {
                members.push((idx, member_key));
            }
        }
        if members.is_empty() {
            members.push((part, key));
        }

        let target_open = !is_open_now;
        for &(_, mkey) in &members {
            if let Some(m) = self.doors.get_mut(&mkey) {
                m.is_open = target_open;
                m.is_locked = false;
                m.last_actor = Some(actor);
                m.revision = m.revision.saturating_add(1);
                if let Some(cur) = m.double_door_index {
                    let base = ((cur.saturating_sub(1)) % 4) + 1;
                    m.double_door_index = Some(if target_open { base + 4 } else { base });
                }
            }
        }
        self.changed();

        // Vanilla 0x00C5 double door syncs hinge 1 (idx 0) or, if absent, hinge 4 (idx 3).
        let primary_key = members
            .iter()
            .find(|(idx, _)| *idx == 0)
            .or_else(|| members.iter().find(|(idx, _)| *idx == 3))
            .map_or(key, |(_, k)| *k);
        let primary_door = self
            .door_state(primary_key)
            .copied()
            .ok_or(WorldError::InvalidSquare(primary_key.square))?;

        let mut notify: BTreeSet<OnlineId> = BTreeSet::new();
        for &(_, mkey) in &members {
            for id in self.sorted_chunk_subscribers(mkey.square) {
                notify.insert(id);
            }
        }
        Ok(DoorGroupToggleResult {
            primary_key,
            primary_door,
            garage_parts: Vec::new(),
            notify_players: notify.into_iter().collect(),
        })
    }

    fn toggle_garage_door(
        &mut self,
        key: DoorKey,
        door: DoorState,
        seg: u8,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        let (prev_dx, prev_dy) = if key.north { (-1, 0) } else { (0, 1) };
        let (next_dx, next_dy) = if key.north { (1, 0) } else { (0, -1) };
        let cur_idx = ((seg.saturating_sub(1)) % 3) + 1; // 1..=3

        // Wire order per 03-world-chunks-objects.md §1: initiating part, successive prevs, successive nexts.
        let mut group: Vec<DoorKey> = vec![key];

        // Walk previous parts stopping at index 1 or missing neighbor.
        let mut step_sq = key.square;
        let mut prev_seg = cur_idx;
        while prev_seg > 1 && group.len() < 32 {
            step_sq = SquareCoord {
                x: step_sq.x + prev_dx,
                y: step_sq.y + prev_dy,
                z: step_sq.z,
            };
            let cand = DoorKey {
                square: step_sq,
                north: key.north,
            };
            let Some(cand_seg) = self
                .door_state(cand)
                .filter(|d| d.health > 0)
                .and_then(|d| d.garage_door_index)
                .map(|s| ((s.saturating_sub(1)) % 3) + 1)
            else {
                break;
            };
            if cand_seg > prev_seg {
                break;
            }
            group.push(cand);
            prev_seg = cand_seg;
        }

        // Walk next parts stopping at index 3 or missing neighbor.
        let mut step_sq = key.square;
        let mut next_seg = cur_idx;
        while next_seg < 3 && group.len() < 32 {
            step_sq = SquareCoord {
                x: step_sq.x + next_dx,
                y: step_sq.y + next_dy,
                z: step_sq.z,
            };
            let cand = DoorKey {
                square: step_sq,
                north: key.north,
            };
            let Some(cand_seg) = self
                .door_state(cand)
                .filter(|d| d.health > 0)
                .and_then(|d| d.garage_door_index)
                .map(|s| ((s.saturating_sub(1)) % 3) + 1)
            else {
                break;
            };
            if cand_seg < next_seg {
                break;
            }
            group.push(cand);
            next_seg = cand_seg;
        }

        let target_open = !door.is_open;
        let mut garage_parts = Vec::with_capacity(group.len());
        let mut notify: BTreeSet<OnlineId> = BTreeSet::new();
        for &gkey in &group {
            if let Some(m) = self.doors.get_mut(&gkey) {
                m.is_open = target_open;
                m.is_locked = false;
                m.last_actor = Some(actor);
                m.revision = m.revision.saturating_add(1);
                if let Some(cur) = m.garage_door_index {
                    let base = ((cur.saturating_sub(1)) % 3) + 1;
                    m.garage_door_index = Some(if target_open { base + 3 } else { base });
                }
                garage_parts.push((gkey.square, i16::from(m.object_index)));
            }
            for id in self.sorted_chunk_subscribers(gkey.square) {
                notify.insert(id);
            }
        }
        self.changed();

        let primary_door = self
            .door_state(key)
            .copied()
            .ok_or(WorldError::InvalidSquare(key.square))?;
        Ok(DoorGroupToggleResult {
            primary_key: key,
            primary_door,
            garage_parts,
            notify_players: notify.into_iter().collect(),
        })
    }

    pub fn food_fraction(&self, item_id: ItemId) -> f32 {
        self.get_item(item_id)
            .map_or(1.0, |item| item.food_fraction)
    }

    pub fn set_food_fraction(&mut self, item_id: ItemId, fraction: f32) {
        if fraction.is_finite()
            && let Some(item) = self.items.get_mut(&item_id)
            && (fraction > 0.0 || (fraction == 0.0 && item.full_type == "Base.BlowTorch"))
        {
            let clamped = fraction.min(1.0);
            if item.food_fraction != clamped {
                item.food_fraction = clamped;
                self.changed();
            }
        }
    }

    pub fn delete_item(
        &mut self,
        item_id: ItemId,
        expected_container: ContainerKey,
        actor: OnlineId,
    ) -> Result<ItemRecord, WorldError> {
        self.validate_destination(ContainerKey::PlayerInventory(actor))?;
        self.validate_source(item_id, expected_container, actor)?;
        if self
            .container_index
            .contains_key(&ContainerKey::Bag(item_id))
        {
            return Err(WorldError::InventoryUnavailable);
        }
        let removed = self
            .items
            .remove(&item_id)
            .ok_or(WorldError::ItemNotFound(item_id))?;
        self.unindex_item(item_id, expected_container);
        self.ammo.remove(&item_id);
        self.survival_items.remove(&item_id);
        self.changed();
        Ok(removed)
    }

    pub fn get_item(&self, item_id: ItemId) -> Option<&ItemRecord> {
        self.items.get(&item_id)
    }

    pub(crate) fn items(&self) -> impl ExactSizeIterator<Item = &ItemRecord> {
        self.items.values()
    }

    pub fn items_in_container(&self, container: ContainerKey) -> Vec<&ItemRecord> {
        self.container_items(container).collect()
    }

    pub(crate) fn container_items(
        &self,
        container: ContainerKey,
    ) -> impl Iterator<Item = &ItemRecord> {
        self.container_index
            .get(&container)
            .into_iter()
            .flatten()
            .filter_map(|id| self.get_item(*id))
    }

    fn inventory_owner(&self, key: ContainerKey) -> Option<&str> {
        match key {
            ContainerKey::PlayerInventory(id) => Some(&self.player(id)?.username),
            ContainerKey::OfflinePlayer(slot) => self.profile_names.get(slot).map(String::as_str),
            _ => None,
        }
    }

    fn inventory_profile_mut(&mut self, location: ContainerKey) -> Option<&mut PlayerProfile> {
        let owner = match location {
            ContainerKey::PlayerInventory(id) => &self.players.get(&id)?.username,
            ContainerKey::OfflinePlayer(slot) => self.profile_names.get(slot)?,
            _ => return None,
        };
        let key = profile_key(owner);
        self.profiles.get_mut(&key)
    }

    fn index_item(&mut self, id: ItemId, location: ContainerKey) {
        self.container_index.entry(location).or_default().insert(id);
        if let Some(body) = self.corpse_mut(location) {
            body.container_items.push(id);
        }
        if let Some(profile) = self.inventory_profile_mut(location) {
            profile.inventory_items.insert(id);
        }
    }

    fn insert_item(&mut self, item: ItemRecord) -> Result<(), WorldError> {
        if matches!(item.location, ContainerKey::DeadBody { .. }) {
            self.validate_destination(item.location)?;
        }
        if !((0.0 < item.food_fraction && item.food_fraction <= 1.0)
            || (item.food_fraction == 0.0 && item.full_type == "Base.BlowTorch"))
        {
            return Err(WorldError::InvalidFoodFraction);
        }
        if item.full_type.trim().is_empty() || item.full_type.len() > u16::MAX as usize {
            return Err(WorldError::InvalidItemType);
        }
        if item.id.0 == 0 || self.items.contains_key(&item.id) {
            return Err(WorldError::InvalidItemId(item.id));
        }
        if let ContainerKey::GroundSquare(square) = item.location {
            self.attach_ground_object(item.id, square);
        }
        self.index_item(item.id, item.location);
        self.items.insert(item.id, item);
        Ok(())
    }

    pub fn mint_item(
        &mut self,
        full_type: impl Into<String>,
        condition: u16,
        location: ContainerKey,
    ) -> Result<ItemId, WorldError> {
        self.validate_destination(location)?;
        let id = ItemId(self.next_item_id);
        let next = id.0.checked_add(1).ok_or(WorldError::CounterExhausted)?;
        self.insert_item(ItemRecord {
            id,
            full_type: full_type.into(),
            condition,
            location,
            food_fraction: 1.0,
        })?;
        self.next_item_id = next;
        self.changed();
        Ok(id)
    }

    pub fn transfer_item(
        &mut self,
        item_id: ItemId,
        expected_from: ContainerKey,
        to: ContainerKey,
        actor: OnlineId,
    ) -> Result<ItemTransferResult, WorldError> {
        self.transfer_batch(&[(item_id, expected_from, to)], actor)?;
        Ok(ItemTransferResult {
            item_id,
            from: expected_from,
            to,
            world_revision: self.world_revision,
        })
    }

    #[cfg(test)]
    pub fn assert_invariants(&self) {
        let mut seen = BTreeSet::new();
        for (&key, ids) in &self.container_index {
            assert!(!ids.is_empty());
            for &id in ids {
                assert!(seen.insert(id));
                assert_eq!(self.items[&id].id, id);
                assert_eq!(self.items[&id].location, key);
                assert!(id.0 > 0 && id.0 < self.next_item_id);
            }
            if matches!(
                key,
                ContainerKey::PlayerInventory(_) | ContainerKey::OfflinePlayer(_)
            ) {
                let owner = self.inventory_owner(key).unwrap();
                assert_eq!(&self.profile(owner).unwrap().inventory_items, ids);
            }
        }
        assert_eq!(seen.len(), self.items().len());
        for corpse in self.corpses.iter().flatten() {
            let items = self
                .container_items(corpse.key())
                .map(|i| i.id)
                .collect::<BTreeSet<_>>();
            assert_eq!(items.len(), corpse.container_items.len());
            assert_eq!(items, corpse.container_items.iter().copied().collect());
        }
        for (key, profile) in &self.profiles {
            assert_eq!(key, &profile_key(&profile.username));
            for id in &profile.inventory_items {
                assert_eq!(
                    self.inventory_owner(self.items[id].location),
                    Some(profile.username.as_str())
                );
            }
        }
    }
}

fn double_door_offsets(north: bool, open: bool) -> [(i32, i32); 4] {
    match (north, open) {
        (true, false) => [(0, 0), (1, 0), (2, 0), (3, 0)],
        (true, true) => [(0, 0), (0, 1), (3, 1), (3, 0)],
        (false, false) => [(0, 0), (0, -1), (0, -2), (0, -3)],
        (false, true) => [(0, 0), (1, 0), (1, -3), (0, -3)],
    }
}

/// Uses the exact per-square room when available, otherwise [`match_container_room`].
#[must_use]
pub fn match_container_room_exact<'a>(
    container: &ExtractedContainer,
    square_rooms: &'a HashMap<SquareCoord, String>,
    rooms: &'a [ExtractedRoom],
    loot_tables: Option<&LootTables>,
) -> &'a str {
    if let Some(exact) = square_rooms.get(&container.square)
        && !exact.is_empty()
    {
        return exact.as_str();
    }
    match_container_room(container, rooms, loot_tables)
}

/// Prefers an explicit loot entry, then the largest room on this floor, then the lowest room ID.
#[must_use]
pub fn match_container_room<'a>(
    container: &ExtractedContainer,
    rooms: &'a [ExtractedRoom],
    loot_tables: Option<&LootTables>,
) -> &'a str {
    rooms
        .iter()
        .filter(|room| room.z == container.square.z && !room.name.is_empty())
        .max_by_key(|room| {
            let exact = loot_tables.is_some_and(|tables| {
                has_exact_room_container(tables, &room.name, &container.container_type)
            });
            (exact, room.square_count, std::cmp::Reverse(room.room_id))
        })
        .map_or("all", |room| room.name.as_str())
}

fn has_exact_room_container(tables: &LootTables, room: &str, container: &str) -> bool {
    if tables
        .rooms
        .contains_key(&(room.to_owned(), container.to_owned()))
    {
        return true;
    }
    let room_lc = room.to_ascii_lowercase();
    let container_lc = container.to_ascii_lowercase();
    (room_lc != room || container_lc != container)
        && tables.rooms.contains_key(&(room_lc, container_lc))
}

fn container_loot_seed(world_seed: u64, container: &ExtractedContainer) -> u64 {
    let mut x = world_seed
        ^ (u64::from(container.square.x as u32) << 32)
        ^ u64::from(container.square.y as u32);
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(
        (u64::from(container.square.z as u8) << 32)
            | (u64::from(container.obj_index) << 16)
            | u64::from(container.index),
    );
    barricade_formats::loot::mix64(x)
}
