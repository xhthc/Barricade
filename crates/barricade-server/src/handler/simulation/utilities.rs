//! World clock, utility actions and infection ticks run on the game thread.
use super::{ProtocolHandler, ServerCommand, can_access, game, within_reach};
use crate::session::{SessionManager, SessionState};
use crate::world::{
    ContainerKey, ItemId, ObjectKey, WorldState, life::Generator, vehicle_authority::VehicleNoise,
};
use MaintenanceKind as K;
use barricade_core::OnlineId;
use barricade_protocol::{ProtocolError, packets::*};

fn utility_target(kind: &K) -> Option<HouseTarget> {
    match kind {
        K::Plug { target, .. } | K::Activate { target, .. } | K::Refuel { target, .. } => {
            Some(*target)
        }
        _ => None,
    }
}
fn broadcast(
    sessions: &SessionManager,
    world: &WorldState,
    key: ObjectKey,
    state: Generator,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let frame = generator_sync(world, key, state).encode()?;
    super::broadcast(sessions, world, key.square, frame, out);
    Ok(())
}

pub(super) fn generator_sync(
    world: &WorldState,
    key: ObjectKey,
    state: Generator,
) -> SyncIsoObject {
    SyncIsoObject::Generator {
        square: key.square,
        object_index: world.wire_object_index(key.square, key.object_index),
        fuel: state.fuel,
        condition: state.condition,
        activated: state.active,
        connected: state.connected,
    }
}
impl ProtocolHandler {
    fn utility_at(
        &self,
        world: &WorldState,
        actor: OnlineId,
        action: &K,
    ) -> Option<(ObjectKey, Generator)> {
        let t = utility_target(action)?;
        let k = ContainerKey::GroundSquare(t.square);
        if !within_reach(world, actor, k) || !can_access(world, actor, k) {
            return None;
        }
        let key = ObjectKey {
            square: t.square,
            object_index: world.base_object_index(t.square, u8::try_from(t.object_index).ok()?)?,
        };
        if key.object_index > 127 {
            return None;
        }
        let state = world.generator(key).or_else(|| {
            self.chunks
                .map_object_at(key)
                .filter(|o| o.class == 22)
                .map(|_| Generator::default())
        })?;
        Some((key, state))
    }
    pub(super) fn plan_utility(
        &self,
        world: &WorldState,
        actor: OnlineId,
        a: &K,
    ) -> Option<(i64, Option<ItemId>)> {
        let (_, g) = self.utility_at(world, actor, a)?;
        match a {
            K::Plug { on, .. } if *on != g.connected => Some((6000, None)),
            K::Activate { on, .. }
                if *on != g.active
                    && (!*on || (g.connected && g.fuel > 0.0 && g.condition > 0)) =>
            {
                Some((600, None))
            }
            K::Refuel { petrol, .. } if g.fuel < 10.0 => {
                let id = ItemId(u64::try_from(petrol.item_id).ok()?);
                let r = world.get_item(id)?;
                let k = ContainerKey::PlayerInventory(actor);
                if self.container_key(world, &petrol.container, actor) != Some(k)
                    || r.location != k
                    || r.full_type != "Base.PetrolCan"
                {
                    return None;
                }
                let amount = world.petrol(id);
                (amount > 0.).then_some((((70. + amount * 50.) * 20.) as i64, Some(id)))
            }
            _ => None,
        }
    }
    pub(super) fn commit_utility(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        a: &K,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some((_, item)) = self.plan_utility(world, actor, a) else {
            return Ok(false);
        };
        let Some((key, mut g)) = self.utility_at(world, actor, a) else {
            return Ok(false);
        };
        match a {
            K::Plug { on, .. } => {
                g.connected = *on;
                if !on {
                    g.active = false;
                }
            }
            K::Activate { on, .. } => {
                g.active = *on;
                g.last_hour = world.current_hour();
            }
            K::Refuel { petrol, .. } => {
                let Some(id) = item else { return Ok(false) };
                let Some(peer) = world.player(actor).map(|p| p.peer_id) else {
                    return Ok(false);
                };
                let Some(s) = sessions.get(peer) else {
                    return Ok(false);
                };
                if ![s.character.primary_hand, s.character.secondary_hand].contains(&Some(id)) {
                    return Ok(false);
                }
                let amount = world.petrol(id);
                let transferred = (10.0 - g.fuel).min(amount);
                let Some(rec) = world.get_item(id) else {
                    return Ok(false);
                };
                let pkt = SyncItemFieldsPacket::plain(
                    actor.0,
                    ContainerId::PlayerInventory(actor.0),
                    petrol.item_id,
                    rec.condition.into(),
                    self.items.item_weight(&rec.full_type),
                );
                let frame = pkt.encode_petrol(10., amount - transferred)?;
                world.set_petrol(id, amount - transferred);
                g.fuel += transferred;
                out.push(game(peer, frame));
            }
            _ => return Ok(false),
        }
        world.update_generator(key, g);
        broadcast(sessions, world, key, g, out)?;
        Ok(true)
    }
    pub(super) fn tick_world_life(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        if !world.advance_life(self.tick_rate_hz, self.day_seconds) {
            return;
        }
        let tick = world.tick().0;
        let hz = u64::from(self.tick_rate_hz.max(1));
        if !tick.is_multiple_of(hz) {
            return;
        }
        let mut vehicle_updates = world.purge_vehicle_occupants();
        vehicle_updates.extend(world.tick_vehicle_resources(self.day_seconds));
        for (id, mask) in vehicle_updates {
            match self.sync_vehicle_control(sessions, world, id, mask) {
                Ok(updates) => out.extend(updates),
                Err(err) => tracing::warn!(%err, "vehicle resource sync"),
            }
        }
        for v in world
            .vehicles()
            .filter(|v| v.lightbar[1] != 0 && v.battery > 0.0 && world.vehicles_enabled())
        {
            if let Err(err) = self.vehicle_noise(world, v.square(), VehicleNoise::Siren, out) {
                tracing::warn!(%err, "siren sound");
            }
        }
        let clock = world.clock_packet().encode();
        let climate = tick
            .is_multiple_of(10 * hz)
            .then(|| world.climate_packet().encode());
        for s in sessions.in_world() {
            if let Ok(ref f) = clock {
                out.push(game(s.peer_id, f.clone()))
            }
            if let Some(Ok(ref f)) = climate {
                out.push(game(s.peer_id, f.clone()))
            }
        }
        for (key, next) in world.advance_generators() {
            if let Err(err) = broadcast(sessions, world, key, next, out) {
                tracing::warn!(%err,"generator sync");
            }
        }
        if let Err(err) = self.infection_tick(sessions, world, out) {
            tracing::warn!(%err,"infection sync");
        }
    }
    fn infection_tick(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let (_, transmission) = world.zombie_attack_settings();
        let mut deaths = Vec::new();
        if transmission != 4 {
            for s in sessions
                .iter_mut()
                .filter(|s| s.state == SessionState::InWorld && !s.character.dead)
            {
                let Some(user) = s.username.as_ref().map(|n| n.to_ascii_lowercase()) else {
                    continue;
                };
                let id = s.online_id;
                let modifier = match &s.appearance {
                    Some(p) if p.has_trait("pronetoillness") => 0.75,
                    Some(p) if p.has_trait("resilient") => 1.25,
                    _ => 1.,
                };
                let Some((inf, p)) =
                    world.infection(user, s.parts.iter().any(|part| part.infected), modifier)
                else {
                    continue;
                };
                let mut stats = s.player_stats_packet();
                stats.infection_time = inf.onset as f32;
                stats.infection_mortality_duration = inf.duration as f32;
                stats.stats[23] = 100.0 * p;
                stats.stats[16] = stats.stats[16].max(p);
                stats.stats[18] = stats.stats[18].max(37.0 + 2.5 * p);
                s.body_stats = Some(stats.clone());
                out.push(game(s.peer_id, stats.encode()?));
                let cap = 100.0 * (1.0 - p.powi(4));
                let hp = world.player_health(id).unwrap_or_default();
                if !s.god_mode() && cap <= 99.0 && hp > cap {
                    let damage = (hp - cap).max(0.0);
                    if let Ok(body) = s.take_damage(world, damage) {
                        crate::combat::general_damage(&mut s.parts, damage);
                        deaths.push((id, body));
                    }
                }
            }
        }
        for (id, body) in deaths {
            self.player_damage(sessions, world, id, CharacterId::Unknown, body, out)?;
        }
        self.advance_reanimation(sessions, world, out)
    }

    fn advance_reanimation(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let Some(zombies) = &mut self.zombies else {
            return Ok(());
        };
        let due: Vec<_> = world.due_reanimations().collect();
        for body_id in due {
            let Some(body) = world.corpse(body_id).filter(|b| b.static_moving_index >= 0) else {
                continue;
            };
            let ContainerKey::DeadBody { square, .. } = body.key() else {
                continue;
            };
            let packet = RemoveCorpseFromMapPacket {
                body_id,
                character: CharacterId::Player(body.former_online_id),
            }
            .encode()?;
            if !zombies.reanimate(body_id, body.pos, body.pose.outfit_id) {
                break;
            }
            world.lift_body(body_id);
            super::broadcast(sessions, world, square, packet, out);
        }
        Ok(())
    }
}
