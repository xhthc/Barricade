//! Build 42.23 vehicle TimedAction constructor arguments (PZNetKahluaTableImpl).
use super::{ArgVal, TimedAction, find_char, require, write_char_kv};
use crate::{PacketWriter, ProtocolError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VehicleTimedAction {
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

#[cfg(test)]
mod tests {
    use super::super::NetTimedActionPacket;
    use super::*;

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
