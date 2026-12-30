//! JustTookPill: classify and consume the owned dose before publishing its effects.
use super::*;
pub(super) fn dose(def: &ItemDef) -> Option<(Pill, f32, i64)> {
    let stats = def.typed_stats();
    if stats.class != ItemClass::Drainable
        || def.property("OnEat").is_some()
        || def.property("RequireInHandOrInventory").is_some()
        || !stats.use_delta.is_finite()
        || !(0.0 < stats.use_delta && stats.use_delta <= 1.0)
    {
        return None;
    }
    Some((
        Pill::for_type(&def.full_type)?,
        stats.use_delta,
        i64::from(if stats.eat_time > 0 {
            stats.eat_time
        } else {
            165
        }) * 20,
    ))
}

impl SurvivalRules<'_> {
    pub(super) fn take_pill(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        item: &HouseItem,
        out: &mut Vec<ServerCommand>,
    ) -> Result<SurvivalTick, ProtocolError> {
        let Some(r) = owned(world, actor, item) else {
            return Ok(SurvivalTick::Reject);
        };
        let Some(def) = self.items.catalog().get(&r.full_type) else {
            return Ok(SurvivalTick::Reject);
        };
        let Some((kind, delta, _)) = dose(def) else {
            return Ok(SurvivalTick::Reject);
        };
        let n = (r.food_fraction / delta).round() as i32;
        if n < 1 {
            return Ok(SurvivalTick::Reject);
        }
        let id = r.id;
        let container = ContainerId::PlayerInventory(actor.0);
        let stock = if n == 1 {
            SyncItemDeletePacket {
                container: container.clone(),
                item_ids: vec![item.item_id],
            }
            .encode()?
        } else {
            ItemStatsPacket {
                container: container.clone(),
                item_id: item.item_id,
                condition: i32::from(r.condition),
                uses: n - 1,
                used_delta: (n - 1) as f32 * delta,
                heat: 1.0,
                food: None,
                wet_cooldown: None,
            }
            .encode()?
        };
        let Some(peer) = world.player(actor).map(|p| p.peer_id) else {
            return Ok(SurvivalTick::Reject);
        };
        let Some(session) = sessions.get_mut(peer) else {
            return Ok(SurvivalTick::Reject);
        };
        let mut state = session.character.survival.clone();
        state.effects.take(kind, state.intoxication);
        let typed = def.typed_stats();
        if kind == Pill::Vitamins {
            let factor = if state.intoxication > 10.0 {
                0.005
            } else {
                0.01
            };
            state.fatigue = (state.fatigue + typed.fatigue_change * factor).clamp(0.0, 1.0);
        }
        state.stress = (state.stress + typed.stress_change / 100.0).clamp(0.0, 1.0);
        let effects = state.effects.packet(actor.0).encode()?;
        let mut stats = session.player_stats_packet();
        state.apply_stats(&mut stats);
        let stats = stats.encode()?;
        if n == 1 {
            if world
                .delete_item(id, ContainerKey::PlayerInventory(actor), actor)
                .is_err()
            {
                return Ok(SurvivalTick::Reject);
            }
            session.character.detach_item(id);
        } else {
            world.set_food_fraction(id, (n - 1) as f32 * delta);
        }
        session.character.survival = state;
        for f in [stock, effects, stats] {
            out.push(game(peer, f));
        }
        Ok(SurvivalTick::Done)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_factory::ItemFactory;
    #[test]
    fn only_a_stock_drainable_with_one_of_the_five_known_pill_effects_is_accepted() {
        let c = ItemFactory::fallback_catalog().unwrap();
        let d = c.get("Base.Pills").unwrap();
        assert_eq!(dose(d), Some((Pill::Pain, 0.1, 3300)));
        let mut unknown = d.clone();
        unknown.full_type = "Example.Pills".into();
        assert!(dose(&unknown).is_none());
        let mut scripted = d.clone();
        scripted
            .properties
            .insert("OnEat".into(), "Custom.LuaFunction".into());
        assert!(dose(&scripted).is_none());
    }
}
