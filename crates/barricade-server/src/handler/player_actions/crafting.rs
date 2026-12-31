//! Server-owned handcraft transactions. Reserve every input, including reusable tools.
#[path = "craft/commit.rs"]
mod commit;
#[path = "craft/oven.rs"]
mod oven;
#[path = "craft/plan.rs"]
mod plan;
#[path = "craft/rules.rs"]
mod rules;
#[cfg(test)]
#[path = "craft/tests.rs"]
mod tests;
use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::ServerError;
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};
use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};
use plan::Plan;
use rules::Recipes;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) struct CraftingState {
    recipes: Recipes,
    pending: BTreeMap<PeerId, Pending>,
    last_heat: Option<Instant>,
}
impl CraftingState {
    pub(super) fn load(root: Option<&Path>) -> Result<Self, ServerError> {
        Ok(Self {
            recipes: Recipes::load(root)?,
            pending: BTreeMap::new(),
            last_heat: None,
        })
    }
}
struct Pending {
    tx: u8,
    actor: OnlineId,
    generation: u64,
    request: HandcraftAction,
    plan: Plan,
    due: Instant,
    guard: Option<WorldPos>,
}
fn feedback(
    tx: u8,
    actor: OnlineId,
    action: TimedAction,
) -> Result<GamePacketFrame, ProtocolError> {
    NetTimedActionPacket {
        transaction_id: tx,
        player_ref: actor.0,
        action,
    }
    .encode()
}
impl ProtocolHandler {
    pub(super) fn craft_pending(&self, peer: PeerId) -> bool {
        self.crafting.pending.contains_key(&peer)
    }
    pub(super) fn cancel_craft(&mut self, peer: PeerId, tx: Option<u8>) {
        if self
            .crafting
            .pending
            .get(&peer)
            .is_some_and(|p| tx.is_none_or(|t| t == p.tx))
            && let Some(p) = self.crafting.pending.remove(&peer)
        {
            for item in p.plan.inputs {
                self.reserved_items.remove(&item.id);
            }
        }
    }
    pub(super) fn start_craft(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        tx: u8,
        request: &HandcraftAction,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let reject = || Ok(vec![game(peer, feedback(tx, actor, TimedAction::Reject)?)]);
        let Some(s) = sessions.get(peer) else {
            return reject();
        };
        if s.online_id != actor
            || s.state != SessionState::InWorld
            || s.character.dead
            || self.craft_pending(peer)
            || self.house_pending_count(peer) > 0
            || self.pending_actions.iter().any(|a| a.peer == peer)
        {
            return reject();
        }
        let Some(plan) = self.prepare_craft(world, s, request) else {
            return reject();
        };
        if plan
            .inputs
            .iter()
            .any(|i| self.reserved_items.contains(&i.id))
        {
            return reject();
        }
        let reply = feedback(
            tx,
            actor,
            TimedAction::Accept {
                duration_ms: plan.ms as i64,
            },
        )?;
        let guard = if plan.walking {
            None
        } else {
            let Some(p) = world.player(actor) else {
                return reject();
            };
            Some(p.pos)
        };
        self.reserved_items.extend(plan.inputs.iter().map(|i| i.id));
        self.crafting.pending.insert(
            peer,
            Pending {
                tx,
                actor,
                generation: s.session_generation,
                request: request.clone(),
                due: Instant::now() + Duration::from_millis(plan.ms),
                plan,
                guard,
            },
        );
        Ok(vec![game(peer, reply)])
    }
    pub(super) fn poll_crafting(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        let peers = self
            .crafting
            .pending
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|(&peer, _)| peer)
            .collect::<Vec<_>>();
        for peer in peers {
            let Some(p) = self.crafting.pending.remove(&peer) else {
                continue;
            };
            for i in &p.plan.inputs {
                self.reserved_items.remove(&i.id);
            }
            let Some(s) = sessions.get(peer) else {
                continue;
            };
            if s.session_generation != p.generation
                || s.online_id != p.actor
                || s.state != SessionState::InWorld
            {
                continue;
            }
            let unmoved = p
                .guard
                .is_none_or(|start| world.player(p.actor).is_some_and(|s| s.pos == start));
            let valid = !s.character.dead
                && unmoved
                && self
                    .prepare_craft(world, s, &p.request)
                    .is_some_and(|new| p.plan == new);
            let done = valid
                && self
                    .finish_craft(&p, world, sessions, peer, out)
                    .unwrap_or_else(|e| {
                        tracing::warn!(%e,"cannot commit handcraft");
                        false
                    });
            if let Ok(frame) = feedback(
                p.tx,
                p.actor,
                if done {
                    TimedAction::Done
                } else {
                    TimedAction::Reject
                },
            ) {
                out.push(game(peer, frame));
            }
        }
    }
}
