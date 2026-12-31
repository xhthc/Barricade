//! Virtual population counts stay authoritative even while their actors are materialized.
//! Cells are generated lazily from the installed header, and only visited/changed chunks
//! require per-chunk records. Runtime actor IDs do not enter the world snapshot.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_formats::loot::mix64;
use barricade_protocol::packets::WorldSoundPacket;

use super::WorldState;
mod settings;
mod storage;
pub(crate) use settings::PopulationSettings;

const CHUNKS: usize = 1024;
const MAX_CELLS: usize = 8192;
const MAX_PATCHES: usize = 262_144;
const MAX_INDOOR: usize = 100_000;
const MAX_PER_CHUNK: u16 = 4096;
const UNSEEN: f32 = -1.0;
const OUTDOOR: i32 = -1;
const STRAY: i32 = -2;

type CellKey = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PopulationKey {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) z: i8,
    /// Room number local to the originating metadata cell; -1 is outdoor, -2 is a stray.
    pub(crate) room: i32,
}
impl PopulationKey {
    pub(crate) fn outdoor(coord: ChunkCoord) -> Self {
        Self {
            x: coord.x,
            y: coord.y,
            z: 0,
            room: OUTDOOR,
        }
    }

    pub(crate) fn indoor(coord: ChunkCoord, z: i8, room: i32) -> Self {
        Self {
            x: coord.x,
            y: coord.y,
            z,
            room,
        }
    }

    pub(crate) fn from_position(pos: WorldPos) -> Self {
        let c = SquareCoord {
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            z: pos.z,
        }
        .chunk_coord();
        if pos.z == 0 {
            Self::outdoor(c)
        } else {
            Self::indoor(c, pos.z, STRAY)
        }
    }

    pub(crate) fn coord(self) -> ChunkCoord {
        ChunkCoord {
            x: self.x,
            y: self.y,
        }
    }

    fn is_outdoor(self) -> bool {
        self.room == OUTDOOR
    }
}

#[derive(Debug, Clone, Copy)]
struct Patch {
    base: u16,
    count: u16,
    last_seen: f32,
    last_respawn: f32,
}

#[derive(Debug)]
struct PopulationCell {
    /// Native base population per chunk in x-major order. Empty denotes an explicit test/provider.
    bases: Box<[u16]>,
    created_at: f32,
    last_repop: f32,
    last_redistribute: f32,
    patches: BTreeMap<u16, Patch>,
}

impl PopulationCell {
    fn new(bases: Box<[u16]>, hours: f32) -> Self {
        Self {
            bases,
            created_at: hours,
            last_repop: hours,
            last_redistribute: hours,
            patches: BTreeMap::new(),
        }
    }

    fn patch(&self, index: u16, cfg: &PopulationSettings) -> Patch {
        self.patches.get(&index).copied().unwrap_or_else(|| {
            let base = self.bases.get(usize::from(index)).copied().unwrap_or(0);
            Patch {
                base,
                count: cfg.desired(base, self.created_at).min(MAX_PER_CHUNK),
                last_seen: UNSEEN,
                last_respawn: self.created_at,
            }
        })
    }

    fn native(&self) -> bool {
        !self.bases.is_empty()
    }
}

#[derive(Debug, Default)]
pub(crate) struct ZombiePopulationDirector {
    cells: BTreeMap<CellKey, PopulationCell>,
    indoor: BTreeMap<PopulationKey, u16>,
    buildings: BTreeSet<u64>,
    patches: usize,
    cursor: Option<CellKey>,
}

fn cell_key(coord: ChunkCoord) -> CellKey {
    let c = coord.cell_coord();
    (c.x, c.y)
}

fn index(coord: ChunkCoord) -> u16 {
    (coord.x.rem_euclid(32) * 32 + coord.y.rem_euclid(32)) as u16
}

fn coord(cell: CellKey, i: u16) -> ChunkCoord {
    ChunkCoord {
        x: cell.0.saturating_mul(32).saturating_add(i32::from(i / 32)),
        y: cell.1.saturating_mul(32).saturating_add(i32::from(i % 32)),
    }
}

fn bounded_coord(c: ChunkCoord) -> bool {
    (-131_072..=131_072).contains(&c.x) && (-131_072..=131_072).contains(&c.y)
}

impl WorldState {
    pub(crate) fn population(&self) -> &ZombiePopulationDirector {
        &self.zombie_population
    }

    pub(crate) fn population_mut(&mut self) -> &mut ZombiePopulationDirector {
        self.mark_dirty();
        &mut self.zombie_population
    }

    pub(crate) fn population_players(
        &self,
    ) -> impl Iterator<Item = (barricade_core::OnlineId, WorldPos)> + '_ {
        self.players
            .values()
            .filter(|p| self.player_health(p.online_id).is_some_and(|h| h > 0.0))
            .map(|p| (p.online_id, p.pos))
    }

    pub(crate) fn zombie_strength_for(&self, id: i16) -> i32 {
        self.sandbox().map_or(2, |s| {
            PopulationSettings::new(s).actor_strength(mix64(self.world_seed() ^ id as u64))
        })
    }

    pub(crate) fn zombie_can_open_doors(&self, id: i16) -> bool {
        self.sandbox().is_some_and(|s| {
            PopulationSettings::new(s).actor_can_open_doors(mix64(self.world_seed() ^ id as u64))
        })
    }

    /// The caller has already checked zombie ownership/reach and any barricade.
    pub(crate) fn zombie_open_door(&mut self, key: super::DoorKey) -> bool {
        let Some(door) = self.doors.get_mut(&key) else {
            return false;
        };
        if door.destroyed()
            || door.is_locked
            || door.is_open
            || door.double_door_index.is_some()
            || door.garage_door_index.is_some()
        {
            return false;
        }
        let Some(revision) = door.revision.checked_add(1) else {
            return false;
        };
        door.revision = revision;
        door.is_open = true;
        door.last_actor = None;
        self.changed();
        true
    }

    pub(crate) fn population_hours(&self) -> f32 {
        self.life.hours as f32
    }
}

impl ZombiePopulationDirector {
    pub(crate) fn has_native_cell(&self, c: ChunkCoord) -> bool {
        self.cells
            .get(&cell_key(c))
            .is_some_and(PopulationCell::native)
    }

    pub(crate) fn ensure_native_cell(
        &mut self,
        c: ChunkCoord,
        intensity: &[u8],
        cfg: &PopulationSettings,
        seed: u64,
        hours: f32,
    ) -> bool {
        let key = cell_key(c);
        if self.has_native_cell(c) {
            return true;
        }
        if !bounded_coord(c) || intensity.len() != CHUNKS || self.cells.len() >= MAX_CELLS {
            return false;
        }
        let bases: Box<[_]> = intensity
            .iter()
            .enumerate()
            .map(|(i, &v)| cfg.base_population(v, coord(key, i as u16), seed))
            .collect();
        if let Some(cell) = self.cells.get_mut(&key) {
            cell.bases = bases;
        } else {
            self.cells.insert(key, PopulationCell::new(bases, hours));
        }
        true
    }

    pub(crate) fn urban_rally_chunk(&self, c: ChunkCoord, cfg: &PopulationSettings) -> bool {
        self.cells
            .get(&cell_key(c))
            .is_some_and(|cell| cell.native() && cell.patch(index(c), cfg).base > 5)
    }

    fn has_explicit_chunk(&self, c: ChunkCoord) -> bool {
        self.cells
            .get(&cell_key(c))
            .is_some_and(|cell| cell.patches.contains_key(&index(c)))
    }

    pub(crate) fn ensure_explicit_chunk(
        &mut self,
        c: ChunkCoord,
        count: impl FnOnce() -> usize,
        hours: f32,
    ) -> bool {
        if self.has_native_cell(c) || self.has_explicit_chunk(c) {
            return true;
        }
        if !bounded_coord(c) || self.patches >= MAX_PATCHES {
            return false;
        }
        let key = cell_key(c);
        if !self.cells.contains_key(&key) {
            if self.cells.len() >= MAX_CELLS {
                return false;
            }
            self.cells
                .insert(key, PopulationCell::new(Box::new([]), hours));
        }
        let Some(cell) = self.cells.get_mut(&key) else {
            return false;
        };
        let count = count().min(usize::from(MAX_PER_CHUNK)) as u16;
        cell.patches.insert(
            index(c),
            Patch {
                base: count,
                count,
                last_seen: hours,
                last_respawn: hours,
            },
        );
        self.patches += 1;
        true
    }

    pub(crate) fn count(&self, key: PopulationKey, cfg: &PopulationSettings) -> u16 {
        if !cfg.enabled() {
            return 0;
        }
        if key.is_outdoor() {
            self.cells
                .get(&cell_key(key.coord()))
                .map_or(0, |cell| cell.patch(index(key.coord()), cfg).count)
        } else {
            self.indoor.get(&key).copied().unwrap_or(0)
        }
    }

    pub(crate) fn building_seen(&self, id: u64) -> bool {
        self.buildings.contains(&id)
    }

    pub(crate) fn see_building(&mut self, id: u64) {
        if self.buildings.len() < MAX_INDOOR {
            self.buildings.insert(id);
        }
    }

    fn known_indoor(&self, key: PopulationKey) -> bool {
        self.indoor.contains_key(&key)
    }

    /// A zero-count room is still visited forever. Its chunk key includes the floor.
    pub(crate) fn visit_room(&mut self, key: PopulationKey, count: u16) -> bool {
        if key.is_outdoor() || !bounded_coord(key.coord()) || !SquareCoord::is_valid_z(key.z) {
            return false;
        }
        if self.known_indoor(key) {
            return true;
        }
        if self.indoor.len() >= MAX_INDOOR {
            return false;
        }
        self.indoor.insert(key, count.min(MAX_PER_CHUNK));
        true
    }

    fn put_patch(&mut self, cell_key: CellKey, index: u16, patch: Patch) -> bool {
        let Some(cell) = self.cells.get_mut(&cell_key) else {
            return false;
        };
        if !cell.patches.contains_key(&index) {
            if self.patches >= MAX_PATCHES {
                return false;
            }
            self.patches += 1;
        }
        cell.patches.insert(index, patch);
        true
    }

    pub(crate) fn observe(&mut self, c: ChunkCoord, cfg: &PopulationSettings, hours: f32) {
        let key = cell_key(c);
        let i = index(c);
        let Some(cell) = self.cells.get(&key) else {
            return;
        };
        let mut patch = cell.patch(i, cfg);
        if patch.last_seen >= 0.0 && hours - patch.last_seen < 1.0 / 60.0 {
            return;
        }
        patch.last_seen = hours;
        self.put_patch(key, i, patch);
    }

    pub(crate) fn remove(&mut self, key: PopulationKey, cfg: &PopulationSettings) -> bool {
        self.adjust(key, cfg, -1)
    }

    pub(crate) fn add(&mut self, key: PopulationKey, cfg: &PopulationSettings, hours: f32) -> bool {
        if key.is_outdoor()
            && !self.cells.contains_key(&cell_key(key.coord()))
            && !self.ensure_explicit_chunk(key.coord(), || 0, hours)
        {
            return false;
        }
        if !key.is_outdoor() && !self.visit_room(key, 0) {
            return false;
        }
        self.adjust(key, cfg, 1)
    }

    fn adjust(&mut self, key: PopulationKey, cfg: &PopulationSettings, delta: i32) -> bool {
        if !key.is_outdoor() {
            let Some(count) = self.indoor.get_mut(&key) else {
                return false;
            };
            let n = i32::from(*count) + delta;
            if !(0..=i32::from(MAX_PER_CHUNK)).contains(&n) {
                return false;
            }
            *count = n as u16;
            return true;
        }
        let cell = cell_key(key.coord());
        let i = index(key.coord());
        let Some(current) = self.cells.get(&cell) else {
            return false;
        };
        let mut patch = current.patch(i, cfg);
        let n = i32::from(patch.count) + delta;
        if !(0..=i32::from(MAX_PER_CHUNK)).contains(&n) {
            return false;
        }
        patch.count = n as u16;
        self.put_patch(cell, i, patch)
    }

    /// Transfer one live individual across a chunk boundary, not a population respawn.
    pub(crate) fn move_one(
        &mut self,
        source: PopulationKey,
        target: PopulationKey,
        cfg: &PopulationSettings,
        hours: f32,
    ) -> bool {
        if source == target {
            return true;
        }
        if !self.remove(source, cfg) {
            return false;
        }
        if self.add(target, cfg, hours) {
            return true;
        }
        self.adjust(source, cfg, 1);
        false
    }

    pub(crate) fn strays(&self, c: ChunkCoord) -> impl Iterator<Item = (PopulationKey, u16)> + '_ {
        let lo = PopulationKey {
            x: c.x,
            y: c.y,
            z: i8::MIN,
            room: i32::MIN,
        };
        let hi = PopulationKey {
            x: c.x,
            y: c.y,
            z: i8::MAX,
            room: i32::MAX,
        };
        self.indoor
            .range(lo..=hi)
            .filter_map(|(&k, &n)| (k.room == STRAY && n != 0).then_some((k, n)))
    }

    /// One cell every tick; no all-map scan. Native respawn includes its documented 1/100
    /// divisor quirk and only touches unseen/unloaded outdoor chunks with a deficit.
    pub(crate) fn maintain(
        &mut self,
        cfg: &PopulationSettings,
        hours: f32,
        loaded: &HashSet<ChunkCoord>,
    ) {
        use std::ops::Bound::{Excluded, Unbounded};
        if !cfg.enabled() {
            return;
        }
        let selected = self
            .cursor
            .and_then(|key| self.cells.range((Excluded(key), Unbounded)).next())
            .or_else(|| self.cells.first_key_value())
            .map(|(&key, _)| key);
        let Some(key) = selected else {
            return;
        };
        self.cursor = Some(key);
        let Some(cell) = self.cells.get(&key) else {
            return;
        };
        if !cell.native() {
            return;
        }
        let repop = cfg.respawn > 0.0
            && cfg.respawn_multiplier > 0.0
            && hours >= cell.last_repop + cfg.respawn;
        let redistribute = cfg.migration_enabled()
            && cfg.redistribute > 0.0
            && hours >= cell.last_redistribute + cfg.redistribute;
        if !repop && !redistribute {
            return;
        }
        if repop {
            let mut desired_total = 0u32;
            let mut alive = 0u32;
            for i in 0..CHUNKS as u16 {
                let p = cell.patch(i, cfg);
                desired_total += u32::from(cfg.desired(p.base, hours));
                alive += u32::from(p.count);
            }
            let deficit = desired_total.saturating_sub(alive);
            if deficit >= 10 {
                let intervals = ((hours - cell.last_repop) / cfg.respawn).floor().max(1.0);
                let quota = ((desired_total as f32 * cfg.respawn_multiplier / 100.0).floor()
                    * intervals) as u32;
                let mut left = quota.max(10).min(deficit).min(256);
                let offset =
                    (mix64(hours.to_bits() as u64 ^ key.0 as u64 ^ (key.1 as u64).rotate_left(32))
                        % CHUNKS as u64) as u16;
                for n in 0..CHUNKS as u16 {
                    if left == 0 {
                        break;
                    }
                    let i = (n + offset) % CHUNKS as u16;
                    let c = coord(key, i);
                    if loaded.contains(&c) {
                        continue;
                    }
                    let Some(cell) = self.cells.get(&key) else {
                        break;
                    };
                    let mut p = cell.patch(i, cfg);
                    if (p.last_seen >= 0.0 && hours < p.last_seen + cfg.unseen)
                        || hours < p.last_respawn + cfg.respawn
                    {
                        continue;
                    }
                    let missing = cfg
                        .desired(p.base, hours)
                        .min(MAX_PER_CHUNK)
                        .saturating_sub(p.count);
                    let add = missing.min(left as u16);
                    if add > 0 {
                        p.count += add;
                        p.last_respawn = hours;
                        if self.put_patch(key, i, p) {
                            left -= u32::from(add);
                        }
                    }
                }
            }
            if let Some(cell) = self.cells.get_mut(&key) {
                cell.last_repop = hours;
            }
        }
        if redistribute {
            self.redistribute(key, cfg, loaded);
            if let Some(cell) = self.cells.get_mut(&key) {
                cell.last_redistribute = hours;
            }
        }
    }

    fn move_virtual_group(
        &mut self,
        from: PopulationKey,
        to: PopulationKey,
        cfg: &PopulationSettings,
        n: u16,
    ) -> bool {
        if n == 0 || !self.adjust(from, cfg, -i32::from(n)) {
            return false;
        }
        if self.adjust(to, cfg, i32::from(n)) {
            return true;
        }
        self.adjust(from, cfg, i32::from(n));
        false
    }

    fn redistribute(
        &mut self,
        key: CellKey,
        cfg: &PopulationSettings,
        loaded: &HashSet<ChunkCoord>,
    ) {
        // The native worker first finds empty target chunks, then gathers up to five
        // connected outdoor zombies per eligible donor. Build the two lists in one scan
        // instead of repeatedly looking up four neighbors for every populated chunk.
        let Some(cell) = self.cells.get(&key) else {
            return;
        };
        let mut empty = [0u16; CHUNKS];
        let mut donors = [0u16; CHUNKS];
        let (mut targets, mut sources) = (0usize, 0usize);
        for i in 0..CHUNKS as u16 {
            if loaded.contains(&coord(key, i)) {
                continue;
            }
            let p = cell.patch(i, cfg);
            if p.count == 0 && p.base > 0 {
                if let Some(slot) = empty.get_mut(targets) {
                    *slot = i;
                    targets += 1;
                }
            } else if p.count > 5
                && let Some(slot) = donors.get_mut(sources)
            {
                *slot = i;
                sources += 1;
            }
        }
        let mut moved = 0u16;
        if targets > 0 {
            for (&source, &target) in donors.iter().take(sources).zip(empty.iter().take(targets)) {
                let n = 5u16.min(64 - moved);
                if n == 0 {
                    break;
                }
                let from = PopulationKey::outdoor(coord(key, source));
                let to = PopulationKey::outdoor(coord(key, target));
                if self.move_virtual_group(from, to, cfg, n) {
                    moved += n;
                }
            }
        }
        // Also allow groups to drift over a shared cell edge after loaded areas move.
        if moved >= 64 {
            return;
        }
        for &source in donors
            .iter()
            .take(sources)
            .filter(|&&i| i / 32 == 0 || i / 32 == 31 || i % 32 == 0 || i % 32 == 31)
        {
            let from_coord = coord(key, source);
            let from = PopulationKey::outdoor(from_coord);
            if self.count(from, cfg) <= 5 {
                continue;
            }
            let dirs = [(1, 0), (-1, 0), (0, 1), (0, -1)];
            let Some(to_coord) = dirs
                .iter()
                .map(|&(dx, dy)| ChunkCoord {
                    x: from_coord.x + dx,
                    y: from_coord.y + dy,
                })
                .filter(|&c| cell_key(c) != key)
                .find(|&c| {
                    self.has_native_cell(c)
                        && !loaded.contains(&c)
                        && self.cells.get(&cell_key(c)).is_some_and(|cell| {
                            let patch = cell.patch(index(c), cfg);
                            patch.base > 0 && patch.count == 0
                        })
                })
            else {
                continue;
            };
            let n = 5u16.min(64 - moved);
            if self.move_virtual_group(from, PopulationKey::outdoor(to_coord), cfg, n) {
                moved += n;
            }
            if moved >= 64 {
                break;
            }
        }
    }

    pub(crate) fn pull_sound(
        &mut self,
        sound: &WorldSoundPacket,
        cfg: &PopulationSettings,
        loaded: &HashSet<ChunkCoord>,
    ) {
        if !cfg.migration_enabled()
            || sound.radius < 50
            || sound.source_is_zombie
            || !sound.stress_zombies
            || sound.square.z != 0
            || !cfg.enabled()
        {
            return;
        }
        let center = sound.square.chunk_coord();
        let limit = (sound.radius as f32 * cfg.macro_hearing()).min(cfg.follow_sound);
        let r = ((limit / 8.0).ceil() as i32).min(125);
        let mut moved = 0;
        for dx in -r..=r {
            for dy in -r..=r {
                if moved >= 64 {
                    return;
                }
                let c = ChunkCoord {
                    x: center.x.saturating_add(dx),
                    y: center.y.saturating_add(dy),
                };
                let vx = c.x as f32 * 8.0 + 4.0 - sound.square.x as f32;
                let vy = c.y as f32 * 8.0 + 4.0 - sound.square.y as f32;
                let dist = vx.hypot(vy);
                if loaded.contains(&c) || dist < 10.0 || dist > limit || !self.has_native_cell(c) {
                    continue;
                }
                let from = PopulationKey::outdoor(c);
                if self.count(from, cfg) == 0 {
                    continue;
                }
                let step = ChunkCoord {
                    x: c.x - dx.signum(),
                    y: c.y - dy.signum(),
                };
                if !self.has_native_cell(step) {
                    continue;
                }
                for _ in 0..self.count(from, cfg).min(5) {
                    if moved >= 64 || !self.move_one(from, PopulationKey::outdoor(step), cfg, 0.0) {
                        break;
                    }
                    moved += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_formats::SandboxConfig;

    fn settings(respawn: &str, redistribute: &str, peak: &str) -> PopulationSettings {
        PopulationSettings::new(
            &SandboxConfig::from_defaults([
                ("ZombieConfig.PopulationMultiplier".into(), "1.0".into()),
                (
                    "ZombieConfig.PopulationStartMultiplier".into(),
                    "1.0".into(),
                ),
                ("ZombieConfig.PopulationPeakMultiplier".into(), peak.into()),
                ("ZombieConfig.PopulationPeakDay".into(), "10".into()),
                ("ZombieConfig.RespawnHours".into(), respawn.into()),
                ("ZombieConfig.RespawnUnseenHours".into(), "2.0".into()),
                ("ZombieConfig.RespawnMultiplier".into(), "1.0".into()),
                ("ZombieConfig.RedistributeHours".into(), redistribute.into()),
                ("ZombieVoronoiNoise".into(), "false".into()),
                ("ZombieMigrate".into(), "true".into()),
            ])
            .unwrap(),
        )
    }

    fn populated(cfg: &PopulationSettings) -> ZombiePopulationDirector {
        let mut p = ZombiePopulationDirector::default();
        assert!(p.ensure_native_cell(ChunkCoord { x: 0, y: 0 }, &[20; CHUNKS], cfg, 7, 0.0));
        p
    }

    #[test]
    fn disabled_respawn_and_unseen_gate_preserve_depleted_population_until_eligible() {
        let disabled = settings("0", "0", "1");
        let enabled = settings("1", "0", "1");
        let c = ChunkCoord { x: 7, y: 7 };
        let key = PopulationKey::outdoor(c);
        let mut p = populated(&disabled);
        assert_eq!(p.count(key, &disabled), 20);
        for _ in 0..20 {
            assert!(p.remove(key, &disabled));
        }
        p.observe(c, &disabled, 0.0);
        p.maintain(&disabled, 1000.0, &HashSet::new());
        assert_eq!(
            p.count(key, &disabled),
            0,
            "Apocalypse zero respawn must never replace kills"
        );
        p.maintain(&enabled, 1.0, &HashSet::new());
        assert_eq!(p.count(key, &enabled), 0, "unseen interval not elapsed");
        p.observe(c, &enabled, 2.0);
        p.maintain(&enabled, 3.0, &HashSet::from([c]));
        assert_eq!(p.count(key, &enabled), 0, "loaded area is protected");
        p.maintain(&enabled, 5.0, &HashSet::new());
        assert_eq!(
            p.count(key, &enabled),
            20,
            "eligible deficit is replenished"
        );
        let peak = settings("0", "0", "2");
        assert_eq!(
            [
                peak.desired(20, 0.0),
                peak.desired(20, 120.0),
                peak.desired(20, 240.0),
                peak.desired(20, 999.0)
            ],
            [20, 30, 40, 40]
        );
    }

    #[test]
    fn sound_and_redistribution_move_existing_counts_never_mint() {
        let cfg = settings("0", "1", "1");
        let mut p = populated(&cfg);
        let empty = PopulationKey::outdoor(ChunkCoord { x: 6, y: 5 });
        for _ in 0..20 {
            assert!(p.remove(empty, &cfg));
        }
        let total = |p: &ZombiePopulationDirector| {
            (0..CHUNKS as u16)
                .map(|i| u32::from(p.count(PopulationKey::outdoor(coord((0, 0), i)), &cfg)))
                .sum::<u32>()
        };
        let before = total(&p);
        p.maintain(&cfg, 2.0, &HashSet::new());
        assert!(p.count(empty, &cfg) > 0);
        assert_eq!(total(&p), before);
        let source = ChunkCoord { x: 5, y: 5 };
        let source_key = PopulationKey::outdoor(source);
        let target = PopulationKey::outdoor(ChunkCoord { x: 6, y: 5 });
        let (old_source, old_target) = (p.count(source_key, &cfg), p.count(target, &cfg));
        let loaded: HashSet<_> = (0..CHUNKS as u16)
            .map(|i| coord((0, 0), i))
            .filter(|&c| c != source)
            .collect();
        let mut sound = WorldSoundPacket {
            square: SquareCoord { x: 68, y: 44, z: 0 },
            radius: 100,
            volume: 100,
            stress_humans: false,
            zombie_ignore_dist: 0.0,
            stress_mod: 1.0,
            source_is_zombie: true,
            repeating: false,
            stress_animals: false,
            stress_zombies: true,
            source: barricade_protocol::packets::CharacterId::Unknown,
        };
        p.pull_sound(&sound, &cfg, &loaded);
        assert_eq!(p.count(source_key, &cfg), old_source);
        sound.source_is_zombie = false;
        p.pull_sound(&sound, &cfg, &loaded);
        assert!(p.count(source_key, &cfg) < old_source);
        assert!(p.count(target, &cfg) > old_target);
        assert_eq!(total(&p), before);
    }

    #[test]
    fn durable_live_count_and_visited_room_survive_a_world_snapshot() {
        let cfg = settings("0", "0", "1");
        let mut world = WorldState {
            zombie_population: populated(&cfg),
            ..Default::default()
        };
        let c = ChunkCoord { x: 2, y: 4 };
        let pool = PopulationKey::outdoor(c);
        world.population_mut().observe(c, &cfg, 9.0);
        assert!(world.population_mut().remove(pool, &cfg));
        let indoor = PopulationKey::indoor(c, 1, 7);
        world.population_mut().see_building(19);
        assert!(world.population_mut().visit_room(indoor, 4));
        assert!(world.population_mut().visit_room(indoor, 9));
        assert_eq!(world.population().count(indoor, &cfg), 4);
        assert!(world.population_mut().remove(indoor, &cfg));
        let snapshot = crate::common::TestDir::new();
        let store = crate::storage::WorldStore::new(&snapshot.0);
        store.save(&world, "barricade").unwrap();
        let restored = store.load().unwrap().unwrap().world;
        assert_eq!(restored.saved_zombie_count(c), Some(22));
        assert!(restored.population().building_seen(19));
        assert_eq!(restored.population().count(indoor, &cfg), 3);
        assert_eq!(restored.population().count(pool, &cfg), 19);
    }

    #[test]
    fn director_128_cell_workload_reports_storage_and_maintenance_budget() {
        let cfg = settings("0", "12", "1.5");
        let mut p = ZombiePopulationDirector::default();
        for x in 0..128 {
            let origin = ChunkCoord { x: x * 32, y: 0 };
            p.ensure_native_cell(origin, &[20; CHUNKS], &cfg, 42, 0.0);
            for i in 0..CHUNKS as u16 {
                p.observe(coord((x, 0), i), &cfg, 1.0);
            }
        }
        let base_payload = p
            .cells
            .values()
            .map(|c| c.bases.len() * std::mem::size_of::<u16>())
            .sum::<usize>();
        // Allow 48 bytes per BTree patch (actual key+value is smaller) and 128B cell overhead.
        // This is a conservative structural estimate, not the process allocator's RSS.
        let estimated_bytes = base_payload + p.patches * 48 + p.cells.len() * 128;
        assert_eq!(p.patches, 128 * 1024);
        assert!(estimated_bytes < 10 * 1024 * 1024);
        let loaded = HashSet::new();
        for _ in 0..1024 {
            p.maintain(&cfg, 0.0, &loaded);
        }
        for _ in 0..128 {
            p.maintain(&cfg, 24.0, &loaded);
        }
        assert_eq!(
            p.patches,
            128 * 1024,
            "dense observed cells remain within the same ledger"
        );
    }
}
