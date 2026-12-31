use barricade_core::ChunkCoord;
use barricade_formats::{SandboxConfig, loot::mix64};

#[derive(Debug, Clone)]
pub(crate) struct PopulationSettings {
    multiplier: f32,
    start: f32,
    peak: f32,
    peak_day: f32,
    pub(crate) respawn: f32,
    pub(crate) unseen: f32,
    pub(crate) respawn_multiplier: f32,
    pub(crate) redistribute: f32,
    pub(crate) follow_sound: f32,
    pub(crate) rally_size: usize,
    pub(crate) rally_variance: usize,
    pub(crate) rally_travel: f32,
    pub(crate) rally_separation: f32,
    pub(crate) rally_radius: f32,
    toughness: Option<i32>,
    speed: i32,
    strength: i32,
    sight: i32,
    hearing: i32,
    memory: i32,
    cognition: i32,
    sprinter_percentage: i32,
    door_opening_percentage: i32,
    preset: i32,
    pub(crate) spawn_removal: i32,
    voronoi: bool,
    uniform: bool,
    migrate: bool,
}

impl PopulationSettings {
    pub(crate) fn new(s: &SandboxConfig) -> Self {
        let f = |key: &str, fallback: f32, max: f32| {
            s.get_f32(key)
                .filter(|v| v.is_finite())
                .unwrap_or(fallback)
                .clamp(0.0, max)
        };
        let i = |key: &str, fallback: i32, min: i32, max: i32| {
            s.get_i32(key).unwrap_or(fallback).clamp(min, max)
        };
        Self {
            multiplier: f("ZombieConfig.PopulationMultiplier", 0.65, 4.0),
            start: f("ZombieConfig.PopulationStartMultiplier", 1.0, 4.0),
            peak: f("ZombieConfig.PopulationPeakMultiplier", 1.5, 4.0),
            peak_day: i("ZombieConfig.PopulationPeakDay", 28, 1, 365) as f32,
            respawn: f("ZombieConfig.RespawnHours", 0.0, 8760.0),
            unseen: f("ZombieConfig.RespawnUnseenHours", 0.0, 8760.0),
            respawn_multiplier: f("ZombieConfig.RespawnMultiplier", 0.0, 1.0),
            redistribute: f("ZombieConfig.RedistributeHours", 12.0, 8760.0),
            follow_sound: i("ZombieConfig.FollowSoundDistance", 100, 10, 1000) as f32,
            rally_size: i("ZombieConfig.RallyGroupSize", 20, 0, 1000) as usize,
            rally_variance: i("ZombieConfig.RallyGroupSizeVariance", 50, 0, 100) as usize,
            rally_travel: i("ZombieConfig.RallyTravelDistance", 20, 5, 50) as f32,
            rally_separation: i("ZombieConfig.RallyGroupSeparation", 15, 5, 25) as f32,
            rally_radius: i("ZombieConfig.RallyGroupRadius", 3, 1, 10) as f32,
            toughness: s.get_i32("ZombieLore.Toughness"),
            speed: i("ZombieLore.Speed", 2, 1, 4),
            strength: i("ZombieLore.Strength", 2, 1, 4),
            sight: i("ZombieLore.Sight", 2, 1, 5),
            hearing: i("ZombieLore.Hearing", 2, 1, 5),
            memory: i("ZombieLore.Memory", 2, 1, 6),
            cognition: i("ZombieLore.Cognition", 3, 1, 4),
            sprinter_percentage: i("ZombieLore.SprinterPercentage", 33, 0, 100),
            door_opening_percentage: i("ZombieLore.DoorOpeningPercentage", 33, 0, 100),
            preset: i("Zombies", 4, 1, 6),
            spawn_removal: i("ZombieLore.PlayerSpawnZombieRemoval", 1, 1, 4),
            voronoi: s.get_bool("ZombieVoronoiNoise").unwrap_or(true),
            uniform: s.get_i32("Distribution") == Some(2),
            migrate: s.get_bool("ZombieMigrate").unwrap_or(true),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.multiplier > 0.0 && self.preset != 6
    }

    pub(crate) fn migration_enabled(&self) -> bool {
        self.migrate
    }

    pub(crate) fn desired(&self, base: u16, hours: f32) -> u16 {
        let base = f32::from(base);
        let t = (hours / (24.0 * self.peak_day)).clamp(0.0, 1.0);
        let start = (base * self.start).round();
        let peak = (base * self.peak).round();
        (start + (peak - start) * t) as u16
    }

    pub(crate) fn base_population(&self, raw: u8, coord: ChunkCoord, seed: u64) -> u16 {
        if !self.enabled()
            || self.voronoi
                && (!voronoi_gate(coord, seed, 12.0, 0.15)
                    || !voronoi_gate(coord, seed.wrapping_add(1), 55.0, 0.08))
        {
            return 0;
        }
        // The native uniform value is 0.2. Use that same sparse floor on zero-intensity
        // outdoor chunks to keep rural corridors populated; tile placement still excludes water.
        let intensity = if self.uniform || raw == 0 {
            0.2
        } else {
            f32::from(raw)
        };
        let f = intensity * self.multiplier;
        let roll = (chunk_hash(coord, seed) % 100) as f32;
        if f < 1.0 {
            u16::from(roll < f * 100.0)
        } else if f < 2.0 {
            u16::from(roll < 50.0)
        } else {
            f as u16
        }
    }

    pub(crate) fn macro_hearing(&self) -> f32 {
        hearing(if self.hearing <= 3 { self.hearing } else { 2 })
    }

    pub(crate) fn actor_hearing(&self, roll: u64) -> f32 {
        hearing(roll_lore(self.hearing, roll))
    }

    pub(crate) fn actor_health(&self, roll: u64) -> i16 {
        self.health_for_toughness(roll, 1500).unwrap_or(1000)
    }

    pub(crate) fn legacy_health(&self, roll: u64) -> Option<i16> {
        self.health_for_toughness(roll, 1800)
    }

    fn health_for_toughness(&self, roll: u64, normal: i16) -> Option<i16> {
        let base = match self.toughness? {
            1 => 3500,
            2 => normal,
            3 => 500,
            _ => 500 + ((roll >> 32) % 3000) as i16,
        };
        Some(base + (roll % 300) as i16)
    }

    pub(crate) fn actor_memory_millis(&self, roll: u64) -> u64 {
        let choice = match self.memory {
            1..=4 => self.memory,
            5 => 2 + (roll % 2) as i32,
            _ => 1 + (roll % 4) as i32,
        };
        let ticks = match choice {
            1 => 1250,
            2 => 800,
            3 => 500,
            _ => 25,
        };
        ticks * 1000 / 30
    }

    pub(crate) fn actor_speed_limit(&self, roll: u64) -> f32 {
        let sprinter =
            self.speed == 1 || self.speed == 4 && (roll % 100) < self.sprinter_percentage as u64;
        // Transport anti-cheat budgets allow for interpolation, vertical motion and fast-forward,
        // not an artificial walking simulation. Sprinters retain the existing 20 tile/s ceiling.
        if sprinter {
            20.0
        } else if self.speed == 3 || self.speed == 4 && roll & 0x100 != 0 {
            8.0
        } else {
            14.0
        }
    }

    pub(crate) fn actor_strength(&self, roll: u64) -> i32 {
        if self.strength == 4 {
            1 + (roll % 3) as i32
        } else {
            self.strength
        }
    }

    pub(crate) fn actor_sight_radius(&self, roll: u64) -> f32 {
        match roll_lore(self.sight, roll) {
            1 => 42.0,
            3 => 8.4,
            _ => 24.0,
        }
    }

    pub(crate) fn actor_can_open_doors(&self, roll: u64) -> bool {
        (self.cognition == 1 || self.cognition == 4 && (roll >> 16) % 3 == 0)
            && roll % 100 < self.door_opening_percentage as u64
    }

    pub(crate) fn indoor_count(&self, area: u32, rooms: usize, intensity: f32, roll: u64) -> u16 {
        if !self.enabled() || area == 0 {
            return 0;
        }
        let (divisor, mega, normal) = match self.preset {
            1 => (3, 10, 3),
            2 => (4, 7, 2),
            3 => (6, 5, 1),
            5 => (15, -10, -2),
            _ => (7, 0, 0),
        };
        if rooms > 100 && area >= 20 {
            let b = ((rooms - 95).min(20) as i32 + mega
                - 6 * i32::from(area < 30)
                - 10 * i32::from(area < 50)
                - 13 * i32::from(area < 70))
            .max(0);
            return (b + (roll % 10) as i32) as u16;
        }
        let mut rarity = divisor;
        if intensity > 4.0 {
            rarity = (rarity as f32 - (intensity / 2.0 - 2.0)) as i32;
        }
        if area > 100 {
            rarity -= 2;
        }
        if !roll.is_multiple_of(rarity.max(2) as u64) {
            return 0;
        }
        let count = (1.0 + intensity / 2.0 - 2.0) as i32 + normal - 4 * i32::from(area < 30)
            + 2 * i32::from(area > 85)
            - 2 * i32::from(rooms < 7);
        (count.clamp(0, 7) + ((roll >> 32) % 2) as i32) as u16
    }
}

fn hearing(lore: i32) -> f32 {
    match lore {
        1 => 3.0,
        3 => 0.45,
        _ => 1.0,
    }
}

fn roll_lore(lore: i32, roll: u64) -> i32 {
    match lore {
        4 => 2 + (roll % 2) as i32,
        5 => 1 + (roll % 3) as i32,
        _ => lore,
    }
}

pub(super) fn chunk_hash(coord: ChunkCoord, seed: u64) -> u64 {
    mix64(seed ^ ((coord.x as u32 as u64) << 32 | coord.y as u32 as u64))
}

fn java_next(seed: &mut u64, bits: u32) -> u64 {
    *seed = seed.wrapping_mul(0x0005_deec_e66d).wrapping_add(0xb) & ((1u64 << 48) - 1);
    *seed >> (48 - bits)
}

fn java_double(seed: &mut u64) -> f64 {
    ((java_next(seed, 26) << 27) + java_next(seed, 27)) as f64 / (1u64 << 53) as f64
}

fn voronoi_gate(coord: ChunkCoord, seed: u64, scale: f64, cutoff: f64) -> bool {
    let x = f64::from(coord.x) / scale;
    let y = f64::from(coord.y) / scale;
    let (gx, gy) = (x.floor() as i64, y.floor() as i64);
    let mut first = f64::INFINITY;
    let mut second = f64::INFINITY;
    for dx in -1..=1 {
        for dy in -1..=1 {
            let (ix, iy) = (gx + dx, gy + dy);
            let h = seed as i64 ^ 1619i64.wrapping_mul(ix) ^ 31337i64.wrapping_mul(iy);
            let h = h.wrapping_mul(h).wrapping_mul(h).wrapping_mul(60493);
            let hash = (h ^ (h >> 13)) as i32;
            // Java Random.setSeed promotes the signed 32-bit hash to long.
            let mut rng = (hash as i64 as u64 ^ 0x0005_deec_e66d) & ((1u64 << 48) - 1);
            let px = java_double(&mut rng) + ix as f64 - x;
            let py = java_double(&mut rng) + iy as f64 - y;
            let d = px * px + py * py;
            if d < first {
                second = first;
                first = d;
            } else if d < second {
                second = d;
            }
        }
    }
    second - first >= cutoff
}
