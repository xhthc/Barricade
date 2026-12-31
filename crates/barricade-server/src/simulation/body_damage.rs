//! Stock part pain and natural healing. World health remains a projection of the 17 parts.
use super::{
    BodyPartState, ContainerKey, ItemFactory, PeerSession, WEIGHTS, WorldError, WorldState, armor,
    injure, live_pos,
};
use barricade_formats::loot::mix64;
use barricade_protocol::packets::{PlayerUpdateReliable, StatePacket};

// BodyPartType: pain and bleeding-time modifiers, in wire order.
fn region(index: usize) -> (f32, f32) {
    match index {
        0 | 1 | 15 | 16 => (0.5, 0.2),
        2 | 3 | 13 | 14 => (0.6, 0.3),
        4 | 5 => (0.6, 0.4),
        6 | 10 => (0.7, 0.5),
        7 => (0.78, 0.9),
        8 => (0.8, 1.0),
        9 => (0.8, 1.5),
        11 | 12 => (0.7, 0.4),
        _ => (1.0, 1.0), // MAX
    }
}

fn pain(p: &BodyPartState) -> f32 {
    let stitches = if p.stitch_time > 0.0 && p.stitch_time < 35.0 {
        (35.0 - p.stitch_time) / if p.bandaged { 2.0 } else { 1.0 }
    } else {
        0.0
    };
    let bite = if p.bite_time > 0.0 {
        if p.bandaged { 30.0 } else { 50.0 }
    } else {
        0.0
    };
    let total = 1.7 * p.scratch_time.max(0.0)
        + 2.5 * p.cut_time.max(0.0)
        + bite
        + 3.7 * p.deep_wound_time.max(0.0)
        + stitches
        + p.fracture_time.max(0.0) / if p.splint_factor > 0.0 { 2.0 } else { 1.0 }
        + if p.have_glass { 10.0 } else { 0.0 }
        + if p.have_bullet { 50.0 } else { 0.0 }
        + p.burn_time.max(0.0);
    total / if p.bandaged { 1.5 } else { 1.0 }
        + p.wound_infection_level.max(0.0)
        + p.additional_pain
        + p.stiffness / 3.5
}

pub(super) fn add_trauma_pain(s: &mut PeerSession, i: usize, initial: f32) {
    let mut stats = s.player_stats_packet();
    let (modifier, _) = region(i);
    stats.stats[12] = (stats.stats[12] + initial * modifier).clamp(0.0, 100.0);
    s.body_stats = Some(stats);
}

fn heal_rate(hunger: u8, thirst: f32, sick: f32) -> f32 {
    let thirsty = [0.12, 0.25, 0.70, 0.84].partition_point(|&v| thirst > v) as u8;
    let sickness = [0.25, 0.50, 0.75, 0.9].partition_point(|&v| sick > v) as u8;
    if hunger == 4 || thirsty == 4 {
        0.0
    } else if hunger == 3 || thirsty == 3 || sickness == 3 {
        0.0008
    } else if hunger == 2 || thirsty == 2 || sickness == 2 {
        0.0013
    } else {
        0.002
    }
}

fn wound_damage(p: &BodyPartState) -> f32 {
    let mut damage = 0.0;
    if p.deep_wound_time > 0.0 && !p.stitched {
        damage += if p.bandaged { 1.5625 } else { 3.125 };
    }
    if p.have_bullet {
        damage += if p.bandaged { 1.5625 } else { 3.125 };
    }
    if p.fracture_time > 0.0 && p.splint_factor <= 0.0 {
        damage += 3.125;
    }
    if !p.bandaged {
        for (time, rate) in [
            (p.scratch_time, 0.9375),
            (p.cut_time, 1.875),
            (p.bite_time, 2.1875),
            (p.burn_time, 3.75),
        ] {
            if time > 0.0 {
                damage += rate;
            }
        }
    }
    damage
}

pub(super) fn update(
    world: &WorldState,
    s: &mut PeerSession,
    parts: &mut [BodyPartState; 17],
    updates: f32,
    wound_updates: f32,
) {
    let mut stats = s.player_stats_packet();
    let severity = match world.sandbox_f32("InjurySeverity") {
        Some(1.0) => 0.7,
        Some(3.0) => 1.3,
        _ => 1.0,
    };
    // The metabolism tick owns the timer; the last partial second earns only its share.
    let fed = stats.health_from_food_timer.min(updates);
    let (hunger, _) = s.character.food_moodles();
    // The SICK moodle adds the apparent infection percentage to normalized sickness.
    let apparent = stats.stats[6].max(stats.stats[22]).max(stats.stats[23]);
    let rate = heal_rate(hunger, stats.stats[19], stats.stats[16] + apparent / 100.0);
    // Starvation or severe dehydration suppress both natural and food-assisted healing.
    let healing = if rate == 0.0 {
        0.0
    } else {
        updates * rate + 0.015 * fed
    };
    let damaged = parts.iter().filter(|p| p.health < 100.0).count();
    let frames = updates / 1.6;
    let medicated = s.character.survival.effects.advance_pain(frames);
    let mut present = (stats.stats[12] - 0.023333333 * medicated).max(0.0);
    if medicated < frames {
        let goal = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let (modifier, _) = region(i);
                pain(p) * severity * modifier
            })
            .sum::<f32>()
            - stats.pain_reduction;
        present = if goal > present {
            goal - (goal - present) * (499.0_f32 / 500.0).powf(frames - medicated)
        } else {
            goal
        };
    }
    stats.stats[12] = present.clamp(0.0, 100.0);
    stats.pain_reduction = (stats.pain_reduction - 0.005 * updates).max(0.0);
    for (i, (p, old)) in parts.iter_mut().zip(&s.parts).enumerate() {
        // AddGeneralHealth precedes DamageUpdate; bleeding is accounted for separately.
        if p.health < 100.0 {
            p.health = (p.health + healing / damaged as f32).min(100.0);
        }
        let scaler = if i == 9 { 5.0 } else { 1.0 };
        p.health = (p.health - wound_damage(p) * 0.0057142857 * scaler * updates).max(0.0);
        p.additional_pain = (p.additional_pain - 0.005 * updates).max(0.0);
        p.stiffness = (p.stiffness - 0.002 * updates).max(0.0);
        let fracture_rate = if p.splint_factor > 0.0 {
            0.00005 * p.splint_factor
        } else {
            0.000005
        };
        p.fracture_time = (p.fracture_time - fracture_rate * wound_updates).max(0.0);
        if !p.bandaged {
            p.scratch_time = (p.scratch_time - 0.00001 * wound_updates).max(0.0);
            p.bite_time = (p.bite_time - 0.000005 * wound_updates).max(0.0);
            p.cut_time = (p.cut_time - 0.000001 * wound_updates).max(0.0);
        }
        if (old.scratch_time > 0.0 && p.scratch_time == 0.0)
            || (old.cut_time > 0.0 && p.cut_time == 0.0)
        {
            p.bleeding = false;
            p.bleeding_time = 0.0;
            p.bandage_xp = true;
        }
        p.scratched &= p.scratch_time > 0.0;
        p.cut &= p.cut_time > 0.0;
        p.bitten &= p.bite_time > 0.0;
        if p.have_glass && old.bleeding_time > 0.0 {
            p.bleeding_time = p.bleeding_time.max(3.0);
        }
        let burning = p.burn_time > 0.0;
        let deep = p.deep_wound_time > 0.0;
        p.burn_time =
            (p.burn_time - wound_updates * if p.bandaged { 0.0001 } else { 0.000005 }).max(0.0);
        p.deep_wound_time = (p.deep_wound_time
            - wound_updates * if p.bandaged { 0.00002 } else { 0.000002 })
        .max(0.0);
        if (p.have_glass || !p.bandaged) && deep {
            p.deep_wound_time = p.deep_wound_time.max(3.0);
        }
        if deep && p.deep_wound_time == 0.0 {
            p.deep_wounded = false;
            p.bandage_xp = true;
        }
        p.deep_wounded &= p.deep_wound_time > 0.0;
        if p.bandaged {
            let infected = p.bandage_life > 0.0 && p.infected_wound;
            if infected && p.alcoholic_bandage {
                p.wound_infection_level =
                    (p.wound_infection_level - 0.0006 * wound_updates).max(0.0);
                p.infected_wound = p.wound_infection_level > 0.0;
            }
            let extra_wear = if burning { 0.0001 } else { 0.0 }
                + if deep { 0.0001 } else { 0.0 }
                + if infected { 0.0002 } else { 0.0 };
            p.bandage_life = (p.bandage_life - extra_wear * wound_updates).max(0.0);
            if p.bandage_life == 0.0 {
                p.alcoholic_bandage = false;
                p.bandage_xp |= old.bandage_life > 0.0;
            }
        }
    }
    s.body_stats = Some(stats);
}

fn running(s: &PeerSession) -> bool {
    s.last_movement_packet
        .as_ref()
        .and_then(|frame| PlayerUpdateReliable::decode(&frame.payload).ok())
        .is_some_and(|m| m.speed > 0.0 && m.state_flags & ((1 << 3) | (1 << 4)) != 0)
}

fn impact_speed(height: f32) -> f32 {
    const GRAVITY: f32 = 5.0010414;
    GRAVITY * (2.0 * height / GRAVITY).sqrt()
}

fn fraction(roll: u64) -> f32 {
    (roll >> 40) as f32 / 16_777_216.0
}

enum Wound {
    Scratch,
    Deep,
}

fn open_wound(p: &mut BodyPartState, i: usize, wound: Wound, severity: f32, healer: i8, roll: u64) {
    p.bandaged = false;
    p.bandage_life = 0.0;
    p.alcoholic_bandage = false;
    p.bandage_type = None;
    p.bitten |= p.bite_time > 0.0;
    p.cut |= p.cut_time > 0.0;
    p.scratched |= p.scratch_time > 0.0;
    p.deep_wounded |= p.deep_wound_time > 0.0;
    p.stitched = false;
    let (low, high) = match (&wound, healer) {
        (Wound::Scratch, -1) => (4., 10.),
        (Wound::Scratch, 1) => (15., 25.),
        (Wound::Scratch, _) => (7., 15.),
        (Wound::Deep, -1) => (11., 15.),
        (Wound::Deep, 1) => (20., 32.),
        (Wound::Deep, _) => (15., 20.),
    };
    let duration = (low + (high - low) * fraction(roll)) * severity;
    if matches!(wound, Wound::Deep) {
        p.deep_wounded = true;
        p.deep_wound_time = duration;
        let bleed = p.scratch_time * (0.3 + 0.3 * fraction(mix64(roll)))
            + (duration + p.cut_time) * (0.7 + 0.3 * fraction(mix64(roll ^ 1)));
        let (_, modifier) = region(i);
        p.bleeding_time = bleed * severity * modifier;
    } else {
        // fallenOnKnees sets a non-zombie scratch without calling generateBleeding.
        p.scratched = true;
        p.scratch_time = duration;
    }
    p.bleeding = p.bleeding_time > 0.0;
}

fn injury_multiplier(i: usize, p: &BodyPartState) -> f32 {
    let (deep, fracture) = match i {
        0 | 1 => (1.05, 1.25),
        2..=5 => (1.15, 1.5),
        8 => (1.01, 1.05),
        11..=14 => (1.2, 2.5),
        15 | 16 => (1.05, 1.75),
        _ => (1.2, 2.2),
    };
    if p.fracture_time > 0.0 {
        fracture
    } else if p.deep_wounded {
        deep
    } else if p.bitten
        || p.scratched
        || p.bleeding
        || p.bite_time > 0.0
        || p.scratch_time > 0.0
        || p.cut_time > 0.0
        || p.have_bullet
        || p.burn_time > 0.0
    {
        1.01
    } else {
        1.0
    }
}

/// Falling state positions cannot move or damage other characters. Match one bounded enter/exit
/// pair to the owner's accepted position; ordinary stair, rope and ladder movement is not a fall.
pub(crate) fn accept_landing(
    s: &mut PeerSession,
    w: &mut WorldState,
    items: &ItemFactory,
    pkt: &StatePacket,
    elapsed_ms: u64,
) -> Result<Option<(u32, Option<i16>)>, WorldError> {
    let falling = match pkt.state_class.as_str() {
        "zombie.ai.states.PlayerFallingState" => true,
        "zombie.ai.states.BumpedState" => false,
        _ => return Ok(None),
    };
    if pkt.is_sub_state {
        return Ok(None);
    }
    let Some(pos) = live_pos(s, w) else {
        return Ok(None);
    };
    let near =
        (pos.x - pkt.x).hypot(pos.y - pkt.y) <= 2.0 && (f32::from(pos.z) - pkt.z).abs() <= 1.05;
    let Ok((trip, speed, climbing)) = pkt.landing_params() else {
        return Ok(None);
    };
    if pkt.stage == 0 {
        if near
            && !climbing
            && (falling || (trip && running(s)))
            && s.pending_fall
                .is_none_or(|(_, _, t)| elapsed_ms.saturating_sub(t) > 8000)
        {
            s.pending_fall = Some((falling, pos, elapsed_ms));
        }
        return Ok(None);
    }
    if pkt.stage != 2 {
        return Ok(None);
    }
    let Some((_, start, began)) = s.pending_fall.take_if(|pending| pending.0 == falling) else {
        return Ok(None);
    };
    if !near
        || climbing
        || elapsed_ms.saturating_sub(began) > 8000
        || (start.x - pos.x).hypot(start.y - pos.y) > 12.0
        || s.last_landing_ms
            .is_some_and(|t| elapsed_ms.saturating_sub(t) < 750)
    {
        return Ok(None);
    }
    let actual_drop = f32::from(start.z) - f32::from(pos.z);
    let speed = if falling {
        let Some(speed) = speed.filter(|v| *v >= impact_speed(0.5)) else {
            return Ok(None);
        };
        if actual_drop < 1.0 {
            return Ok(None);
        }
        speed.min(impact_speed(actual_drop + 0.5))
    } else {
        if !trip || actual_drop != 0.0 {
            return Ok(None);
        }
        0.0
    };
    s.last_landing_ms = Some(elapsed_ms);
    let seed = mix64(w.world_seed() ^ elapsed_ms ^ (s.online_id.0 as u64));
    let perk = |name| {
        s.appearance
            .as_ref()
            .and_then(|p| p.perk_level(name).ok())
            .unwrap_or(0)
    };
    let nimble = perk("Nimble");
    let fitness = perk("Fitness");
    let has = |name| s.appearance.as_ref().is_some_and(|p| p.has_trait(name));
    let healer = if has("fasthealer") {
        -1
    } else if has("slowhealer") {
        1
    } else {
        0
    };
    let severity = match w.sandbox_f32("InjurySeverity") {
        Some(1.0) => 0.5,
        Some(3.0) => 1.5,
        _ => 1.0,
    };
    let mut parts = s.parts.clone();
    let mut wounds = 0;
    let hard = speed >= impact_speed(1.5);
    if (!falling || hard) && seed.is_multiple_of(4 + u64::from(nimble)) {
        let i = if seed & 0x100 != 0 { 11 } else { 0 } + (seed >> 20) as usize % 6;
        if armor::guard(items, w, s, i, armor::Defense::Scratch, mix64(seed)).is_none() {
            let p = parts.get_mut(i).ok_or(WorldError::InvalidDamage)?;
            let wound = if p.scratched {
                Wound::Deep
            } else {
                Wound::Scratch
            };
            open_wound(p, i, wound, severity, healer, mix64(seed ^ 1));
            wounds |= 1 << i;
        }
    }
    if falling {
        // Stock base capacity from strength; inventory weight is server-owned.
        let capacity = match perk("Strength") {
            0 => 6.,
            1 => 7.,
            2 => 8.,
            3 => 9.,
            4 => 11.,
            5 => 12.,
            6 => 14.,
            7 => 15.,
            8 => 16.,
            9 => 18.,
            _ => 20.,
        };
        let c = &s.character;
        let weight = w
            .container_items(ContainerKey::PlayerInventory(s.online_id))
            .map(|r| {
                let worn = c.primary_hand == Some(r.id)
                    || c.secondary_hand == Some(r.id)
                    || c.worn_items.values().any(|(id, _)| *id == r.id);
                items.item_weight(&r.full_type) * if worn { 0.3 } else { 1.0 }
            })
            .sum::<f32>();
        let load = weight / capacity;
        let build = if has("obese") || has("emaciated") {
            20
        } else if has("overweight") || has("veryunderweight") {
            10
        } else {
            0
        };
        let raw = (speed / impact_speed(1.5)).powi(2);
        let mut damage = raw
            * 115.0
            * (0.5 + 0.5 * fraction(mix64(seed ^ 2)))
            * load.min(1.8)
            * (1.0 + build as f32 * 0.02)
            * (1.0 - f32::from(fitness) * 0.05)
            * (1.0 - f32::from(nimble) * 0.05);
        let lucky = seed.is_multiple_of(80 - u64::from(nimble));
        if speed >= impact_speed(3.5) {
            damage = if lucky { damage * 0.05 } else { 1000.0 };
        } else if lucky {
            damage = 0.0;
        }
        for (i, p) in parts.iter().enumerate() {
            damage *= injury_multiplier(i, p);
        }
        for (p, weight) in parts.iter_mut().zip(WEIGHTS) {
            p.health = (p.health - damage / 17.0 / weight).max(0.0);
        }
        if ((mix64(seed ^ 3) % 100) as f32) < damage {
            let mut chance = (raw * 55.0) as i32 + build;
            if capacity - weight < 2.0 {
                chance += (load * 20.0) as i32;
            }
            chance = (chance as f32 - f32::from(fitness.saturating_sub(4)) * 1.5) as i32;
            chance = (chance as f32 - f32::from(nimble) * 1.5) as i32;
            let severe = speed >= impact_speed(2.5);
            let fractures = w.bone_fractures_enabled();
            for n in 0..=u64::from(severe) {
                let roll = mix64(seed ^ (4 + n));
                let i = if severe || (hard && roll & 1 == 0) {
                    (roll >> 8) as usize % 17
                } else {
                    11 + (roll >> 8) as usize % 6
                };
                let p = parts.get_mut(i).ok_or(WorldError::InvalidDamage)?;
                if fractures && (((roll >> 32) % 100) as i32) < chance {
                    let factor = match healer {
                        -1 => 0.6,
                        1 => 1.8,
                        _ => 1.0,
                    };
                    p.fracture_time = (50 + mix64(roll) % 30) as f32 * factor * severity;
                } else if (((roll >> 48) % 100) as i32) < chance + 10 {
                    open_wound(p, i, Wound::Deep, severity, healer, mix64(roll));
                } else {
                    p.stiffness = 100.0;
                }
                wounds |= 1 << i;
            }
        }
        if hard {
            s.character.boredom = 0.0;
        }
        if damage == 0.0 && wounds == 0 {
            return Ok(None);
        }
    } else if wounds == 0 {
        return Ok(None);
    }
    let death = injure(w, s, parts)?;
    s.next_bleed_ms
        .get_or_insert(elapsed_ms.saturating_add(1000));
    Ok(Some((wounds, death)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionManager, SessionState};
    use barricade_core::{PeerId, WorldPos};

    fn player(world: &mut WorldState) -> PeerSession {
        let peer = PeerId(1);
        let mut sessions = SessionManager::new(1).unwrap();
        let id = sessions
            .admit_peer(
                peer,
                ([127, 0, 0, 1], 42).into(),
                1,
                1400,
                world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        let mut s = sessions.remove_peer(peer).unwrap();
        s.state = SessionState::InWorld;
        assert!(world.spawn_player(
            id,
            peer,
            "patient".into(),
            WorldPos {
                x: 0.5,
                y: 0.5,
                z: 0
            }
        ));
        s
    }

    #[test]
    fn additional_pain_and_stiffness_are_outside_bandage_relief_and_decay_separately() {
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        let mut parts = s.parts.clone();
        parts[0] = BodyPartState {
            bandaged: true,
            bite_time: 2.,
            additional_pain: 14.,
            stiffness: 35.,
            ..Default::default()
        };
        assert_eq!(pain(&parts[0]), 44.);
        update(&w, &mut s, &mut parts, 1.6, 1.6);
        assert!((s.player_stats_packet().stats[12] - 22. / 500.).abs() < 0.00001);
        assert!((parts[0].additional_pain - 13.992).abs() < 0.00001);
        assert!((parts[0].stiffness - 34.9968).abs() < 0.00001);
        s.character
            .survival
            .effects
            .take(crate::world::survival::Pill::Pain, 0.);
        update(&w, &mut s, &mut parts, 1.6, 1.6);
        assert!((s.player_stats_packet().stats[12] - (0.044 - 0.023333333)).abs() < 0.00001);
    }

    #[test]
    fn local_damage_is_separate_from_general_healing_and_food_bonus() {
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        let mut parts = s.parts.clone();
        parts[0] = BodyPartState {
            health: 80.,
            scratch_time: 8.,
            scratched: true,
            bleeding: true,
            bleeding_time: 2.,
            ..Default::default()
        };
        parts[1].health = 80.;
        update(&w, &mut s, &mut parts, 24., 24.);
        assert!(parts[0].health < 80.);
        assert!((parts[1].health - 80.024).abs() < 0.00001);
        parts[0].bandaged = true;
        parts[0].bleeding = false;
        s.character.health_from_food_timer = 100.;
        let before = parts[0].health;
        update(&w, &mut s, &mut parts, 24., 24.);
        assert!((parts[0].health - before - 0.204).abs() < 0.00001);
        assert_eq!(s.character.health_from_food_timer, 100.);
    }

    #[test]
    fn healing_reads_hunger_not_food_eaten_and_respects_the_sick_moodle() {
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        let mut parts = s.parts.clone();
        let mut check = |hunger, thirst, timer, fever, expected: f32| {
            parts[0].health = 80.;
            s.character.hunger = hunger;
            s.character.thirst = thirst;
            s.character.health_from_food_timer = timer;
            let mut stats = s.player_stats_packet();
            stats.stats[22] = fever;
            s.body_stats = Some(stats);
            update(&w, &mut s, &mut parts, 24., 24.);
            assert!((parts[0].health - 80. - expected).abs() < 0.00001);
        };
        check(0., 0., 4900., 0., 0.408);
        check(0.71, 0., 24., 0., 0.);
        check(0., 0.85, 24., 0., 0.);
        check(0., 0., 0., 60., 0.0312);
    }

    #[test]
    fn uncovered_scratch_ticks_even_at_full_health_and_emits_recovery_fields() {
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        s.parts[2] = BodyPartState {
            scratched: true,
            scratch_time: 0.00001,
            stiffness: 0.001,
            bandage_xp: false,
            ..Default::default()
        };
        let before = s.parts[2].clone();
        assert!(before.needs_wound_tick());
        super::super::bleed(&mut w, &mut s, 1000, 3600).unwrap();
        let part = &s.parts[2];
        assert!(!part.scratched && part.bandage_xp && part.stiffness == 0.);
        let mask = part.wound_tick_mask(&before);
        assert_eq!(mask, (1 << 6) | (1 << 12) | (1 << 24) | (1 << 40));
        let frame = part.sync_treatment(s.online_id, 2, mask).unwrap();
        assert_eq!(&frame.payload[11..], &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn worn_out_dressing_loses_antiseptic_but_still_covers_the_wound() {
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        s.parts[1] = BodyPartState {
            bandaged: true,
            alcoholic_bandage: true,
            bandage_life: 0.00001,
            bandage_xp: false,
            scratch_time: 7.,
            bleeding_time: 2.,
            ..Default::default()
        };
        super::super::bleed(&mut w, &mut s, 1000, 3600).unwrap();
        let p = &s.parts[1];
        assert_eq!(p.bandage_life, 0.);
        assert!(p.bandaged && p.bandage_xp && !p.bleeding && !p.alcoholic_bandage);
    }

    fn state(class: &str, key: &str, speed: Option<f32>) -> StatePacket {
        let mut args = barricade_protocol::PacketWriter::new();
        args.write_i32_be(1);
        args.write_u8(1);
        args.write_pz_string_i16(key).unwrap();
        if let Some(speed) = speed {
            args.write_u8(28);
            args.write_f32_be(speed);
        } else {
            args.write_u8(5);
            args.write_bool(true);
        }
        StatePacket {
            x: 0.5,
            y: 0.5,
            z: 0.,
            char_online_id: 0,
            char_kind: 1,
            state_class: class.into(),
            is_sub_state: false,
            params_raw: args.finish(),
            events: vec![],
            stage: 0,
        }
    }

    #[test]
    fn sprint_trip_requires_movement_and_one_matching_pair() {
        let items = ItemFactory::fallback_minimal().unwrap();
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        let mut pkt = state("zombie.ai.states.BumpedState", "bump_fall", None);
        let ms = (0..100)
            .find(|n| {
                barricade_formats::loot::mix64(w.world_seed() ^ n ^ s.online_id.0 as u64)
                    .is_multiple_of(4)
            })
            .unwrap();
        let movement = PlayerUpdateReliable {
            player_slot: 0,
            prediction_type: 0,
            pos: w.player(s.online_id).unwrap().pos,
            direction: 0.,
            move_direction: 0.,
            speed: 1.,
            distance: 0,
            path: None,
            state_flags: 1 << 4,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        };
        for sprinting in [false, true] {
            if sprinting {
                s.last_movement_packet = Some(movement.encode().unwrap());
            }
            pkt.stage = 0;
            assert!(
                accept_landing(&mut s, &mut w, &items, &pkt, ms)
                    .unwrap()
                    .is_none()
            );
            pkt.stage = 2;
            assert_eq!(
                accept_landing(&mut s, &mut w, &items, &pkt, ms)
                    .unwrap()
                    .is_some(),
                sprinting
            );
            assert!(
                accept_landing(&mut s, &mut w, &items, &pkt, ms)
                    .unwrap()
                    .is_none()
            );
        }
        let part = s.parts.iter().find(|p| p.scratched).unwrap();
        assert!((7.0..15.0).contains(&part.scratch_time));
        assert!(!part.infected && !part.bleeding);
    }

    #[test]
    fn landing_checks_height_and_distributes_impact_across_parts() {
        let items = ItemFactory::fallback_minimal().unwrap();
        let mut w = WorldState::default();
        let mut s = player(&mut w);
        w.mint_item(
            "Base.Plank",
            1,
            super::super::ContainerKey::PlayerInventory(s.online_id),
        )
        .unwrap();
        let mut pkt = state(
            "zombie.ai.states.PlayerFallingState",
            "landing_impact",
            Some(3.1),
        );
        let pos = w.player(s.online_id).unwrap().pos;
        let ms = (0..100)
            .find(|n| {
                !barricade_formats::loot::mix64(w.world_seed() ^ n ^ s.online_id.0 as u64)
                    .is_multiple_of(80)
            })
            .unwrap();
        for height in [0, 1] {
            assert!(w.update_player_pos(s.online_id, WorldPos { z: height, ..pos }));
            pkt.stage = 0;
            pkt.z = f32::from(height);
            assert!(
                accept_landing(&mut s, &mut w, &items, &pkt, ms)
                    .unwrap()
                    .is_none()
            );
            assert!(w.update_player_pos(s.online_id, pos));
            pkt.stage = 2;
            pkt.z = 0.;
            assert_eq!(
                accept_landing(&mut s, &mut w, &items, &pkt, ms)
                    .unwrap()
                    .is_some(),
                height == 1
            );
        }
        assert!(s.parts.iter().all(|p| p.health < 100. && !p.scratched));
        assert_eq!(
            w.player_health(s.online_id),
            Some(super::super::overall(&s.parts))
        );
    }
}
