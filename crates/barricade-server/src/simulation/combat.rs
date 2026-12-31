//! Server-authoritative combat. All timestamps are monotonic milliseconds supplied by the caller.
use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_formats::ItemClass;
use barricade_protocol::packets::BodyPartState;

use crate::item_factory::ItemFactory;
use crate::session::{PeerSession, SessionState};
use crate::world::{
    ContainerKey, HealthChange, ItemId, ObjectKey, WorldError, WorldState, valid_pos,
};
use crate::zombies::ZombieEntity;

#[path = "body_damage.rs"]
mod body_damage;
pub(crate) use body_damage::accept_landing;
#[path = "combat_armor.rs"]
mod armor;

const MELEE_MS: u64 = 400;

fn within(from: WorldPos, to: WorldPos, range: f32) -> bool {
    valid_pos(from)
        && valid_pos(to)
        && from.z == to.z
        && range.is_finite()
        && (to.x - from.x).hypot(to.y - from.y) <= range
}

fn object_pos(key: ObjectKey) -> WorldPos {
    WorldPos {
        x: key.square.x as f32 + 0.5,
        y: key.square.y as f32 + 0.5,
        z: key.square.z,
    }
}

fn live_pos(session: &PeerSession, world: &WorldState) -> Option<WorldPos> {
    let player = world.player(session.online_id)?;
    ((session.state == SessionState::InWorld || session.logout_until.is_some())
        && !session.character.dead
        && player.peer_id == session.peer_id
        && world.player_health(session.online_id)? > 0.0)
        .then_some(player.pos)
}

#[derive(Clone, Copy, Debug)]
struct FiringCycle {
    chamber: bool,
    needs_rack: bool,
    detachable_mag: bool,
    cost: u16,
}

impl FiringCycle {
    fn for_item(
        def: &barricade_formats::ItemDef,
        stats: &barricade_formats::ItemTypedStats,
    ) -> Option<Self> {
        let yes = |key| {
            def.property(key)
                .is_some_and(|s| s.eq_ignore_ascii_case("true"))
        };
        if stats.class != ItemClass::Weapon
            || !(stats.max_ammo > 0 || stats.clip_size > 0 || yes("IsAimedFirearm"))
        {
            return None;
        }
        Some(Self {
            // The curated offline catalog has no ammunition metadata; its old
            // counter is the complete supply rather than a separate magazine.
            chamber: def
                .property("HaveChamber")
                .map_or(stats.ammo_type.is_some(), |s| {
                    s.eq_ignore_ascii_case("true")
                }),
            needs_rack: yes("RackAfterShoot"),
            detachable_mag: stats.magazine_type.is_some(),
            cost: def
                .property("AmmoPerShoot")
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(1)
                .max(1),
        })
    }

    /// The stock count excludes the chamber. A manual action stays empty
    /// until the next rack; an automatic one feeds only from an available supply.
    fn after_shot(self, world: &WorldState, id: ItemId) -> Option<(u16, bool)> {
        let gun = world.gun_state(id);
        if gun.is_some_and(|g| g.jammed) {
            return None;
        }
        let rounds = world.ammo(id);
        if !self.chamber {
            return Some((rounds.checked_sub(self.cost)?, false));
        }
        if !gun.is_some_and(|g| g.chamber) {
            return None;
        }
        let feed = !self.needs_rack
            && (!self.detachable_mag || gun.is_some_and(|g| g.clip))
            && rounds >= self.cost;
        Some((if feed { rounds - self.cost } else { rounds }, feed))
    }
}

pub(crate) fn is_empty_firearm(items: &ItemFactory, world: &WorldState, id: ItemId) -> bool {
    world
        .get_item(id)
        .and_then(|r| items.catalog().get(&r.full_type))
        .and_then(|def| FiringCycle::for_item(def, &def.typed_stats()))
        .is_some_and(|cycle| cycle.after_shot(world, id).is_none())
}

/// Prepare once per discharge, validate each target, then commit only if the batch was accepted.
#[derive(Debug)]
pub(crate) struct Attack {
    actor: OnlineId,
    generation: u64,
    origin: WorldPos,
    weapon: Option<ItemId>,
    max_range: f32,
    door_damage: i32,
    interval_ms: u64,
    cycle: Option<FiringCycle>,
    now_ms: u64,
    safety: bool,
    pub damage: f32,
}

impl Attack {
    /// `None` represents an explicit bare-hands attack, never a failed item lookup.
    pub(crate) fn prepare(
        session: &PeerSession,
        world: &WorldState,
        items: &ItemFactory,
        wielder: OnlineId,
        weapon: Option<ItemId>,
        now_ms: u64,
    ) -> Option<Self> {
        if session.online_id != wielder {
            return None;
        }
        let origin = live_pos(session, world)?;
        let mut attack = Self {
            actor: wielder,
            generation: session.session_generation,
            origin,
            weapon,
            max_range: 1.0,
            door_damage: 2,
            interval_ms: MELEE_MS,
            cycle: None,
            now_ms,
            safety: session.safety_enabled,
            damage: 0.1,
        };
        let full_type = match weapon {
            Some(id) => world.get_item(id)?.full_type.as_str(),
            None => "Base.BareHands",
        };
        if let Some(def) = items.catalog().get(full_type) {
            let stats = def.typed_stats();
            if stats.class != ItemClass::Weapon
                || !stats.max_range.is_finite()
                || stats.max_range < 0.0
                || !(0.0..=200.0).contains(&stats.max_damage)
            {
                return None;
            }
            attack.max_range = stats.max_range;
            attack.damage = stats.max_damage;
            if let Some(raw) = def.property("DoorDamage") {
                attack.door_damage = raw.parse::<i32>().ok()?.saturating_mul(2);
            }
            attack.cycle = FiringCycle::for_item(def, &stats);
            if attack.cycle.is_some() {
                attack.interval_ms = if stats
                    .fire_mode
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("Auto"))
                {
                    15
                } else {
                    150
                };
            }
        } else if weapon.is_some() {
            return None;
        }
        attack.ready(world, session).then_some(attack)
    }

    fn ready(&self, world: &WorldState, session: &PeerSession) -> bool {
        if session.online_id != self.actor
            || session.session_generation != self.generation
            || session
                .last_attack_ms
                .is_some_and(|last| self.now_ms.saturating_sub(last) < self.interval_ms)
        {
            return false;
        }
        match self.weapon {
            None => self.interval_ms == MELEE_MS,
            Some(id) => {
                session.character.primary_hand == Some(id)
                    && world.get_item(id).is_some_and(|item| {
                        item.condition > 0
                            && item.location == ContainerKey::PlayerInventory(self.actor)
                    })
                    && self.cycle.is_none_or(|c| c.after_shot(world, id).is_some())
            }
        }
    }

    pub(crate) fn in_range(&self, target: WorldPos) -> bool {
        within(self.origin, target, self.max_range + 5.0)
    }

    pub(crate) fn can_hit_player(
        &self,
        world: &WorldState,
        target: &PeerSession,
        pvp: bool,
        safety_system: bool,
    ) -> bool {
        pvp && target.online_id != self.actor
            && !(safety_system && self.safety && target.safety_enabled)
            && world.faction_pvp_allowed(self.actor, target.online_id, self.cycle.is_none())
            && live_pos(target, world).is_some_and(|pos| self.in_range(pos))
    }

    /// `0x9a` always shatters an intact window; doors use the script's base damage at neutral strength.
    pub(crate) fn object_damage(&self, world: &WorldState, key: ObjectKey) -> Option<i32> {
        if !self.in_range(object_pos(key)) {
            return None;
        }
        if let Some(win) = world.window_state(key) {
            return (!win.destroyed && win.revision < u64::MAX).then_some(win.health);
        }
        let door = world.door_state(world.door_for_object(key.square, key.object_index)?)?;
        (door.health > 0 && door.revision < u64::MAX && self.door_damage > 0)
            .then_some(self.door_damage)
    }

    /// Consuming `self` prevents one call per pellet or target. Recheck equipment and cooldown.
    pub(crate) fn sound(
        &self,
        world: &WorldState,
        items: &ItemFactory,
    ) -> Option<(barricade_core::SquareCoord, i32, i32)> {
        if self.interval_ms == MELEE_MS {
            return None;
        }
        let weapon = world.get_item(self.weapon?)?;
        let def = items.catalog().get(&weapon.full_type)?;
        let radius = def.property("SoundRadius")?.parse::<i32>().ok()?;
        let volume = def.property("SoundVolume")?.parse::<i32>().ok()?;
        if !(1..=1000).contains(&radius) || !(0..=1000).contains(&volume) {
            return None;
        }
        Some((
            barricade_core::SquareCoord {
                x: self.origin.x.floor() as i32,
                y: self.origin.y.floor() as i32,
                z: self.origin.z,
            },
            radius,
            volume,
        ))
    }

    pub(crate) fn weapon_update(
        &self,
        world: &WorldState,
        items: &ItemFactory,
    ) -> Result<Option<barricade_protocol::GamePacketFrame>, barricade_protocol::ProtocolError>
    {
        let (Some(cycle), Some(id)) = (self.cycle, self.weapon) else {
            return Ok(None);
        };
        let invalid = || barricade_protocol::ProtocolError::InvalidField("invalid discharge");
        let (rounds, chamber) = cycle.after_shot(world, id).ok_or_else(invalid)?;
        let item = world.get_item(id).ok_or_else(invalid)?;
        let mut spec = items
            .projected_spec(item, world, &[], 0)?
            .ok_or_else(invalid)?;
        spec.current_ammo = i32::from(rounds);
        spec.weapon_state.chamber = chamber;
        barricade_protocol::packets::hand_weapon_fields(&spec, self.actor.0).map(Some)
    }

    pub(crate) fn commit(self, world: &mut WorldState, session: &mut PeerSession) -> bool {
        if !self.ready(world, session) || live_pos(session, world) != Some(self.origin) {
            return false;
        }
        if let (Some(cycle), Some(id)) = (self.cycle, self.weapon) {
            let Some((rounds, chamber)) = cycle.after_shot(world, id) else {
                return false;
            };
            if world.set_ammo(id, rounds).is_err() {
                return false;
            }
            if cycle.chamber {
                let mut gun = world.gun_state(id).cloned().unwrap_or_default();
                if chamber != gun.chamber {
                    gun.chamber = chamber;
                    world.set_gun_state(id, gun);
                }
            }
        }
        session.last_attack_ms = Some(self.now_ms);
        true
    }
}

/// The authority manager retires the entity and sends death exactly once on `Some(true)`.
pub(crate) fn damage_zombie(zombie: &mut ZombieEntity, damage: f32) -> Option<bool> {
    if zombie.health <= 0 || !(0.0..=200.0).contains(&damage) {
        return None;
    }
    let amount = (damage * 1000.0).round() as i16;
    zombie.health = (zombie.health - amount).max(0);
    Some(zombie.health == 0)
}

fn can_hit(zombie: &ZombieEntity, sender: PeerId, target: WorldPos) -> bool {
    zombie.health > 0 && zombie.owner_peer == Some(sender) && within(zombie.pos, target, 10.0)
}

// BodyPartType.getDamageModifyer, in the same order as PlayerHealthPacket.
const WEIGHTS: [f32; 17] = [
    0.1, 0.1, 0.2, 0.2, 0.3, 0.3, 0.35, 0.4, 0.6, 0.7, 0.4, 0.3, 0.3, 0.2, 0.2, 0.2, 0.2,
];

pub(crate) fn overall(parts: &[BodyPartState; 17]) -> f32 {
    (100.0
        - parts
            .iter()
            .zip(WEIGHTS)
            .map(|(p, w)| (100.0 - p.health) * w)
            .sum::<f32>())
    .max(0.0)
}

/// Convert general damage (PvP or a legacy scalar save) to the client's weighted scale.
pub(crate) fn general_damage(parts: &mut [BodyPartState; 17], mut damage: f32) {
    let (arms, body) = parts.split_at_mut(6);
    for (part, weight) in body
        .iter_mut()
        .chain(arms)
        .zip(WEIGHTS.into_iter().cycle().skip(6))
    {
        let loss = (damage / weight).min(part.health);
        part.health -= loss;
        damage -= loss * weight;
        if damage <= 0.00001 {
            break;
        }
    }
}

fn severity(strength: i32, roll: u64) -> i32 {
    (roll % 100) as i32
        + match strength {
            1 => 12,
            3 => -12,
            _ => 0,
        }
}

/// The native zombie-wound roll first checks an avoidance threshold. The threshold
/// starts at 15 plus the melee perk adjustment (unarmed -5), then skin traits
/// multiply or divide it by 1.3, truncating as the native integer conversion does.
fn skin_threshold(base: i32, thick: bool, thin: bool) -> i32 {
    let modified = if thick {
        (f64::from(base) * 1.3) as i32
    } else {
        base
    };
    if thin {
        (f64::from(modified) / 1.3) as i32
    } else {
        modified
    }
}

fn wound_time(
    roll: u64,
    normal: f32,
    ranges: [(f32, f32); 3],
    healer: Option<i8>,
    injury: f32,
) -> f32 {
    let Some(healer) = healer else {
        return normal;
    };
    let [fast, usual, slow] = ranges;
    let (lo, hi) = if healer < 0 {
        fast
    } else if healer > 0 {
        slow
    } else {
        usual
    };
    let fraction = ((roll >> 40) & 0xffff) as f32 / 65_536.0;
    (lo + (hi - lo) * fraction) * injury
}

fn wound(
    part: &mut BodyPartState,
    strength: i32,
    transmission: i32,
    roll: u64,
    healer: Option<i8>,
    injury: f32,
) {
    if part.bandaged {
        // SetBitten/setCut/setScratched remove any existing dressing before a new wound.
        part.bandaged = false;
        part.bandage_life = 0.0;
        part.bandage_type = None;
        part.alcoholic_bandage = false;
        part.bitten |= part.bite_time > 0.0;
        part.cut |= part.cut_time > 0.0;
        part.scratched |= part.scratch_time > 0.0;
        part.stitched |= part.stitch_time > 0.0;
        part.deep_wounded |= part.deep_wound_time > 0.0;
    }
    let power = match strength {
        1 => 1.4,
        3 => 0.65,
        _ => 1.0,
    };
    // Server policy: bound contact damage to the stock 0..19 part-HP envelope.
    let severity = severity(strength, roll);
    let (base, risk, bleed) = match severity {
        ..=49 => {
            part.scratched = true;
            part.scratch_time = wound_time(
                roll,
                10.0,
                [(4.0, 10.0), (7.0, 15.0), (15.0, 25.0)],
                healer,
                injury,
            );
            (5.0, 7, 4.0)
        }
        50..=79 => {
            part.cut = true;
            part.cut_time = wound_time(
                roll,
                15.0,
                [(5.0, 10.0), (10.0, 20.0), (20.0, 30.0)],
                healer,
                injury,
            );
            (9.0, 25, 8.0)
        }
        _ => {
            part.bitten = true;
            part.bite_time = wound_time(
                roll,
                30.0,
                [(30.0, 50.0), (50.0, 80.0), (80.0, 150.0)],
                healer,
                1.0,
            );
            (14.0, 100, 12.0)
        }
    };
    let loss = ((base + ((roll >> 16) % 5) as f32) * power).min(19.0);
    part.health = (part.health - loss).max(0.0);
    part.bleeding = true;
    part.bleeding_time = part.bleeding_time.max(bleed);
    part.infected |= match transmission {
        1 => (roll >> 32) % 100 < risk,
        2 => risk == 100,
        3 => true,
        _ => false,
    };
}

#[derive(Debug)]
pub(crate) enum Contact {
    Evaded { part: usize },
    Blocked { part: usize, gear: ItemId },
    Wound { part: usize, death: Option<i16> },
}

/// Commit health and wound state together, including the lethal transition.
fn injure(
    world: &mut WorldState,
    target: &mut PeerSession,
    parts: [BodyPartState; 17],
) -> Result<Option<i16>, WorldError> {
    if target.god_mode() {
        return Ok(None);
    }
    let hp = world
        .player_health(target.online_id)
        .ok_or(WorldError::InvalidDamage)?;
    let damage = hp - overall(&parts);
    let death = if damage > 0.0 {
        target.take_damage(world, damage)?
    } else {
        if damage < 0.0 {
            world.change_player_health(target.online_id, HealthChange::HealTo(overall(&parts)))?;
        }
        None
    };
    target.parts = parts;
    Ok(death)
}

pub(crate) fn bleed(
    world: &mut WorldState,
    target: &mut PeerSession,
    now: u64,
    day_seconds: u32,
) -> Result<Option<i16>, WorldError> {
    let mut parts = target.parts.clone();
    // GameTime.getTimeDeltaFromMultiplier divides by 0.8 and 60, so one wall-clock
    // second has 48 normal-speed update units, independent of server tick rate.
    let updates = 60.0 * 0.8;
    // Preserve native wound constants while scaling their progression to the
    // configured game-day duration. Food-assisted healing also accelerates recovery.
    let wound_updates = updates * 3600.0 / day_seconds.max(1) as f32
        * if target.character.health_from_food_timer > 0.0 {
            1.5
        } else {
            1.0
        };
    let mut loss = 0.0;
    for (index, p) in parts.iter_mut().enumerate() {
        if p.bleeding_time > 0.0 && !p.bandaged && p.bleeding {
            // BodyPart.DamageUpdate @203..250; only the neck has the 5x scaler.
            let scaler = if index == 9 { 5.0 } else { 1.0 };
            loss += 0.2857143 * 0.0057142857 * scaler * updates * p.bleeding_time / 10.0;
            p.bleeding_time = (p.bleeding_time - 0.00002 * wound_updates).max(0.0);
            p.bleeding = p.bleeding_time > 0.0;
        }
        if p.infected_wound && p.alcohol_level > 0.0 {
            let treat = (0.0002 * wound_updates).min(p.alcohol_level);
            p.alcohol_level -= treat;
            p.wound_infection_level = (p.wound_infection_level - treat).max(0.0);
            if p.wound_infection_level == 0.0 {
                p.infected_wound = false;
            }
        }
        if p.stitch_time > 0.0 && p.stitch_time < 50.0 {
            p.stitch_time = (p.stitch_time
                + wound_updates * if p.bandaged { 0.0005 } else { 0.0002 })
            .min(50.0);
            if p.bandaged {
                p.bandage_life = (p.bandage_life - 0.0001 * wound_updates).max(0.0);
            }
        }
        if !p.bandaged {
            continue;
        }
        // Injury timers and dressing wear follow BodyPart.DamageUpdate's bandaged path.
        for (timer, rate, wear) in [
            (&mut p.bite_time, 0.0001, 0.0001),
            (
                &mut p.bleeding_time,
                0.0002,
                if p.deep_wound_time > 0.0 {
                    0.005
                } else {
                    0.0003
                },
            ),
            (&mut p.scratch_time, 0.00015, 0.00008),
            (&mut p.cut_time, 0.00005, 0.00001),
        ] {
            if *timer > 0.0 {
                *timer = (*timer - rate * wound_updates).max(0.0);
                p.bandage_life = (p.bandage_life - wear * wound_updates).max(0.0);
            }
        }
    }
    body_damage::update(world, target, &mut parts, updates, wound_updates);
    general_damage(&mut parts, loss);
    let death = injure(world, target, parts)?;
    target.next_bleed_ms = target
        .parts
        .iter()
        .any(BodyPartState::needs_wound_tick)
        .then_some(now.saturating_add(1000));
    Ok(death)
}

/// `0x9f`: both the zombie and the bitten player must belong to the sending connection.
pub(crate) fn bite(
    world: &mut WorldState,
    target: &mut PeerSession,
    sender: PeerId,
    zombie: &ZombieEntity,
    now: u64,
    items: &ItemFactory,
) -> Result<Contact, WorldError> {
    if target.peer_id != sender
        || !live_pos(target, world).is_some_and(|pos| can_hit(zombie, sender, pos))
    {
        return Err(WorldError::InvalidDamage);
    }
    let random =
        barricade_formats::loot::mix64(world.world_seed() ^ ((zombie.id.0 as u64) << 32) ^ now);
    let mut parts = target.parts.clone();
    let count = parts.iter().filter(|p| p.health > 0.0).count();
    let (index, part) = parts
        .iter_mut()
        .enumerate()
        .filter(|(_, p)| p.health > 0.0)
        .nth(random as usize % count.max(1))
        .ok_or(WorldError::InvalidDamage)?;
    let (_, transmission) = world.zombie_attack_settings();
    let strength = world.zombie_strength_for(zombie.id.0);
    let native_profile = target.character.has_catalog_profile();
    let thick = target.character.has_trait("thickskinned");
    let thin = target.character.has_trait("thinskinned");
    // Preserve the established neutral contact path; only explicit skin traits
    // enable the native trait-adjusted avoidance roll.
    if thick || thin {
        // Only authoritative owned equipment participates. Unarmed or unclassified weapons
        // use the stock unarmed melee adjustment; equipped skill categories are handled below.
        let level = target
            .character
            .primary_hand
            .and_then(|id| world.get_item(id))
            .and_then(|item| items.catalog().get(&item.full_type))
            .and_then(|def| def.property("Categories"))
            .and_then(|categories| {
                target.appearance.as_ref().map(|appearance| {
                    categories
                        .split(';')
                        .filter_map(|category| {
                            let category = category.trim().rsplit(':').next()?;
                            let perk = match category.to_ascii_lowercase().as_str() {
                                "axe" => "Axe",
                                "spear" => "Spear",
                                "smallblade" | "small_blade" => "SmallBlade",
                                "longblade" | "long_blade" => "LongBlade",
                                "blunt" => "Blunt",
                                "smallblunt" | "small_blunt" => "SmallBlunt",
                                _ => return None,
                            };
                            appearance.perk_level(perk).ok().map(i32::from)
                        })
                        .sum::<i32>()
                })
            })
            .unwrap_or(0);
        let adjustment = match level {
            1 => -2,
            2 => 0,
            3..=6 => level - 2,
            7..=8 => 5,
            9 => 6,
            10.. => 7,
            _ => -5,
        };
        let threshold = skin_threshold(15 + adjustment, thick, thin);
        if (barricade_formats::loot::mix64(random ^ 0x7a21) % 100) as i32 <= threshold {
            return Ok(Contact::Evaded { part: index });
        }
    }
    if let Some(gear) = armor::guard(
        items,
        world,
        target,
        index,
        if severity(strength, random >> 8) >= 80 {
            armor::Defense::Bite
        } else {
            armor::Defense::Scratch
        },
        barricade_formats::loot::mix64(random),
    ) {
        return Ok(Contact::Blocked { part: index, gear });
    }
    let healer = if target.character.has_trait("fasthealer") {
        Some(-1)
    } else if target.character.has_trait("slowhealer") {
        Some(1)
    } else if native_profile {
        Some(0)
    } else {
        None
    };
    let injury = match world.sandbox_f32("InjurySeverity") {
        Some(1.0) => 0.5,
        Some(3.0) => 1.5,
        _ => 1.0,
    };
    wound(part, strength, transmission, random >> 8, healer, injury);
    let initial = if part.bitten {
        25.0
    } else if part.scratched {
        18.0
    } else {
        14.0
    };
    body_damage::add_trauma_pain(target, index, initial);
    let death = injure(world, target, parts)?;
    target.next_bleed_ms.get_or_insert(now.saturating_add(1000));
    Ok(Contact::Wound { part: index, death })
}

pub(crate) enum ThumpEffect {
    Opening(Vec<ObjectKey>),
    Barricade(crate::world::barricades::BarricadeUpdate),
    Construction(
        barricade_core::SquareCoord,
        barricade_protocol::GamePacketFrame,
    ),
}

pub(crate) fn thump_construction(
    world: &mut WorldState,
    sender: PeerId,
    zombie: &ZombieEntity,
    square: barricade_core::SquareCoord,
    object: u64,
    surrounding: i32,
) -> Result<ThumpEffect, WorldError> {
    if !can_hit(
        zombie,
        sender,
        object_pos(ObjectKey {
            square,
            object_index: 0,
        }),
    ) || world.sandbox_bool("ZombieLore.ThumpOnConstruction") == Some(false)
    {
        return Err(WorldError::InvalidDamage);
    }
    let damage = match world.zombie_strength_for(zombie.id.0) {
        1 => 5 + 2 * surrounding,
        3 => 1,
        _ => 3,
    };
    world
        .damage_construction(square, object, damage)
        .map(|frame| ThumpEffect::Construction(square, frame))
        .ok_or(WorldError::InvalidDamage)
}

/// `0xa3` uses the server zombie's position, owner and strength.
pub(crate) fn thump(
    world: &mut WorldState,
    sender: PeerId,
    zombie: &ZombieEntity,
    key: ObjectKey,
    surrounding: i32,
) -> Result<ThumpEffect, WorldError> {
    if !can_hit(zombie, sender, object_pos(key)) {
        return Err(WorldError::InvalidDamage);
    }
    let lore = world.zombie_strength_for(zombie.id.0);
    let strength = match lore {
        1 => 5,
        3 => 1,
        _ => 3,
    };
    if let Some(update) = world.thump_barricade(key, zombie.pos, strength) {
        return Ok(ThumpEffect::Barricade(update));
    }
    let damage = if let Some(window) = world.window_state(key) {
        if window.is_open || window.destroyed {
            return Err(WorldError::InvalidDamage);
        }
        strength
    } else {
        let door_key = world
            .door_for_object(key.square, key.object_index)
            .ok_or(WorldError::InvalidDamage)?;
        if world.zombie_can_open_doors(zombie.id.0) && world.zombie_open_door(door_key) {
            return Ok(ThumpEffect::Opening(vec![key]));
        }
        let door = world
            .door_state(door_key)
            .ok_or(WorldError::InvalidDamage)?;
        if door.is_open || door.destroyed() || surrounding < 2 {
            return Err(WorldError::InvalidDamage);
        }
        // ThumpOnConstruction gates IsoThumpable, not native map doors or windows.
        strength + if lore == 1 { 2 * surrounding } else { 0 }
    };
    world
        .damage_object(key, None, damage)
        .map(ThumpEffect::Opening)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionManager;
    use crate::tests::test_limiter;
    use crate::world::DoorKey;
    use crate::zombies::ZombieId;
    use barricade_core::SquareCoord;

    const ORIGIN: WorldPos = WorldPos {
        x: 0.5,
        y: 0.5,
        z: 0,
    };
    const SQUARE: SquareCoord = SquareCoord { x: 0, y: 0, z: 0 };

    fn player(world: &mut WorldState, peer: u64) -> PeerSession {
        let mut sessions = SessionManager::new(2).unwrap();
        let id = sessions
            .admit_peer(
                PeerId(peer),
                "127.0.0.1:42".parse().unwrap(),
                peer,
                1400,
                world.tick(),
                test_limiter(),
            )
            .unwrap();
        let mut session = sessions.remove_peer(PeerId(peer)).unwrap();
        session.online_id = OnlineId(id.0 + peer as i16);
        session.state = SessionState::InWorld;
        assert!(world.spawn_player(
            session.online_id,
            session.peer_id,
            format!("p{peer}"),
            ORIGIN
        ));
        session
    }

    fn zombie(owner: PeerId) -> ZombieEntity {
        ZombieEntity {
            id: ZombieId(5),
            player_body: None,
            pos: ORIGIN,
            facing: 0.0,
            outfit_id: 0,
            health: 1000,
            walk_type: 0,
            state: 0,
            target: None,
            owner_peer: Some(owner),
            last_auth_change_ms: 0,
            last_motion_ms: 0,
            motion_credit: 4.0,
        }
    }

    #[test]
    fn discharge_is_charged_once_after_validation_and_rate_is_per_player() {
        let mut catalog = ItemFactory::fallback_catalog().unwrap();
        catalog.ingest_script_str("module Base {
            item Club { ItemType = base:weapon, MaxRange = 1.2, DoorDamage = 35, }
            item SingleShot { ItemType = base:weapon, IsAimedFirearm = true, MaxRange = 18, FireMode = Single, }
            item Rifle { ItemType = base:weapon, ClipSize = 10, MaxRange = 18, FireMode = Auto, }
        }").unwrap();
        let items = ItemFactory::from_catalog(catalog).unwrap();
        for (name, interval) in [
            ("Base.SingleShot", 150),
            ("Base.Rifle", 15),
            ("Base.Club", 400),
        ] {
            let mut world = WorldState::default();
            let mut p = player(&mut world, 1);
            let actor = p.online_id;
            let id = world
                .mint_item(name, 70, ContainerKey::PlayerInventory(actor))
                .unwrap();
            let prepare = |p: &PeerSession, world: &WorldState, now| {
                Attack::prepare(p, world, &items, actor, Some(id), now)
            };
            assert!(prepare(&p, &world, 0).is_none());
            p.character.primary_hand = Some(id);
            assert!(Attack::prepare(&p, &world, &items, OnlineId(2), Some(id), 0).is_none());
            let firearm = interval != 400;
            if firearm {
                assert!(prepare(&p, &world, 0).is_none());
                world.set_ammo(id, 2).unwrap();
            }
            let attack = prepare(&p, &world, 0).unwrap();
            if !firearm {
                world.register_door(
                    DoorKey {
                        square: SQUARE,
                        north: true,
                    },
                    false,
                    false,
                );
                assert_eq!(
                    attack.object_damage(
                        &world,
                        ObjectKey {
                            square: SQUARE,
                            object_index: 1
                        }
                    ),
                    Some(70)
                );
            }
            let edge = WorldPos {
                x: if firearm { 23.5 } else { 6.7 },
                ..ORIGIN
            };
            assert!(attack.in_range(edge));
            assert!(!attack.in_range(WorldPos {
                x: edge.x + 0.1,
                ..edge
            }));
            for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(!attack.in_range(WorldPos { x, ..ORIGIN }));
            }
            assert!(!attack.in_range(WorldPos { z: 1, ..ORIGIN }));
            assert_eq!(world.ammo(id), if firearm { 2 } else { 0 });
            let stale = prepare(&p, &world, 0).unwrap();
            p.character.primary_hand = None;
            assert!(!stale.commit(&mut world, &mut p));
            p.character.primary_hand = Some(id);
            let replay = prepare(&p, &world, 0).unwrap();
            assert!(attack.commit(&mut world, &mut p));
            assert!(!replay.commit(&mut world, &mut p));
            assert_eq!(world.ammo(id), u16::from(firearm));
            assert!(prepare(&p, &world, interval - 1).is_none());
            assert!(
                prepare(&p, &world, interval)
                    .unwrap()
                    .commit(&mut world, &mut p)
            );
            assert_eq!(world.ammo(id), 0);
            assert!(prepare(&p, &world, 0).is_none());
            assert_eq!(prepare(&p, &world, 2 * interval).is_none(), firearm);
        }
    }

    #[test]
    fn a_chambered_round_is_distinct_from_the_magazine_count() {
        let mut catalog = ItemFactory::fallback_catalog().unwrap();
        catalog.ingest_script_str("module Base { item ChamberTest { ItemType = base:weapon, AmmoType = base:bullets_9mm, MagazineType = Base.9mmClip, MaxAmmo = 3, } }").unwrap();
        let items = ItemFactory::from_catalog(catalog).unwrap();
        let mut world = WorldState::default();
        let mut p = player(&mut world, 1);
        let id = world
            .mint_item(
                "Base.ChamberTest",
                10,
                ContainerKey::PlayerInventory(p.online_id),
            )
            .unwrap();
        p.character.primary_hand = Some(id);
        let prepare = |p: &PeerSession, w: &WorldState, now| {
            Attack::prepare(p, w, &items, p.online_id, Some(id), now)
        };
        let mut gun = crate::world::life::GunState {
            clip: true,
            ..Default::default()
        };
        world.set_gun_state(id, gun.clone());
        world.set_ammo(id, 1).unwrap();
        assert!(
            prepare(&p, &world, 0).is_none(),
            "full magazine, empty chamber"
        );
        gun.chamber = true;
        gun.jammed = true;
        world.set_gun_state(id, gun.clone());
        assert!(prepare(&p, &world, 0).is_none(), "jammed");
        gun.jammed = false;
        world.set_gun_state(id, gun);
        assert!(prepare(&p, &world, 0).unwrap().commit(&mut world, &mut p));
        assert_eq!(world.ammo(id), 0);
        assert!(world.gun_state(id).unwrap().chamber);
        assert!(prepare(&p, &world, 150).unwrap().commit(&mut world, &mut p));
        assert!(!world.gun_state(id).unwrap().chamber);
        assert!(prepare(&p, &world, 300).is_none(), "both rounds spent");
    }

    #[test]
    fn weapon_owner_safety_and_known_object_are_required() {
        let items = ItemFactory::fallback_minimal().unwrap();
        let mut world = WorldState::default();
        let mut p = player(&mut world, 1);
        let mut target = player(&mut world, 2);
        let actor = p.online_id;
        let foreign = world
            .mint_item(
                "Base.Axe",
                90,
                ContainerKey::PlayerInventory(target.online_id),
            )
            .unwrap();
        let broken = world
            .mint_item("Base.Axe", 0, ContainerKey::PlayerInventory(actor))
            .unwrap();
        let food = world
            .mint_item("Base.Apple", 50, ContainerKey::PlayerInventory(actor))
            .unwrap();
        for weapon in [foreign, broken, food] {
            p.character.primary_hand = Some(weapon);
            assert!(Attack::prepare(&p, &world, &items, actor, Some(weapon), 0).is_none());
        }
        p.character.primary_hand = None;
        let attack = Attack::prepare(&p, &world, &items, actor, None, 0).unwrap();
        assert!(!attack.can_hit_player(&world, &target, true, true));
        assert!(!attack.can_hit_player(&world, &p, true, false));
        target.safety_enabled = false;
        assert!(!attack.can_hit_player(&world, &target, false, true));
        assert!(attack.can_hit_player(&world, &target, true, true));
        let key = ObjectKey {
            square: SQUARE,
            object_index: 1,
        };
        assert_eq!(attack.object_damage(&world, key), None);
        world.register_window(key, false, true);
        let damage = attack.object_damage(&world, key).unwrap();
        world.damage_object(key, Some(actor), damage).unwrap();
        assert!(world.window_state(key).unwrap().destroyed);
        assert_eq!(attack.object_damage(&world, key), None);
        let door = DoorKey {
            square: SQUARE,
            north: false,
        };
        world.register_door(door, false, true);
        let key = ObjectKey {
            object_index: 2,
            ..key
        };
        assert_eq!(attack.object_damage(&world, key), Some(2));
        let body = target.take_damage(&mut world, 120.0).unwrap().unwrap();
        assert!(target.character.dead);
        assert_eq!(
            world.corpse(body).unwrap().former_online_id,
            target.online_id.0
        );
        assert!(!attack.can_hit_player(&world, &target, true, true));
    }

    #[test]
    fn bandaged_wound_recovery_uses_day_length_and_food_timer() {
        let run = |day, food| {
            let mut world = WorldState::default();
            let mut p = player(&mut world, 1);
            p.parts[2] = BodyPartState {
                bandaged: true,
                bandage_life: 10.0,
                scratch_time: 0.5,
                bandage_xp: false,
                ..Default::default()
            };
            p.character.health_from_food_timer = if food { 2000.0 } else { 0.0 };
            let before = p.parts[2].clone();
            bleed(&mut world, &mut p, 1000, day).unwrap();
            (p.parts[2].clone(), p.parts[2].wound_tick_mask(&before))
        };
        let (normal, _) = run(3600, false);
        assert!((normal.scratch_time - 0.4928).abs() < 0.00001);
        let (fast, _) = run(60, false);
        assert!(fast.scratch_time > 0.0 && fast.scratch_time < normal.scratch_time);
        let (fed, mask) = run(60, true);
        assert_eq!(fed.scratch_time, 0.0);
        assert!(!fed.scratched && fed.bandage_xp && fed.bandaged);
        assert_ne!(
            mask & (1 << 6),
            0,
            "clear scratch flag even though bandage concealed it"
        );
    }

    #[test]
    fn stitched_wound_crosses_mature_removal_threshold() {
        let mut world = WorldState::default();
        let mut target = player(&mut world, 1);
        target.parts[1].stitched = true;
        target.parts[1].stitch_time = 39.999;
        assert!(target.parts[1].needs_wound_tick());
        bleed(&mut world, &mut target, 1000, 3600).unwrap();
        assert!(target.parts[1].stitch_time >= 40.0);
    }

    #[test]
    fn native_skin_threshold_and_healer_wound_ranges() {
        assert_eq!(skin_threshold(15, true, false), 19);
        assert_eq!(skin_threshold(15, false, true), 11);
        for (healer, range) in [(-1, 30.0..50.0), (0, 50.0..80.0), (1, 80.0..150.0)] {
            let mut part = BodyPartState::default();
            wound(&mut part, 2, 4, 90, Some(healer), 1.0);
            assert!(part.bitten && range.contains(&part.bite_time));
        }
    }

    #[test]
    fn new_wound_removes_dressing_and_resumes_bleeding() {
        let mut p = BodyPartState {
            bandaged: true,
            bandage_type: Some("Base.Bandage".into()),
            bandage_life: 4.0,
            bite_time: 3.0,
            ..Default::default()
        };
        wound(&mut p, 2, 4, 0, None, 1.0);
        assert!(p.bitten && p.scratched && p.bleeding && p.needs_wound_tick());
        assert!(!p.bandaged && p.bandage_type.is_none() && p.bandage_life == 0.0);
    }

    #[test]
    fn strength_and_transmission_change_wounds_and_bleeding_is_bounded() {
        let mut outcomes = Vec::new();
        for (strength, transmission) in [(1, 2), (3, 4)] {
            let mut world = WorldState::default();
            let config = crate::config::ServerConfig {
                sandbox: [
                    ("ZombieLore.Strength".into(), strength.to_string()),
                    ("ZombieLore.Transmission".into(), transmission.to_string()),
                ]
                .into(),
                ..Default::default()
            };
            world.configure_sandbox(&config).unwrap();
            let mut p = player(&mut world, 1);
            let peer = p.peer_id;
            let z = zombie(peer);
            let Contact::Wound { part: i, death } = bite(
                &mut world,
                &mut p,
                peer,
                &z,
                0,
                &ItemFactory::fallback_minimal().unwrap(),
            )
            .unwrap() else {
                panic!("no worn layers");
            };
            assert!(death.is_none());
            outcomes.push(overall(&p.parts));
            assert_eq!(p.parts[i].infected, transmission == 2 && p.parts[i].bitten);
            for tick in 1..=12 {
                bleed(&mut world, &mut p, tick * 1000, 3600).unwrap();
            }
            assert!(
                p.next_bleed_ms.is_some(),
                "unbandaged wound still needs treatment"
            );
            assert!(overall(&p.parts) < *outcomes.last().unwrap());
            p.parts[i].bleeding_time = 0.00001;
            bleed(&mut world, &mut p, 13_000, 3600).unwrap();
            assert!(!p.parts[i].bleeding && p.parts[i].bleeding_time == 0.);
            // Blood loss stops, but the uncovered injury still needs damage/healing updates.
            assert_eq!(p.next_bleed_ms, Some(14_000));
            assert_eq!(world.player_health(p.online_id), Some(overall(&p.parts)));
        }
        assert!(outcomes[0] < outcomes[1]);
        for (mode, infected) in [(1, true), (2, true), (3, true), (4, false)] {
            let mut part = BodyPartState::default();
            wound(&mut part, 2, mode, 90, None, 1.0);
            assert!(part.bitten);
            assert_eq!(part.infected, infected);
        }
    }

    #[test]
    fn zombie_requires_current_owner_live_target_and_finite_short_distance() {
        let mut world = WorldState::default();
        let mut p = player(&mut world, 1);
        let peer = p.peer_id;
        let mut z = zombie(peer);
        let key = ObjectKey {
            square: SQUARE,
            object_index: 2,
        };
        world.register_window(key, true, false);
        for (owner, x) in [(PeerId(2), 1.0), (peer, 10.51), (peer, f32::NAN)] {
            z.owner_peer = Some(owner);
            z.pos.x = x;
            assert!(thump(&mut world, peer, &z, key, 1).is_err());
            assert!(
                bite(
                    &mut world,
                    &mut p,
                    peer,
                    &z,
                    10,
                    &ItemFactory::fallback_minimal().unwrap()
                )
                .is_err()
            );
        }
        z.pos.x = 10.5;
        assert_eq!(world.window_state(key).unwrap().health, 50);
        thump(&mut world, peer, &z, key, 1).unwrap();
        assert_eq!(world.window_state(key).unwrap().health, 47);
        assert_eq!(world.player_health(p.online_id), Some(100.0));
        bite(
            &mut world,
            &mut p,
            peer,
            &z,
            10,
            &ItemFactory::fallback_minimal().unwrap(),
        )
        .unwrap();
        assert_eq!(world.player_health(p.online_id), Some(overall(&p.parts)));
        assert!((86.0..100.0).contains(&overall(&p.parts)));
        assert_eq!(p.parts.iter().filter(|p| p.health < 100.0).count(), 1);
        for invalid in [f32::NAN, f32::INFINITY, -1.0, 201.0] {
            assert_eq!(damage_zombie(&mut z, invalid), None);
        }
        assert_eq!(damage_zombie(&mut z, 0.25), Some(false));
        assert_eq!(z.health, 750);
        assert_eq!(damage_zombie(&mut z, 1.5), Some(true));
        assert_eq!(z.health, 0);
        assert_eq!(damage_zombie(&mut z, 1.0), None);
        assert!(thump(&mut world, peer, &z, key, 1).is_err());
    }
    #[test]
    #[ignore = "reads installed vanilla body armor from PZ_GAME_DIR"]
    fn installed_riot_helmet_blocks_only_the_covered_head_with_same_hit_seed() {
        let root =
            std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").expect("set PZ_GAME_DIR"));
        let items = ItemFactory::from_catalog(
            barricade_formats::ItemCatalog::load_dir(&root.join("media/scripts"))
                .unwrap()
                .catalog,
        )
        .unwrap();
        let ty = "Base.Hat_RiotHelmet";
        let stats = items.typed_stats(ty).unwrap();
        assert_eq!((stats.bite_defense, stats.scratch_defense), (100.0, 100.0));
        let slot = items.body_location_for_type(ty).unwrap();
        let mut world = WorldState::default();
        let mut session = player(&mut world, 1);
        let peer = session.peer_id;
        let z = zombie(peer);
        let id = world
            .mint_item(ty, 5, ContainerKey::PlayerInventory(session.online_id))
            .unwrap();
        session
            .character
            .worn_items
            .insert(slot.clone(), (id, ty.into()));
        let seed = world.world_seed() ^ ((z.id.0 as u64) << 32);
        let for_part = |part: u64| {
            (0..10000u64)
                .find(|&n| barricade_formats::loot::mix64(seed ^ n) % 17 == part)
                .unwrap()
        };
        assert!(
            matches!(bite(&mut world,&mut session,peer,&z,for_part(8),&items).unwrap(),
            Contact::Blocked{part:8, gear} if gear==id)
        );
        assert_eq!(world.player_health(session.online_id), Some(100.0));
        assert!(matches!(
            bite(&mut world, &mut session, peer, &z, for_part(0), &items).unwrap(),
            Contact::Wound { part: 0, .. }
        ));
        session.character.worn_items.remove(&slot);
        assert!(matches!(
            bite(&mut world, &mut session, peer, &z, for_part(8), &items).unwrap(),
            Contact::Wound { part: 8, .. }
        ));
        println!("{} head=blocked bare_head=wound uncovered_hand=wound", ty);
    }
}
