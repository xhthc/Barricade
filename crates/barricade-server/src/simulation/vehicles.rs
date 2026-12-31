//! Authoritative occupancy, vehicle controls and resource consumption.
//! Vehicle transport and its subscriber/physics validation live in the handler.
use super::{
    WorldState,
    vehicles::{VehicleState, is_trunk},
};
use barricade_core::OnlineId;
use barricade_protocol::packets::VehicleTimedAction;

const POSITION: u16 = 0x0002;
pub(crate) const ENGINE: u16 = 0x0004;
pub(crate) const LIGHTS: u16 = 0x0008;
pub(crate) const FUEL: u16 = 0x0010;
pub(crate) const BATTERY: u16 = 0x0020;
pub(crate) const DOORS: u16 = 0x0200;
pub(crate) const WINDOWS: u16 = 0x0100;
pub(crate) const HORN: u16 = 0x0400;
pub(crate) const PROPERTIES: u16 = 0x1000;
pub(crate) const AUTHORITY: u16 = 0x2000;

pub(crate) enum VehicleNoise {
    Horn,
    Siren,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Control {
    Start,
    Stop,
    Lights(bool),
    Horn(bool),
    Lightbar(u8),
    Siren(u8),
    AllDoors(bool),
    Door { part: String, locked: bool },
    Trunk(bool),
    DoorOpen { part: String, open: bool },
    WindowOpen { part: String, open: bool },
    SmashWindow { part: String },
}

/// Capture the authoritative target and original occupancy before the timed action starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VehicleControl {
    id: i16,
    seat: Option<(i16, i32)>,
    control: Control,
}

impl WorldState {
    fn vehicle_near(&self, actor: OnlineId, vehicle: &VehicleState) -> bool {
        self.player(actor).is_some_and(|p| {
            p.pos.z == vehicle.square().z
                && (p.pos.x - vehicle.motion.pos[0]).hypot(p.pos.y - vehicle.motion.pos[1]) <= 7.0
                && vehicle.motion.speed_kmh.abs() <= 3.0
        })
    }

    fn can_use_vehicle(&self, actor: OnlineId) -> bool {
        self.vehicles_enabled()
            && self.player(actor).is_some()
            && self.player_health(actor).is_some_and(|h| h > 0.0)
    }

    /// The expected source seat and vacant destination are checked and mutated in one game-thread operation.
    pub(crate) fn set_vehicle_seat(
        &mut self,
        actor: OnlineId,
        vehicle: i16,
        from: Option<i32>,
        to: Option<i32>,
    ) -> bool {
        if !self.can_use_vehicle(actor)
            || from == to
            || self.vehicle_seat(actor) != from.map(|seat| (vehicle, seat))
        {
            return false;
        }
        let Some(v) = self.vehicle(vehicle) else {
            return false;
        };
        let to_idx = match to {
            Some(seat) => {
                let Ok(index) = usize::try_from(seat) else {
                    return false;
                };
                if !v.seats.get(index).is_some_and(Option::is_none) {
                    return false;
                }
                if from.is_none() {
                    if !self.vehicle_near(actor, v) {
                        return false;
                    }
                    if let Some(passenger) = self
                        .vehicle_def(vehicle)
                        .and_then(|d| d.passenger_ids.get(index))
                    {
                        let door = format!("Door{passenger}");
                        if self.vehicle_door_locked(vehicle, &door).unwrap_or(false)
                            && !self
                                .vehicle_window(vehicle, &format!("Window{passenger}"))
                                .is_some_and(|(condition, open)| condition == 0 || open)
                        {
                            return false;
                        }
                    }
                }
                Some(index)
            }
            None => None,
        };
        // Do not allow the seat transition to teleport a character out of a moving car.
        if to.is_none() && v.engine_running && v.motion.speed_kmh.abs() > 3.0 {
            return false;
        }
        self.edit_vehicle(vehicle, |v| {
            if let Some(seat) = from
                .and_then(|s| usize::try_from(s).ok())
                .and_then(|s| v.seats.get_mut(s))
            {
                *seat = None;
            }
            if let Some(seat) = to_idx.and_then(|s| v.seats.get_mut(s)) {
                *seat = Some(actor);
            }
            if from == Some(0) {
                v.horn = false;
                v.motion.speed_kmh = 0.0;
                v.motion.velocity = [0.0; 3];
                v.motion.throttle = 0.0;
            }
        })
        .is_some()
    }

    /// Also used after player despawn; do not require a live player entity here.
    pub(crate) fn release_vehicle_seat(&mut self, actor: OnlineId) -> Option<(i16, i32)> {
        let (id, seat) = self.vehicle_seat(actor)?;
        self.edit_vehicle(id, |v| {
            if let Some(slot) = usize::try_from(seat).ok().and_then(|s| v.seats.get_mut(s)) {
                *slot = None;
            }
            if seat == 0 {
                v.horn = false;
                v.motion.speed_kmh = 0.0;
                v.motion.velocity = [0.0; 3];
                v.motion.throttle = 0.0;
            }
        })?;
        Some((id, seat))
    }

    fn control_valid(&self, actor: OnlineId, id: i16, control: &Control) -> bool {
        if !self.can_use_vehicle(actor) {
            return false;
        }
        let Some(v) = self.vehicle(id) else {
            return false;
        };
        let seat = self.vehicle_seat(actor);
        let inside = seat.is_some_and(|(target, _)| target == id);
        let driver = seat == Some((id, 0));
        match control {
            Control::Start => {
                driver
                    && !v.engine_running
                    && v.fuel > 0.0
                    && v.battery > 0.10
                    && v.condition > 0
                    && (v.keys_in_ignition || v.hotwired || self.vehicle_easy_use())
            }
            Control::Stop => driver && v.engine_running,
            Control::Lights(on) => driver && (!on || v.battery > 0.0),
            Control::Horn(on) => driver && v.horn != *on && (!on || v.battery > 0.0),
            Control::Lightbar(mode) | Control::Siren(mode) => {
                let index = usize::from(matches!(control, Control::Siren(_)));
                driver
                    && *mode <= 3
                    && v.lightbar[index] != *mode
                    && (*mode == 0 || (v.battery > 0.0 && v.condition > 0))
                    && self.vehicle_def(id).is_some_and(|d| d.has_lightbar)
            }
            Control::AllDoors(_) | Control::Trunk(_) => inside,
            Control::DoorOpen { part, open } => {
                let accessible = inside || (seat.is_none() && self.vehicle_near(actor, v));
                // A repeated request repairs stale client state with the same door delta.
                accessible
                    && self.vehicle_door_index(id, part).is_some()
                    && (!*open
                        || inside
                        || !self.vehicle_door_locked(id, part).unwrap_or(true)
                        || part
                            .strip_prefix("Door")
                            .and_then(|p| self.vehicle_window(id, &format!("Window{p}")))
                            .is_some_and(|(c, open)| c == 0 || open))
            }
            Control::WindowOpen { part, open } => {
                inside
                    && self
                        .vehicle_window(id, part)
                        .is_some_and(|(c, old)| c > 0 && old != *open)
            }
            Control::SmashWindow { part } => {
                (inside || (seat.is_none() && self.vehicle_near(actor, v)))
                    && self.vehicle_window(id, part).is_some_and(|(c, _)| c > 0)
            }
            Control::Door { part, locked } => {
                self.vehicle_door_index(id, part).is_some()
                    && (inside
                        || (seat.is_none()
                            && self.vehicle_near(actor, v)
                            && (*locked
                                || self.vehicle_easy_use()
                                || part
                                    .strip_prefix("Door")
                                    .and_then(|p| self.vehicle_window(id, &format!("Window{p}")))
                                    .is_some_and(|(c, open)| c == 0 || open))))
            }
        }
    }

    pub(crate) fn plan_vehicle_action(
        &self,
        actor: OnlineId,
        action: &VehicleTimedAction,
    ) -> Option<(i64, VehicleControl)> {
        let seat = self.vehicle_seat(actor);
        let (duration, id, control) = match action {
            VehicleTimedAction::DoorOpen {
                vehicle_id,
                part,
                open,
            } => (
                0,
                *vehicle_id,
                Control::DoorOpen {
                    part: part.clone(),
                    open: *open,
                },
            ),
            VehicleTimedAction::WindowOpen {
                vehicle_id,
                part,
                open,
            } => (
                1000,
                *vehicle_id,
                Control::WindowOpen {
                    part: part.clone(),
                    open: *open,
                },
            ),
            VehicleTimedAction::SmashWindow { vehicle_id, part } => (
                700,
                *vehicle_id,
                Control::SmashWindow { part: part.clone() },
            ),
            VehicleTimedAction::StartEngine => {
                let (vehicle_id, _) = seat?;
                (0, vehicle_id, Control::Start)
            }
            VehicleTimedAction::ShutOffEngine => {
                let (vehicle_id, _) = seat?;
                (0, vehicle_id, Control::Stop)
            }
            VehicleTimedAction::LockDoors { vehicle_id, locked } => {
                (200, *vehicle_id, Control::AllDoors(*locked))
            }
            VehicleTimedAction::DoorLock {
                vehicle_id,
                part,
                locked,
            } => (
                if *locked { 0 } else { 20 },
                *vehicle_id,
                Control::Door {
                    part: part.clone(),
                    locked: *locked,
                },
            ),
        };
        self.control_valid(actor, id, &control)
            .then_some((duration, VehicleControl { id, seat, control }))
    }

    pub(crate) fn vehicle_command(
        &mut self,
        actor: OnlineId,
        control: Control,
    ) -> Option<(i16, u16)> {
        let seat @ (vehicle_id, _) = self.vehicle_seat(actor)?;
        self.apply_vehicle_action(
            actor,
            &VehicleControl {
                id: vehicle_id,
                seat: Some(seat),
                control,
            },
        )
    }

    pub(crate) fn damage_vehicle_window(
        &mut self,
        actor: OnlineId,
        id: i16,
        part: &str,
        amount: i8,
    ) -> Option<(i16, u16)> {
        if !(1..=100).contains(&amount)
            || !self.control_valid(actor, id, &Control::SmashWindow { part: part.into() })
        {
            return None;
        }
        let index = self.vehicle_window_index(id, part)?;
        self.edit_vehicle(id, |v| {
            let w = v.windows.entry(index).or_insert((v.condition as i8, false));
            w.0 = w.0.saturating_sub(amount).max(0);
        })?;
        Some((id, WINDOWS))
    }

    pub(crate) fn apply_vehicle_action(
        &mut self,
        actor: OnlineId,
        action: &VehicleControl,
    ) -> Option<(i16, u16)> {
        let VehicleControl { id, seat, control } = action;
        if self.vehicle_seat(actor) != *seat {
            return None;
        }
        if !self.control_valid(actor, *id, control) {
            if let Control::SmashWindow { part } = control
                && self.vehicle_window(*id, part).is_some_and(|(c, _)| c == 0)
            {
                // Animation damageWindow may arrive before the already accepted
                // timed action commits. Re-send the current window result.
                return Some((*id, WINDOWS));
            }
            return None;
        }
        let index = match control {
            Control::Door { part, .. } | Control::DoorOpen { part, .. } => {
                Some(self.vehicle_door_index(*id, part)?)
            }
            Control::WindowOpen { part, .. } | Control::SmashWindow { part } => {
                Some(self.vehicle_window_index(*id, part)?)
            }
            _ => None,
        };
        let mask = self.edit_vehicle(*id, |v| match control {
            Control::Start => {
                v.engine_running = true;
                v.battery = (v.battery - 0.025).max(0.0);
                ENGINE | BATTERY | PROPERTIES | AUTHORITY
            }
            Control::Stop => {
                settle(v);
                ENGINE | AUTHORITY | POSITION
            }
            Control::Lights(on) => {
                v.headlights = *on;
                LIGHTS
            }
            Control::Horn(on) => {
                v.horn = *on;
                HORN
            }
            Control::Lightbar(mode) => {
                v.lightbar[0] = *mode;
                HORN
            }
            Control::Siren(mode) => {
                v.lightbar[1] = *mode;
                HORN
            }
            Control::AllDoors(locked) => {
                v.locked = *locked;
                v.door_locks.clear();
                DOORS
            }
            Control::Door { part, locked } => {
                if is_trunk(part) {
                    v.trunk_locked = *locked;
                } else if let Some(index) = index {
                    v.door_locks.insert(index, *locked);
                }
                DOORS
            }
            Control::DoorOpen { open, .. } => {
                if let Some(i) = index {
                    if *open {
                        v.open_doors.insert(i);
                    } else {
                        v.open_doors.remove(&i);
                    }
                }
                DOORS
            }
            Control::WindowOpen { open, .. } => {
                if let Some(i) = index {
                    v.windows.entry(i).or_insert((v.condition as i8, false)).1 = *open;
                }
                WINDOWS
            }
            Control::SmashWindow { .. } => {
                if let Some(i) = index {
                    v.windows.insert(i, (0, false));
                }
                WINDOWS
            }
            Control::Trunk(locked) => {
                v.trunk_locked = *locked;
                DOORS
            }
        })?;
        Some((*id, mask))
    }

    pub(crate) fn purge_vehicle_occupants(&mut self) -> Vec<(i16, u16)> {
        let departed: Vec<_> = self
            .vehicles()
            .flat_map(|v| v.seats.iter().flatten().copied())
            .filter(|&actor| !self.can_use_vehicle(actor))
            .collect();
        departed
            .into_iter()
            .filter_map(|actor| self.release_vehicle_seat(actor))
            .map(|(id, seat)| {
                (
                    id,
                    0x4000
                        | if seat == 0 {
                            AUTHORITY | HORN | POSITION
                        } else {
                            0
                        },
                )
            })
            .collect()
    }

    pub(crate) fn tick_vehicle_resources(&mut self, day_seconds: u32) -> Vec<(i16, u16)> {
        if !self.vehicles_enabled() {
            return Vec::new();
        }
        let game_minutes = 1440.0 / day_seconds.max(1) as f32;
        let consumption = self.vehicle_gas_consumption();
        let ids: Vec<_> = self
            .vehicles()
            .filter(|v| v.engine_running || v.headlights || v.horn || v.lightbar != [0; 2])
            .map(|v| v.id)
            .collect();
        let mut changes = Vec::new();
        for id in ids {
            let Some(def) = self.vehicle_def(id) else {
                continue;
            };
            let mass = def.mass;
            let max_speed = def.max_speed;
            let lights = def
                .parts
                .iter()
                .filter(|p| p.id.starts_with("Headlight"))
                .count() as f32;
            if let Some(mask) = self.edit_vehicle(id, |v| {
                let before_fuel = v.fuel;
                let before_battery = v.battery;
                let mut mask = 0;
                if v.engine_running {
                    v.fuel = (v.fuel - fuel_used(v, mass, max_speed, consumption, game_minutes))
                        .max(0.0);
                    v.battery = (v.battery + 0.001 * game_minutes).min(1.0);
                    if v.fuel <= 0.0 {
                        settle(v);
                        mask |= ENGINE | AUTHORITY | POSITION;
                    }
                } else if v.lightbar != [0; 2] {
                    let active = v.lightbar.iter().filter(|&&m| m != 0).count() as f32;
                    v.battery = (v.battery - active * 0.000025 * game_minutes).max(0.0);
                }
                if v.headlights {
                    v.battery = (v.battery - lights * 0.000025 * game_minutes).max(0.0);
                    if v.battery <= 0.0 {
                        v.headlights = false;
                        mask |= LIGHTS;
                    }
                }
                if (v.horn || v.lightbar != [0; 2]) && v.battery <= 0.0 {
                    v.horn = false;
                    v.lightbar = [0; 2];
                    mask |= HORN;
                }
                if v.fuel != before_fuel {
                    mask |= FUEL;
                }
                if v.battery != before_battery {
                    mask |= BATTERY;
                }
                mask
            }) && mask != 0
            {
                changes.push((id, mask));
            }
        }
        changes
    }
}

fn settle(v: &mut VehicleState) {
    v.engine_running = false;
    v.motion.speed_kmh = 0.0;
    v.motion.velocity = [0.0; 3];
    v.motion.throttle = 0.0;
    v.motion.engine_speed = 0.0;
    v.motion.gear = 1;
}

// Build 42.23 Vehicles.Update.GasTank: quality/mass/gear-speed/RPM factors.
// Resolved catalog does not expose transmission gear counts; calibrate to the stock normal-car template (4 forward gears).
// RPM/gear are validated physical input; model idle at 1000 RPM even with no physics packets.
fn fuel_used(
    v: &VehicleState,
    mass: f32,
    max_speed: f32,
    multiplier: f32,
    game_minutes: f32,
) -> f32 {
    let quality = 1.0 + (100.0 - f32::from(v.condition)) / 200.0;
    let speed = v.motion.speed_kmh.abs();
    let rpm = v.motion.engine_speed.clamp(1_000.0, 10_000.0);
    let per_minute = if speed.floor() < 1.0 {
        300.0 / (180_000.0 / quality)
    } else {
        let mass_factor = 1.0 + (mass - 1000.0).abs() / 300.0;
        let next_gear_speed =
            max_speed / 4.0 * 0.71 * f32::from(v.motion.gear.saturating_sub(1).max(1));
        ((next_gear_speed - speed) * 350.0).max(800.0) / (90_000.0 / quality / mass_factor)
    };
    (per_minute * multiplier * rpm / 2500.0 * game_minutes).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::{PeerId, WorldPos};
    use barricade_formats::VehicleCatalog;

    const ALICE: OnlineId = OnlineId(1);
    const BOB: OnlineId = OnlineId(2);
    fn fixture() -> WorldState {
        let catalog = VehicleCatalog::parse_vehicles_str(
            r#"
module Base {
    vehicle CarNormal {
        mass = 1000,
        maxSpeed = 100,
        engineForce = 3000,
        seats = 2,
        passenger FrontLeft {}
        passenger FrontRight {}
        part GasTank {
            container { capacity = 40, contentType = Gasoline, }
        }
        part Battery {}
        part HeadlightLeft {}
        part DoorFrontLeft {}
        part DoorFrontRight {}
        part WindowFrontLeft {}
        part WindowFrontRight {}
        part TrunkDoor {}
        part TruckBed {
            container { capacity = 50, }
        }
    }
}
"#,
        )
        .unwrap();
        let mut world = WorldState::default();
        world
            .configure_vehicles(catalog, true, true, |_| None)
            .unwrap();
        let car = world.vehicle(0).unwrap();
        let pos = WorldPos {
            x: car.motion.pos[0],
            y: car.motion.pos[1],
            z: car.square().z,
        };
        assert!(world.spawn_player(ALICE, PeerId(1), "alice".into(), pos));
        assert!(world.spawn_player(BOB, PeerId(2), "bob".into(), pos));
        world
    }

    #[test]
    fn stock_open_close_unlock_and_smash_allow_entering_locked_vehicle() {
        let mut w = fixture();
        let door = |open| VehicleTimedAction::DoorOpen {
            vehicle_id: 0,
            part: "DoorFrontLeft".into(),
            open,
        };
        let action = w.plan_vehicle_action(ALICE, &door(true)).unwrap();
        assert_eq!(action.0, 0);
        assert_eq!(w.apply_vehicle_action(ALICE, &action.1), Some((0, DOORS)));
        assert_eq!(w.vehicle_door_open(0, "DoorFrontLeft"), Some(true));
        assert_eq!(w.apply_vehicle_action(ALICE, &action.1), Some((0, DOORS)));
        assert!(w.set_vehicle_seat(ALICE, 0, None, Some(0)));
        let (_, action) = w.plan_vehicle_action(ALICE, &door(false)).unwrap();
        assert_eq!(w.apply_vehicle_action(ALICE, &action), Some((0, DOORS)));
        assert_eq!(w.vehicle_door_open(0, "DoorFrontLeft"), Some(false));
        let (_, lock) = w
            .plan_vehicle_action(
                ALICE,
                &VehicleTimedAction::LockDoors {
                    vehicle_id: 0,
                    locked: true,
                },
            )
            .unwrap();
        assert!(w.apply_vehicle_action(ALICE, &lock).is_some());
        assert!(w.set_vehicle_seat(ALICE, 0, Some(0), None));
        assert!(!w.set_vehicle_seat(BOB, 0, None, Some(0)));
        assert!(w.plan_vehicle_action(BOB, &door(true)).is_none());
        let (_, smash) = w
            .plan_vehicle_action(
                BOB,
                &VehicleTimedAction::SmashWindow {
                    vehicle_id: 0,
                    part: "WindowFrontLeft".into(),
                },
            )
            .unwrap();
        assert_eq!(
            w.damage_vehicle_window(BOB, 0, "WindowFrontLeft", 100),
            Some((0, WINDOWS))
        );
        assert_eq!(w.apply_vehicle_action(BOB, &smash), Some((0, WINDOWS)));
        assert_eq!(w.vehicle_window(0, "WindowFrontLeft"), Some((0, false)));
        let (_, unlock) = w
            .plan_vehicle_action(
                BOB,
                &VehicleTimedAction::DoorLock {
                    vehicle_id: 0,
                    part: "DoorFrontLeft".into(),
                    locked: false,
                },
            )
            .unwrap();
        assert_eq!(w.apply_vehicle_action(BOB, &unlock), Some((0, DOORS)));
        assert!(w.set_vehicle_seat(BOB, 0, None, Some(0)));
        assert!(w.damage_vehicle_window(ALICE, 0, "GasTank", 100).is_none());
    }

    #[test]
    fn seat_race_driver_authority_and_lock_partition() {
        let mut w = fixture();
        assert!(w.set_vehicle_seat(ALICE, 0, None, Some(0)));
        assert!(!w.set_vehicle_seat(BOB, 0, None, Some(0)));
        assert!(w.set_vehicle_seat(BOB, 0, None, Some(1)));
        assert!(!w.set_vehicle_seat(ALICE, 0, Some(0), Some(1)));
        assert!(!w.set_vehicle_seat(BOB, 0, Some(0), None));
        assert!(w.vehicle_command(BOB, Control::Start).is_none());
        assert!(w.vehicle_command(BOB, Control::Horn(true)).is_none());
        assert!(w.vehicle_command(ALICE, Control::Siren(1)).is_none());
        assert!(w.vehicle_command(ALICE, Control::Lightbar(2)).is_none());
        assert_eq!(
            w.vehicle_command(ALICE, Control::Start),
            Some((0, ENGINE | BATTERY | PROPERTIES | AUTHORITY))
        );
        let v = w.vehicle(0).unwrap();
        assert!(v.engine_running);
        assert!(v.battery < 0.9);
        let lock = VehicleTimedAction::LockDoors {
            vehicle_id: 0,
            locked: true,
        };
        let (duration, plan) = w.plan_vehicle_action(ALICE, &lock).unwrap();
        assert_eq!(duration, 200);
        assert_eq!(w.apply_vehicle_action(ALICE, &plan), Some((0, DOORS)));
        assert_eq!(w.vehicle_door_locked(0, "DoorFrontLeft"), Some(true));
        assert_eq!(w.vehicle_door_locked(0, "TrunkDoor"), Some(false));
        let (_, plan) = w
            .plan_vehicle_action(
                ALICE,
                &VehicleTimedAction::DoorLock {
                    vehicle_id: 0,
                    part: "TrunkDoor".into(),
                    locked: true,
                },
            )
            .unwrap();
        assert_eq!(w.apply_vehicle_action(ALICE, &plan), Some((0, DOORS)));
        assert_eq!(w.vehicle_door_locked(0, "TrunkDoor"), Some(true));
        assert!(w.set_vehicle_seat(ALICE, 0, Some(0), None));
        assert!(w.vehicle(0).unwrap().engine_running);
        assert!(!w.set_vehicle_seat(ALICE, 0, None, Some(0)));
        assert!(w.apply_vehicle_action(ALICE, &plan).is_none());
        assert!(w.set_vehicle_seat(BOB, 0, Some(1), Some(0)));
        assert_eq!(w.vehicle_seat(BOB), Some((0, 0)));
        assert!(w.vehicle_command(BOB, Control::Horn(true)).is_some());
        assert_eq!(w.release_vehicle_seat(BOB), Some((0, 0)));
        assert!(!w.vehicle(0).unwrap().horn);
        assert_eq!(w.vehicle_seat(BOB), None);
    }

    #[test]
    fn ignition_key_and_resources_are_authoritative() {
        let mut w = fixture();
        assert!(w.set_vehicle_seat(ALICE, 0, None, Some(0)));
        w.edit_vehicle(0, |v| v.keys_in_ignition = false).unwrap();
        assert!(w.vehicle_command(ALICE, Control::Start).is_none());
        w.edit_vehicle(0, |v| {
            v.hotwired = true;
            v.battery = 0.05;
        })
        .unwrap();
        assert!(w.vehicle_command(ALICE, Control::Start).is_none());
        w.edit_vehicle(0, |v| {
            v.battery = 0.9;
            v.fuel = 0.00001;
        })
        .unwrap();
        assert!(w.vehicle_command(ALICE, Control::Start).is_some());
        let delta = w.tick_vehicle_resources(3600);
        assert_eq!(
            delta,
            vec![(0, ENGINE | AUTHORITY | BATTERY | FUEL | POSITION)]
        );
        let v = w.vehicle(0).unwrap();
        assert_eq!(v.fuel, 0.0);
        assert!(!v.engine_running);
        assert!(w.vehicle_command(ALICE, Control::Start).is_none());
        assert!(w.vehicle_command(ALICE, Control::Lights(true)).is_some());
        let old_charge = w.vehicle(0).unwrap().battery;
        assert_eq!(w.tick_vehicle_resources(3600), vec![(0, BATTERY)]);
        assert!(w.vehicle(0).unwrap().battery < old_charge);
        w.despawn_player(ALICE).unwrap();
        assert_eq!(
            w.purge_vehicle_occupants(),
            vec![(0, 0x4000 | AUTHORITY | HORN | POSITION)]
        );
        assert_eq!(w.vehicle_seat(ALICE), None);
    }
}
