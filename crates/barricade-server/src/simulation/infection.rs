//! Timers are measured in game hours, just like the saved character fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Infection {
    pub(crate) onset: f64,
    pub(crate) duration: f64,
}
impl Infection {
    pub(crate) fn new(hours: f64, mortality: i32, seed: u64) -> Self {
        let delay = Self::delay(mortality, seed);
        // Mortality has lower bounds that the separate reanimation timer lacks.
        let duration = match mortality {
            3 => 0.5 / 60.0 + delay * 0.5,
            4 => 3.0 + delay * 0.75,
            _ => delay,
        };
        Self {
            onset: hours,
            duration,
        }
    }
    pub(crate) fn delay(setting: i32, seed: u64) -> f64 {
        let unit = (barricade_formats::loot::mix64(seed) >> 11) as f64 / 9_007_199_254_740_992.0;
        match setting {
            1 => 0.0,
            2 => unit / 120.0,
            3 => unit / 60.0,
            4 => unit * 12.0,
            6 => 168.0 + 168.0 * unit,
            7 => -1.0,
            _ => 48.0 + 24.0 * unit,
        }
    }
    pub(crate) fn progress(self, hours: f64) -> f32 {
        if self.duration < 0.0 {
            0.0
        } else if self.duration == 0.0 {
            1.0
        } else {
            ((hours - self.onset) / self.duration).clamp(0.0, 1.0) as f32
        }
    }
}
impl crate::world::WorldState {
    pub(crate) fn infection(
        &mut self,
        user: String,
        wound: bool,
        modifier: f64,
    ) -> Option<(Infection, f32)> {
        let hours = self.life.hours;
        if !wound && !self.life.infections.contains_key(&user) {
            return None;
        }
        let seed = self.world_seed() ^ self.tick().0 ^ hours.to_bits();
        let mortality = self
            .sandbox()
            .and_then(|s| s.get_i32("ZombieLore.Mortality"))
            .unwrap_or(5);
        let inf = *self.life.infections.entry(user).or_insert_with(|| {
            let mut inf = Infection::new(hours, mortality, seed);
            if inf.duration > 0. {
                inf.duration *= modifier;
            }
            inf
        });
        Some((inf, inf.progress(hours)))
    }

    pub(crate) fn reanimate_time(&self, id: i16) -> f32 {
        self.life.risen.get(&id).map_or(-1., |&due| due as f32)
    }

    pub(crate) fn due_reanimations(&self) -> impl Iterator<Item = i16> + '_ {
        self.life
            .risen
            .iter()
            .filter_map(|(&id, &due)| (due <= self.life.hours).then_some(id))
    }

    pub(crate) fn schedule_reanimation(&mut self, body: i16, user: &str, wound: bool) {
        let infected = self
            .life
            .infections
            .remove(&user.to_ascii_lowercase())
            .is_some()
            || wound;
        let (_, transmission) = self.zombie_attack_settings();
        if transmission == 3 || (transmission != 4 && infected) {
            let setting = self
                .sandbox()
                .and_then(|s| s.get_i32("ZombieLore.Reanimate"))
                .unwrap_or(3);
            let delay = Infection::delay(setting, self.world_seed() ^ body as u64);
            self.life.risen.insert(body, self.life.hours + delay);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mortality_options_hold_at_game_time_boundaries() {
        for seed in 0..100 {
            assert!((0.5 / 60.0..1.0 / 60.0).contains(&Infection::new(1.0, 3, seed).duration));
            assert!((3.0..12.0).contains(&Infection::new(1.0, 4, seed).duration));
        }
        for seed in 0..100 {
            let n = Infection::new(6.0, 5, seed);
            assert!((48.0..72.0).contains(&n.duration));
            assert_eq!(n.progress(5.0), 0.0);
            assert_eq!(n.progress(6.0 + n.duration), 1.0);
        }
        assert_eq!(Infection::new(0.0, 1, 1).progress(0.0), 1.0);
        assert_eq!(Infection::new(0.0, 7, 9).progress(10_000.0), 0.0);
    }
}
