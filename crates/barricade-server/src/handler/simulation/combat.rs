use std::collections::HashSet;
#[path = "corpse_views.rs"]
mod corpse_views;
#[path = "combat_sounds.rs"]
mod sounds;
pub(super) use corpse_views::CorpseViews;
use corpse_views::saved_body_frame;

use barricade_core::{ChunkCoord, OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};

use super::{DispatchError, ProtocolHandler, ServerCommand, door_sync, game, player_relevant};
use crate::combat::{self, Attack};
use crate::session::SessionManager;
use crate::world::{ContainerKey, CorpsePose, ItemId, ObjectKey, WorldState};
use crate::zombies::ZombieId;

fn object_key(object: Thumpable) -> Option<ObjectKey> {
    let [x, y, z] = object.position;
    let square = SquareCoord {
        x: x.floor() as i32,
        y: y.floor() as i32,
        z: z.floor() as i8,
    };
    (SquareCoord::is_valid_z(square.z) && object.object_index <= i32::from(i8::MAX)).then_some(
        ObjectKey {
            square,
            object_index: u8::try_from(object.object_index).ok()?,
        },
    )
}

fn base_key(world: &WorldState, object: Thumpable) -> Option<ObjectKey> {
    let mut key = object_key(object)?;
    key.object_index = world.base_object_index(key.square, key.object_index)?;
    Some(key)
}

use super::broadcast;

fn object_updates(
    sessions: &SessionManager,
    world: &WorldState,
    mut changed: Vec<ObjectKey>,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    changed.sort_unstable();
    changed.dedup();
    let (mut removed, changed): (Vec<_>, Vec<_>) = changed.into_iter().partition(|key| {
        world
            .door_for_object(key.square, key.object_index)
            .and_then(|k| world.door_state(k))
            .is_some_and(|door| door.destroyed())
    });
    let mut previous = None;
    let mut lower = 0;
    let mut indices = Vec::with_capacity(removed.len());
    for key in &removed {
        if previous != Some(key.square) {
            lower = 0;
            previous = Some(key.square);
        }
        // Project into the square BEFORE this batch, not after its other removals.
        indices.push(world.wire_object_index(key.square, key.object_index) + lower);
        lower += 1;
    }
    for (key, index) in removed.drain(..).zip(indices).rev() {
        object_update(sessions, world, key, index, out)?;
    }
    for key in changed {
        object_update(
            sessions,
            world,
            key,
            world.wire_object_index(key.square, key.object_index),
            out,
        )?;
    }
    Ok(())
}

fn object_update(
    sessions: &SessionManager,
    world: &WorldState,
    key: ObjectKey,
    removal_index: i16,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let square = key.square;
    if let Some(win) = world.window_state(key) {
        let frame = SyncIsoObject::Window {
            square,
            object_index: world.wire_object_index(square, key.object_index),
            open: win.is_open,
            destroyed: win.destroyed,
            locked: win.is_locked,
            perma_locked: win.perma_locked,
            glass_removed: win.glass_removed,
            health: win.health,
        }
        .encode()?;
        broadcast(sessions, world, square, frame, out);
        if win.destroyed {
            broadcast(
                sessions,
                world,
                square,
                AddBrokenGlassPacket { square }.encode()?,
                out,
            );
        }
    } else if let Some(k) = world.door_for_object(square, key.object_index)
        && let Some(door) = world.door_state(k)
    {
        let frame = if door.destroyed() {
            RemoveItemFromSquarePacket {
                square,
                object_index: removal_index,
            }
            .encode()?
        } else {
            door_sync(world, k, door, Vec::new()).encode()?
        };
        broadcast(sessions, world, square, frame, out);
    }
    Ok(())
}

impl ProtocolHandler {
    pub(super) fn bleed_players(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        now: u64,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let mut updates = Vec::new();
        let mut wounds = Vec::new();
        let mut bandages = Vec::new();
        for s in sessions.iter_mut().filter(|s| {
            s.state == crate::session::SessionState::InWorld
                && !s.character.dead
                && !s.god_mode()
                && s.next_bleed_ms
                    .map_or(now >= s.next_body_ms, |due| now >= due)
        }) {
            s.next_body_ms = now.saturating_add(1000);
            let before_stats = s.player_stats_packet();
            let before = s.parts.clone();
            super::fitness::tick_fitness(s, world, out)?;
            if s.next_bleed_ms.is_none()
                && before_stats.stats[12] <= 0.0
                && before_stats.pain_reduction <= 0.0
                && s.character.survival.effects.pain_time() <= 0.0
                && !s.parts.iter().any(BodyPartState::needs_wound_tick)
            {
                continue;
            }
            if let Ok(death) = combat::bleed(world, s, now, self.day_seconds) {
                let mut changed = false;
                for (i, (prior, p)) in before.iter().zip(&s.parts).enumerate() {
                    let mask = p.wound_tick_mask(prior);
                    if mask != 0 {
                        changed = true;
                        wounds.push((s.online_id, p.sync_treatment(s.online_id, i as u8, mask)?));
                    }
                }
                if before
                    .iter()
                    .zip(&s.parts)
                    .any(|(a, b)| b.bandage_model_changed(a))
                {
                    bandages.push((s.online_id, Self::clothing_frame(s, &s.parts)?));
                }
                if death.is_some()
                    || changed
                    || before
                        .iter()
                        .zip(&s.parts)
                        .any(|(a, b)| a.health != b.health)
                {
                    updates.push((s.online_id, death));
                }
                let after_stats = s.player_stats_packet();
                if before_stats.stats[12] != after_stats.stats[12]
                    || before_stats.pain_reduction != after_stats.pain_reduction
                {
                    out.push(game(s.peer_id, after_stats.encode()?));
                }
            }
        }
        for (victim, wound) in wounds {
            for viewer in sessions
                .in_world()
                .filter(|s| s.online_id == victim || player_relevant(world, s.online_id, victim))
            {
                out.push(game(viewer.peer_id, wound.clone()));
            }
        }
        for (victim, frame) in bandages {
            for viewer in sessions
                .in_world()
                .filter(|s| s.online_id == victim || player_relevant(world, s.online_id, victim))
            {
                out.push(game(viewer.peer_id, frame.clone()));
            }
        }
        for (victim, death) in updates {
            self.player_damage(sessions, world, victim, CharacterId::Unknown, death, out)?;
        }
        Ok(())
    }

    pub(super) fn sync_corpses(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        visible: impl Fn(ChunkCoord) -> bool,
    ) -> Result<(), DispatchError> {
        let mut added = Vec::new();
        for body in world.corpse_slots().flatten() {
            let ContainerKey::DeadBody { square, .. } = body.key() else {
                continue;
            };
            let square = square.chunk_coord();
            if body.static_moving_index < 0
                || !visible(square)
                || self.corpse_views.contains(peer, square, body.body_id)
            {
                continue;
            }
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            let victim = if body.was_zombie {
                CharacterId::Zombie(body.former_online_id)
            } else {
                CharacterId::Player(body.former_online_id)
            };
            let (death, inventory, tile) =
                self.death(world, body.body_id, victim, CharacterId::Unknown)?;
            let frame = saved_body_frame(&death, inventory, tile, body.pose.outfit_id)?;
            out.push(game(peer, frame));
            added.push((square, body.body_id));
        }
        for (square, id) in added {
            self.corpse_views.mark(peer, square, id);
        }
        Ok(())
    }

    pub(super) fn handle_combat(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
        now: u64,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let Some(sender) = sessions.get(peer) else {
            return Ok(Vec::new());
        };
        let actor = sender.online_id;
        let mut out = Vec::new();
        let body = &frame.payload;
        match frame.id {
            WORLD_SOUND => {
                let packet = WorldSoundPacket::decode(body)?;
                if let Some(sender) = sessions.get_mut(peer) {
                    self.player_callout(world, sender, packet, now, &mut out)?;
                }
            }
            PLAYER_HIT => {
                return self.player_hit(sessions, world, peer, PlayerHitPacket::decode(body)?, now);
            }
            ZOMBIE_HIT_PLAYER => {
                let mut hit = ZombieHitPlayerPacket::decode(body)?;
                let id = ZombieId(hit.zombie.character.id);
                let Some(zombies) = &mut self.zombies else {
                    return Ok(out);
                };
                if hit.target.character.id != actor.0 {
                    return Ok(out);
                }
                let Some(target) = sessions.get_mut(peer) else {
                    return Ok(out);
                };
                let dressings = target.parts.each_ref().map(|part| part.bandaged);
                let Some(injury) = zombies.try_contact(id, now, None, |z, _| {
                    combat::bite(world, target, peer, &z, now, &self.items).ok()
                }) else {
                    return Ok(out);
                };
                if let combat::Contact::Evaded { part } = injury {
                    hit.bite.body_part = part as i8;
                    hit.bite.flags &= 1;
                }
                if let combat::Contact::Blocked { part, gear } = injury {
                    hit.bite.body_part = part as i8;
                    hit.bite.flags = (hit.bite.flags & 1) | 4;
                    if let Some(condition) = world.wear_item(gear)
                        && let Some(item) = world.get_item(gear)
                    {
                        let sync = SyncItemFieldsPacket::plain(
                            actor.0,
                            ContainerId::PlayerInventory(actor.0),
                            i32::try_from(gear.0)
                                .map_err(|_| ProtocolError::InvalidField("armor item ID"))?,
                            i32::from(condition),
                            self.items.item_weight(&item.full_type),
                        );
                        out.push(game(peer, sync.encode()?));
                    }
                }
                if let combat::Contact::Wound { part: index, death } = injury {
                    let part = target
                        .parts
                        .get(index)
                        .ok_or(ProtocolError::InvalidField("wound index"))?;
                    hit.bite.body_part = index as i8;
                    hit.bite.flags = (hit.bite.flags & 1)
                        | 2
                        | if part.bitten {
                            0
                        } else if part.cut {
                            16
                        } else {
                            8
                        };
                    let dressing_removed = dressings
                        .get(index)
                        .copied()
                        .ok_or(ProtocolError::InvalidField("wound index"))?;
                    let visual = if dressing_removed {
                        Some(Self::clothing_frame(target, &target.parts)?)
                    } else {
                        None
                    };
                    let wound = if dressing_removed {
                        part.sync_treatment(
                            actor,
                            index as u8,
                            Treatment::Bandage { apply: false }.sync_mask() | (1 << 6) | (1 << 12),
                        )?
                    } else {
                        part.sync(actor, index as u8)?
                    };
                    for viewer in sessions
                        .in_world()
                        .filter(|s| s.peer_id == peer || player_relevant(world, s.online_id, actor))
                    {
                        out.push(game(viewer.peer_id, wound.clone()));
                        if let Some(frame) = &visual {
                            out.push(game(viewer.peer_id, frame.clone()));
                        }
                    }
                    self.player_damage(
                        sessions,
                        world,
                        actor,
                        CharacterId::Zombie(id.0),
                        death,
                        &mut out,
                    )?;
                }
                let frame = hit.encode()?;
                for other in sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer && player_relevant(world, s.online_id, actor))
                {
                    out.push(game(other.peer_id, frame.clone()));
                }
            }
            ZOMBIE_HIT_THUMPABLE => {
                let mut packet = ZombieHitThumpablePacket::decode(body)?;
                let Some(zombies) = &mut self.zombies else {
                    return Ok(out);
                };
                // The whole batch references the square before the first removal.
                enum Target {
                    Native(ObjectKey),
                    Construction(SquareCoord, u64),
                }
                let original: Vec<_> = packet
                    .hits
                    .iter()
                    .map(|h| {
                        let k = object_key(h.target)?;
                        match world.house_lookup(k.square, i16::from(k.object_index)) {
                            Some(crate::world::HouseObjectKey::Barricade(owner, _)) => {
                                Some(Target::Native(owner))
                            }
                            Some(crate::world::HouseObjectKey::Construction(id)) => {
                                Some(Target::Construction(k.square, id))
                            }
                            Some(_) => None,
                            None => base_key(world, h.target).map(Target::Native),
                        }
                    })
                    .collect();
                let mut targets = original.into_iter();
                let mut barricade_changes = Vec::new();
                let mut construction_changes = Vec::new();
                let mut changed = Vec::new();
                packet.hits.retain(|hit| {
                    let id = ZombieId(hit.zombie_id);
                    let Some(key) = targets.next().flatten() else {
                        return false;
                    };
                    let Some(updates) =
                        zombies.try_contact(id, now, Some(peer), |z, surrounding| {
                            match key {
                                Target::Native(key) => {
                                    combat::thump(world, peer, &z, key, surrounding)
                                }
                                Target::Construction(square, object) => combat::thump_construction(
                                    world,
                                    peer,
                                    &z,
                                    square,
                                    object,
                                    surrounding,
                                ),
                            }
                            .ok()
                        })
                    else {
                        return false;
                    };
                    match updates {
                        combat::ThumpEffect::Opening(keys) => changed.extend(keys),
                        combat::ThumpEffect::Barricade(update) => barricade_changes.push(update),
                        combat::ThumpEffect::Construction(square, frame) => {
                            construction_changes.push((square, frame))
                        }
                    }
                    true
                });
                if !packet.hits.is_empty() {
                    for viewer in sessions.in_world() {
                        let hits = packet
                            .hits
                            .iter()
                            .copied()
                            .filter(|hit| {
                                object_key(hit.target).is_some_and(|key| {
                                    world
                                        .subscribers_for_chunk(key.square.chunk_coord())
                                        .is_some_and(|ids| ids.contains(&viewer.online_id))
                                })
                            })
                            .collect::<Vec<_>>();
                        if !hits.is_empty() {
                            out.push(game(
                                viewer.peer_id,
                                ZombieHitThumpablePacket { hits }.encode()?,
                            ));
                        }
                    }
                    for update in barricade_changes {
                        broadcast(sessions, world, update.square(), update.frame()?, &mut out)
                    }
                    for (square, frame) in construction_changes {
                        broadcast(sessions, world, square, frame, &mut out);
                    }
                    object_updates(sessions, world, changed, &mut out)?;
                }
            }
            ATTACK_COLLISION_CHECK => {
                let check = AttackCollisionCheckPacket::decode(body)?;
                // This is a collision summary, never a second discharge or damage source.
                if check.player_ref != 0
                    || sender
                        .character
                        .primary_hand
                        .is_some_and(|id| id.0 != check.weapon_id as u64)
                {
                    return Ok(out);
                }
                tracing::debug!(
                    player = actor.0,
                    count = check.hit_count,
                    "attack collision"
                );
            }
            PLAYER_EMPTY_SHOT => {
                let shot = PlayerEmptyShotPacket::decode(body)?;
                let Some(id) = sender.character.primary_hand else {
                    return Ok(out);
                };
                if shot.player_ref != 0
                    || !world
                        .get_item(id)
                        .is_some_and(|item| item.location == ContainerKey::PlayerInventory(actor))
                    || !combat::is_empty_firearm(&self.items, world, id)
                {
                    return Ok(out);
                }
                let relay = PlayerEmptyShotPacket {
                    player_ref: actor.0,
                }
                .encode()?;
                for other in sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer && player_relevant(world, s.online_id, actor))
                {
                    out.push(game(other.peer_id, relay.clone()));
                }
            }
            REMOVE_CORPSE_FROM_MAP => {
                // Stock removal requires a debug/admin capability. No login grants one yet.
                RemoveCorpseFromMapPacket::decode(body)?;
            }
            _ => return Err(ProtocolError::InvalidField("combat opcode").into()),
        }
        Ok(out)
    }

    fn player_hit(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        mut packet: PlayerHitPacket,
        now: u64,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let mut out = Vec::new();
        let Some(sender) = sessions.get(peer) else {
            return Ok(out);
        };
        let actor = sender.online_id;
        let Some(first) = packet.entries.first() else {
            return Ok(out);
        };
        let bare = first.wielder.attack_flags & 1 != 0;
        let id = ItemId(packet.weapon_id as u64);
        if packet.player_ref != 0 || bare && world.get_item(id).is_some() {
            return Ok(out);
        }
        let Some(attack) = Attack::prepare(
            sender,
            world,
            &self.items,
            actor,
            (!bare).then_some(id),
            now,
        ) else {
            return Ok(out);
        };
        let mut objects = Vec::new();
        let mut targets = HashSet::new();
        let mut players = Vec::new();
        let mut undead = Vec::new();
        let mut lethal = 0;
        for entry in &mut packet.entries {
            if entry.wielder.character.id != actor.0
                || (entry.wielder.attack_flags & 1 != 0) != bare
            {
                return Ok(out);
            }
            let mut damage = 0.0_f32;
            let mut contact = false;
            for hit in &mut entry.hits {
                hit.damage = hit.damage.min((attack.damage - damage).max(0.0));
                if !hit.miss && !hit.ignore_damage {
                    damage += hit.damage;
                    contact = true;
                }
            }
            match &mut entry.target {
                HitTarget::Object(object) => {
                    let Some(key) = base_key(world, *object) else {
                        return Ok(out);
                    };
                    let Some(damage) = attack.object_damage(world, key) else {
                        return Ok(out);
                    };
                    if bare
                        || !contact
                        || world.has_barricade(key)
                        || objects.contains(&(key, damage))
                    {
                        return Ok(out);
                    }
                    objects.push((key, damage));
                }
                HitTarget::Zombie { zombie, fall } => {
                    let id = ZombieId(zombie.character.id);
                    let Some(z) = self.zombies.as_ref().and_then(|zs| zs.target(peer, id)) else {
                        return Ok(out);
                    };
                    if !attack.in_range(z.pos) || !targets.insert((true, id.0)) {
                        return Ok(out);
                    }
                    if damage > 0.0 {
                        lethal += usize::from((damage * 1000.0).round() >= f32::from(z.health));
                        // Fall.process ignores either zero axis. Never relocate a body to a
                        // different floor or far from the last authoritative simulation.
                        let [x, y, level] = fall.position;
                        let end = WorldPos { x, y, z: z.pos.z };
                        let (pos, angle) = if x != 0.0
                            && y != 0.0
                            && level == f32::from(z.pos.z)
                            && (x - z.pos.x).hypot(y - z.pos.y) <= 5.0
                            && attack.in_range(end)
                        {
                            (end, fall.direction)
                        } else {
                            (z.pos, z.facing)
                        };
                        let pose = CorpsePose {
                            angle,
                            fall_on_front: zombie.character.flags & 8 != 0,
                            outfit_id: z.outfit_id,
                        };
                        undead.push((id, damage, pos, pose));
                    }
                }
                HitTarget::Player { player, .. } => {
                    let victim = OnlineId(player.character.id);
                    let Some(target) = world.player(victim).and_then(|p| sessions.get(p.peer_id))
                    else {
                        return Ok(out);
                    };
                    if !attack.can_hit_player(world, target, self.pvp.enabled, self.pvp.safety)
                        || !targets.insert((false, victim.0))
                    {
                        return Ok(out);
                    }
                    if damage > 0.0 {
                        lethal +=
                            usize::from(world.player_health(victim).is_some_and(|hp| damage >= hp));
                        players.push((target.peer_id, victim, damage));
                    }
                }
                HitTarget::Square([x, y, z]) => {
                    if !attack.in_range(WorldPos {
                        x: *x,
                        y: *y,
                        z: z.floor() as i8,
                    }) {
                        return Ok(out);
                    }
                }
                _ => return Ok(out),
            }
        }
        if world.corpse_slots().len() + lethal > i16::MAX as usize + 1 {
            return Ok(out);
        }
        packet.player_ref = actor.0;
        let relay = packet.encode()?;
        let gunshot = attack.sound(world, &self.items);
        let fields = attack.weapon_update(world, &self.items)?;
        if !sessions
            .get_mut(peer)
            .is_some_and(|s| attack.commit(world, s))
        {
            return Ok(out);
        }
        if let Some(fields) = fields {
            out.push(game(peer, fields));
        }
        if let Some((square, radius, volume)) = gunshot {
            let sound = sounds::sound(square, CharacterId::Player(actor.0), radius, volume);
            self.world_noise(world, sound, now, &mut out)?;
        }
        for session in sessions
            .in_world()
            .filter(|s| player_relevant(world, s.online_id, actor))
        {
            out.push(game(session.peer_id, relay.clone()));
        }
        let mut changed = Vec::new();
        for (key, damage) in objects {
            if let Ok(updates) = world.damage_object(key, Some(actor), damage) {
                changed.extend(updates);
            }
        }
        object_updates(sessions, world, changed, &mut out)?;
        let killer = CharacterId::Player(actor.0);
        if !players.is_empty()
            && self.pvp.safety
            && let Some(s) = sessions.get_mut(peer)
        {
            s.safety_cooldown = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        }
        for (id, damage, pos, pose) in undead {
            let Some(z) = self
                .zombies
                .as_mut()
                .and_then(|zs| zs.damage(world, id, damage))
            else {
                continue;
            };
            if z.health > 0 {
                continue;
            }
            let body_id = world
                .create_corpse(pos, id.0, pose)
                .map_err(|_| ProtocolError::InvalidField("corpse capacity"))?;
            if let Some(source) = z.player_body {
                world.drop_carried_body(source, body_id);
            } else {
                self.populate_body(world, body_id, pose.outfit_id)?;
            }
            let (death, inventory, square) =
                self.death(world, body_id, CharacterId::Zombie(id.0), killer)?;
            let zombie = ZombieDeathPacket { death, inventory };
            let animated = zombie.encode()?;
            let mut placed = None;
            if let Some(zombies) = &mut self.zombies {
                for s in sessions.in_world() {
                    let known = zombies.retire_from_view(s.peer_id, id);
                    if !world
                        .subscribers_for_chunk(square.chunk_coord())
                        .is_some_and(|ids| ids.contains(&s.online_id))
                    {
                        continue;
                    }
                    // DeadZombiePacket requires a live character. A late observer receives
                    // the persistent body instead. Never append both for one subscription.
                    let frame = if known {
                        &animated
                    } else {
                        if placed.is_none() {
                            placed = Some(saved_body_frame(
                                &zombie.death,
                                zombie.inventory.clone(),
                                square,
                                pose.outfit_id,
                            )?);
                        }
                        placed
                            .as_ref()
                            .ok_or(ProtocolError::InvalidField("corpse replay"))?
                    };
                    out.push(game(s.peer_id, frame.clone()));
                    self.corpse_views
                        .mark(s.peer_id, square.chunk_coord(), body_id);
                }
            }
        }
        for (target, victim, damage) in players {
            if let Some(s) = sessions.get_mut(target)
                && !s.god_mode()
                && let Ok(death) = s.take_damage(world, damage)
            {
                combat::general_damage(&mut s.parts, damage);
                self.player_damage(sessions, world, victim, killer, death, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Called only on the confirmed live -> dead transition, never while replaying a corpse.
    fn populate_body(
        &self,
        world: &mut WorldState,
        body_id: i16,
        outfit_id: i32,
    ) -> Result<(), ProtocolError> {
        let Some(body) = world.corpse(body_id) else {
            return Err(ProtocolError::InvalidField("corpse ID"));
        };
        if self.remove_zombie_loot || !body.was_zombie || !body.container_items.is_empty() {
            return Ok(());
        }
        let key = body.key();
        if let Some(outfits) = &self.outfits {
            for piece in outfits.resolve_outfit_id(outfit_id) {
                if self.items.is_mintable(&piece.full_type) {
                    let condition = self.items.default_condition(&piece.full_type);
                    world
                        .mint_outfit_item(piece, condition, key)
                        .map_err(|_| ProtocolError::InvalidField("corpse outfit"))?;
                }
            }
        }
        if self.items.is_mintable("Base.Bandage") {
            world
                .mint_item(
                    "Base.Bandage",
                    self.items.default_condition("Base.Bandage"),
                    key,
                )
                .map_err(|_| ProtocolError::InvalidField("corpse loot"))?;
        }
        Ok(())
    }

    fn death(
        &self,
        world: &WorldState,
        body_id: i16,
        victim: CharacterId,
        killer: CharacterId,
    ) -> Result<(DeathRecord, CorpseInventory, SquareCoord), ProtocolError> {
        let body = world
            .corpse(body_id)
            .ok_or(ProtocolError::InvalidField("corpse ID"))?;
        let ContainerKey::DeadBody { square, index } = body.key() else {
            return Err(ProtocolError::InvalidField("corpse location"));
        };
        let death = DeathRecord {
            position: [body.pos.x, body.pos.y, body.pos.z.into()],
            body_id,
            victim,
            killer,
            angle: body.pose.angle,
            fall_on_front: body.pose.fall_on_front,
            reanimate_time: world.reanimate_time(body_id),
            index,
        };
        let mut inventory = CorpseInventory::default();
        if body.was_zombie && body.pose.outfit_id < 0 {
            inventory.container_type = "inventoryfemale".into();
        }
        for item in world.container_items(body.key()) {
            if let Some(wire) = self.items.encode_wire_item(item, world)? {
                if let Some(v) = world.outfit_visual(item.id) {
                    let ix = i16::try_from(inventory.items.len())
                        .map_err(|_| ProtocolError::InvalidField("corpse worn index"))?;
                    inventory.worn.push((v.slot.clone(), ix));
                }
                inventory.items.push(wire);
            }
        }
        Ok((death, inventory, square))
    }

    pub(super) fn player_damage(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        victim: OnlineId,
        killer: CharacterId,
        body: Option<i16>,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let Some(player) = world.player(victim) else {
            return Ok(());
        };
        let target = sessions
            .get(player.peer_id)
            .ok_or(ProtocolError::InvalidField("victim health"))?;
        let frame = PlayerHealthPacket {
            player_ref: victim.0,
            health: target.parts.each_ref().map(|part| part.health),
        }
        .encode()?;
        for viewer in sessions
            .in_world()
            .filter(|s| s.online_id == victim || player_relevant(world, s.online_id, victim))
        {
            out.push(game(viewer.peer_id, frame.clone()));
        }
        if let Some(body) = body {
            let (death, inventory, square) =
                self.death(world, body, CharacterId::Player(victim.0), killer)?;
            let packet = PlayerDeathPacket { death, inventory }.encode()?;
            if let Some(ids) = world.subscribers_for_chunk(square.chunk_coord()) {
                for viewer in sessions.in_world().filter(|s| ids.contains(&s.online_id)) {
                    out.push(game(viewer.peer_id, packet.clone()));
                    self.corpse_views
                        .mark(viewer.peer_id, square.chunk_coord(), body);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "combat_outfit_tests.rs"]
mod outfit_tests;
