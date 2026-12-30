//! Wave 2 actions keep all material/tool reservations for the lifetime of the action.
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use barricade_core::{OnlineId, PeerId};
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{
    HouseAction, HouseActionKind, NetTimedActionPacket, TimedAction,
};

use super::curtains::CurtainPlan;
use super::survival::{SurvivalAction, SurvivalTick};
use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::session::{SessionManager, SessionState};
use crate::world::{ItemId, ObjectKey, WorldState};

const MAX_PENDING: usize = 8;

enum ActiveHouse {
    Curtain(CurtainPlan),
    Building(HouseActionKind, (ObjectKey, bool)),
    Chopping(HouseActionKind, (ObjectKey, bool)),
    Survival(SurvivalAction),
}

pub(super) struct PendingHouse {
    peer: PeerId,
    actor: OnlineId,
    generation: u64,
    transaction_id: u8,
    reserved: Vec<ItemId>,
    due_at: Instant,
    active: ActiveHouse,
}

impl PendingHouse {
    fn reply(&self, action: TimedAction) -> Result<ServerCommand, ProtocolError> {
        Ok(game(
            self.peer,
            NetTimedActionPacket {
                transaction_id: self.transaction_id,
                player_ref: self.actor.0,
                action,
            }
            .encode()?,
        ))
    }
}

impl ProtocolHandler {
    pub(super) fn house_pending_count(&self, peer: PeerId) -> usize {
        self.pending_house.iter().filter(|a| a.peer == peer).count()
    }

    pub(super) fn start_house(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        transaction_id: u8,
        action: HouseAction,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let reply = |action| -> Result<Vec<ServerCommand>, DispatchError> {
            Ok(vec![game(
                peer,
                NetTimedActionPacket {
                    transaction_id,
                    player_ref: actor.0,
                    action,
                }
                .encode()?,
            )])
        };
        let reject = || reply(TimedAction::Reject);
        let Some(session) = sessions.get(peer).filter(|s| {
            s.state == SessionState::InWorld && !s.character.dead && s.online_id == actor
        }) else {
            return reject();
        };
        if action.character_id != actor.0
            || self
                .pending_actions
                .iter()
                .filter(|a| a.peer == peer)
                .count()
                + self.house_pending_count(peer)
                >= MAX_PENDING
            || self
                .pending_actions
                .iter()
                .any(|a| a.peer == peer && a.transaction_id == transaction_id)
            || self
                .pending_house
                .iter()
                .any(|a| a.peer == peer && a.transaction_id == transaction_id)
        {
            return reject();
        }
        let (wire_duration, delay, reserved, active) = match &action.kind {
            HouseActionKind::OpenCloseCurtain(_)
            | HouseActionKind::AddSheet(_)
            | HouseActionKind::RemoveSheet(_)
            | HouseActionKind::AddSheetRope { .. }
            | HouseActionKind::RemoveSheetRope(_) => {
                let Some(plan) = self.plan_curtain(world, actor, &action.kind) else {
                    return reject();
                };
                let duration = plan.duration_ms();
                (
                    duration,
                    Duration::from_millis(duration.max(0) as u64),
                    plan.materials().to_vec(),
                    ActiveHouse::Curtain(plan),
                )
            }
            HouseActionKind::Barricade { .. }
            | HouseActionKind::Unbarricade(_)
            | HouseActionKind::ChopTree(_) => {
                let Some(duration) = self.barricade_duration(session, world, &action.kind) else {
                    return reject();
                };
                let Some(reserved) = self.barricade_materials(session, world, &action.kind) else {
                    return reject();
                };
                let Some(guard) = self.barricade_guard(session, world, &action.kind) else {
                    return reject();
                };
                if matches!(action.kind, HouseActionKind::ChopTree(_)) {
                    (
                        -1,
                        Duration::from_millis(1500),
                        reserved,
                        ActiveHouse::Chopping(action.kind, guard),
                    )
                } else {
                    (
                        duration,
                        Duration::from_millis(duration.max(0) as u64),
                        reserved,
                        ActiveHouse::Building(action.kind, guard),
                    )
                }
            }
            _ => {
                let Some(plan) = self.plan_survival(sessions, world, actor, &action) else {
                    return reject();
                };
                (
                    plan.wire_duration_ms,
                    plan.first_delay,
                    plan.reserved_items,
                    ActiveHouse::Survival(plan.active),
                )
            }
        };
        // The stock action queue runs one active action per avatar. Reject overlapping
        // house plans to prevent a revalidation consuming another plan's reserved material.
        if self.house_pending_count(peer) > 0 || self.pending_actions.iter().any(|a| a.peer == peer)
        {
            return reject();
        }
        if let ActiveHouse::Survival(rest) = &active
            && let Some(target) = rest.rest_target()
            && self.pending_house.iter().any(|a| matches!(&a.active, ActiveHouse::Survival(s) if s.rest_target() == Some(target))) {
            return reject();
        }
        let reserved: Vec<_> = reserved
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if reserved.len() > 256
            || reserved.iter().any(|id| self.reserved_items.contains(id))
            || !(-1..=600_000).contains(&wire_duration)
        {
            return reject();
        }
        let result = reply(TimedAction::Accept {
            duration_ms: wire_duration,
        })?;
        self.reserved_items.extend(reserved.iter().copied());
        self.pending_house.push(PendingHouse {
            peer,
            actor,
            generation: session.session_generation,
            transaction_id,
            reserved,
            due_at: Instant::now() + delay,
            active,
        });
        Ok(result)
    }

    fn release_house(&mut self, action: &PendingHouse) {
        for id in &action.reserved {
            self.reserved_items.remove(id);
        }
    }

    pub(super) fn cancel_house(
        &mut self,
        peer: PeerId,
        transaction_id: u8,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let Some(index) = self
            .pending_house
            .iter()
            .position(|a| a.peer == peer && a.transaction_id == transaction_id)
        else {
            return Ok(Vec::new());
        };
        let action = self.pending_house.remove(index);
        self.release_house(&action);
        if let ActiveHouse::Survival(active) = &action.active
            && let Some(frame) = self.end_survival(action.actor, active)?
        {
            return Ok(vec![game(peer, frame)]);
        }
        Ok(Vec::new())
    }

    pub(super) fn disconnect_house(&mut self, peer: PeerId) {
        let removed: Vec<_> = self
            .pending_house
            .extract_if(.., |a| a.peer == peer)
            .collect();
        for action in removed {
            self.release_house(&action);
        }
    }

    fn tick_house(
        &self,
        action: &mut PendingHouse,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<SurvivalTick, ProtocolError> {
        if !sessions.get(action.peer).is_some_and(|s| {
            s.state == SessionState::InWorld
                && !s.character.dead
                && s.online_id == action.actor
                && s.session_generation == action.generation
        }) {
            return Ok(SurvivalTick::Reject);
        }
        if let ActiveHouse::Building(kind, guard) | ActiveHouse::Chopping(kind, guard) =
            &action.active
        {
            let Some(session) = sessions.get(action.peer) else {
                return Ok(SurvivalTick::Reject);
            };
            if self.barricade_guard(session, world, kind) != Some(*guard) {
                return Ok(SurvivalTick::Reject);
            }
            let Some(items) = self.barricade_materials(session, world, kind) else {
                return Ok(SurvivalTick::Reject);
            };
            let current: Vec<_> = items
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if current != action.reserved {
                return Ok(SurvivalTick::Reject);
            }
        }
        match &mut action.active {
            ActiveHouse::Curtain(plan) => self
                .commit_curtain(sessions, world, action.actor, plan, out)
                .map(|ok| {
                    if ok {
                        SurvivalTick::Done
                    } else {
                        SurvivalTick::Reject
                    }
                }),
            ActiveHouse::Building(kind, _) => self
                .apply_barricade(sessions, world, action.peer, kind, out)
                .map(|ok| {
                    if ok {
                        SurvivalTick::Done
                    } else {
                        SurvivalTick::Reject
                    }
                }),
            ActiveHouse::Chopping(kind, _) => self
                .chop_tick(sessions, world, action.peer, kind, out)
                .map(|ok| match ok {
                    Some(true) => SurvivalTick::Done,
                    Some(false) => SurvivalTick::Continue(Duration::from_millis(1500)),
                    None => SurvivalTick::Reject,
                }),
            ActiveHouse::Survival(active) => {
                self.tick_survival(sessions, world, action.actor, active, out)
            }
        }
    }

    pub(super) fn poll_house(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        let due: Vec<_> = self
            .pending_house
            .extract_if(.., |a| a.due_at <= now)
            .collect();
        for mut action in due {
            let result = self.tick_house(&mut action, sessions, world, out);
            if let Ok(SurvivalTick::Continue(delay)) = result {
                action.due_at = now + delay.max(Duration::from_millis(1));
                self.pending_house.push(action);
                continue;
            }
            self.release_house(&action);
            let accepted = matches!(result, Ok(SurvivalTick::Done));
            if let Err(error) = result {
                tracing::warn!(%error, "house action failed");
            }
            if sessions.get(action.peer).is_some_and(|s| {
                s.session_generation == action.generation && s.online_id == action.actor
            }) && let Ok(reply) = action.reply(if accepted {
                TimedAction::Done
            } else {
                TimedAction::Reject
            }) {
                out.push(reply);
            }
        }
    }
}
