//! The saved clock counts hours since the first 07:00. It is independent of uptime and tick-rate changes.
use super::{ItemId, ObjectKey, WorldState};
use barricade_core::SquareCoord;
use barricade_protocol::packets::{ClimateAdminVars, ClimateManagerPacket, GameTimePacket};
use std::collections::BTreeMap;

#[path = "utilities.rs"]
mod grid;
#[path = "infection.rs"]
pub(crate) mod infection;
#[path = "world_life_snapshot.rs"]
mod storage;
pub(crate) use grid::Generator;
pub(crate) use infection::Infection;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GunState {
    pub(crate) clip: bool,
    pub(crate) chamber: bool,
    pub(crate) jammed: bool,
    /// The detached item keeps its condition and identity in the saved part list.
    pub(crate) parts: BTreeMap<String, SavedPart>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SavedPart {
    pub(crate) id: i32,
    pub(crate) ty: String,
    pub(crate) condition: u16,
}
#[derive(Debug)]
pub(crate) struct WorldLife {
    pub(crate) hours: f64,
    pub(crate) generators: BTreeMap<ObjectKey, Generator>,
    petrol_left: BTreeMap<ItemId, f32>,
    pub(crate) guns: BTreeMap<ItemId, GunState>,
    pub(crate) infections: BTreeMap<String, Infection>,
    pub(crate) risen: BTreeMap<i16, f64>,
    last_tick: Option<u64>,
    pub(crate) climate_admin: Option<ClimateAdminVars>,
}
impl Default for WorldLife {
    fn default() -> Self {
        Self {
            hours: 2.0,
            generators: BTreeMap::new(),
            guns: BTreeMap::new(),
            petrol_left: BTreeMap::new(),
            infections: BTreeMap::new(),
            risen: BTreeMap::new(),
            last_tick: None,
            climate_admin: None,
        }
    }
}
impl WorldLife {
    pub(crate) fn petrol(&self, id: ItemId) -> f32 {
        self.petrol_left.get(&id).copied().unwrap_or(10.0)
    }
    pub(crate) fn set_petrol(&mut self, id: ItemId, amount: f32) {
        self.petrol_left.insert(id, amount);
    }
    pub(crate) fn remove_item(&mut self, id: ItemId) {
        self.guns.remove(&id);
        self.petrol_left.remove(&id);
    }
}
impl WorldState {
    /// Register trusted map-object state, never client-supplied fuel or condition.
    pub fn register_generator(&mut self, key: ObjectKey, fuel: f32, condition: i32) -> bool {
        let g = Generator {
            fuel,
            condition,
            last_hour: self.life.hours as i32,
            ..Generator::default()
        };
        if !SquareCoord::is_valid_z(key.square.z)
            || key.object_index > 127
            || !g.valid()
            || self.life.generators.contains_key(&key)
        {
            return false;
        }
        self.life.generators.insert(key, g);
        self.changed();
        true
    }
    pub(crate) fn advance_life(&mut self, ticks_per_second: u32, day_seconds: u32) -> bool {
        let current = self.tick().0;
        if self.life.last_tick == Some(current) {
            return false;
        }
        let delta = self.life.last_tick.map_or(1, |t| current.saturating_sub(t));
        self.life.last_tick = Some(current);
        self.life.hours = (self.life.hours
            + 24.0 * delta as f64
                / (f64::from(ticks_per_second.max(1)) * f64::from(day_seconds.max(1))))
        .min(f64::from(i32::MAX - 1) * 24.0);
        // Time is always included when saving. Do not increment the gameplay revision at server Hz.
        if current.is_multiple_of(u64::from(ticks_per_second.max(1))) {
            self.dirty = true;
        }
        true
    }
    pub(crate) fn clock_packet(&self) -> GameTimePacket {
        let hours = self.life.hours;
        let elapsed = hours.rem_euclid(24.0);
        // Rounding up to 07:00 with yesterday's night count would lose an entire day.
        let time_of_day = if elapsed >= 17.0 {
            ((elapsed - 17.) as f32).min(7.0_f32.next_down())
        } else {
            ((elapsed + 7.) as f32).min(24.0_f32.next_down())
        };
        GameTimePacket {
            fast_forward: false,
            time_of_day,
            nights_survived: (hours / 24.0).floor() as i32,
        }
    }
    pub(crate) fn set_admin_time(&mut self, hour: f32) -> bool {
        if !(0.0..24.0).contains(&hour) {
            return false;
        }
        self.life.hours =
            (self.life.hours / 24.).floor() * 24. + (f64::from(hour) - 7.).rem_euclid(24.);
        self.changed();
        true
    }
    pub(crate) fn set_admin_climate(&mut self, values: ClimateAdminVars) {
        self.life.climate_admin = Some(values);
    }
    pub(crate) fn admin_climate(&self) -> ClimateAdminVars {
        self.life
            .climate_admin
            .clone()
            .unwrap_or_else(|| ClimateAdminVars::from_packet(&self.climate_packet()))
    }
    pub(crate) fn climate_packet(&self) -> ClimateManagerPacket {
        let age = self.life.hours;
        let period = (age / 8.0).floor() as u64;
        let weight = (age / 8.0).fract() as f32;
        let blend = weight * weight * (3.0 - 2.0 * weight);
        let sample = |n| {
            ((barricade_formats::loot::mix64(self.world_seed() ^ n) >> 40) as f32) / 16_777_215.0
        };
        let humidity = sample(period) * (1.0 - blend) + sample(period + 1) * blend;
        let day_time = self.clock_packet().time_of_day;
        let day = (((day_time - 6.0) * std::f32::consts::TAU / 24.0).sin()).max(0.0);
        let rain = ((humidity - 0.64) / 0.36).clamp(0.0, 1.0);
        let fog = humidity * (1.0 - day) * (1.0 - rain) * 0.45;
        let wind = 0.1 + humidity * 0.6;
        let mut packet = ClimateManagerPacket {
            variables: [
                0.06 + rain * 0.18,
                0.12 + day * (0.78 - 0.25 * rain),
                1.0 - day,
                rain,
                11.0 + 11.0 * day - 4.0 * rain,
                fog,
                wind,
                0.2 + 0.4 * humidity,
                humidity,
                0.16 + day * 0.72,
                24.0 + 25.0 * day - fog * 9.0,
                day,
                humidity,
            ],
            air_snow_wind: [0.0, 0.0, 0.0, 0.0, 0.0, wind],
            daily_fog: fog > 0.15,
            fog_strength: fog,
            ..Default::default()
        };
        if let Some(admin) = &self.life.climate_admin {
            admin.apply(&mut packet);
        }
        packet
    }
    pub(crate) fn water_grid_available(&self) -> bool {
        self.utility_days()
            < f64::from(
                self.sandbox()
                    .and_then(|s| s.get_i32("WaterShutModifier"))
                    .unwrap_or(14),
            )
    }
    fn utility_days(&self) -> f64 {
        let clock = self.clock_packet();
        let hours = clock.nights_survived as f32 * 24.
            + if clock.time_of_day >= 7.0 {
                clock.time_of_day - 7.0
            } else {
                clock.time_of_day + 17.0
            };
        f64::from(hours) / 24.0
            + f64::from((self.sandbox_f32("TimeSinceApo").unwrap_or(1.0) - 1.0).max(0.0)) * 30.0
    }
    fn electric_grid_available(&self) -> bool {
        self.utility_days() as f32 <= self.sandbox_f32("ElecShutModifier").unwrap_or(14.0)
    }
    pub fn has_electricity_at(&self, square: SquareCoord) -> bool {
        if self.electric_grid_available() {
            return true;
        }
        let radius = self.sandbox_f32("GeneratorTileRange").unwrap_or(20.0) as i32;
        let vertical = self
            .sandbox_f32("GeneratorVerticalPowerRange")
            .unwrap_or(3.0) as i32;
        self.life
            .generators
            .iter()
            .any(|(key, g)| g.powers(key.square, square, radius, vertical))
    }
    pub(crate) fn set_gun_state(&mut self, id: ItemId, state: GunState) {
        if state == GunState::default() {
            self.life.guns.remove(&id);
        } else {
            self.life.guns.insert(id, state);
        }
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shutoffs_use_in_game_age_and_different_boundary_rules() {
        let sandbox = barricade_formats::SandboxConfig::from_defaults([
            ("TimeSinceApo".into(), "2".into()),
            ("WaterShutModifier".into(), "31".into()),
            ("ElecShutModifier".into(), "31".into()),
        ])
        .unwrap();
        let mut w = WorldState {
            sandbox: Some(sandbox),
            ..Default::default()
        };
        let sq = SquareCoord { x: 1, y: 1, z: 0 };
        w.life.hours = 23.99;
        assert!(w.water_grid_available());
        w.life.hours = 24.0;
        assert!(!w.water_grid_available());
        assert!(w.has_electricity_at(sq));
        w.life.hours += 0.00001;
        assert!(w.has_electricity_at(sq), "grid uses single precision days");
        w.life.hours += 0.01;
        assert!(!w.has_electricity_at(sq));
    }
    #[test]
    fn clock_does_not_wrap_the_age_back_to_zero_before_seven() {
        let mut w = WorldState::default();
        w.life.hours = 24. - 1e-8;
        let clock = w.clock_packet();
        assert!(clock.time_of_day < 7. || clock.nights_survived == 1);
    }
    #[test]
    fn midnight_and_day_boundary_are_not_the_same_event() {
        let mut w = WorldState::default();
        w.life.hours = 17.0;
        assert_eq!(w.clock_packet().time_of_day, 0.0);
        assert_eq!(w.clock_packet().nights_survived, 0);
        w.life.hours = 24.0;
        assert_eq!(w.clock_packet().time_of_day, 7.0);
        assert_eq!(w.clock_packet().nights_survived, 1);
        let before = w.climate_packet();
        w.life.hours += 6.0;
        let after = w.climate_packet();
        assert_ne!(before.variables, after.variables);
        assert_eq!(
            ClimateManagerPacket::decode(&after.encode().unwrap().payload).unwrap(),
            after
        );
    }
}
