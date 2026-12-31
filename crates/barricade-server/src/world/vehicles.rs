//! Authoritative, save-local fleet. Vehicle IDs and installed-part item IDs are allocated once.

use std::collections::{BTreeMap, BTreeSet};

use barricade_core::{OnlineId, SquareCoord};
use barricade_formats::{VehicleCatalog, VehicleDef, loot::mix64};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError, packets::STARTER_ITEM_BASE};

use super::{ContainerKey, ItemId, WorldError, WorldState, storage_codec::count};

const TAG: &[u8; 4] = b"VEH6";
const LEGACY_TAG: &[u8; 4] = b"VEH4";
const MAX_PARTS: usize = 255;
const MAX_SEATS: usize = 64;
const MAX_WHEELS: usize = 4;
const LEVEL_HEIGHT: f32 = 2.449_49;
const NEUTRAL_WHEEL: [f32; 4] = [0.0, 0.0, 1.0, 0.2];
// Centers of authored parking-stall VehicleZones near the Muldraugh spawn, map objects.lua.
const STALLS: [(&str, f32, f32); 3] = [
    ("Base.CarNormal", 10688.5, 9379.5),
    ("Base.PickUpVan", 10688.5, 9398.5),
    ("Base.StepVan", 10701.5, 9366.5),
];

#[derive(Debug, Clone, PartialEq)]
pub struct VehicleMotion {
    /// Isometric world x/y and Bullet chassis height (not a tile level).
    pub pos: [f32; 3],
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub speed_kmh: f32,
    pub engine_speed: f32,
    pub throttle: f32,
    pub gear: u8,
    pub wheels: Vec<[f32; 4]>,
}

impl Default for VehicleMotion {
    fn default() -> Self {
        Self {
            pos: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            velocity: [0.0; 3],
            speed_kmh: 0.0,
            engine_speed: 0.0,
            throttle: 0.0,
            gear: 1,
            wheels: Vec::new(),
        }
    }
}

impl VehicleMotion {
    fn square_checked(&self) -> Option<SquareCoord> {
        let [x, y, z] = self.pos;
        let level = (z / LEVEL_HEIGHT).floor();
        (x.is_finite()
            && y.is_finite()
            && level.is_finite()
            && x >= i32::MIN as f32
            && x < i32::MAX as f32
            && y >= i32::MIN as f32
            && y < i32::MAX as f32
            && (-32.0..32.0).contains(&level))
        .then_some(SquareCoord {
            x: x.floor() as i32,
            y: y.floor() as i32,
            z: level as i8,
        })
    }

    fn valid(&self) -> bool {
        self.square_checked().is_some()
            && self
                .rotation
                .iter()
                .chain(&self.velocity)
                .chain(self.wheels.iter().flatten())
                .chain([&self.speed_kmh, &self.engine_speed, &self.throttle])
                .all(|v| v.is_finite())
            && (0.95..=1.05).contains(&self.rotation.iter().map(|n| n * n).sum::<f32>())
            && self.wheels.len() <= MAX_WHEELS
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VehicleState {
    pub id: i16,
    pub script: String,
    pub motion: VehicleMotion,
    /// Litres in the script-defined fuel tank.
    pub fuel: f32,
    /// Normalized battery charge (0..=1).
    pub battery: f32,
    pub condition: u8,
    pub engine_running: bool,
    pub headlights: bool,
    pub horn: bool,
    /// Flash pattern and siren tone, in stock sound-field order.
    pub lightbar: [u8; 2],
    /// Default lock state for doors without a per-part override.
    pub locked: bool,
    pub trunk_locked: bool,
    pub door_locks: BTreeMap<u8, bool>,
    pub open_doors: BTreeSet<u8>,
    pub windows: BTreeMap<u8, (i8, bool)>,
    pub keys_in_ignition: bool,
    pub hotwired: bool,
    pub key_id: i32,
    pub ignition_item_id: Option<u32>,
    pub seats: Vec<Option<OnlineId>>,
    pub last_physics_ms: Option<i64>,
    /// IDs below STARTER_ITEM_BASE, reserved from the global item allocator, never cargo items.
    pub part_item_base: u32,
    pub part_count: u16,
    layout: u64,
}

impl VehicleState {
    pub(crate) fn square(&self) -> SquareCoord {
        // Both the snapshot decoder and authoritative motion acceptance validate coordinates.
        SquareCoord {
            x: self.motion.pos[0].floor() as i32,
            y: self.motion.pos[1].floor() as i32,
            z: (self.motion.pos[2] / LEVEL_HEIGHT).floor() as i8,
        }
    }

    pub(crate) fn part_item_id(&self, index: usize) -> Option<u32> {
        (index < usize::from(self.part_count))
            .then(|| self.part_item_base.checked_add(index as u32))
            .flatten()
    }

    fn valid(&self) -> bool {
        self.id >= 0
            && !self.script.trim().is_empty()
            && self.script.len() <= 256
            && self.motion.valid()
            && self.fuel.is_finite()
            && self.fuel >= 0.0
            && (0.0..=1.0).contains(&self.battery)
            && self.condition <= 100
            && self.lightbar.iter().all(|&m| m <= 3)
            && self.key_id > 0
            && (1..=MAX_SEATS).contains(&self.seats.len())
            && (1..=MAX_PARTS).contains(&usize::from(self.part_count))
            && self.part_item_base > 0
            && self
                .part_item_base
                .checked_add(u32::from(self.part_count))
                .is_some_and(|end| end <= STARTER_ITEM_BASE as u32)
            && self
                .door_locks
                .keys()
                .all(|i| u16::from(*i) < self.part_count)
            && self
                .open_doors
                .iter()
                .all(|i| u16::from(*i) < self.part_count)
            && self.windows.iter().all(|(i, (condition, _))| {
                u16::from(*i) < self.part_count && (0..=100).contains(condition)
            })
    }
}

#[derive(Debug, Default)]
pub(super) struct WorldVehicles {
    enabled: bool,
    seeded: bool,
    catalog: VehicleCatalog,
    records: BTreeMap<i16, VehicleState>,
}

fn layout_hash(def: &VehicleDef) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for id in def.parts.iter().map(|p| &p.id).chain(&def.passenger_ids) {
        for byte in id.bytes().chain([0]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    hash
}

fn wheel_count(def: &VehicleDef) -> usize {
    def.parts
        .iter()
        .filter(|p| p.id.starts_with("Tire"))
        .count()
        .min(MAX_WHEELS)
}

fn trunk_index(def: &VehicleDef) -> Option<i16> {
    def.parts.iter().enumerate().find_map(|(i, part)| {
        (matches!(
            part.id.as_str(),
            "TruckBed" | "TruckBedOpen" | "TrailerTrunk"
        ) && cargo_part_capacity(def, i).is_some())
        .then_some(i as i16)
    })
}

/// The same script-capacity rule is used for seeding, save validation and live transfers.
pub(crate) fn cargo_part_capacity(def: &VehicleDef, i: usize) -> Option<i32> {
    let part = def.parts.get(i)?;
    if part.container_content_type.is_some() {
        return None;
    }
    // Stock seat and glovebox templates inherit MaxCapacity from their mechanic tier.
    let capacity = match part.id.as_str() {
        "TruckBed" | "TruckBedOpen" | "TrailerTrunk" => def.trunk_capacity,
        "GloveBox" => part.container_capacity.unwrap_or(match def.mechanic_type {
            2 => 10,
            3 => 5,
            _ => 3,
        }),
        name if name
            .strip_prefix("Seat")
            .is_some_and(|seat| def.passenger_ids.iter().any(|id| id == seat)) =>
        {
            part.container_capacity.or_else(|| {
                part.item_types
                    .iter()
                    .any(|name| name == "Base.NormalCarSeat")
                    .then_some(20)
            })?
        }
        "TrailerAnimalFood" | "TrailerAnimalEggs" => part.container_capacity?,
        _ => return None,
    };
    (capacity > 0).then_some(capacity)
}

pub(crate) fn is_trunk(part: &str) -> bool {
    matches!(part, "TrunkDoor" | "TrunkDoorOpened" | "DoorRear")
}
fn is_window(part: &str) -> bool {
    part.starts_with("Window") || part.starts_with("Windshield")
}
fn is_door(part: &str) -> bool {
    part.starts_with("Door") || is_trunk(part) || matches!(part, "EngineDoor" | "EngineHood")
}

impl WorldState {
    pub(crate) fn vehicles_enabled(&self) -> bool {
        self.fleet.enabled
    }

    pub(crate) fn vehicle_easy_use(&self) -> bool {
        self.sandbox()
            .and_then(|cfg| cfg.get_bool("VehicleEasyUse"))
            .unwrap_or(false)
    }

    pub(crate) fn vehicle_gas_consumption(&self) -> f32 {
        self.sandbox_f32("CarGasConsumption")
            .unwrap_or(1.0)
            .max(0.0)
    }

    pub(crate) fn siren_attracts_zombies(&self) -> bool {
        self.sandbox()
            .and_then(|cfg| cfg.get_bool("SirenEffectsZombies"))
            .unwrap_or(true)
    }

    pub fn vehicle(&self, id: i16) -> Option<&VehicleState> {
        self.fleet.records.get(&id)
    }

    pub(crate) fn vehicles(&self) -> impl Iterator<Item = &VehicleState> {
        self.fleet.records.values()
    }

    pub(crate) fn vehicle_def(&self, id: i16) -> Option<&VehicleDef> {
        self.fleet.catalog.get(&self.vehicle(id)?.script)
    }

    pub(crate) fn vehicle_seat(&self, actor: OnlineId) -> Option<(i16, i32)> {
        self.vehicles().find_map(|vehicle| {
            let seat = vehicle
                .seats
                .iter()
                .position(|occupant| *occupant == Some(actor))?;
            Some((vehicle.id, i32::try_from(seat).ok()?))
        })
    }

    pub(crate) fn vehicle_door_index(&self, id: i16, part: &str) -> Option<u8> {
        if !is_door(part) {
            return None;
        }
        u8::try_from(self.vehicle_part_index(id, part)?).ok()
    }

    pub(crate) fn vehicle_door_locked(&self, id: i16, part: &str) -> Option<bool> {
        let v = self.vehicle(id)?;
        let index = self.vehicle_door_index(id, part)?;
        if is_trunk(part) {
            Some(v.trunk_locked)
        } else {
            Some(v.door_locks.get(&index).copied().unwrap_or(v.locked))
        }
    }

    pub(crate) fn vehicle_window_index(&self, id: i16, part: &str) -> Option<u8> {
        is_window(part)
            .then(|| u8::try_from(self.vehicle_part_index(id, part)?).ok())
            .flatten()
    }

    pub(crate) fn vehicle_window(&self, id: i16, part: &str) -> Option<(i8, bool)> {
        let v = self.vehicle(id)?;
        let index = self.vehicle_window_index(id, part)?;
        Some(
            v.windows
                .get(&index)
                .copied()
                .unwrap_or((v.condition as i8, false)),
        )
    }

    pub(crate) fn vehicle_door_open(&self, id: i16, part: &str) -> Option<bool> {
        let index = self.vehicle_door_index(id, part)?;
        Some(self.vehicle(id)?.open_doors.contains(&index))
    }

    pub(crate) fn vehicle_part_index(&self, id: i16, name: &str) -> Option<i16> {
        self.vehicle_def(id)?
            .parts
            .iter()
            .position(|p| p.id == name)
            .map(|i| i as i16)
    }

    /// Only authoritative seat/engine/lock/resource handlers edit live vehicle records.
    pub(crate) fn edit_vehicle<T>(
        &mut self,
        id: i16,
        edit: impl FnOnce(&mut VehicleState) -> T,
    ) -> Option<T> {
        let result = edit(self.fleet.records.get_mut(&id)?);
        self.changed();
        Some(result)
    }

    pub(crate) fn configure_vehicles(
        &mut self,
        catalog: VehicleCatalog,
        enabled: bool,
        spawn_enabled: bool,
        mint_condition: impl Fn(&str) -> Option<u16>,
    ) -> Result<(), WorldError> {
        if enabled && !catalog.is_empty() {
            for v in self.vehicles() {
                let def = catalog
                    .get(&v.script)
                    .ok_or(WorldError::InvalidVehicle("missing saved vehicle script"))?;
                if v.layout != layout_hash(def)
                    || usize::from(v.part_count) != def.parts.len()
                    || v.seats.len() != usize::from(def.seats)
                    || v.motion.wheels.len() != wheel_count(def)
                    || v.fuel > def.gas_tank_capacity
                    || (!def.has_lightbar && v.lightbar != [0; 2])
                    || v.door_locks.keys().any(|i| {
                        def.parts
                            .get(usize::from(*i))
                            .is_none_or(|part| !is_door(&part.id) || is_trunk(&part.id))
                    })
                    || v.open_doors.iter().any(|i| {
                        def.parts
                            .get(usize::from(*i))
                            .is_none_or(|p| !is_door(&p.id))
                    })
                    || v.windows.keys().any(|i| {
                        def.parts
                            .get(usize::from(*i))
                            .is_none_or(|p| !is_window(&p.id))
                    })
                {
                    return Err(WorldError::InvalidVehicle(
                        "saved vehicle differs from installed script",
                    ));
                }
            }
            for key in self.occupied_containers() {
                if let ContainerKey::VehiclePart {
                    vehicle_id,
                    part_index,
                    ..
                } = key
                    && let Some(v) = self.vehicle(vehicle_id)
                    && catalog
                        .get(&v.script)
                        .is_none_or(|d| cargo_part_capacity(d, part_index as usize).is_none())
                {
                    return Err(WorldError::InvalidVehicle(
                        "saved vehicle cargo is not a script container",
                    ));
                }
            }
        }
        self.fleet.enabled = enabled && !catalog.is_empty();
        self.fleet.catalog = catalog;
        if self.fleet.enabled {
            let count = self
                .fleet
                .records
                .values()
                .filter(|v| v.ignition_item_id.is_none())
                .count() as u64;
            let next = self
                .next_item_id
                .checked_add(count)
                .filter(|n| *n <= STARTER_ITEM_BASE as u64)
                .ok_or(WorldError::CounterExhausted)?;
            if count != 0 {
                for v in self
                    .fleet
                    .records
                    .values_mut()
                    .filter(|v| v.ignition_item_id.is_none())
                {
                    v.ignition_item_id = Some(self.next_item_id as u32);
                    self.next_item_id += 1;
                }
                self.next_item_id = next;
                self.changed();
            }
        }
        if self.fleet.enabled && spawn_enabled && !self.fleet.seeded {
            self.seed_vehicles(mint_condition)?;
        }
        Ok(())
    }

    /// Spawn one catalogue-backed vehicle through the existing world allocator.
    /// The caller is responsible for authenticating the administrator.
    pub(crate) fn spawn_admin_vehicle(
        &mut self,
        script: &str,
        pos: barricade_core::WorldPos,
    ) -> Result<i16, WorldError> {
        if !self.fleet.enabled || pos.z != 0 {
            return Err(WorldError::InvalidVehicle("vehicles unavailable"));
        }
        let def = self
            .fleet
            .catalog
            .get(script)
            .ok_or(WorldError::InvalidVehicle("unknown script"))?;
        if !(1..=MAX_SEATS).contains(&usize::from(def.seats))
            || !(1..=MAX_PARTS).contains(&def.parts.len())
            || !def.gas_tank_capacity.is_finite()
            || def.gas_tank_capacity <= 0.
        {
            return Err(WorldError::InvalidVehicle("unsupported admin vehicle"));
        }
        let occupied = self
            .containers
            .keys()
            .chain(self.container_index.keys())
            .filter_map(|k| match k {
                ContainerKey::VehiclePart { vehicle_id, .. } => Some(*vehicle_id),
                _ => None,
            })
            .chain(self.fleet.records.keys().copied())
            .collect::<BTreeSet<_>>();
        let id = (0..i16::MAX)
            .find(|i| !occupied.contains(i))
            .ok_or(WorldError::CounterExhausted)?;
        let base = self.next_item_id;
        let next = base
            .checked_add(def.parts.len() as u64 + 1)
            .filter(|n| *n <= STARTER_ITEM_BASE as u64)
            .ok_or(WorldError::CounterExhausted)?;
        let [x, y] = (0..8)
            .find_map(|i| {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = a.sin_cos();
                let (x, y) = (pos.x + 5. * cos, pos.y + 5. * sin);
                self.fleet
                    .records
                    .values()
                    .all(|v| (v.motion.pos[0] - x).hypot(v.motion.pos[1] - y) >= 4.)
                    .then_some([x, y])
            })
            .ok_or(WorldError::InvalidVehicle("parking area occupied"))?;
        let random = mix64(self.world_seed ^ id as u64);
        let v = VehicleState {
            id,
            script: script.into(),
            motion: VehicleMotion {
                pos: [x, y, 0.33306],
                rotation: [0., 0.70710677, 0., 0.70710677],
                wheels: vec![NEUTRAL_WHEEL; wheel_count(def)],
                ..VehicleMotion::default()
            },
            fuel: def.gas_tank_capacity * 0.7,
            battery: 0.9,
            condition: 95,
            engine_running: false,
            headlights: false,
            horn: false,
            lightbar: [0; 2],
            locked: false,
            trunk_locked: false,
            door_locks: BTreeMap::new(),
            open_doors: BTreeSet::new(),
            windows: BTreeMap::new(),
            keys_in_ignition: true,
            hotwired: false,
            key_id: ((random >> 32) as i32 & i32::MAX).max(1),
            ignition_item_id: Some((next - 1) as u32),
            seats: vec![None; usize::from(def.seats)],
            last_physics_ms: None,
            part_item_base: base as u32,
            part_count: def.parts.len() as u16,
            layout: layout_hash(def),
        };
        self.next_item_id = next;
        self.fleet.records.insert(id, v);
        self.fleet.seeded = true;
        self.changed();
        Ok(id)
    }

    fn seed_vehicles(
        &mut self,
        mint_condition: impl Fn(&str) -> Option<u16>,
    ) -> Result<(), WorldError> {
        // Legacy v5 occupied/registered part IDs belong to the old stationary storage model.
        // Never reinterpret them as cargo on a different newly seeded car.
        let mut occupied = self
            .containers
            .keys()
            .chain(self.container_index.keys())
            .filter_map(|k| match k {
                ContainerKey::VehiclePart { vehicle_id, .. } => Some(*vehicle_id),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        occupied.extend(self.fleet.records.keys().copied());
        let mut seeded = 0;
        for (script, x, y) in STALLS {
            let Some(def) = self.fleet.catalog.get(script) else {
                continue;
            };
            if !(1..=MAX_SEATS).contains(&usize::from(def.seats))
                || !(1..=MAX_PARTS).contains(&def.parts.len())
                || !def.gas_tank_capacity.is_finite()
                || def.gas_tank_capacity <= 0.0
            {
                continue;
            }
            let id = (0..i16::MAX)
                .find(|id| !occupied.contains(id))
                .ok_or(WorldError::CounterExhausted)?;
            occupied.insert(id);
            let base = self.next_item_id;
            let next = base
                .checked_add(def.parts.len() as u64 + 1)
                .filter(|n| *n <= STARTER_ITEM_BASE as u64)
                .ok_or(WorldError::CounterExhausted)?;
            let random = mix64(self.world_seed ^ (id as u64));
            let starter = seeded == 0;
            let v = VehicleState {
                id,
                script: script.into(),
                motion: VehicleMotion {
                    pos: [x, y, 0.333_06],
                    rotation: [
                        0.0,
                        std::f32::consts::FRAC_1_SQRT_2,
                        0.0,
                        std::f32::consts::FRAC_1_SQRT_2,
                    ],
                    wheels: vec![NEUTRAL_WHEEL; wheel_count(def)],
                    ..VehicleMotion::default()
                },
                fuel: def.gas_tank_capacity
                    * if starter {
                        0.7
                    } else {
                        (25 + random % 40) as f32 / 100.0
                    },
                battery: if starter {
                    0.9
                } else {
                    (65 + random % 28) as f32 / 100.0
                },
                condition: if starter {
                    95
                } else {
                    65 + (random % 28) as u8
                },
                engine_running: false,
                headlights: false,
                horn: false,
                lightbar: [0; 2],
                locked: !starter,
                trunk_locked: !starter,
                door_locks: BTreeMap::new(),
                open_doors: BTreeSet::new(),
                windows: BTreeMap::new(),
                keys_in_ignition: starter,
                hotwired: false,
                key_id: ((random >> 32) as i32 & i32::MAX).max(1),
                ignition_item_id: Some((next - 1) as u32),
                seats: vec![None; usize::from(def.seats)],
                last_physics_ms: None,
                part_item_base: base as u32,
                part_count: def.parts.len() as u16,
                layout: layout_hash(def),
            };
            let trunk = trunk_index(def).map(|part_index| ContainerKey::VehiclePart {
                square: v.square(),
                vehicle_id: id,
                part_index,
            });
            self.next_item_id = next;
            self.fleet.records.insert(id, v);
            if let Some(key) = trunk {
                for name in ["Base.Bandage", "Base.Hammer"] {
                    if let Some(condition) = mint_condition(name) {
                        if self.next_item_id >= STARTER_ITEM_BASE as u64 {
                            return Err(WorldError::CounterExhausted);
                        }
                        self.mint_item(name, condition, key)?;
                    }
                }
            }
            seeded += 1;
        }
        if seeded > 0 {
            self.fleet.seeded = true;
            self.changed();
            tracing::info!(seeded, "seeded Muldraugh parking vehicles");
        }
        Ok(())
    }

    /// Move every registered direct part container and its item index together with the live car.
    /// Nested bag keys remain stable by item ID; their root follows the re-keyed direct item.
    /// All preconditions are checked before any record changes, so stale/colliding cargo cannot move twice.
    pub(crate) fn move_vehicle(&mut self, id: i16, motion: VehicleMotion, timestamp: i64) -> bool {
        let Some(v) = self.vehicle(id) else {
            return false;
        };
        if !self.fleet.enabled
            || !motion.valid()
            || motion.wheels.len() != v.motion.wheels.len()
            || timestamp < 0
            || v.last_physics_ms.is_some_and(|last| timestamp <= last)
        {
            return false;
        }
        let Some(destination) = motion.square_checked() else {
            return false;
        };
        let origin = v.square();
        if origin != destination {
            let keys = (0..v.part_count)
                .map(|index| {
                    let part_index = index as i16;
                    let key = |square| ContainerKey::VehiclePart {
                        square,
                        vehicle_id: id,
                        part_index,
                    };
                    (key(origin), key(destination))
                })
                .collect::<Vec<_>>();
            if keys.iter().any(|(from, to)| {
                self.container_index.contains_key(to)
                    || self.containers.contains_key(to)
                    || self.container_index.get(from).is_some_and(|ids| {
                        ids.iter()
                            .any(|i| self.items.get(i).is_none_or(|r| r.location != *from))
                    })
            }) {
                return false;
            }
            for (from, to) in keys {
                self.rebind_inventory(from, to);
                if let Some(name) = self.containers.remove(&from) {
                    self.containers.insert(to, name);
                }
            }
        }
        // Driver ownership/session timestamp and movement bounds are checked by the packet handler.
        self.edit_vehicle(id, |v| {
            v.motion = motion;
            v.last_physics_ms = Some(timestamp);
        });
        true
    }

    fn validate_vehicle_storage(&self, next_item_id: u64) -> Result<(), ProtocolError> {
        let invalid = || ProtocolError::InvalidField("invalid vehicle state or cargo");
        if self.fleet.seeded == self.fleet.records.is_empty() {
            return Err(invalid());
        }
        let mut ranges = BTreeSet::new();
        for v in self.vehicles() {
            if !v.valid() {
                return Err(invalid());
            }
            let start = u64::from(v.part_item_base);
            let end = start + u64::from(v.part_count);
            if end > next_item_id
                || !ranges.insert((start, end))
                || self
                    .items
                    .range(ItemId(start)..ItemId(end))
                    .next()
                    .is_some()
            {
                return Err(invalid());
            }
        }
        for v in self.vehicles() {
            if let Some(key) = v.ignition_item_id {
                let key = u64::from(key);
                if key == 0
                    || key >= next_item_id
                    || key >= STARTER_ITEM_BASE as u64
                    || !ranges.insert((key, key + 1))
                    || self.items.contains_key(&ItemId(key))
                {
                    return Err(invalid());
                }
            }
        }
        let mut previous_end = 0;
        for &(start, end) in &ranges {
            if previous_end > start {
                return Err(invalid());
            }
            previous_end = end;
        }
        for p in self.life.guns.values().flat_map(|g| g.parts.values()) {
            let id = p.id as u64;
            if ranges
                .range(..=(id, u64::MAX))
                .next_back()
                .is_some_and(|&(_, end)| id < end)
            {
                return Err(invalid());
            }
        }
        for key in self.occupied_containers() {
            if let ContainerKey::VehiclePart {
                square,
                vehicle_id,
                part_index,
            } = key
                && let Some(v) = self.vehicle(vehicle_id)
                && (square != v.square() || part_index < 0 || part_index as u16 >= v.part_count)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(super) fn write_vehicles(
        &self,
        w: &mut PacketWriter,
        max_bytes: usize,
    ) -> Result<(), ProtocolError> {
        self.validate_vehicle_storage(self.next_item_id)?;
        if !self.fleet.seeded {
            return Ok(());
        }
        w.write_bytes(TAG);
        w.write_u32_be(self.fleet.records.len() as u32);
        for v in self.vehicles() {
            w.write_i16_be(v.id);
            w.write_pz_string(&v.script)?;
            for n in v
                .motion
                .pos
                .iter()
                .chain(&v.motion.rotation)
                .chain([&v.fuel, &v.battery])
            {
                w.write_f32_be(*n);
            }
            w.write_u8(v.condition);
            for b in [
                v.engine_running,
                v.headlights,
                v.locked,
                v.trunk_locked,
                v.keys_in_ignition,
                v.hotwired,
            ] {
                w.write_bool(b);
            }
            w.write_i32_be(v.key_id);
            w.write_u8(v.seats.len() as u8);
            w.write_u8(v.motion.wheels.len() as u8);
            w.write_u32_be(v.part_item_base);
            w.write_u16_be(v.part_count);
            w.write_u64_be(v.layout);
            w.write_u16_be(v.door_locks.len() as u16);
            for (&index, &locked) in &v.door_locks {
                w.write_u8(index);
                w.write_bool(locked);
            }
            w.write_u32_be(v.ignition_item_id.unwrap_or(0));
            w.write_u16_be(v.open_doors.len() as u16);
            for &i in &v.open_doors {
                w.write_u8(i);
            }
            w.write_u16_be(v.windows.len() as u16);
            for (&i, &(condition, open)) in &v.windows {
                w.write_u8(i);
                w.write_i8(condition);
                w.write_bool(open);
            }
            w.write_bytes(&v.lightbar);
            if w.len() > max_bytes {
                return Err(ProtocolError::LimitExceeded {
                    kind: "vehicle snapshot",
                    len: w.len(),
                    max: max_bytes,
                });
            }
        }
        Ok(())
    }

    pub(super) fn read_vehicles(
        &mut self,
        r: &mut PacketReader<'_>,
        next_item_id: u64,
    ) -> Result<(), ProtocolError> {
        let invalid = || ProtocolError::InvalidField("invalid vehicle extension");
        let tag = r.read_bytes_exact(TAG.len())?;
        let legacy = tag == LEGACY_TAG;
        if !legacy && tag != b"VEH5" && tag != TAG {
            return Err(invalid());
        }
        let n = count(r, 69, invalid())?;
        if n == 0 || n > i16::MAX as usize {
            return Err(invalid());
        }
        for _ in 0..n {
            let id = r.read_i16_be()?;
            let script = r.read_pz_string()?;
            let pos = [r.read_f32_be()?, r.read_f32_be()?, r.read_f32_be()?];
            let rotation = [
                r.read_f32_be()?,
                r.read_f32_be()?,
                r.read_f32_be()?,
                r.read_f32_be()?,
            ];
            let fuel = r.read_f32_be()?;
            let battery = r.read_f32_be()?;
            let condition = r.read_u8()?;
            let engine_running = r.read_bool()?;
            let headlights = r.read_bool()?;
            let locked = r.read_bool()?;
            let trunk_locked = r.read_bool()?;
            let keys_in_ignition = r.read_bool()?;
            let hotwired = r.read_bool()?;
            let key_id = r.read_i32_be()?;
            let seats = usize::from(r.read_u8()?);
            let wheels = usize::from(r.read_u8()?);
            let part_item_base = r.read_u32_be()?;
            let part_count = r.read_u16_be()?;
            let layout = r.read_u64_be()?;
            let lock_count = usize::from(r.read_u16_be()?);
            if !(1..=MAX_SEATS).contains(&seats)
                || wheels > MAX_WHEELS
                || lock_count > usize::from(part_count)
                || lock_count > MAX_PARTS
            {
                return Err(invalid());
            }
            let mut door_locks = BTreeMap::new();
            for _ in 0..lock_count {
                if door_locks.insert(r.read_u8()?, r.read_bool()?).is_some() {
                    return Err(invalid());
                }
            }
            let mut open_doors = BTreeSet::new();
            let mut windows = BTreeMap::new();
            let ignition_item_id = if legacy {
                None
            } else {
                let id = r.read_u32_be()?;
                (id != 0).then_some(id)
            };
            if !legacy {
                let n = usize::from(r.read_u16_be()?);
                if n > usize::from(part_count) {
                    return Err(invalid());
                }
                for _ in 0..n {
                    if !open_doors.insert(r.read_u8()?) {
                        return Err(invalid());
                    }
                }
                let n = usize::from(r.read_u16_be()?);
                if n > usize::from(part_count) {
                    return Err(invalid());
                }
                for _ in 0..n {
                    if windows
                        .insert(r.read_u8()?, (r.read_i8()?, r.read_bool()?))
                        .is_some()
                    {
                        return Err(invalid());
                    }
                }
            }
            let v = VehicleState {
                id,
                script,
                motion: VehicleMotion {
                    pos,
                    rotation,
                    wheels: vec![NEUTRAL_WHEEL; wheels],
                    ..VehicleMotion::default()
                },
                fuel,
                battery,
                condition,
                engine_running,
                headlights,
                horn: false,
                lightbar: if tag == TAG {
                    [r.read_u8()?, r.read_u8()?]
                } else {
                    [0; 2]
                },
                locked,
                trunk_locked,
                door_locks,
                open_doors,
                windows,
                keys_in_ignition,
                hotwired,
                key_id,
                ignition_item_id,
                seats: vec![None; seats],
                last_physics_ms: None,
                part_item_base,
                part_count,
                layout,
            };
            if self.fleet.records.insert(id, v).is_some() {
                return Err(invalid());
            }
        }
        self.fleet.seeded = true;
        self.validate_vehicle_storage(next_item_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"
        module Base {
            vehicle CarNormal {
                mass = 800, engineForce = 4000, maxSpeed = 90, extents = 0.9 0.7 2.6,
                passenger FrontLeft {} passenger FrontRight {}
                part DoorFrontLeft {} part DoorFrontRight {} part WindowFrontLeft {}
                part TruckBed { container { capacity = 40, } }
                part GloveBox { container { capacity = 10, } }
                part GasTank { container { capacity = 40, contentType = Gasoline, } }
                part TireFrontLeft {} part TireFrontRight {} part TireRearLeft {} part TireRearRight {}
            }
        }
    "#;

    fn catalog() -> VehicleCatalog {
        VehicleCatalog::parse_vehicles_str(FIXTURE).unwrap()
    }

    fn seed(world: &mut WorldState) {
        world
            .configure_vehicles(catalog(), true, true, |_| Some(10))
            .unwrap();
    }

    fn trunk(world: &WorldState, id: i16) -> ContainerKey {
        ContainerKey::VehiclePart {
            vehicle_id: id,
            square: world.vehicle(id).unwrap().square(),
            part_index: world.vehicle_part_index(id, "TruckBed").unwrap(),
        }
    }

    #[test]
    fn deterministic_seed_reserves_part_ids_and_migrates_all_cargo_once() {
        let mut world = WorldState::default();
        let legacy = ContainerKey::VehiclePart {
            square: SquareCoord { x: 5, y: 6, z: 0 },
            vehicle_id: 0,
            part_index: 2,
        };
        let old_item = world.mint_item("Base.Bandage", 10, legacy).unwrap();
        seed(&mut world);
        assert_eq!(world.vehicles().count(), 1);
        let v = world.vehicle(1).unwrap();
        assert_eq!(v.motion.pos, [10688.5, 9379.5, 0.333_06]);
        assert!(v.keys_in_ignition && !v.engine_running && !v.locked);
        assert_eq!(v.fuel, 28.0);
        assert_eq!(v.motion.wheels.len(), 4);
        let part_ids: Vec<_> = (0..usize::from(v.part_count))
            .map(|i| v.part_item_id(i).unwrap())
            .collect();
        assert!(
            part_ids
                .iter()
                .all(|i| world.get_item(ItemId(u64::from(*i))).is_none())
        );
        assert!(v.part_item_id(part_ids.len()).is_none());
        let from = trunk(&world, 1);
        assert_eq!(world.items_in_container(from).len(), 2);
        let bag = world.mint_item("Base.Bag_DuffelBag", 10, from).unwrap();
        let child = world
            .mint_item("Base.Bandage", 10, ContainerKey::Bag(bag))
            .unwrap();
        let mut motion = world.vehicle(1).unwrap().motion.clone();
        motion.pos[0] += 1.25;
        assert!(world.move_vehicle(1, motion.clone(), 42));
        let to = trunk(&world, 1);
        assert_ne!(from, to);
        assert!(world.items_in_container(from).is_empty());
        assert_eq!(world.items_in_container(to).len(), 3);
        assert_eq!(
            world.get_item(child).unwrap().location,
            ContainerKey::Bag(bag)
        );
        assert_eq!(world.container_root(ContainerKey::Bag(bag)), Some(to));
        assert_eq!(world.get_item(old_item).unwrap().location, legacy);
        assert!(!world.move_vehicle(1, motion.clone(), 42));
        motion.pos[0] = f32::NAN;
        assert!(!world.move_vehicle(1, motion, 43));
        assert_eq!(trunk(&world, 1), to);
        assert_eq!(world.vehicle(1).unwrap().last_physics_ms, Some(42));
        world.assert_invariants();
        let next = world.next_item_id;
        seed(&mut world);
        assert_eq!(world.next_item_id, next);
        assert_eq!(world.items_in_container(to).len(), 3);
    }

    #[test]
    fn veh4_and_veh5_default_to_silent_and_accessible_parts_roundtrip() {
        let mut world = WorldState::default();
        seed(&mut world);
        let mut w = PacketWriter::new();
        world.write_vehicles(&mut w, 65536).unwrap();
        let mut legacy = w.finish().to_vec();
        legacy[..4].copy_from_slice(b"VEH5");
        legacy.truncate(legacy.len() - 2);
        let mut restored = WorldState::default();
        restored
            .read_vehicles(&mut PacketReader::new(&legacy), world.next_item_id)
            .unwrap();
        assert_eq!(restored.vehicle(0).unwrap().lightbar, [0; 2]);
        legacy[..4].copy_from_slice(b"VEH4");
        legacy.truncate(legacy.len() - 8);
        let mut restored = WorldState::default();
        restored
            .read_vehicles(&mut PacketReader::new(&legacy), world.next_item_id)
            .unwrap();
        let v = restored.vehicle(0).unwrap();
        assert!(v.ignition_item_id.is_none() && v.windows.is_empty() && v.open_doors.is_empty());
        let door = world.vehicle_door_index(0, "DoorFrontLeft").unwrap();
        let window = world.vehicle_window_index(0, "WindowFrontLeft").unwrap();
        world.edit_vehicle(0, |v| {
            v.open_doors.insert(door);
            v.windows.insert(window, (0, false));
        });
        let mut w = PacketWriter::new();
        world.write_vehicles(&mut w, 65536).unwrap();
        let mut restored = WorldState::default();
        restored
            .read_vehicles(&mut PacketReader::new(w.as_slice()), world.next_item_id)
            .unwrap();
        let v = restored.vehicle(0).unwrap();
        assert!(v.ignition_item_id.is_some() && v.open_doors.contains(&door));
        assert_eq!(v.windows.get(&window), Some(&(0, false)));
    }

    #[test]
    fn snapshot_keeps_pose_resources_ids_and_locks_but_clears_session_authority() {
        let mut world = WorldState::default();
        seed(&mut world);
        world.edit_vehicle(0, |v| {
            v.fuel = 3.25;
            v.battery = 0.71;
            v.condition = 82;
            v.seats[0] = Some(OnlineId(14));
            v.headlights = true;
            v.horn = true;
            v.door_locks.insert(1, true);
            v.trunk_locked = true;
        });
        let mut motion = world.vehicle(0).unwrap().motion.clone();
        motion.pos[1] += 3.0;
        motion.speed_kmh = 3.0;
        assert!(world.move_vehicle(0, motion, 70));
        let old_trunk = trunk(&world, 0);
        let mut w = PacketWriter::new();
        world.write_vehicles(&mut w, 65536).unwrap();
        let bytes = w.as_slice();
        assert_eq!(&bytes[..4], TAG);
        let mut restored = WorldState {
            next_item_id: world.next_item_id,
            ..Default::default()
        };
        for item in world.items() {
            restored
                .insert_item(super::super::ItemRecord {
                    id: item.id,
                    full_type: item.full_type.clone(),
                    condition: item.condition,
                    location: item.location,
                    food_fraction: item.food_fraction,
                })
                .unwrap();
        }
        let mut reader = PacketReader::new(bytes);
        restored
            .read_vehicles(&mut reader, world.next_item_id)
            .unwrap();
        reader.ensure_eof().unwrap();
        let v = restored.vehicle(0).unwrap();
        let before = world.vehicle(0).unwrap();
        assert_eq!(v.motion.pos, before.motion.pos);
        assert_eq!(v.motion.rotation, before.motion.rotation);
        assert_eq!((v.fuel, v.battery, v.condition), (3.25, 0.71, 82));
        assert_eq!(v.key_id, before.key_id);
        assert_eq!(v.part_item_base, before.part_item_base);
        assert_eq!(v.door_locks, before.door_locks);
        assert!(v.headlights && v.trunk_locked && !v.horn);
        assert!(v.seats.iter().all(Option::is_none));
        assert_eq!(v.last_physics_ms, None);
        assert_eq!(v.motion.speed_kmh, 0.0);
        assert!(!restored.vehicles_enabled());
        restored
            .configure_vehicles(VehicleCatalog::default(), false, true, |_| Some(10))
            .unwrap();
        assert_eq!(restored.vehicle(0).unwrap().key_id, before.key_id);
        seed(&mut restored);
        assert!(restored.vehicles_enabled());
        assert_eq!(restored.next_item_id, world.next_item_id);
        assert_eq!(restored.vehicles().count(), 1);
        assert_eq!(restored.items_in_container(old_trunk).len(), 2);
        restored.assert_invariants();
        let mut bad = bytes.to_vec();
        // Header, vehicle ID, length-prefixed script, nine floats, flags, key, seat/wheel counts.
        let range_start = 8 + 2 + 2 + before.script.len() + 36 + 1 + 6 + 4 + 2;
        bad[range_start..range_start + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            WorldState::default()
                .read_vehicles(&mut PacketReader::new(&bad), world.next_item_id)
                .is_err()
        );
        assert!(
            WorldState::default()
                .read_vehicles(
                    &mut PacketReader::new(&bytes[..bytes.len() - 1]),
                    world.next_item_id
                )
                .is_err()
        );
        // Same part count but a different part name/order cannot reinterpret saved cargo.
        let changed =
            VehicleCatalog::parse_vehicles_str(&FIXTURE.replace("TruckBed", "TruckBedOpen"))
                .unwrap();
        assert!(
            restored
                .configure_vehicles(changed, true, true, |_| Some(10))
                .is_err()
        );
    }

    #[test]
    fn disabled_or_empty_fleet_writes_no_extension_and_can_later_enable() {
        let mut world = WorldState::default();
        world
            .configure_vehicles(catalog(), false, true, |_| Some(10))
            .unwrap();
        let mut w = PacketWriter::new();
        world.write_vehicles(&mut w, 65536).unwrap();
        assert!(w.as_slice().is_empty());
        world
            .configure_vehicles(catalog(), true, false, |_| Some(10))
            .unwrap();
        assert_eq!(world.vehicles().count(), 0);
        seed(&mut world);
        assert_eq!(world.vehicles().count(), 1);
    }
}
