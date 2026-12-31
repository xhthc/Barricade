use super::plan::{Use, inherited_thermal};
use super::{
    ContainerKey, PeerId, Pending, ProtocolError, ProtocolHandler, ServerCommand, SessionManager,
    WorldState, game,
};
use crate::world::{ItemId, ItemRecord};
use barricade_protocol::{GamePacketFrame, packets::*};

struct Notice {
    frame: GamePacketFrame,
    where_: ContainerKey,
    index: i32,
}

pub(super) fn water_stats(
    w: &WorldState,
    container: ContainerId,
    r: &ItemRecord,
    capacity: f32,
    amount: f32,
) -> Result<GamePacketFrame, ProtocolError> {
    WaterItemStatsPacket {
        stats: ItemStatsPacket {
            container,
            item_id: r.id.0 as i32,
            condition: r.condition.into(),
            uses: 1,
            used_delta: 0.,
            heat: w.food_thermal(r.id).heat,
            food: None,
            wet_cooldown: None,
        },
        fluid: WaterContainerFields {
            capacity,
            amount,
            tainted: false,
        },
    }
    .encode()
}

impl ProtocolHandler {
    pub(super) fn finish_craft(
        &self,
        p: &Pending,
        w: &mut WorldState,
        sessions: &mut SessionManager,
        peer: PeerId,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let own = ContainerKey::PlayerInventory(p.actor);
        if !w.outputs_fit(p.actor, p.plan.outputs.len()) {
            return Ok(false);
        }
        let Some(thermal) = inherited_thermal(w, &p.plan, self.items.catalog()) else {
            return Ok(false);
        };
        let mut produced = Vec::new();
        // Pre-encode all network effects before consuming any ingredient. Only the single engine
        // thread can mutate this world; ids and indices cannot change during commit.
        for (i, ty) in p.plan.outputs.iter().enumerate() {
            let id = i32::try_from(w.next_item_id() + i as u64)
                .map_err(|_| ProtocolError::InvalidField("craft output id"))?;
            let Some(mut spec) =
                self.items
                    .build_wire_spec(ty, id, self.items.default_condition(ty))
            else {
                return Ok(false);
            };
            if matches!(spec.class, WireItemClass::Food) {
                spec.thermal = thermal;
            }
            produced.push(InventoryItem::from_wire_spec(&spec)?);
        }
        let eat = if p.request.eat_percentage > 0.
            && sessions.get(peer).is_some_and(|s| {
                let (_, fed) = s.character.food_moodles();
                fed < 3
            }) {
            let [item] = produced.as_slice() else {
                return Ok(false);
            };
            Some(p.request.open_and_eat(item.item_id)?)
        } else {
            None
        };
        let add = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(p.actor.0)),
            items: produced,
        }
        .encode()?;
        let mut notices = Vec::new();
        for input in &p.plan.inputs {
            let Some(r) = w.get_item(input.id) else {
                return Ok(false);
            };
            if !w.craft_source_valid(input.id, input.key, p.actor) {
                return Ok(false);
            }
            let (frame, index) = match input.use_as {
                Use::Keep => continue,
                Use::Destroy => {
                    if let Some(g) = w.ground_object(input.id) {
                        (
                            RemoveItemFromSquarePacket {
                                square: g.square,
                                object_index: i16::try_from(g.object_index).map_err(|_| {
                                    ProtocolError::InvalidField("ground item index")
                                })?,
                            }
                            .encode()?,
                            g.object_index,
                        )
                    } else {
                        (
                            RemoveInventoryItemFromContainerPacket {
                                container: input.wire.clone(),
                                item_ids: vec![input.id.0 as i32],
                            }
                            .encode()?,
                            -1,
                        )
                    }
                }
                Use::Fraction(left) => {
                    let Some(frame) =
                        self.craft_food_stats(w, input.wire.clone(), input.id, left)?
                    else {
                        return Ok(false);
                    };
                    (frame, -1)
                }
                Use::Water { cap, left } => (water_stats(w, input.wire.clone(), r, cap, left)?, -1),
            };
            notices.push(Notice {
                frame,
                where_: input.key,
                index,
            });
        }
        for i in &p.plan.inputs {
            match i.use_as {
                Use::Keep => (),
                Use::Destroy => {
                    w.delete_item(i.id, i.key, p.actor)
                        .map_err(|_| ProtocolError::InvalidField("craft removal"))?;
                    if let Some(s) = sessions.get_mut(peer) {
                        s.character.detach_item(i.id);
                    }
                }
                Use::Fraction(left) => w.set_food_fraction(i.id, left),
                Use::Water { left, .. } => w.record_water(i.id, left),
            }
        }
        for ty in &p.plan.outputs {
            let id = w
                .mint_item(ty, self.items.default_condition(ty), own)
                .map_err(|_| ProtocolError::InvalidField("craft output"))?;
            if thermal != FoodThermal::default() {
                w.apply_food_thermal(id, thermal);
            }
        }
        notices.sort_by_key(|notice| std::cmp::Reverse(notice.index));
        for n in notices {
            let notify = match w.container_root(n.where_) {
                Some(
                    ContainerKey::GroundSquare(s) | ContainerKey::WorldContainer { square: s, .. },
                ) => w.subscribers_for_chunk(s.chunk_coord()),
                _ => None,
            };
            for s in sessions.in_world().filter(|s| {
                s.peer_id == peer || notify.is_some_and(|ids| ids.contains(&s.online_id))
            }) {
                out.push(game(s.peer_id, n.frame.clone()));
            }
        }
        out.push(game(peer, add));
        if let Some(frame) = eat {
            out.push(game(peer, frame));
        }
        Ok(true)
    }

    pub(super) fn craft_food_stats(
        &self,
        w: &WorldState,
        container: ContainerId,
        id: ItemId,
        fraction: f32,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let Some(r) = w.get_item(id) else {
            return Ok(None);
        };
        let Some(def) = self.items.catalog().get(&r.full_type) else {
            return Ok(None);
        };
        let s = def.typed_stats();
        let t = w.food_thermal(id);
        let hunger = s.hunger_change / 100. * fraction;
        let f = FoodItemStats {
            hung_change: Some(hunger),
            nutrition: Some([
                s.calories * fraction,
                s.proteins * fraction,
                s.lipids * fraction,
                s.carbohydrates * fraction,
            ]),
            thirst_change: (s.thirst_change != 0.).then_some(s.thirst_change * fraction / 100.),
            unhappy_change: (s.unhappy_change != 0.).then_some(s.unhappy_change * fraction),
            boredom_change: (s.boredom_change != 0.).then_some(s.boredom_change * fraction),
            poison_power: s.poison_power.clamp(0, 127) as i8,
            base_hunger: Some(s.hunger_change / 100.),
            display_name: self.items.display_name(&r.full_type),
            actual_weight_unmodded: (s.weight * fraction).max(0.01),
        };
        let (uses, used_delta) = if s.hunger_change == 0. {
            (1, 0.)
        } else {
            ((hunger * 100.).abs() as i32, hunger.abs())
        };
        let (cook, burn) = WorldState::cooking_thresholds(def);
        ItemStatsPacket {
            container,
            item_id: id.0 as i32,
            condition: i32::from(r.condition),
            uses,
            used_delta,
            heat: t.heat,
            food: Some(f),
            wet_cooldown: None,
        }
        .encode_with_cooking(t, cook, burn)
        .map(Some)
    }
}
