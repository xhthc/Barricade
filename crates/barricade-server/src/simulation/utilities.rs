use barricade_core::SquareCoord;
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Generator {
    pub(crate) fuel: f32,
    pub(crate) condition: i32,
    pub(crate) active: bool,
    pub(crate) connected: bool,
    pub(crate) last_hour: i32,
}
impl Default for Generator {
    fn default() -> Self {
        Self {
            fuel: 0.,
            condition: 100,
            active: false,
            connected: false,
            last_hour: 0,
        }
    }
}
impl Generator {
    pub(crate) fn valid(self) -> bool {
        (0.0..=10.0).contains(&self.fuel)
            && (0..=100).contains(&self.condition)
            && (!self.active || (self.fuel > 0.0 && self.condition > 0))
            && self.last_hour >= 0
    }
    pub(crate) fn powers(
        self,
        src: SquareCoord,
        sq: SquareCoord,
        radius: i32,
        zrange: i32,
    ) -> bool {
        let dx = f64::from(src.x) - f64::from(sq.x);
        let dy = f64::from(src.y) - f64::from(sq.y);
        self.active
            && self.connected
            && self.fuel > 0.0
            && self.condition > 0
            && SquareCoord::is_valid_z(sq.z)
            && (i32::from(src.z) - i32::from(sq.z)).abs() <= zrange.clamp(1, 15)
            && dx * dx + dy * dy <= f64::from(radius.clamp(1, 100)).powi(2)
    }
    fn consume(&mut self, now: i32, drain: f32, seed: u64) -> bool {
        if now <= self.last_hour {
            return false;
        }
        if !self.active {
            self.last_hour = now;
            return false;
        }
        for hour in self.last_hour + 1..=now {
            let roll = barricade_formats::loot::mix64(seed ^ hour as u64);
            self.fuel = (self.fuel - drain).max(0.0);
            if roll.is_multiple_of(30) {
                self.condition = (self.condition - 1 - i32::from(roll & 64 != 0)).max(0);
            }
            // Both low-condition fire and explosion destroy the generator.
            if self.condition <= 20
                && ((roll >> 16).is_multiple_of(10) || (roll >> 40).is_multiple_of(20))
            {
                self.condition = 0;
            }
            if self.fuel == 0.0 || self.condition == 0 {
                self.active = false;
                break;
            }
        }
        self.last_hour = now;
        true
    }
}

use super::{ItemId, ObjectKey, WorldState};
impl WorldState {
    pub(crate) fn generator(&self, key: ObjectKey) -> Option<Generator> {
        self.life.generators.get(&key).copied()
    }
    pub(crate) fn current_hour(&self) -> i32 {
        self.life.hours as i32
    }
    pub(crate) fn petrol(&self, id: ItemId) -> f32 {
        self.life.petrol(id)
    }
    pub(crate) fn set_petrol(&mut self, id: ItemId, amount: f32) {
        self.life.set_petrol(id, amount);
        self.mark_dirty();
    }
    pub(crate) fn update_generator(&mut self, key: ObjectKey, g: Generator) {
        if !self.life.generators.contains_key(&key)
            && !self.register_generator(key, g.fuel, g.condition)
        {
            return;
        }
        self.life.generators.insert(key, g);
        self.mark_dirty();
    }
    pub(crate) fn advance_generators(&mut self) -> Vec<(ObjectKey, Generator)> {
        let hour = self.current_hour();
        let mult = self
            .sandbox_f32("GeneratorFuelConsumption")
            .unwrap_or(0.1)
            .clamp(0., 100.);
        let grid = self.electric_grid_available();
        let seed = self.world_seed();
        let range = self.sandbox_f32("GeneratorTileRange").unwrap_or(20.) as i32;
        let zrange = self
            .sandbox_f32("GeneratorVerticalPowerRange")
            .unwrap_or(3.) as i32;
        let mut updates = Vec::new();
        for (&key, g) in &self.life.generators {
            if g.active && g.last_hour < hour {
                let mut load = 0.02;
                if !grid {
                    let covered = |k: &ObjectKey| g.powers(key.square, k.square, range, zrange);
                    load += 0.09
                        * self
                            .stoves()
                            .filter(|(k, s)| s.activated && covered(k))
                            .count() as f32;
                    load += 0.002
                        * self
                            .light_switches()
                            .filter(|(k, s)| s.activated && covered(k))
                            .count() as f32;
                }
                let mut next = *g;
                if next.consume(
                    hour,
                    load * mult,
                    seed ^ (key.square.x as u64).rotate_left(17) ^ key.square.y as u64,
                ) {
                    updates.push((key, next));
                }
            }
        }

        for &(key, g) in &updates {
            self.update_generator(key, g);
        }
        updates
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_appliances_without_grid_power_draw_generator_fuel() {
        let mut w = WorldState::default();
        let key = ObjectKey {
            square: SquareCoord { x: 0, y: 0, z: 0 },
            object_index: 1,
        };
        w.update_generator(
            key,
            Generator {
                active: true,
                connected: true,
                fuel: 5.,
                last_hour: 2,
                ..Default::default()
            },
        );
        w.stoves.insert(
            ObjectKey {
                object_index: 2,
                ..key
            },
            crate::world::StoveState {
                activated: true,
                ..Default::default()
            },
        );
        w.light_switches.insert(
            ObjectKey {
                object_index: 3,
                ..key
            },
            crate::world::LightSwitchState {
                activated: true,
                ..Default::default()
            },
        );
        w.life.hours = 3.;
        w.advance_generators();
        assert!((w.generator(key).unwrap().fuel - 4.998).abs() < 1e-6);
        w.sandbox = Some(
            barricade_formats::SandboxConfig::from_defaults([(
                "ElecShutModifier".into(),
                "-1".into(),
            )])
            .unwrap(),
        );
        w.life.hours = 4.;
        w.advance_generators();
        assert!((w.generator(key).unwrap().fuel - 4.9868).abs() < 1e-6);
    }
    #[test]
    fn catch_up_stops_when_the_generator_runs_dry() {
        let mut g = Generator {
            connected: true,
            active: true,
            fuel: 0.1,
            ..Default::default()
        };
        let mut hourly = g;
        assert!(hourly.consume(1, 0.11, 123));
        assert!(g.consume(600, 0.11, 123));
        assert_eq!(
            (g.condition, g.fuel, g.active),
            (hourly.condition, 0., false)
        );
        assert!(!g.consume(600, 0.11, 123));
    }
    #[test]
    fn generator_range_uses_a_circle_and_vertical_limit() {
        let g = Generator {
            connected: true,
            active: true,
            fuel: 1.,
            ..Default::default()
        };
        let a = SquareCoord { x: 0, y: 0, z: 0 };
        assert!(g.powers(
            a,
            SquareCoord {
                x: 12,
                y: 16,
                z: -3
            },
            20,
            3
        ));
        assert!(!g.powers(a, SquareCoord { x: 20, y: 1, z: 0 }, 20, 3));
        assert!(!g.powers(a, SquareCoord { z: 4, ..a }, 20, 3));
    }
}
