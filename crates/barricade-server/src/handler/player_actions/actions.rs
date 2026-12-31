use barricade_core::{OnlineId, PeerId};
use barricade_formats::ItemTypedStats;
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::*;
use std::time::{Duration, Instant};
use tracing::debug;

use super::player_relevant;
use super::{
    DispatchError, PendingTimedAction, ProtocolHandler, ServerCommand, can_access, door_sync, game,
    within_reach,
};
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, ObjectKey, WorldState};

const MAX_PENDING_ACTIONS_PER_PEER: usize = 8;
pub(super) enum ScheduledActionKind {
    Maintenance(MaintenanceAction),
    Fitness(super::fitness::FitnessSession),
    Forage(super::foraging::ForageClaim),
    Vehicle(crate::world::vehicle_authority::VehicleControl),
    ClothingExtra {
        item_id: ItemId,
        extra: String,
    },
    Medical {
        action: MedicalAction,
        guard: (u64, [f32; 2]),
    },
    OpenCloseWindow {
        key: ObjectKey,
    },
    ToggleStove {
        key: ObjectKey,
    },
    ToggleLight {
        key: ObjectKey,
    },
    EquipWeapon {
        item_id: ItemId,
        primary: bool,
        two_hands: bool,
    },
    Unequip {
        item_id: ItemId,
    },
    AttachHotbar {
        slot_index: u8,
        attached: crate::world::HotbarAttachment,
    },
    WearClothing {
        item_id: ItemId,
        body_location: String,
    },
    EatFood {
        item_id: ItemId,
        percentage: f64,
    },
}

impl ProtocolHandler {
    pub(super) fn poll_fitness(
        &mut self,
        mut pending: PendingTimedAction,
        now: Instant,
        sessions: &mut SessionManager,
        world: &WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        let Some(s) = sessions.get_mut(pending.peer) else {
            return;
        };
        if s.online_id != pending.online_id
            || s.session_generation != pending.session_generation
            || s.character.dead
        {
            return;
        }
        let ScheduledActionKind::Fitness(active) = &mut pending.kind else {
            return;
        };
        let done = match active.step(s, world, out) {
            Ok(super::fitness::FitnessStep::Continue(delay)) => {
                pending.due_at = now + delay;
                self.pending_actions.push(pending);
                return;
            }
            Ok(super::fitness::FitnessStep::Done) => true,
            Ok(super::fitness::FitnessStep::Reject) => false,
            Err(error) => {
                debug!(%error,"fitness repetition rejected");
                false
            }
        };
        let packet = NetTimedActionPacket {
            transaction_id: pending.transaction_id,
            player_ref: pending.online_id.0,
            action: if done {
                TimedAction::Done
            } else {
                TimedAction::Reject
            },
        };
        if let Ok(frame) = packet.encode() {
            out.push(game(pending.peer, frame));
        }
    }

    pub(super) fn poll_maintenance_action(
        &mut self,
        mut pending: PendingTimedAction,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        use MaintenanceKind as K;
        if let Some(id) = pending.reserved_item {
            self.reserved_items.remove(&id);
        }
        let Some(s) = sessions.get(pending.peer) else {
            return;
        };
        if s.state != SessionState::InWorld
            || s.character.dead
            || s.session_generation != pending.session_generation
            || s.online_id != pending.online_id
        {
            return;
        }
        let ScheduledActionKind::Maintenance(a) = &mut pending.kind else {
            return;
        };
        let done = match self.commit_maintenance(sessions, world, pending.online_id, a, out) {
            Ok(done) => done,
            Err(error) => {
                debug!(%error,"failed committing maintenance");
                false
            }
        };
        let repeat = match &mut a.kind {
            K::LoadMagazine { count, .. } if *count > 1 => {
                *count -= 1;
                true
            }
            K::UnloadMagazine(_) | K::Reload(_) => true,
            _ => false,
        };
        if done
            && repeat
            && let Some((ms, Some(id))) = self.plan_maintenance(world, pending.online_id, a)
            && self.reserved_items.insert(id)
        {
            pending.due_at = now + Duration::from_millis(ms as u64);
            self.pending_actions.push(pending);
            return;
        }
        let response = NetTimedActionPacket {
            transaction_id: pending.transaction_id,
            player_ref: pending.online_id.0,
            action: if done {
                TimedAction::Done
            } else {
                TimedAction::Reject
            },
        };
        match response.encode() {
            Ok(frame) => out.push(game(pending.peer, frame)),
            Err(error) => debug!(%error,"failed encoding maintenance reply"),
        }
    }

    pub(super) fn commit_timed_action(
        &self,
        action: PendingTimedAction,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let active = sessions.get(action.peer).is_some_and(|s| {
            s.state == SessionState::InWorld
                && !s.character.dead
                && s.online_id == action.online_id
                && s.session_generation == action.session_generation
        });
        if !active {
            return Ok(());
        }
        let send_reject = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                action.peer,
                NetTimedActionPacket {
                    transaction_id: action.transaction_id,
                    player_ref: action.online_id.0,
                    action: TimedAction::Reject,
                }
                .encode()?,
            ));
            Ok(())
        };
        let send_done = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                action.peer,
                NetTimedActionPacket {
                    transaction_id: action.transaction_id,
                    player_ref: action.online_id.0,
                    action: TimedAction::Done,
                }
                .encode()?,
            ));
            Ok(())
        };

        let relevant = |s: &&PeerSession| player_relevant(world, s.online_id, action.online_id);
        match action.kind {
            ScheduledActionKind::Fitness(_) => send_reject(out),
            ScheduledActionKind::Forage(claim) => {
                if self.commit_forage(sessions, world, action.online_id, claim, out)? {
                    send_done(out)
                } else {
                    send_reject(out)
                }
            }
            ScheduledActionKind::Vehicle(vehicle) => {
                if let Some((id, mask)) = world.apply_vehicle_action(action.online_id, &vehicle) {
                    out.extend(self.sync_vehicle_control(sessions, world, id, mask)?);
                    send_done(out)
                } else {
                    send_reject(out)
                }
            }
            ScheduledActionKind::Maintenance(a) => {
                if self.commit_maintenance(sessions, world, action.online_id, &a, out)? {
                    send_done(out)
                } else {
                    send_reject(out)
                }
            }
            ScheduledActionKind::ClothingExtra { item_id, extra } => {
                if self.commit_clothing_extra(action.peer, item_id, &extra, sessions, world, out)? {
                    send_done(out)
                } else {
                    send_reject(out)
                }
            }
            ScheduledActionKind::Medical { action: med, guard } => {
                if self.commit_medical(sessions, world, action.online_id, &med, guard, out)? {
                    send_done(out)
                } else {
                    send_reject(out)
                }
            }
            ScheduledActionKind::OpenCloseWindow { key } => {
                let Ok((win, notify)) = world.toggle_window(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::Window {
                    square: key.square,
                    object_index: world.wire_object_index(key.square, key.object_index),
                    open: win.is_open,
                    destroyed: win.destroyed,
                    locked: win.is_locked,
                    perma_locked: win.perma_locked,
                    glass_removed: win.glass_removed,
                    health: win.health,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::ToggleStove { key } => {
                let Ok((stove, notify)) = world.toggle_stove(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::Stove {
                    square: key.square,
                    object_index: world.wire_object_index(key.square, key.object_index),
                    activated: stove.activated,
                    seconds_timer: stove.seconds_timer,
                    max_temperature: stove.max_temperature,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::ToggleLight { key } => {
                let Ok((ls, notify)) = world.toggle_light_switch(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::LightSwitch {
                    square: key.square,
                    object_index: world.wire_object_index(key.square, key.object_index),
                    activated: ls.activated,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::EquipWeapon {
                item_id,
                primary,
                two_hands,
            } => {
                let owner_inv = ContainerKey::PlayerInventory(action.online_id);
                if world
                    .get_item(item_id)
                    .is_none_or(|r| r.location != owner_inv)
                {
                    return send_reject(out);
                }
                let (new_primary, new_secondary) = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    if two_hands {
                        sess.character.primary_hand = Some(item_id);
                        sess.character.secondary_hand = Some(item_id);
                    } else if primary {
                        if sess.character.secondary_hand == Some(item_id) {
                            sess.character.secondary_hand = None;
                        }
                        sess.character.primary_hand = Some(item_id);
                    } else {
                        if sess.character.primary_hand == Some(item_id) {
                            sess.character.primary_hand = None;
                        }
                        sess.character.secondary_hand = Some(item_id);
                    }
                    (sess.character.primary_hand, sess.character.secondary_hand)
                };
                let equip_frame = self
                    .build_equip_sync(action.online_id, new_primary, new_secondary, world)?
                    .encode()?;
                for s in sessions.in_world().filter(relevant) {
                    out.push(game(s.peer_id, equip_frame.clone()));
                }
                send_done(out)
            }
            ScheduledActionKind::Unequip { item_id } => {
                let Some(sess) = sessions.get_mut(action.peer) else {
                    return Ok(());
                };
                let old = (sess.character.primary_hand, sess.character.secondary_hand);
                let clothing = Self::remove_worn(sess, item_id)?;
                if old.0 == Some(item_id) {
                    sess.character.primary_hand = None;
                }
                if old.1 == Some(item_id) {
                    sess.character.secondary_hand = None;
                }
                let new = (sess.character.primary_hand, sess.character.secondary_hand);
                if old == new && clothing.is_none() {
                    return send_reject(out);
                }
                let equip = self
                    .build_equip_sync(action.online_id, new.0, new.1, world)?
                    .encode()?;
                for s in sessions.in_world().filter(relevant) {
                    out.push(game(s.peer_id, equip.clone()));
                    if let Some(cf) = &clothing {
                        out.push(game(s.peer_id, cf.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::AttachHotbar {
                slot_index,
                attached,
            } => {
                if !self.commit_hotbar(action.peer, slot_index, attached, sessions, world, out)? {
                    return send_reject(out);
                }
                send_done(out)
            }
            ScheduledActionKind::WearClothing {
                item_id,
                body_location,
            } => {
                let Some(sess) = sessions.get_mut(action.peer) else {
                    return Ok(());
                };
                let before = (sess.character.primary_hand, sess.character.secondary_hand);
                let Some(clothing) = self.apply_wear(sess, world, item_id, &body_location)? else {
                    return send_reject(out);
                };
                let after = (sess.character.primary_hand, sess.character.secondary_hand);
                let equip = if before != after {
                    Some(
                        self.build_equip_sync(action.online_id, after.0, after.1, world)?
                            .encode()?,
                    )
                } else {
                    None
                };
                for s in sessions.in_world().filter(relevant) {
                    if let Some(eq) = &equip {
                        out.push(game(s.peer_id, eq.clone()));
                    }
                    out.push(game(s.peer_id, clothing.clone()));
                }
                send_done(out)
            }
            ScheduledActionKind::EatFood {
                item_id,
                percentage,
            } => {
                let owner_inv = ContainerKey::PlayerInventory(action.online_id);
                let Some(record) = world.get_item(item_id) else {
                    return send_reject(out);
                };
                if record.location != owner_inv {
                    return send_reject(out);
                }
                let full_type = record.full_type.clone();
                let condition = i32::from(record.condition);
                let Some(stats) = self.items.typed_stats(&full_type) else {
                    return send_reject(out);
                };

                let prev_frac = world.food_fraction(item_id);
                let pct = (percentage as f32).clamp(0.01, 1.0);
                let new_frac = (prev_frac - pct).max(0.0);
                let eaten_frac = (prev_frac - new_frac).max(0.0);

                // Update player hunger/thirst/nutrition on session and send 0x00A8 PlayerStats.
                let player_stats_frame = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    let hunger_delta = (stats.hunger_change / 100.0) * eaten_frac;
                    sess.character.eat(hunger_delta);
                    sess.character.thirst = (sess.character.thirst
                        + (stats.thirst_change / 100.0) * eaten_frac)
                        .clamp(0.0, 1.0);
                    sess.character.calories = (sess.character.calories
                        + stats.calories * eaten_frac)
                        .clamp(-2200.0, 3700.0);
                    sess.character.proteins = (sess.character.proteins
                        + stats.proteins * eaten_frac)
                        .clamp(-500.0, 1000.0);
                    sess.character.lipids =
                        (sess.character.lipids + stats.lipids * eaten_frac).clamp(-500.0, 1000.0);
                    sess.character.carbohydrates = (sess.character.carbohydrates
                        + stats.carbohydrates * eaten_frac)
                        .clamp(-500.0, 1000.0);
                    sess.character.unhappiness = (sess.character.unhappiness
                        + stats.unhappy_change * eaten_frac)
                        .clamp(0.0, 100.0);
                    sess.character.boredom = (sess.character.boredom
                        + stats.boredom_change * eaten_frac)
                        .clamp(0.0, 100.0);
                    sess.last_stats_tick = world.tick();
                    sess.player_stats_packet().encode()?
                };

                let owner_cid = ContainerId::PlayerInventory(action.online_id.0);
                let wire_item_id = item_id.0 as i32;
                if new_frac <= 0.01 {
                    if world
                        .delete_item(item_id, owner_inv, action.online_id)
                        .is_err()
                    {
                        return send_reject(out);
                    }
                    if let Some(session) = sessions.get_mut(action.peer) {
                        session.character.detach_item(item_id);
                    }
                    let del = SyncItemDeletePacket {
                        container: owner_cid,
                        item_ids: vec![wire_item_id],
                    }
                    .encode()?;
                    out.push(game(action.peer, del));
                } else {
                    world.set_food_fraction(item_id, new_frac);
                    let display_name = self.items.display_name(&full_type);
                    let item_stats = ItemStatsPacket {
                        container: owner_cid,
                        item_id: wire_item_id,
                        condition,
                        uses: 1,
                        used_delta: new_frac,
                        heat: 1.0,
                        food: Some(FoodItemStats {
                            hung_change: Some((stats.hunger_change / 100.0) * new_frac),
                            nutrition: Some([
                                stats.calories * new_frac,
                                stats.proteins * new_frac,
                                stats.lipids * new_frac,
                                stats.carbohydrates * new_frac,
                            ]),
                            thirst_change: (stats.thirst_change != 0.0)
                                .then_some((stats.thirst_change / 100.0) * new_frac),
                            unhappy_change: (stats.unhappy_change != 0.0)
                                .then_some(stats.unhappy_change * new_frac),
                            boredom_change: (stats.boredom_change != 0.0)
                                .then_some(stats.boredom_change * new_frac),
                            poison_power: stats.poison_power.clamp(0, i32::from(i8::MAX)) as i8,
                            base_hunger: Some(stats.hunger_change / 100.0),
                            display_name,
                            actual_weight_unmodded: (stats.weight * new_frac).max(0.01),
                        }),
                        wet_cooldown: None,
                    }
                    .encode()?;
                    out.push(game(action.peer, item_stats));
                }

                out.push(game(action.peer, player_stats_frame));
                send_done(out)
            }
        }
    }

    pub(super) fn cancel_action(&mut self, peer: PeerId, transaction_id: u8) {
        self.cancel_craft(peer, Some(transaction_id));
        if let Some(pos) = self
            .pending_actions
            .iter()
            .position(|a| a.peer == peer && a.transaction_id == transaction_id)
        {
            let removed = self.pending_actions.remove(pos);
            if let Some(id) = removed.reserved_item {
                self.reserved_items.remove(&id);
            }
        }
    }

    pub(super) fn handle_timed_action(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        if let &[transaction_id, 0, ..] = body {
            self.cancel_action(peer, transaction_id);
            self.cancel_construction(peer, Some(transaction_id));
            return Ok(self.cancel_house(peer, transaction_id)?);
        }
        let &[transaction_id, 1, _, _, ..] = body else {
            return Err(ProtocolError::InvalidField("timed action request").into());
        };
        let reply = |action| {
            NetTimedActionPacket {
                transaction_id,
                player_ref: actor.0,
                action,
            }
            .encode()
            .map(|frame| game(peer, frame))
        };
        let reject = || {
            debug!(peer_id = peer.0, transaction_id, "NetTimedAction Reject");
            Ok(vec![reply(TimedAction::Reject)?])
        };
        let request = match NetTimedActionPacket::decode(body) {
            Ok(request) => request,
            Err(ProtocolError::InvalidField(_)) => return reject(),
            Err(error) => return Err(error.into()),
        };
        if request.player_ref != 0 {
            return reject();
        }
        let Some(session_generation) = sessions.get(peer).map(|s| s.session_generation) else {
            return reject();
        };

        if self
            .pending_actions
            .iter()
            .any(|a| a.peer == peer && matches!(a.kind, ScheduledActionKind::Fitness(_)))
        {
            return reject();
        }
        if let TimedAction::Fitness {
            character_id,
            action,
        } = request.action
        {
            if character_id != actor.0 {
                return reject();
            }
            if self.craft_pending(peer)
                || self.house_pending_count(peer) > 0
                || self.pending_actions.iter().any(|a| a.peer == peer)
            {
                return reject();
            }
            let Some(s) = sessions.get(peer) else {
                return reject();
            };
            if s.online_id != actor {
                return reject();
            }
            let Some((active, duration_ms)) =
                super::fitness::FitnessSession::prepare(s, world, action, self.day_seconds)
            else {
                return reject();
            };
            let due_at = Instant::now() + active.delay();
            self.pending_actions.push(PendingTimedAction {
                peer,
                online_id: actor,
                session_generation,
                transaction_id,
                reserved_item: None,
                kind: ScheduledActionKind::Fitness(active),
                due_at,
            });
            return Ok(vec![reply(TimedAction::Accept {
                duration_ms: duration_ms as i64,
            })?]);
        }
        if let TimedAction::Handcraft(a) = &request.action {
            return self.start_craft(sessions, world, peer, actor, transaction_id, a);
        }
        if self.craft_pending(peer) || self.construction_pending(peer) {
            return reject();
        }
        if let TimedAction::House(action) = &request.action {
            return self.start_house(sessions, world, peer, actor, transaction_id, action.clone());
        }
        if self.house_pending_count(peer) > 0 {
            return reject();
        }
        if let TimedAction::Other { name, .. } = &request.action {
            if name == "ISWaitWhileGettingUp" {
                return Ok(vec![
                    reply(TimedAction::Accept { duration_ms: -1 })?,
                    reply(TimedAction::Done)?,
                ]);
            }
            debug!(peer_id = peer.0, name, "unsupported timed action");
            return reject();
        }

        if let TimedAction::OpenCloseDoor {
            character_id,
            square,
            object_index,
        } = request.action
        {
            if character_id != actor.0
                || !can_access(world, actor, ContainerKey::GroundSquare(square))
                || !within_reach(world, actor, ContainerKey::GroundSquare(square))
            {
                return reject();
            }
            let Some(base) = world.base_object_index(square, object_index as u8) else {
                return reject();
            };
            let Some(key) = world.door_for_object(square, base) else {
                return reject();
            };
            let Ok(result) = world.toggle_door_group(key, actor) else {
                return reject();
            };
            let parts: Vec<NetObjectRef> = result
                .garage_parts
                .into_iter()
                .map(|(sq, idx)| NetObjectRef {
                    square: sq,
                    object_index: world.wire_object_index(sq, idx as u8),
                })
                .collect();
            let sync =
                door_sync(world, result.primary_key, &result.primary_door, parts).encode()?;
            let mut out = vec![reply(TimedAction::Accept { duration_ms: 0 })?];
            for session in sessions.in_world() {
                if result
                    .notify_players
                    .binary_search(&session.online_id)
                    .is_ok()
                {
                    out.push(game(session.peer_id, sync.clone()));
                }
            }
            out.push(reply(TimedAction::Done)?);
            debug!(peer_id = peer.0, ?key, "ISOpenCloseDoor SyncIsoObject Done");
            return Ok(out);
        }

        if self
            .pending_actions
            .iter()
            .filter(|a| a.peer == peer)
            .count()
            + self.house_pending_count(peer)
            >= MAX_PENDING_ACTIONS_PER_PEER
        {
            return reject();
        }

        let owner_inv = ContainerKey::PlayerInventory(actor);
        let (duration_ms, reserved_item, kind) = match request.action {
            TimedAction::Forage(action) => {
                let Some(claim) = self.plan_forage(world, actor, session_generation, &action)
                else {
                    return reject();
                };
                if self.pending_actions.iter().any(|a| matches!(&a.kind, ScheduledActionKind::Forage(pending) if claim.same_resource(pending))) {
                    return reject();
                }
                (1000, None, ScheduledActionKind::Forage(claim))
            }
            TimedAction::Vehicle {
                character_id,
                action,
            } => {
                if character_id != actor.0 {
                    return reject();
                }
                let Some((duration_ms, plan)) = world.plan_vehicle_action(actor, &action) else {
                    return reject();
                };
                (duration_ms, None, ScheduledActionKind::Vehicle(plan))
            }
            TimedAction::Maintenance(a) => {
                let Some((duration_ms, reserved_item)) = self.plan_maintenance(world, actor, &a)
                else {
                    return reject();
                };
                if reserved_item.is_some_and(|id| !self.reserved_items.insert(id)) {
                    return reject();
                }
                (
                    duration_ms,
                    reserved_item,
                    ScheduledActionKind::Maintenance(a),
                )
            }
            TimedAction::ClothingExtra {
                character_id,
                item_container,
                item_id,
                extra,
            } => {
                let id = ItemId(item_id as u64);
                let Some(sess) = sessions.get(peer) else {
                    return reject();
                };
                if character_id != actor.0
                    || self.container_key(world, &item_container, actor) != Some(owner_inv)
                    || self.reserved_items.contains(&id)
                    || !self.can_clothing_extra(sess, world, id, &extra)
                {
                    return reject();
                }
                self.reserved_items.insert(id);
                let duration = if sess.character.worn_items.values().any(|(i, _)| *i == id) {
                    20
                } else {
                    1000
                };
                (
                    duration,
                    Some(id),
                    ScheduledActionKind::ClothingExtra { item_id: id, extra },
                )
            }
            TimedAction::Medical(med) => {
                let Some(plan) = self.plan_medical(sessions, world, actor, &med) else {
                    return reject();
                };
                let id = med.item.as_ref().map(|(_, id)| ItemId(*id as u64));
                if id.is_some_and(|id| !self.reserved_items.insert(id)) {
                    return reject();
                }
                (
                    plan.duration_ms,
                    id,
                    ScheduledActionKind::Medical {
                        action: med,
                        guard: (plan.patient_generation, plan.start),
                    },
                )
            }
            TimedAction::OpenCloseWindow {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let Some(base) = world.base_object_index(square, object_index as u8) else {
                    return reject();
                };
                let key = ObjectKey {
                    square,
                    object_index: base,
                };
                if world
                    .window_state(key)
                    .is_none_or(|w| w.perma_locked || w.destroyed)
                {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::OpenCloseWindow { key })
            }
            TimedAction::ToggleStove {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let Some(base) = world.base_object_index(square, object_index as u8) else {
                    return reject();
                };
                let key = ObjectKey {
                    square,
                    object_index: base,
                };
                if world.stove_state(key).is_none() {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::ToggleStove { key })
            }
            TimedAction::ToggleLight {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let Some(base) = world.base_object_index(square, object_index as u8) else {
                    return reject();
                };
                let key = ObjectKey {
                    square,
                    object_index: base,
                };
                if world.light_switch_state(key).is_none() {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::ToggleLight { key })
            }
            TimedAction::EquipWeapon {
                character_id,
                item_id,
                max_time_init,
                primary,
                two_hands,
                ..
            } => {
                let id = ItemId(item_id as u64);
                if character_id != actor.0
                    || self.reserved_items.contains(&id)
                    || world.get_item(id).is_none_or(|r| r.location != owner_inv)
                {
                    return reject();
                }
                self.reserved_items.insert(id);
                let dur = max_time_init
                    .map(|t| (t.saturating_mul(20)).clamp(250, 1000))
                    .unwrap_or(350);
                (
                    dur,
                    Some(id),
                    ScheduledActionKind::EquipWeapon {
                        item_id: id,
                        primary,
                        two_hands,
                    },
                )
            }
            TimedAction::Unequip {
                character_id,
                item_container,
                item_id,
                max_time_init,
                ..
            } => {
                let id = ItemId(item_id as u64);
                let Some(sess) = sessions.get(peer) else {
                    return reject();
                };
                if character_id != actor.0
                    || self.container_key(world, &item_container, actor) != Some(owner_inv)
                    || self.reserved_items.contains(&id)
                    || (self.wearable_slot(sess, world, id).is_none()
                        && world.get_item(id).is_none_or(|r| r.location != owner_inv))
                {
                    return reject();
                }
                let dur = max_time_init
                    .map(|t| (t.saturating_mul(20)).clamp(250, 1000))
                    .unwrap_or(300);
                self.reserved_items.insert(id);
                (dur, Some(id), ScheduledActionKind::Unequip { item_id: id })
            }
            TimedAction::AttachHotbar {
                character_id,
                item_container,
                item_id,
                slot,
                slot_index,
                slot_def,
            } => {
                let id = ItemId(item_id as u64);
                if character_id != actor.0
                    || self.container_key(world, &item_container, actor) != Some(owner_inv)
                    || self.reserved_items.contains(&id)
                {
                    return reject();
                }
                let Some(session) = sessions.get(peer) else {
                    return reject();
                };
                let Some(attached) =
                    self.hotbar_attachment(session, world, id, &slot, slot_index, &slot_def)
                else {
                    return reject();
                };
                self.reserved_items.insert(id);
                (
                    250,
                    Some(id),
                    ScheduledActionKind::AttachHotbar {
                        slot_index,
                        attached,
                    },
                )
            }
            TimedAction::WearClothing {
                character_id,
                item_container,
                item_id,
            } => {
                let id = ItemId(item_id as u64);
                let Some(sess) = sessions.get(peer) else {
                    return reject();
                };
                if character_id != actor.0
                    || self.container_key(world, &item_container, actor) != Some(owner_inv)
                    || self.reserved_items.contains(&id)
                {
                    return reject();
                }
                let Some(body_location) = self.wearable_slot(sess, world, id) else {
                    return reject();
                };
                self.reserved_items.insert(id);
                (
                    1000,
                    Some(id),
                    ScheduledActionKind::WearClothing {
                        item_id: id,
                        body_location,
                    },
                )
            }
            TimedAction::EatFood {
                character_id,
                item_id,
                percentage,
                ..
            } => {
                let id = ItemId(item_id as u64);
                let Some(record) = world.get_item(id) else {
                    return reject();
                };
                if character_id != actor.0
                    || record.location != owner_inv
                    || !self.items.is_food(&record.full_type)
                    || self.reserved_items.contains(&id)
                {
                    return reject();
                }
                let Some(stats) = self.items.typed_stats(&record.full_type) else {
                    return reject();
                };
                let dur = eat_duration_ms(&stats, percentage);
                self.reserved_items.insert(id);
                (
                    dur,
                    Some(id),
                    ScheduledActionKind::EatFood {
                        item_id: id,
                        percentage,
                    },
                )
            }
            _ => return reject(),
        };

        // Attach's Lua duration is -1; serverStart triggers attachConnect after 250ms.
        let wire_duration = if matches!(kind, ScheduledActionKind::AttachHotbar { .. }) {
            -1
        } else {
            duration_ms
        };
        let accept = reply(TimedAction::Accept {
            duration_ms: wire_duration,
        })?;
        self.pending_actions.push(PendingTimedAction {
            peer,
            online_id: actor,
            session_generation,
            transaction_id,
            reserved_item,
            kind,
            due_at: Instant::now() + Duration::from_millis(duration_ms as u64),
        });
        Ok(vec![accept])
    }
}
/// Matches Build 42.23 `ISEatFoodAction:getDuration()` ticks × `20 ms/tick`.
fn eat_duration_ms(stats: &ItemTypedStats, percentage: f64) -> i64 {
    let pct = percentage.clamp(0.0, 1.0);
    let mut consumed = (f64::from(stats.hunger_change) * pct).abs();
    let mut eating_loop: i64 = if consumed >= 80.0 {
        3
    } else if consumed >= 30.0 {
        2
    } else {
        1
    };
    let mut timer_for_one: i64 = 232;
    if stats
        .custom_context_menu
        .as_deref()
        .is_some_and(|menu| menu.eq_ignore_ascii_case("Drink"))
    {
        consumed = (f64::from(stats.thirst_change) * pct).abs();
        timer_for_one = 171;
        if consumed >= 6.0 {
            eating_loop = 3;
        } else if consumed >= 3.0 {
            eating_loop = 2;
        }
    }
    let mut max_time = timer_for_one * eating_loop;
    if consumed == 0.0 {
        max_time = 460;
    }
    if stats.eat_time > 0 {
        max_time = i64::from(stats.eat_time);
    }
    if stats
        .eat_type
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("popcan"))
    {
        max_time = 160;
    }
    max_time.saturating_mul(20)
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_formats::ItemCatalog;

    fn stats_for(script_body: &str) -> ItemTypedStats {
        let mut catalog = ItemCatalog::new();
        catalog
            .ingest_script_str(&format!(
                "module Base {{ item Probe {{ ItemType = base:food, {script_body} }} }}"
            ))
            .unwrap();
        catalog.get("Base.Probe").unwrap().typed_stats()
    }

    #[test]
    fn eat_duration_matches_vanilla_is_eat_food_action() {
        // Regular food loops: < 30 -> 4,640 ms; >= 30 -> 9,280 ms; >= 80 -> 13,920 ms.
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -16,"), 1.0),
            4_640
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -16,"), 0.5),
            4_640
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -30,"), 1.0),
            9_280
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -60,"), 0.5),
            9_280
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -60,"), 0.25),
            4_640
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -80,"), 1.0),
            13_920
        );

        // Drinks: 171 * loop * 20 ms -> 3,420 / 6,840 / 10,260 ms.
        assert_eq!(
            eat_duration_ms(
                &stats_for("CustomContextMenu = Drink, ThirstChange = -2,"),
                1.0
            ),
            3_420
        );
        assert_eq!(
            eat_duration_ms(
                &stats_for("CustomContextMenu = Drink, ThirstChange = -3,"),
                1.0
            ),
            6_840
        );
        assert_eq!(
            eat_duration_ms(
                &stats_for("CustomContextMenu = Drink, ThirstChange = -6,"),
                1.0
            ),
            10_260
        );

        // Zero-hunger items (e.g. cigarettes): 460 * 20 = 9,200 ms.
        assert_eq!(eat_duration_ms(&stats_for("HungerChange = 0,"), 1.0), 9_200);

        // Explicit script EatTime > 0 overrides maxTime.
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -16, EatTime = 460,"), 1.0),
            9_200
        );
        assert_eq!(
            eat_duration_ms(&stats_for("HungerChange = -80, Eattime = 920,"), 1.0),
            18_400
        );

        // Popcan overrides EatTime and loop duration to 160 * 20 = 3,200 ms.
        assert_eq!(
            eat_duration_ms(
                &stats_for(
                    "CustomContextMenu = Drink, ThirstChange = -15, EatType = popcan, EatTime = 460,"
                ),
                1.0
            ),
            3_200
        );
        assert_eq!(
            eat_duration_ms(
                &stats_for("CustomContextMenu = Drink, ThirstChange = -15, EatType = Popcan,"),
                1.0
            ),
            3_200
        );
    }
}
