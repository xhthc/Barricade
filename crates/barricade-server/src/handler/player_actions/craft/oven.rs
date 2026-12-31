use super::{ContainerId, ProtocolHandler, ServerCommand, SessionManager, WorldState, game};
use barricade_protocol::packets::SyncIsoObject;
use std::time::{Duration, Instant};

impl ProtocolHandler {
    pub(in crate::handler) fn poll_cooking(
        &mut self,
        now: Instant,
        sessions: &SessionManager,
        w: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        let Some(last) = self.crafting.last_heat else {
            self.crafting.last_heat = Some(now);
            return;
        };
        let dt = now.saturating_duration_since(last);
        if dt < Duration::from_secs(1) {
            return;
        }
        self.crafting.last_heat = Some(now);
        // Keep a delayed server tick bounded. Cooking stops when the server is stopped.
        let dt = dt.as_secs_f32().min(60.0);
        let updates = w.step_cooking(
            self.items.catalog(),
            dt,
            dt * 86400. / self.day_seconds.max(1) as f32,
        );
        for (k, s) in updates.ovens {
            if let Ok(f) = (SyncIsoObject::Stove {
                square: k.square,
                object_index: w.wire_object_index(k.square, k.object_index),
                activated: s.activated,
                seconds_timer: s.seconds_timer,
                max_temperature: s.max_temperature,
            })
            .encode()
                && let Some(ids) = w.subscribers_for_chunk(k.square.chunk_coord())
            {
                for peer in sessions.in_world().filter(|p| ids.contains(&p.online_id)) {
                    out.push(game(peer.peer_id, f.clone()));
                }
            }
        }
        for (k, id) in updates.items {
            let Some(ids) = w.subscribers_for_chunk(k.square.chunk_coord()) else {
                continue;
            };
            let cid = ContainerId::ObjectContainer {
                square: k.square,
                object_index: w.wire_object_index(k.square, k.object_index),
                container_index: 0,
            };
            let Some(r) = w.get_item(id) else {
                continue;
            };
            let frame = if let Some((cap, left)) = crate::handler::survival::bottle(w, r) {
                super::commit::water_stats(w, cid, r, cap, left).map(Some)
            } else {
                self.craft_food_stats(w, cid, id, w.food_fraction(id))
            };
            if let Ok(Some(f)) = frame {
                for peer in sessions.in_world().filter(|p| ids.contains(&p.online_id)) {
                    out.push(game(peer.peer_id, f.clone()));
                }
            }
        }
    }
}
