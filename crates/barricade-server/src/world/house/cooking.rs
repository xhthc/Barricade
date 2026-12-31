//! Sparse authoritative heat for stoves, food and filled water containers.
use super::{ContainerKey, ItemId, ObjectKey, StoveState, WorldState};
use barricade_formats::{ItemCatalog, ItemClass, ItemDef};
use barricade_protocol::packets::FoodThermal;
use std::collections::{BTreeMap, BTreeSet};

#[path = "cook/store.rs"]
mod store;

#[derive(Debug, Default)]
pub(super) struct CookingState {
    ovens: BTreeMap<ObjectKey, f32>,
    items: BTreeMap<ItemId, FoodThermal>,
    // Fractional in-game seconds survive a restart and never round the timer to zero early.
    minute_remainder: f32,
}
impl CookingState {
    pub(super) fn remove_item(&mut self, id: ItemId) {
        self.items.remove(&id);
    }
}
#[derive(Default)]
pub(crate) struct CookingUpdates {
    pub(crate) ovens: Vec<(ObjectKey, StoveState)>,
    pub(crate) items: Vec<(ObjectKey, ItemId)>,
}

impl WorldState {
    pub fn food_thermal(&self, id: ItemId) -> FoodThermal {
        self.cooking.items.get(&id).copied().unwrap_or_default()
    }

    pub(crate) fn apply_food_thermal(&mut self, id: ItemId, t: FoodThermal) {
        if self.items.contains_key(&id) && t.valid() {
            if t == FoodThermal::default() {
                self.cooking.items.remove(&id);
            } else {
                self.cooking.items.insert(id, t);
            }
            self.mark_dirty();
        }
    }

    pub(crate) fn outputs_fit(&self, actor: barricade_core::OnlineId, count: usize) -> bool {
        count > 0
            && count <= 96
            && self
                .validate_destination(ContainerKey::PlayerInventory(actor))
                .is_ok()
            && self.can_mint_house(count)
    }

    pub(crate) fn step_cooking(
        &mut self,
        items: &ItemCatalog,
        real_seconds: f32,
        game_seconds: f32,
    ) -> CookingUpdates {
        let mut updates = CookingUpdates::default();
        if !(real_seconds.is_finite()
            && real_seconds > 0.0
            && game_seconds.is_finite()
            && game_seconds >= 0.0)
        {
            return updates;
        }
        let total = self.cooking.minute_remainder + game_seconds;
        let minutes = (total / 60.0).floor() as u32;
        let timer_seconds = (total.floor() - self.cooking.minute_remainder.floor()) as i32;
        self.cooking.minute_remainder = total % 60.;
        let mut keys = self.cooking.ovens.keys().copied().collect::<BTreeSet<_>>();
        keys.extend(
            self.stoves
                .iter()
                .filter(|(_, s)| s.activated)
                .map(|(&k, _)| k),
        );
        let mut heated = BTreeSet::new();
        let mut changed = false;
        let frames = real_seconds.min(6.) * 48.;
        for key in keys {
            let powered = self.has_electricity_at(key.square);
            let cid = ContainerKey::object(key.square, key.object_index, 0);
            let microwave = self
                .containers
                .get(&cid)
                .is_some_and(|v| v.eq_ignore_ascii_case("microwave"));
            let Some(stove) = self.stoves.get_mut(&key) else {
                continue;
            };
            let before = *stove;
            if !powered {
                stove.activated = false;
            }
            if stove.activated && microwave && stove.seconds_timer <= 0 {
                stove.seconds_timer = 60;
            }
            if stove.activated && stove.seconds_timer > 0 {
                stove.seconds_timer = stove.seconds_timer.saturating_sub(timer_seconds).max(0);
                if stove.seconds_timer == 0 && microwave {
                    stove.activated = false;
                }
            }
            changed |= before != *stove;
            if before.activated != stove.activated
                || (before.seconds_timer > 0 && stove.seconds_timer == 0)
                || stove.seconds_timer > before.seconds_timer
            {
                stove.revision = stove.revision.saturating_add(1);
                updates.ovens.push((key, *stove));
            }
            let old = self.cooking.ovens.get(&key).copied().unwrap_or(0.0);
            let target = if stove.activated {
                stove.max_temperature.max(0.0)
            } else {
                0.0
            };
            let next = if microwave {
                target
            } else {
                oven_temperature(old, target, real_seconds * 48.0)
            };
            changed |= next != old;
            if next > 0.0 {
                self.cooking.ovens.insert(key, next);
            } else {
                self.cooking.ovens.remove(&key);
            }
            let temp = (next + 100.0) / 100.0;
            let ids = self.container_items(cid).map(|i| i.id).collect::<Vec<_>>();
            for id in ids {
                let Some(record) = self.items.get(&id) else {
                    continue;
                };
                let Some(def) = items.get(&record.full_type) else {
                    continue;
                };
                let stats = def.typed_stats();
                let food = stats.class == ItemClass::Food;
                if !food && self.survival_item(id).and_then(|v| v.water).is_none() {
                    continue;
                }
                let previous = self.food_thermal(id);
                let mut t = previous;
                t.heat = if food {
                    food_temperature(t.heat, temp, frames / 1.6)
                } else {
                    vessel_temperature(def, microwave, t.heat, temp, frames)
                };
                if food && stats.is_cookable && t.heat > 1.6 && !t.burnt {
                    let (minutes_to_cook, minutes_to_burn) = Self::cooking_thresholds(def);
                    let rate = t.heat / 1.5 * if temp <= 1.6 { 0.05 } else { 1. };
                    t.cooking_time = (t.cooking_time + minutes as f32 * rate).min(1_000_000.);
                    if t.cooking_time > minutes_to_cook {
                        t.cooked = true;
                    }
                    if t.cooking_time > minutes_to_burn {
                        t.cooked = false;
                        t.burnt = true;
                    }
                }
                heated.insert(id);
                if t != previous {
                    changed = true;
                    self.cooking.items.insert(id, t);
                    updates.items.push((key, id));
                }
            }
        }
        // A hot water vessel must cool after removal; never grant a permanent hot-fluid capability.
        self.cooking.items.retain(|id, t| {
            if !heated.contains(id) && t.heat != 1. {
                let water = self
                    .survival_items
                    .get(id)
                    .is_some_and(|s| s.water.is_some());
                t.heat = if water {
                    (t.heat - 0.06 * frames).max(1.)
                } else {
                    food_temperature(t.heat, 1., frames / 1.6)
                };
                changed = true;
            }
            *t != FoodThermal::default()
        });
        if changed {
            self.mark_dirty();
        }
        updates
    }
    pub(crate) fn cooking_thresholds(def: &ItemDef) -> (f32, f32) {
        (
            Self::item_property_f32(def, "MinutesToCook", 60.),
            Self::item_property_f32(def, "MinutesToBurn", 120.),
        )
    }
    pub(crate) fn item_property_f32(
        def: &barricade_formats::ItemDef,
        k: &str,
        fallback: f32,
    ) -> f32 {
        def.property(k)
            .and_then(|x| x.parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.)
            .unwrap_or(fallback)
    }
}
fn vessel_temperature(def: &ItemDef, microwave: bool, old: f32, target: f32, frames: f32) -> f32 {
    if old > target {
        return (old - 0.06 * frames).max(target);
    }
    let can_heat = def.property("Tags").is_some_and(|tags| {
        tags.split(';').any(|tag| {
            tag.trim().eq_ignore_ascii_case("base:cookable")
                || microwave && tag.trim().eq_ignore_ascii_case("base:cookablemicrowave")
        })
    });
    if can_heat {
        (old + target / 16. * frames).min(target.min(3.))
    } else {
        old
    }
}
fn food_temperature(old: f32, target: f32, frames: f32) -> f32 {
    if old > target {
        (old - 0.001 * frames).max(target.max(0.2))
    } else {
        (old + target / 1000. * frames).min(target.min(3.0))
    }
}
fn oven_temperature(old: f32, target: f32, frames: f32) -> f32 {
    if target == 0. {
        (old - 0.1 * frames).max(0.)
    } else if old > target {
        (target + (old - target) * (1.0_f32 - 1. / 1000.).powf(frames)).max(target)
    } else {
        let diff = target - old;
        let n = if diff > 35. {
            ((35. / diff).ln() / (1.0_f32 - 1. / 700.).ln()).min(frames)
        } else {
            0.
        };
        (target - diff * (1.0_f32 - 1. / 700.).powf(n) + (frames - n) * 0.05).min(target)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn microwave_heats_at_once_and_respects_vessel_tags() {
        let mut catalog = barricade_formats::ItemCatalog::new();
        catalog.ingest_script_str("module Base { item FeedingBottle { ItemType = base:normal, Tags = base:cookablemicrowave, } }").unwrap();
        let mut w = WorldState::default();
        let key = ObjectKey {
            square: barricade_core::SquareCoord { x: 1, y: 1, z: 0 },
            object_index: 2,
        };
        let cid = ContainerKey::object(key.square, 2, 0);
        w.containers.insert(cid, "stove".into());
        assert!(w.register_stove(key));
        let stove = w.stoves.get_mut(&key).unwrap();
        stove.activated = true;
        stove.max_temperature = 100.;
        let id = w.mint_item("Base.FeedingBottle", 10, cid).unwrap();
        w.record_water(id, 1.);
        w.step_cooking(&catalog, 1., 1.);
        assert_eq!(w.food_thermal(id).heat, 1.);
        w.containers.insert(cid, "microwave".into());
        w.step_cooking(&catalog, 1., 1.);
        assert_eq!(w.food_thermal(id).heat, 2.);
        assert_eq!(w.stove_state(key).unwrap().seconds_timer, 59);
        w.step_cooking(&catalog, 1., 59.);
        assert!(!w.stove_state(key).unwrap().activated);
        assert_eq!(w.food_thermal(id).heat, 1.);
    }
    #[test]
    fn residual_heat_is_bounded_and_food_eventually_cools() {
        let hot = oven_temperature(0., 200., 48. * 60.);
        assert!(hot > 180. && hot <= 200.);
        assert_eq!(oven_temperature(hot, 0., 3000.), 0.);
        assert_eq!(food_temperature(2., 1., 2000.), 1.);
    }
}
