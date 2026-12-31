//! Build 42.23 vehicle TimedAction constructor arguments (PZNetKahluaTableImpl).
use super::{ArgVal, TimedAction, find_char, require, write_char_kv};
use crate::{PacketWriter, ProtocolError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VehicleTimedAction {
    DoorOpen {
        vehicle_id: i16,
        part: String,
        open: bool,
    },
    WindowOpen {
        vehicle_id: i16,
        part: String,
        open: bool,
    },
    SmashWindow {
        vehicle_id: i16,
        part: String,
    },
    StartEngine,
    ShutOffEngine,
    LockDoors {
        vehicle_id: i16,
        locked: bool,
    },
    DoorLock {
        vehicle_id: i16,
        part: String,
        locked: bool,
    },
}

pub(super) fn known(name: &str) -> bool {
    matches!(
        name,
        "ISStartVehicleEngine"
            | "ISShutOffVehicleEngine"
            | "ISLockDoors"
            | "ISLockVehicleDoor"
            | "ISUnlockVehicleDoor"
            | "ISOpenVehicleDoor"
            | "ISCloseVehicleDoor"
            | "ISOpenCloseVehicleWindow"
            | "ISSmashVehicleWindow"
    )
}

pub(super) fn parse(
    name: &str,
    pairs: &[(String, ArgVal)],
    slot: i16,
) -> Result<TimedAction, ProtocolError> {
    let character_id = find_char(pairs, slot)?;
    let value = |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let vehicle = || match value("vehicle") {
        Some(ArgVal::Vehicle(id)) => Ok(*id),
        _ => Err(ProtocolError::InvalidField("vehicle action vehicle")),
    };
    let action = match name {
        "ISStartVehicleEngine" | "ISShutOffVehicleEngine" => {
            require(pairs.len() == 1, "engine action arguments")?;
            if name == "ISStartVehicleEngine" {
                VehicleTimedAction::StartEngine
            } else {
                VehicleTimedAction::ShutOffEngine
            }
        }
        "ISOpenVehicleDoor" | "ISCloseVehicleDoor" => {
            require(pairs.len() == 3, "door open arguments")?;
            let Some(ArgVal::VehiclePart(id, part)) = value("part") else {
                return Err(ProtocolError::InvalidField("door open part"));
            };
            require(vehicle()? == *id, "door vehicle match")?;
            VehicleTimedAction::DoorOpen {
                vehicle_id: *id,
                part: part.clone(),
                open: name == "ISOpenVehicleDoor",
            }
        }
        "ISOpenCloseVehicleWindow" => {
            require(pairs.len() == 3, "window arguments")?;
            let Some(ArgVal::VehiclePart(id, part)) = value("part") else {
                return Err(ProtocolError::InvalidField("window part"));
            };
            let Some(ArgVal::Bool(open)) = value("open") else {
                return Err(ProtocolError::InvalidField("window open"));
            };
            VehicleTimedAction::WindowOpen {
                vehicle_id: *id,
                part: part.clone(),
                open: *open,
            }
        }
        "ISSmashVehicleWindow" => {
            require(pairs.len() == 2, "smash vehicle arguments")?;
            let Some(ArgVal::VehiclePart(id, part)) = value("part") else {
                return Err(ProtocolError::InvalidField("smash part"));
            };
            VehicleTimedAction::SmashWindow {
                vehicle_id: *id,
                part: part.clone(),
            }
        }
        "ISSmashWindow" => {
            require(pairs.len() == 3, "smash vehicle arguments")?;
            let Some(ArgVal::VehiclePart(id, part)) = value("vehiclePart") else {
                return Err(ProtocolError::InvalidField("smash part"));
            };
            let Some(ArgVal::VehicleWindow(window_id, window_part)) = value("window") else {
                return Err(ProtocolError::InvalidField("smash window"));
            };
            require(id == window_id && part == window_part, "smash target match")?;
            VehicleTimedAction::SmashWindow {
                vehicle_id: *id,
                part: part.clone(),
            }
        }
        "ISLockDoors" => {
            require(pairs.len() == 3, "vehicle lock arguments")?;
            let Some(ArgVal::Bool(locked)) = value("locked") else {
                return Err(ProtocolError::InvalidField("vehicle lock state"));
            };
            VehicleTimedAction::LockDoors {
                vehicle_id: vehicle()?,
                locked: *locked,
            }
        }
        "ISLockVehicleDoor" | "ISUnlockVehicleDoor" => {
            require(pairs.len() == 2, "vehicle door arguments")?;
            let Some(ArgVal::VehiclePart(id, part)) = value("part") else {
                return Err(ProtocolError::InvalidField("vehicle action part"));
            };
            VehicleTimedAction::DoorLock {
                vehicle_id: *id,
                part: part.clone(),
                locked: name == "ISLockVehicleDoor",
            }
        }
        _ => return Err(ProtocolError::InvalidField("vehicle action name")),
    };
    Ok(TimedAction::Vehicle {
        character_id,
        action,
    })
}

impl VehicleTimedAction {
    pub(super) fn write(
        &self,
        w: &mut PacketWriter,
        slot: u8,
        character_id: i16,
    ) -> Result<(), ProtocolError> {
        require(character_id >= 0, "vehicle action character")?;
        let (name, count) = match self {
            Self::DoorOpen { open: true, .. } => ("ISOpenVehicleDoor", 3),
            Self::DoorOpen { open: false, .. } => ("ISCloseVehicleDoor", 3),
            Self::WindowOpen { .. } => ("ISOpenCloseVehicleWindow", 3),
            Self::SmashWindow { .. } => ("ISSmashWindow", 3),
            Self::StartEngine => ("ISStartVehicleEngine", 1),
            Self::ShutOffEngine => ("ISShutOffVehicleEngine", 1),
            Self::LockDoors { .. } => ("ISLockDoors", 3),
            Self::DoorLock { locked: true, .. } => ("ISLockVehicleDoor", 2),
            Self::DoorLock { locked: false, .. } => ("ISUnlockVehicleDoor", 2),
        };
        w.write_pz_string_i16(name)?;
        w.write_pz_string_i16("")?;
        w.write_u32_be(count);
        write_char_kv(w, character_id, slot)?;
        match self {
            Self::DoorOpen {
                vehicle_id, part, ..
            } => {
                w.write_u8(1);
                w.write_pz_string_i16("vehicle")?;
                w.write_u8(12);
                w.write_i16_be(*vehicle_id);
                put_part(w, "part", 11, *vehicle_id, part)?;
            }
            Self::WindowOpen {
                vehicle_id,
                part,
                open,
            } => {
                put_part(w, "part", 11, *vehicle_id, part)?;
                w.write_u8(1);
                w.write_pz_string_i16("open")?;
                w.write_u8(5);
                w.write_bool(*open);
            }
            Self::SmashWindow { vehicle_id, part } => {
                put_part(w, "window", 24, *vehicle_id, part)?;
                put_part(w, "vehiclePart", 11, *vehicle_id, part)?;
            }
            Self::StartEngine | Self::ShutOffEngine => {}
            Self::LockDoors { vehicle_id, locked } => {
                require(*vehicle_id >= 0, "vehicle action id")?;
                w.write_u8(1);
                w.write_pz_string_i16("vehicle")?;
                w.write_u8(12);
                w.write_i16_be(*vehicle_id);
                w.write_u8(1);
                w.write_pz_string_i16("locked")?;
                w.write_u8(5);
                w.write_u8(u8::from(*locked));
            }
            Self::DoorLock {
                vehicle_id, part, ..
            } => {
                require(
                    *vehicle_id >= 0 && !part.is_empty() && part.len() <= super::MAX_NAME,
                    "vehicle action part",
                )?;
                w.write_u8(1);
                w.write_pz_string_i16("part")?;
                w.write_u8(11);
                w.write_i16_be(*vehicle_id);
                w.write_pz_string_i16(part)?;
            }
        }
        Ok(())
    }
}

fn put_part(
    w: &mut PacketWriter,
    key: &str,
    tag: u8,
    id: i16,
    part: &str,
) -> Result<(), ProtocolError> {
    require(
        id >= 0 && !part.is_empty() && part.len() <= super::MAX_NAME,
        "vehicle action part",
    )?;
    w.write_u8(1);
    w.write_pz_string_i16(key)?;
    w.write_u8(tag);
    w.write_i16_be(id);
    w.write_pz_string_i16(part)
}

#[cfg(test)]
mod tests {
    use super::super::NetTimedActionPacket;
    use super::*;

    #[test]
    fn stock_door_window_and_smash_constructor_bytes() {
        let cases=[
            (VehicleTimedAction::DoorOpen{vehicle_id:7,part:"DoorFrontLeft".into(),open:true},"ISOpenVehicleDoor",
            b"\x01\x00\x07vehicle\x0c\x00\x07\x01\x00\x04part\x0b\x00\x07\x00\x0dDoorFrontLeft".as_slice()),
            (VehicleTimedAction::WindowOpen{vehicle_id:7,part:"WindowFrontLeft".into(),open:true},"ISOpenCloseVehicleWindow",
            b"\x01\x00\x04part\x0b\x00\x07\x00\x0fWindowFrontLeft\x01\x00\x04open\x05\x01".as_slice()),
            (VehicleTimedAction::SmashWindow{vehicle_id:7,part:"WindowFrontLeft".into()},"ISSmashWindow",
            b"\x01\x00\x06window\x18\x00\x07\x00\x0fWindowFrontLeft\x01\x00\x0bvehiclePart\x0b\x00\x07\x00\x0fWindowFrontLeft".as_slice()),
        ];
        for (action, name, args) in cases {
            let request = NetTimedActionPacket {
                transaction_id: 1,
                player_ref: 0,
                action: TimedAction::Vehicle {
                    character_id: 42,
                    action,
                },
            };
            let mut golden = vec![1, 1, 0, 0];
            golden.extend_from_slice(&(name.len() as u16).to_be_bytes());
            golden.extend_from_slice(name.as_bytes());
            golden.extend_from_slice(
                b"\x00\x00\x00\x00\x00\x03\x01\x00\x09character\x08\x00\x2a\x00",
            );
            golden.extend_from_slice(args);
            assert_eq!(request.encode().unwrap().payload.as_ref(), golden);
            assert_eq!(NetTimedActionPacket::decode(&golden).unwrap(), request);
            for n in 0..golden.len() {
                assert!(NetTimedActionPacket::decode(&golden[..n]).is_err());
            }
        }
    }

    #[test]
    fn stock_vehicle_constructor_part_and_vehicle_tags() {
        let cases = [
            (
                VehicleTimedAction::StartEngine,
                "ISStartVehicleEngine",
                vec![],
            ),
            (
                VehicleTimedAction::ShutOffEngine,
                "ISShutOffVehicleEngine",
                vec![],
            ),
            (
                VehicleTimedAction::LockDoors {
                    vehicle_id: 7,
                    locked: true,
                },
                "ISLockDoors",
                b"\x01\x00\x07vehicle\x0c\x00\x07\x01\x00\x06locked\x05\x01".to_vec(),
            ),
            (
                VehicleTimedAction::DoorLock {
                    vehicle_id: 7,
                    part: "TrunkDoor".into(),
                    locked: false,
                },
                "ISUnlockVehicleDoor",
                b"\x01\x00\x04part\x0b\x00\x07\x00\x09TrunkDoor".to_vec(),
            ),
        ];
        for (index, (action, name, args)) in cases.into_iter().enumerate() {
            let count = [1u32, 1, 3, 2][index];
            let mut golden = vec![9, 1, 0, 0];
            golden.extend_from_slice(&(name.len() as u16).to_be_bytes());
            golden.extend_from_slice(name.as_bytes());
            golden.extend_from_slice(&[0, 0]);
            golden.extend_from_slice(&count.to_be_bytes());
            golden.extend_from_slice(b"\x01\x00\x09character\x08\x00\x2a\x00");
            golden.extend_from_slice(&args);
            let request = NetTimedActionPacket {
                transaction_id: 9,
                player_ref: 0,
                action: TimedAction::Vehicle {
                    character_id: 42,
                    action,
                },
            };
            assert_eq!(
                request.encode().unwrap().payload.as_ref(),
                golden.as_slice()
            );
            assert_eq!(NetTimedActionPacket::decode(&golden).unwrap(), request);
            for len in 0..golden.len() {
                assert!(NetTimedActionPacket::decode(&golden[..len]).is_err());
            }
            golden[3] = 1;
            assert!(NetTimedActionPacket::decode(&golden).is_err());
        }
    }
}
