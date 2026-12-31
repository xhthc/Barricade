use super::{Duration, Replication, ZombieId};
use crate::chunks::{ChunkProvider, zombie_outfit};
use crate::session::SessionManager;
use crate::world::{WorldState, population::PopulationKey};
use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_formats::loot::mix64;
use barricade_protocol::packets::WorldSoundPacket;

const RELEASE_DISTANCE: f32 = 76.0;
const MAX_TRANSITIONS: usize = 64;
const SCANS_PER_TICK: usize = 4;
const MAX_SOUND_QUEUE: usize = 32;

#[derive(Clone, Copy)]
pub(super) struct Tracked {
    pool: PopulationKey,
    roll: u64,
}

impl Replication {
    fn alive(&self, pool: PopulationKey) -> u16 {
        self.live.get(&pool).copied().unwrap_or(0)
    }

    fn track(&mut self, id: ZombieId, pool: PopulationKey, roll: u64) {
        self.tracked.insert(id, Tracked { pool, roll });
        *self.live.entry(pool).or_default() += 1;
    }

    fn untrack(&mut self, id: ZombieId) -> Option<Tracked> {
        let tracked = self.tracked.remove(&id)?;
        if let Some(count) = self.live.get_mut(&tracked.pool) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.live.remove(&tracked.pool);
            }
        }
        Some(tracked)
    }

    pub(super) fn roll(&self, id: ZombieId) -> u64 {
        self.tracked
            .get(&id)
            .map_or_else(|| mix64(id.0 as u64), |t| t.roll)
    }

    pub(super) fn queue_sound(&mut self, sound: WorldSoundPacket, now: Duration) {
        if sound.radius < 50
            || sound.source_is_zombie
            || !sound.stress_zombies
            || sound.square.z != 0
        {
            return;
        }
        if self.sounds.len() >= MAX_SOUND_QUEUE {
            self.sounds.pop_front();
        }
        self.sounds.push_back((sound, now));
    }
}

fn chunk(pos: WorldPos) -> ChunkCoord {
    PopulationKey::from_position(pos).coord()
}

fn distance(a: WorldPos, b: WorldPos) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl Replication {
    fn seed_chunk(
        &mut self,
        c: ChunkCoord,
        provider: &dyn ChunkProvider,
        world: &mut WorldState,
    ) -> bool {
        let cfg = &self.settings;
        let hours = world.population_hours();
        if world.population().has_native_cell(c) {
            return true;
        }
        let Some(raw) = provider.population_cell(c) else {
            return false;
        };
        let seed = world.world_seed();
        world
            .population_mut()
            .ensure_native_cell(c, &raw, cfg, seed, hours)
    }

    pub(super) fn population_load_chunk(
        &mut self,
        c: ChunkCoord,
        provider: &dyn ChunkProvider,
        world: &mut WorldState,
    ) {
        if !provider.native_population() {
            self.load_explicit_chunk(c, provider, world);
            return;
        }
        if !self.settings.enabled() {
            return;
        }
        self.remember_spawn_origins(world);
        if self.requested.insert(c) {
            self.scan.push(c);
        }
        self.reconcile_population(world, provider);
        if !self.seed_chunk(c, provider, world) {
            return;
        }
        let hours = world.population_hours();
        world.population_mut().observe(c, &self.settings, hours);
        self.materialize_chunk(c, provider, world, MAX_TRANSITIONS);
        if let Some(total) = world.saved_zombie_count(c) {
            tracing::debug!(
                ?c,
                total,
                outdoor_materialized = self.alive(PopulationKey::outdoor(c)),
                "populated requested chunk"
            );
        }
    }

    // Explicit ChunkProviders promise an authored list on first load, not a native
    // intensity map. Preserve exact ordering, positions, health, and lifetime even
    // if streaming begins before the associated player has entered the world.
    fn load_explicit_chunk(
        &mut self,
        c: ChunkCoord,
        provider: &dyn ChunkProvider,
        world: &WorldState,
    ) {
        let remaining = self.remaining_capacity();
        if remaining == 0 || self.requested.contains(&c) {
            return;
        }
        for (pos, outfit) in provider
            .scaled_zombie_spawns(c, self.legacy_density)
            .into_iter()
            .take(remaining)
        {
            let Some(id) = self.authority.spawn_zombie(pos, outfit) else {
                tracing::warn!(?c, "cannot place zombie");
                break;
            };
            let roll = mix64(world.world_seed() ^ id.0 as u64);
            if let Some(health) = self.settings.legacy_health(roll) {
                self.authority.set_health(id, health);
            }
            self.requested.insert(c);
        }
    }

    fn materialize_chunk(
        &mut self,
        c: ChunkCoord,
        provider: &dyn ChunkProvider,
        world: &mut WorldState,
        limit: usize,
    ) {
        // A terrain request may arrive during PreSpawn, before any observer is
        // present. Do not spend or recycle runtime IDs until the chunk is relevant.
        let center = WorldPos {
            x: c.x as f32 * 8.0 + 4.0,
            y: c.y as f32 * 8.0 + 4.0,
            z: 0,
        };
        if !world
            .population_players()
            .any(|(_, p)| distance(p, center) <= RELEASE_DISTANCE - 6.0)
        {
            return;
        }
        let mut budget = limit.min(self.remaining_capacity());
        if budget == 0 {
            return;
        }
        let seed = world.world_seed();
        let pool = PopulationKey::outdoor(c);
        let count = world.population().count(pool, &self.settings);
        if count > self.alive(pool) {
            // Reserve enough candidates to skip existing actors and protected initial locations.
            let positions = if let Some(positions) = self.positions.get(&c) {
                positions.clone()
            } else {
                let positions = provider.population_positions(c, 64, seed);
                if self.positions.len() < 512 {
                    self.positions.insert(c, positions.clone());
                }
                positions
            };
            budget -= self.spawn_pool(world, pool, positions, budget);
        }
        if budget > 0 {
            let strays: Vec<_> = world.population().strays(c).collect();
            // The provider room fragments supply safe, floor-specific positions for migrated indoor survivors.
            let nearby = world.population_players().any(|(_, p)| {
                let x = c.x as f32 * 8.0 + 4.0;
                let y = c.y as f32 * 8.0 + 4.0;
                (p.x - x).hypot(p.y - y) <= 22.0
            });
            if nearby && (!self.checked_rooms.contains(&c) || !strays.is_empty()) {
                let rooms = provider.population_rooms(c);
                for room in &rooms {
                    if !world
                        .population_players()
                        .any(|(_, p)| p.z.abs_diff(room.z) <= 1)
                    {
                        continue;
                    }
                    let near = world.population_players().any(|(_, p)| {
                        p.z.abs_diff(room.z) <= 1
                            && room.positions.iter().any(|q| distance(p, *q) <= 12.0)
                    });
                    if near {
                        world.population_mut().see_building(room.building_id);
                    }
                }
                let mut complete = true;
                for room in &rooms {
                    if room.positions.is_empty()
                        || !world.population().building_seen(room.building_id)
                        || !world
                            .population_players()
                            .any(|(_, p)| p.z.abs_diff(room.z) <= 1)
                    {
                        complete = false;
                        continue;
                    }
                    let key = PopulationKey::indoor(c, room.z, room.room_id);
                    let roll = mix64(
                        seed ^ room.building_id ^ (room.room_id as u32 as u64).rotate_left(17),
                    );
                    // Native loot intensity maps u8 into 0.06..12, with a rare 120 spike.
                    let norm = f32::from(room.raw_intensity) / 255.0;
                    let intensity = if ((roll >> 32) % 300) as f32 <= norm * 10.0 {
                        120.0
                    } else {
                        0.06 + norm * 11.94
                    };
                    let desired = self.settings.indoor_count(
                        room.area,
                        room.rooms_in_building,
                        intensity,
                        roll,
                    );
                    let proportional = (f32::from(desired) * room.local_area as f32
                        / room.area.max(1) as f32)
                        .ceil() as u16;
                    let protected = self.protected_spawn_room(provider, room);
                    let count = if protected {
                        0
                    } else {
                        proportional.min(room.positions.len() as u16)
                    };
                    world.population_mut().visit_room(key, count);
                    if world.population().count(key, &self.settings) > self.alive(key) {
                        let placements = room
                            .positions
                            .iter()
                            .enumerate()
                            .map(|(i, &pos)| (pos, zombie_outfit(mix64(roll ^ i as u64) as u32)))
                            .collect();
                        budget -= self.spawn_pool(world, key, placements, budget);
                        if self.alive(key) < world.population().count(key, &self.settings) {
                            complete = false;
                        }
                    }
                }
                for (key, _) in strays {
                    if budget == 0 {
                        break;
                    }
                    let positions = rooms
                        .iter()
                        .filter(|room| room.z == key.z)
                        .flat_map(|room| room.positions.iter().copied())
                        .map(|pos| {
                            (
                                pos,
                                zombie_outfit(mix64(
                                    seed ^ pos.x.to_bits() as u64
                                        ^ (pos.y.to_bits() as u64).rotate_left(32),
                                ) as u32),
                            )
                        })
                        .collect();
                    budget -= self.spawn_pool(world, key, positions, budget);
                }
                if complete {
                    self.checked_rooms.insert(c);
                }
            }
        }
    }

    fn spawn_pool(
        &mut self,
        world: &WorldState,
        pool: PopulationKey,
        positions: Vec<(WorldPos, i32)>,
        budget: usize,
    ) -> usize {
        let available = world
            .population()
            .count(pool, &self.settings)
            .saturating_sub(self.alive(pool));
        let wanted = usize::from(available)
            .min(budget)
            .min(self.remaining_capacity());
        if wanted == 0 {
            return 0;
        }
        let mut n = 0;
        for (pos, outfit) in positions {
            // Spawn-near exclusion is limited to the opening ten real seconds, and normal
            // materialization avoids the observer's own square without losing virtual counts.
            if self.population_players_near(world, pos, self.settings.spawn_removal) {
                continue;
            }
            if self
                .authority
                .snapshots()
                .any(|z| z.pos.z == pos.z && distance(z.pos, pos) < 0.4)
            {
                continue;
            }
            let Some(id) = self.authority.spawn_zombie(pos, outfit) else {
                break;
            };
            let roll = mix64(world.world_seed() ^ id.0 as u64);
            self.authority
                .set_health(id, self.settings.actor_health(roll));
            self.authority.set_lore_limits(
                id,
                self.settings.actor_speed_limit(roll),
                self.settings.actor_sight_radius(roll),
            );
            self.track(id, pool, roll);
            n += 1;
            if n == wanted {
                break;
            }
        }
        n
    }

    fn protected_spawn_room(
        &self,
        provider: &dyn ChunkProvider,
        room: &crate::chunks::PopulationRoom,
    ) -> bool {
        let remove = self.settings.spawn_removal;
        self.spawn_origins.values().any(|&(p, until)| {
            if self.now >= until || remove == 4 {
                return false;
            }
            let square = SquareCoord {
                x: p.x.floor() as i32,
                y: p.y.floor() as i32,
                z: p.z,
            };
            if remove <= 2 {
                return provider.building_at(square) == Some(room.building_id);
            }
            p.z == room.z && room.positions.iter().any(|q| distance(*q, p) < 0.8)
        })
    }

    fn remember_spawn_origins(&mut self, world: &WorldState) {
        let now = self.now;
        self.spawn_origins
            .retain(|id, _| world.player(*id).is_some());
        for (id, pos) in world.population_players() {
            self.spawn_origins
                .entry(id)
                .or_insert((pos, now.saturating_add(Duration::from_secs(10))));
        }
    }

    fn population_players_near(&self, world: &WorldState, pos: WorldPos, remove: i32) -> bool {
        if remove == 1
            && self
                .spawn_origins
                .values()
                .any(|&(p, until)| self.now < until && p.z == pos.z && distance(p, pos) < 15.0)
        {
            return true;
        }
        world
            .population_players()
            .any(|(_, p)| p.z == pos.z && distance(p, pos) < 0.8)
    }

    pub(super) fn population_death(&mut self, world: &mut WorldState, id: ZombieId) {
        if let Some(t) = self.untrack(id) {
            world.population_mut().remove(t.pool, &self.settings);
        }
    }

    fn reconcile_population(&mut self, world: &mut WorldState, provider: &dyn ChunkProvider) {
        // IDs are bounded by the authority arena. The world's total already includes live actors.
        let mut tracked = std::mem::take(&mut self.actor_scratch);
        tracked.clear();
        tracked.extend(self.tracked.iter().map(|(&id, &t)| (id, t)));
        let hours = world.population_hours();
        let mut players = std::mem::take(&mut self.player_scratch);
        players.clear();
        players.extend(world.population_players().map(|(_, pos)| pos));
        for &(id, t) in &tracked {
            let Some(z) = self.authority.snapshot(id) else {
                self.population_death(world, id);
                continue;
            };
            let pos_key = PopulationKey::from_position(z.pos);
            if pos_key.coord() != t.pool.coord() || pos_key.z != t.pool.z {
                if pos_key.room == -1 && provider.native_population() {
                    self.seed_chunk(pos_key.coord(), provider, world);
                }
                if world
                    .population_mut()
                    .move_one(t.pool, pos_key, &self.settings, hours)
                {
                    self.untrack(id);
                    self.track(id, pos_key, t.roll);
                }
            }
            if !players
                .iter()
                .any(|&p| distance(p, z.pos) <= RELEASE_DISTANCE)
            {
                self.authority.despawn_zombie(id);
                self.untrack(id);
                self.last_hit.remove(&id);
                self.heard.remove(&id);
                // No decrement: unloading a living actor re-exposes its virtual slot.
            }
        }
        self.actor_scratch = tracked;
        self.player_scratch = players;
    }

    fn refresh_population_interest(&mut self, sessions: &SessionManager, world: &WorldState) {
        let current = || {
            sessions
                .in_world()
                .filter(|s| !s.character.dead)
                .filter_map(|s| {
                    world
                        .player(s.online_id)
                        .map(|p| (s.online_id, (chunk(p.pos), p.pos.z)))
                })
        };
        if current().count() == self.centers.len()
            && current().all(|(id, pos)| self.centers.get(&id) == Some(&pos))
        {
            return;
        }
        self.centers.clear();
        self.centers.extend(current());
        self.loaded.clear();
        for &id in self.centers.keys() {
            if let Some(p) = world.player(id) {
                self.loaded.extend(p.loaded_chunks.iter().copied());
            }
        }
        self.requested.retain(|c| self.loaded.contains(c));
        self.checked_rooms.retain(|c| self.loaded.contains(c));
        self.attempts.retain(|c, _| self.loaded.contains(c));
        self.positions.retain(|c, _| self.loaded.contains(c));
        self.scan.clear();
        // Native PopMan materializes after a terrain load, not before a stock client has
        // requested that chunk. Player movement refreshes interest and unload hysteresis,
        // and RequestZipList discovers the new chunks even far outside the original town.
        self.scan.extend(self.requested.iter().copied());
        // Nearest chunks win the active budget; deterministic ordering breaks ties.
        self.scan.sort_unstable_by_key(|c| {
            (
                self.centers
                    .values()
                    .map(|(p, _)| c.x.abs_diff(p.x) + c.y.abs_diff(p.y))
                    .min()
                    .unwrap_or(u32::MAX),
                c.x,
                c.y,
            )
        });
        self.scan_cursor = 0;
    }

    pub(super) fn population_tick(
        &mut self,
        elapsed: Duration,
        sessions: &SessionManager,
        world: &mut WorldState,
        provider: &dyn ChunkProvider,
    ) {
        if !provider.native_population() {
            // Explicit spawn lists are not virtual population reservoirs.
            return;
        }
        self.now = elapsed;
        self.remember_spawn_origins(world);
        self.reconcile_population(world, provider);
        self.refresh_population_interest(sessions, world);
        let hours = world.population_hours();
        world
            .population_mut()
            .maintain(&self.settings, hours, &self.loaded);
        if elapsed.saturating_sub(self.last_sound) >= Duration::from_secs(5) {
            self.last_sound = elapsed;
            while let Some((sound, at)) = self.sounds.pop_front() {
                if elapsed.saturating_sub(at) <= Duration::from_secs(5) {
                    world
                        .population_mut()
                        .pull_sound(&sound, &self.settings, &self.loaded);
                }
            }
        }
        let mut budget = MAX_TRANSITIONS.min(self.remaining_capacity());
        for _ in 0..SCANS_PER_TICK {
            if budget == 0 || self.scan.is_empty() {
                break;
            }
            let Some(c) = self.scan.get(self.scan_cursor).copied() else {
                self.scan_cursor = 0;
                break;
            };
            self.scan_cursor = (self.scan_cursor + 1) % self.scan.len();
            if self
                .attempts
                .get(&c)
                .is_some_and(|at| elapsed.saturating_sub(*at) < Duration::from_secs(1))
            {
                continue;
            }
            self.attempts.insert(c, elapsed);
            if !self.seed_chunk(c, provider, world) {
                continue;
            }
            world.population_mut().observe(c, &self.settings, hours);
            let before = self.authority.active_count();
            self.materialize_chunk(c, provider, world, budget);
            budget = budget.saturating_sub(self.authority.active_count().saturating_sub(before));
        }
        if elapsed.saturating_sub(self.last_rally) >= Duration::from_secs(1) {
            self.last_rally = elapsed;
            self.rally_population(elapsed, world);
        }
    }

    fn rally_population(&mut self, elapsed: Duration, world: &WorldState) {
        let cfg = &self.settings;
        if cfg.rally_size <= 1 || !cfg.migration_enabled() {
            return;
        }
        let mut groups: Vec<(WorldPos, usize, usize)> = Vec::new();
        for z in self.authority.snapshots() {
            let Some(track) = self.tracked.get(&z.id) else {
                continue;
            };
            if z.pos.z != 0
                || !world
                    .population()
                    .urban_rally_chunk(track.pool.coord(), cfg)
                || track.pool.room != -1
                || z.state != 0
                || z.target.is_some()
                || self.heard.contains_key(&z.id)
            {
                continue;
            }
            if let Some(group) = groups
                .iter_mut()
                .filter(|(p, n, max)| *n < *max && distance(*p, z.pos) <= cfg.rally_travel)
                .min_by(|a, b| distance(a.0, z.pos).total_cmp(&distance(b.0, z.pos)))
            {
                group.1 += 1;
                if distance(group.0, z.pos) > cfg.rally_radius {
                    for view in self.views.values_mut() {
                        view.last_snapshot.remove(&z.id);
                    }
                    self.heard.insert(
                        z.id,
                        (
                            SquareCoord {
                                x: group.0.x as i32,
                                y: group.0.y as i32,
                                z: 0,
                            },
                            elapsed.saturating_add(Duration::from_secs(3)),
                        ),
                    );
                }
            } else if groups
                .iter()
                .all(|(p, _, _)| distance(*p, z.pos) >= cfg.rally_separation)
            {
                let variance = cfg.rally_variance.max(1);
                let max = (cfg.rally_size * (100 + (track.roll as usize % variance)) / 100).max(2);
                groups.push((z.pos, 1, max));
            }
        }
    }

    pub(in crate::handler) fn spawn_admin_horde(
        &mut self,
        world: &mut WorldState,
        pos: WorldPos,
        count: usize,
    ) -> usize {
        self.spawn_admin_horde_at(world, pos, count, 6.0)
    }

    pub(in crate::handler) fn spawn_admin_horde_at(
        &mut self,
        world: &mut WorldState,
        pos: WorldPos,
        count: usize,
        radius: f32,
    ) -> usize {
        if !(0.0..=50.0).contains(&radius) {
            return 0;
        }
        let count = count.min(self.remaining_capacity());
        let mut spawned = 0;
        let hours = world.population_hours();
        for i in 0..count {
            let angle = i as f32 * 2.399_963_1;
            let r = radius * ((i as f32 + 0.5) / count.max(1) as f32).sqrt();
            let position = WorldPos {
                x: pos.x + angle.cos() * r,
                y: pos.y + angle.sin() * r,
                z: pos.z,
            };
            let key = PopulationKey::from_position(position);
            let roll = mix64(world.world_seed() ^ i as u64 ^ world.tick().0);
            let Some(id) = self
                .authority
                .spawn_zombie(position, zombie_outfit(roll as u32))
            else {
                break;
            };
            if world.population_mut().add(key, &self.settings, hours) {
                self.track(id, key, roll);
            }
            self.authority
                .set_health(id, self.settings.actor_health(roll));
            self.authority.set_lore_limits(
                id,
                self.settings.actor_speed_limit(roll),
                self.settings.actor_sight_radius(roll),
            );
            spawned += 1;
        }
        spawned
    }
}
