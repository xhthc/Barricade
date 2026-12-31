use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::session::SessionManager;
use crate::world::vehicles::VehicleState;
use crate::world::{ContainerKey, WorldState};
use barricade_core::{ChunkCoord, OnlineId, PeerId};
use barricade_formats::{VehicleDef, VehiclePartDef};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};

pub(super) const POSITION: u16 = 0x0002;
pub(super) const ENGINE: u16 = 0x0004;
pub(super) const LIGHTS: u16 = 0x0008;
pub(super) const FUEL: u16 = 0x0010;
pub(super) const BATTERY: u16 = 0x0020;
pub(super) const DOORS: u16 = 0x0200;
const WINDOWS: u16 = 0x0100;
pub(super) const HORN: u16 = 0x0400;
pub(super) const PROPERTIES: u16 = 0x1000;
pub(super) const AUTHORITY: u16 = 0x2000;
pub(super) const PASSENGERS: u16 = 0x4000;

pub(super) fn vehicle_authority(v: &VehicleState) -> VehicleAuth {
    match v
        .seats
        .first()
        .copied()
        .flatten()
        .filter(|_| v.engine_running)
    {
        Some(id) => VehicleAuth {
            mode: 3,
            owner: id.0,
        },
        None => VehicleAuth { mode: 0, owner: -1 },
    }
}

pub(super) fn vehicle_visible(world: &WorldState, viewer: OnlineId, chunk: ChunkCoord) -> bool {
    world
        .subscribers_for_chunk(chunk)
        .is_some_and(|ids| ids.contains(&viewer))
}

fn passengers(v: &VehicleState) -> Vec<i16> {
    v.seats.iter().map(|id| id.map_or(-1, |id| id.0)).collect()
}

fn pose(v: &VehicleState) -> VehiclePose {
    VehiclePose {
        position: v.motion.pos,
        rotation: v.motion.rotation,
        velocity: v.motion.velocity,
        engine_speed: v.motion.engine_speed,
        throttle: v.motion.throttle,
    }
}

fn interp(v: &VehicleState, now: i64) -> VehicleInterp {
    VehicleInterp {
        time_ms: v.last_physics_ms.unwrap_or(now),
        pose: pose(v),
        wheels: v.motion.wheels.clone(),
    }
}

fn light(id: &str) -> bool {
    matches!(
        id,
        "HeadlightLeft" | "HeadlightRight" | "HeadlightRearLeft" | "HeadlightRearRight"
    )
}

fn door(world: &WorldState, vehicle: i16, part: &str) -> Option<VehicleDoorWire> {
    world
        .vehicle_door_locked(vehicle, part)
        .map(|locked| VehicleDoorWire {
            open: world.vehicle_door_open(vehicle, part).unwrap_or(false),
            locked,
            broken_lock: false,
        })
}

impl ProtocolHandler {
    /// Resolve installed parts against the actual dictionary. Stock mechanical parts
    /// often append a type suffix (1 standard, 2 heavy-duty, 3 sport) at runtime.
    fn installed_vehicle_item(
        &self,
        part: &VehiclePartDef,
        def: &VehicleDef,
        v: &VehicleState,
        index: usize,
    ) -> Result<Option<(String, Vec<u8>)>, ProtocolError> {
        let Some(id) = v.part_item_id(index).and_then(|id| i32::try_from(id).ok()) else {
            return Ok(None);
        };
        let target_capacity = if part.id == "GasTank" {
            Some(def.gas_tank_capacity)
        } else if matches!(
            part.id.as_str(),
            "TruckBed" | "TruckBedOpen" | "TrailerTrunk"
        ) {
            Some(def.trunk_capacity as f32)
        } else {
            part.container_capacity.map(|n| n as f32)
        };
        // The three seeded stock script families declare mechanicType 1/2/2.
        // Prefer that exact suffixed item; unsuffixed (specificItem=false) items
        // such as Base.LightBulb remain valid dictionary entries.
        let family = if matches!(v.script.as_str(), "Base.PickUpVan" | "Base.StepVan") {
            2
        } else {
            1
        };
        let mut candidates = Vec::new();
        for name in &part.item_types {
            candidates.push(format!("{name}{family}"));
            candidates.push(name.clone());
        }
        let chosen = candidates
            .into_iter()
            .filter(|name| self.items.registry_id(name).is_some())
            .min_by(|a, b| {
                let score = |name: &str| {
                    let cap = self
                        .items
                        .catalog()
                        .get(name)
                        .and_then(|item| item.property("MaxCapacity"))
                        .and_then(|value| value.parse::<f32>().ok())
                        .unwrap_or_default();
                    target_capacity.map_or(0.0, |target| (cap - target).abs())
                };
                score(a).total_cmp(&score(b))
            });
        let Some(chosen) = chosen else {
            return Ok(None);
        };
        let Some(mut spec) = self
            .items
            .build_wire_spec(&chosen, id, u16::from(v.condition))
        else {
            return Ok(None);
        };
        if part.id == "Battery" && spec.use_delta > 0.0 {
            spec.remaining_uses = Some((v.battery.clamp(0.0, 1.0) / spec.use_delta).round() as i32);
        }
        Ok(Some((chosen, encode_inventory_item(&spec)?)))
    }

    fn vehicle_part(
        &self,
        world: &WorldState,
        v: &VehicleState,
        def: &VehicleDef,
        part: &VehiclePartDef,
        index: usize,
    ) -> Result<VehiclePartWire, ProtocolError> {
        let window = world.vehicle_window(v.id, &part.id);
        let installed = if window.is_some_and(|(condition, _)| condition == 0) {
            None
        } else {
            self.installed_vehicle_item(part, def, v, index)?
        };
        let item = installed
            .as_ref()
            .and_then(|(name, _)| self.items.catalog().get(name));
        let installed_cap = item
            .and_then(|i| i.property("MaxCapacity"))
            .and_then(|p| p.parse::<i32>().ok());
        let mechanics = item.map(|item| {
            let stat = |key| {
                item.property(key)
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or_default()
            };
            [
                stat("wheelFriction"),
                stat("suspensionCompression"),
                stat("suspensionDamping"),
            ]
        });
        let key = ContainerKey::VehiclePart {
            square: v.square(),
            vehicle_id: v.id,
            part_index: index as i16,
        };
        let content_amount = if part.id == "GasTank" {
            Some(f64::from(v.fuel))
        } else if part.id.starts_with("Tire")
            && part.container_content_type.as_deref() == Some("Air")
            && installed.is_some()
        {
            Some(f64::from(installed_cap.or(part.container_capacity).unwrap_or(35)) * 0.9)
        } else {
            None
        };
        let container = if let Some(capacity) = world.vehicle_cargo_capacity(key) {
            let mut items = Vec::new();
            for record in world.container_items(key) {
                if let Some(blob) = self.items.encode_wire_item_blob(record, world)? {
                    items.push(blob);
                }
            }
            Some(VehicleContainerWire {
                kind: part.id.clone(),
                capacity,
                items,
            })
        } else if part.id.starts_with("Seat") && installed.is_some() {
            Some(VehicleContainerWire {
                kind: part.id.clone(),
                capacity: installed_cap.or(part.container_capacity).unwrap_or(0),
                items: Vec::new(),
            })
        } else {
            None
        };
        let setup = VehiclePartSetup {
            door: door(world, v.id, &part.id),
            window,
            light: light(&part.id).then_some(v.headlights && v.battery > 0. && installed.is_some()),
            installed: installed.map(|(_, blob)| blob),
            container,
            content_amount,
            mechanics,
        };
        VehiclePartWire::from_installed(
            part.id.clone(),
            window.map_or(i32::from(v.condition), |(c, _)| i32::from(c)),
            setup,
        )
    }

    fn vehicle_ignition_key(&self, v: &VehicleState) -> Result<Option<Vec<u8>>, ProtocolError> {
        if let Some(item_id) = v.ignition_item_id.filter(|_| v.keys_in_ignition) {
            self.items
                .build_wire_spec("Base.CarKey", item_id as i32, 100)
                .map(|mut spec| {
                    spec.key_id = v.key_id;
                    encode_inventory_item(&spec)
                })
                .transpose()
        } else {
            Ok(None)
        }
    }

    pub(in crate::handler) fn vehicle_full(
        &self,
        world: &WorldState,
        v: &VehicleState,
    ) -> Result<GamePacketFrame, ProtocolError> {
        let def = world
            .vehicle_def(v.id)
            .ok_or(ProtocolError::InvalidField("vehicle script"))?;
        let ignition_key = self.vehicle_ignition_key(v)?;
        let controls = VehicleRunningWire {
            engine_running: v.engine_running,
            engine_quality: i32::from(v.condition),
            engine_power: def.engine_force as i32,
            headlights: v.headlights,
            horn: v.horn,
            hotwired: v.hotwired,
            keys_in_ignition: v.keys_in_ignition,
            ignition_key,
        };
        let parts = def
            .parts
            .iter()
            .enumerate()
            .map(|(i, part)| self.vehicle_part(world, v, def, part, i))
            .collect::<Result<_, _>>()?;
        let save = VehicleSave253::from_running(v.script.clone(), v.key_id, controls, parts);
        VehicleFullUpdatePacket {
            vehicle_id: v.id,
            save,
            auth: vehicle_authority(v),
            interp: interp(v, self.server_ns()? / 1_000_000),
            passengers: passengers(v),
        }
        .encode()
    }

    pub(super) fn vehicle_delta(
        &self,
        world: &WorldState,
        v: &VehicleState,
        mask: u16,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let def = world
            .vehicle_def(v.id)
            .ok_or(ProtocolError::InvalidField("vehicle script"))?;
        let mut changes = Vec::new();
        if mask & POSITION != 0 {
            changes.push(VehicleChange::Position(interp(
                v,
                self.server_ns()? / 1_000_000,
            )));
        }
        if mask & ENGINE != 0 {
            changes.push(VehicleChange::Engine {
                state: if v.engine_running { 5 } else { 0 },
                quality: i32::from(v.condition),
                loudness: 100,
                power: def.engine_force as i32,
                reason: None,
            });
        }
        if mask & LIGHTS != 0 {
            let mut active = Vec::new();
            for (i, p) in def
                .parts
                .iter()
                .enumerate()
                .filter(|(_, part)| light(&part.id))
            {
                active.push(
                    v.headlights
                        && v.battery > 0.
                        && self.installed_vehicle_item(p, def, v, i)?.is_some(),
                );
            }
            changes.push(VehicleChange::Lights {
                headlights: v.headlights,
                stoplights: false,
                active,
            });
        }
        if mask & HORN != 0 {
            changes.push(VehicleChange::Horn(v.horn));
        }
        if mask & DOORS != 0 {
            changes.push(VehicleChange::Doors(
                def.parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| door(world, v.id, &p.id).map(|d| (i as u8, d)))
                    .collect(),
            ));
        }
        if mask & WINDOWS != 0 {
            changes.push(VehicleChange::Windows(
                def.parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| world.vehicle_window(v.id, &p.id).map(|w| (i as u8, w)))
                    .collect(),
            ));
            changes.push(VehicleChange::RemovedItems(
                def.parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        world
                            .vehicle_window(v.id, &p.id)
                            .filter(|(condition, _)| *condition == 0)
                            .map(|_| i as u8)
                    })
                    .collect(),
            ));
        }
        if mask & PROPERTIES != 0 {
            changes.push(VehicleChange::Properties(VehiclePropertiesWire::ignition(
                v.hotwired,
                v.keys_in_ignition,
                v.seats.iter().any(Option::is_some),
                self.vehicle_ignition_key(v)?,
            )));
        }
        if mask & FUEL != 0
            && let Some(i) = world.vehicle_part_index(v.id, "GasTank")
        {
            changes.push(VehicleChange::Content {
                index: i as u8,
                amount: f64::from(v.fuel),
            });
        }
        if mask & BATTERY != 0
            && let Some(i) = world.vehicle_part_index(v.id, "Battery")
        {
            changes.push(VehicleChange::Charge {
                index: i as u8,
                fraction: v.battery,
            });
        }
        if mask & AUTHORITY != 0 {
            changes.push(VehicleChange::Authority(vehicle_authority(v)));
        }
        if mask & PASSENGERS != 0 {
            changes.push(VehicleChange::Passengers(passengers(v)));
        }
        VehicleUpdatePacket::encode_changes(v.id, v.motion.pos, changes)
    }

    pub(crate) fn sync_vehicle_control(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        id: i16,
        mask: u16,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let Some(v) = world.vehicle(id) else {
            return Ok(Vec::new());
        };
        let Some(frame) = self.vehicle_delta(world, v, mask)? else {
            return Ok(Vec::new());
        };
        Ok(sessions
            .in_world()
            .filter(|s| {
                s.logout_until.is_none()
                    && vehicle_visible(world, s.online_id, v.square().chunk_coord())
            })
            .map(|s| game(s.peer_id, frame.clone()))
            .collect())
    }

    pub(super) fn replay_vehicles(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        visible: impl Fn(ChunkCoord) -> bool,
    ) -> Result<(), DispatchError> {
        if !world.vehicles_enabled() {
            return Ok(());
        }
        for v in world
            .vehicles()
            .filter(|v| visible(v.square().chunk_coord()))
        {
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            out.push(game(peer, self.vehicle_full(world, v)?));
        }
        Ok(())
    }
}
