//! Authoritative stock exercise animation loops and the native ten-game-minute stiffness clock.
use super::{ServerCommand, game};
use crate::{
    session::{PeerSession, SessionState},
    world::{ContainerKey, WorldState},
};
use barricade_core::WorldPos;
use barricade_protocol::{ProtocolError, packets::*};
use std::time::Duration;

pub(super) struct FitnessSession {
    exercise: FitnessExercise,
    start: WorldPos,
    remaining_ms: u64,
}

fn allowed(
    s: &PeerSession,
    world: &WorldState,
    exercise: FitnessExercise,
    start: WorldPos,
) -> bool {
    if s.state != SessionState::InWorld
        || s.character.dead
        || s.logout_until.is_some()
        || world.vehicle_seat(s.online_id).is_some()
        || s.character.survival.endurance <= 0.25
        || s.player_stats_packet().stats[12] > 75.0
    {
        return false;
    }
    let Some(player) = world.player(s.online_id) else {
        return false;
    };
    if player.pos.z != start.z || (player.pos.x - start.x).hypot(player.pos.y - start.y) > 0.25 {
        return false;
    }
    if let Some(item) = exercise.required_item() {
        [s.character.primary_hand, s.character.secondary_hand]
            .into_iter()
            .flatten()
            .any(|id| {
                world.get_item(id).is_some_and(|r| {
                    r.location == ContainerKey::PlayerInventory(s.online_id)
                        && r.full_type == item
                        && r.condition > 0
                })
            })
    } else {
        true
    }
}

// Native initial calendar in the v253 GameTime bootstrap is July 9, 1993, 07:00.
const INITIAL_CALENDAR_MS: i64 = 742_201_200_000;
fn game_clock(world: &WorldState) -> (u64, i64) {
    let clock = world.clock_packet();
    let minutes = f64::from(clock.nights_survived.max(0)) * 1440.0
        + f64::from((clock.time_of_day - 7.0).rem_euclid(24.0)) * 60.0;
    (
        (minutes / 10.0).floor() as u64,
        INITIAL_CALENDAR_MS + (minutes * 60_000.0) as i64,
    )
}

fn float_entry<'a>(
    entries: &'a mut Vec<(String, f32)>,
    name: &str,
) -> Result<&'a mut f32, ProtocolError> {
    if !entries.iter().any(|(key, _)| key == name) {
        entries.push((name.into(), 0.0));
    }
    entries
        .iter_mut()
        .find_map(|(key, value)| (key == name).then_some(value))
        .ok_or(ProtocolError::InvalidField("fitness collection"))
}

fn repeat_state(
    fitness: &mut PlayerFitness,
    exercise: FitnessExercise,
    level: u8,
    fatigue: f32,
    calendar_ms: i64,
) -> Result<f32, ProtocolError> {
    let regularity = float_entry(&mut fitness.regularity, exercise.name())?;
    // Fitness.incRegularity: 0.08 * log(5) / log(4+fitnessLevel/5).
    *regularity =
        (*regularity + 0.08 * 5.0_f32.ln() / (4.0 + f32::from(level) / 5.0).ln()).clamp(0.0, 100.0);
    let reg = *regularity;
    let heavy = if exercise.heavy() { 1.3 } else { 1.0 };
    // incFutureStiffness: 72 ten-minute updates before onset, one active queue per group.
    for &group in exercise.groups() {
        if !fitness.stiffness_timer.iter().any(|(g, _)| g == group)
            && !fitness.bodypart_to_inc_stiffness.iter().any(|g| g == group)
        {
            fitness.stiffness_timer.push((group.into(), 72));
        }
        let pending = float_entry(&mut fitness.pending_stiffness, group)?;
        *pending = (*pending
            + 0.5 * (120.0 - reg) / 170.0 * heavy * if fatigue >= 0.8 { 2.0 } else { 1.0 })
        .min(150.0);
    }
    if let Some((_, time)) = fitness
        .exe_timer
        .iter_mut()
        .find(|(name, _)| name == exercise.name())
    {
        *time = calendar_ms;
    } else {
        fitness
            .exe_timer
            .push((exercise.name().into(), calendar_ms));
    }
    // reduceEndurance: heavy multiplier 1.3, regularity logarithm factor.
    Ok(0.015 * (reg / 50.0 + 50.0).ln() / 51.0_f32.ln() * heavy)
}
fn xp_amounts(exercise: FitnessExercise) -> (f32, f32) {
    let mut strength = 0.0;
    let mut fitness = 0.0;
    for &group in exercise.groups() {
        match group {
            "arms" => strength += 4.0,
            "chest" => strength += 2.0,
            "legs" => fitness += 4.0,
            "abs" => fitness += 2.0,
            _ => {}
        }
    }
    // GameServer.addXp receives integer-truncated amounts from Fitness.incStats.
    (
        (strength * exercise.xp_mod()).trunc(),
        (fitness * exercise.xp_mod()).trunc(),
    )
}
fn rep(
    s: &mut PeerSession,
    world: &WorldState,
    exercise: FitnessExercise,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let Some(appearance) = s.appearance.as_mut() else {
        return Err(ProtocolError::InvalidField("fitness player"));
    };
    let level = appearance.perk_level("Fitness")?;
    let mut state = appearance.fitness_snapshot();
    let (step, time) = game_clock(world);
    s.last_fitness_step.get_or_insert(step);
    let loss = repeat_state(
        &mut state,
        exercise,
        level,
        s.character.survival.fatigue,
        time,
    )?;
    s.character.survival.endurance = (s.character.survival.endurance - loss).max(0.0);
    let (strength, fitness) = xp_amounts(exercise);
    let proteins = s.character.proteins;
    let protein_mod = if 50.0 < proteins && proteins < 300.0 {
        1.5
    } else if proteins < -300.0 {
        0.7
    } else {
        1.0
    };
    let severe = appearance.has_trait("emaciated")
        || appearance.has_trait("obese")
        || appearance.has_trait("very underweight");
    let blocked = (level >= 6 && severe) || (level >= 9 && appearance.has_trait("overweight"));
    if strength > 0.0 {
        appearance.award_perk_xp(
            "Strength",
            strength
                * protein_mod
                * world.perk_xp_multiplier("Strength")
                * s.character.xp_multiplier("Strength"),
        )?;
    }
    if fitness > 0.0 && !blocked {
        appearance.award_perk_xp(
            "Fitness",
            fitness * world.perk_xp_multiplier("Fitness") * s.character.xp_multiplier("Fitness"),
        )?;
    }
    appearance.set_fitness(state.clone())?;
    out.push(game(s.peer_id, appearance.player_xp_frame(s.online_id)?));
    out.push(game(
        s.peer_id,
        SyncFitnessPacket {
            player_id: s.online_id,
            fitness: state,
        }
        .encode()?,
    ));
    out.push(game(s.peer_id, s.player_stats_packet().encode()?));
    Ok(())
}

pub(super) enum FitnessStep {
    Continue(Duration),
    Done,
    Reject,
}

impl FitnessSession {
    pub(super) fn prepare(
        s: &PeerSession,
        world: &WorldState,
        action: FitnessAction,
        day_seconds: u32,
    ) -> Option<(Self, u64)> {
        let start = world.player(s.online_id)?.pos;
        if !action.valid_duration() || !allowed(s, world, action.exercise, start) {
            return None;
        }
        let duration_ms = (u64::from(action.minutes) * u64::from(day_seconds) * 1000 / 1440).max(1);
        Some((
            Self {
                exercise: action.exercise,
                start,
                remaining_ms: duration_ms,
            },
            duration_ms,
        ))
    }

    pub(super) fn delay(&self) -> Duration {
        Duration::from_millis(self.exercise.period_ms().min(self.remaining_ms))
    }

    pub(super) fn step(
        &mut self,
        s: &mut PeerSession,
        world: &WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<FitnessStep, ProtocolError> {
        if !allowed(s, world, self.exercise, self.start) {
            return Ok(FitnessStep::Reject);
        }
        let period = self.exercise.period_ms();
        if self.remaining_ms >= period {
            rep(s, world, self.exercise, out)?;
            self.remaining_ms -= period;
            if self.remaining_ms > 0 && s.character.survival.endurance > 0.25 {
                return Ok(FitnessStep::Continue(self.delay()));
            }
        }
        Ok(FitnessStep::Done)
    }
}

fn increase_stiffness(parts: &mut [BodyPartState; 17], group: &str, amount: f32) {
    let indices: &[usize] = match group {
        "arms" => &[2, 3, 4, 5],
        "legs" => &[11, 12, 13, 14],
        "chest" => &[6],
        "abs" => &[7],
        _ => &[],
    };
    for (_, part) in parts
        .iter_mut()
        .enumerate()
        .filter(|(i, _)| indices.contains(i))
    {
        part.stiffness = (part.stiffness + amount).min(100.0);
    }
}
fn advance_state(
    state: &mut PlayerFitness,
    parts: &mut [BodyPartState; 17],
    steps: u64,
    calendar_ms: i64,
) {
    // Fitness.update runs on each distinct ten-minute interval. A save holds the
    // remaining relative delay, so an absent player does not consume it offline.
    for n in 0..steps.min(1024) {
        let time = calendar_ms.saturating_sub((steps - 1 - n) as i64 * 600_000);
        for (exercise, reg) in &mut state.regularity {
            if state
                .exe_timer
                .iter()
                .any(|(name, last)| name == exercise && time.saturating_sub(*last) > 86_400_000)
            {
                *reg = (*reg - 0.002).max(0.0);
            }
        }
        for (group, timer) in &mut state.stiffness_timer {
            *timer -= 1;
            if *timer == 0 {
                state.bodypart_to_inc_stiffness.push(group.clone());
            }
        }
        state.stiffness_timer.retain(|(_, timer)| *timer > 0);
        for group in &state.bodypart_to_inc_stiffness {
            if let Some((_, remaining)) =
                state.pending_stiffness.iter_mut().find(|(g, _)| g == group)
            {
                if *remaining > 0.0 {
                    increase_stiffness(parts, group, 2.5);
                }
                *remaining = (*remaining - 1.0).max(0.0);
            }
        }
        state.bodypart_to_inc_stiffness.retain(|g| {
            state
                .pending_stiffness
                .iter()
                .any(|(name, left)| g == name && *left > 0.0)
        });
        state.pending_stiffness.retain(|(_, left)| *left > 0.0);
    }
}
pub(super) fn tick_fitness(
    s: &mut PeerSession,
    world: &WorldState,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let (step, calendar_ms) = game_clock(world);
    let previous = s.last_fitness_step.replace(step).unwrap_or(step);
    let elapsed = step.saturating_sub(previous);
    if elapsed == 0 {
        return Ok(());
    }
    let Some(appearance) = s.appearance.as_mut() else {
        return Ok(());
    };
    let mut state = appearance.fitness_snapshot();
    advance_state(&mut state, &mut s.parts, elapsed, calendar_ms);
    if appearance.set_fitness(state.clone())? {
        out.push(game(
            s.peer_id,
            SyncFitnessPacket {
                player_id: s.online_id,
                fitness: state,
            }
            .encode()?,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn burpees_use_stock_loop_rewards_and_delayed_group_stiffness() {
        let mut state = PlayerFitness::default();
        let loss = repeat_state(
            &mut state,
            FitnessExercise::Burpees,
            5,
            0.0,
            INITIAL_CALENDAR_MS,
        )
        .unwrap();
        assert!(loss > 0.019 && loss < 0.020);
        assert_eq!(xp_amounts(FitnessExercise::Burpees), (4.0, 3.0));
        assert_eq!(state.regularity.len(), 1);
        let (_, reg) = &state.regularity[0];
        assert!((*reg - 0.08).abs() < 0.000001);
        assert_eq!(state.stiffness_timer.len(), 3);
        let mut parts = std::array::from_fn(|_| BodyPartState::default());
        advance_state(
            &mut state,
            &mut parts,
            71,
            INITIAL_CALENDAR_MS + 71 * 600_000,
        );
        assert!(parts.iter().all(|p| p.stiffness == 0.0));
        advance_state(
            &mut state,
            &mut parts,
            1,
            INITIAL_CALENDAR_MS + 72 * 600_000,
        );
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(
                p.stiffness,
                if matches!(i,2..=6|11..=14) { 2.5 } else { 0.0 }
            );
        }
        assert!(state.pending_stiffness.is_empty());
    }
}
