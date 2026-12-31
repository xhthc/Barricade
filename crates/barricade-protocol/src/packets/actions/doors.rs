use barricade_core::SquareCoord;
use bytes::Bytes;

use super::{ContainerId, frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

#[path = "medical.rs"]
mod medical;
pub use medical::{MedicalAction, Treatment};
#[path = "house.rs"]
mod house;
pub use house::{HouseAction, HouseActionKind, HouseItem, HouseTarget};
#[path = "firearms.rs"]
mod firearms;
pub use firearms::{MaintenanceAction, MaintenanceKind};
#[path = "crafting.rs"]
mod crafting;
pub use crafting::HandcraftAction;
#[path = "vehicle.rs"]
mod vehicle;
pub use vehicle::VehicleTimedAction;
#[path = "forage_action.rs"]
mod forage_action;
pub use forage_action::ForageAction;
#[path = "fitness.rs"]
mod fitness;
pub use fitness::{FitnessAction, FitnessExercise};

const DOOR_ACTION: &str = "ISOpenCloseDoor";
const WINDOW_ACTION: &str = "ISOpenCloseWindow";
const STOVE_ACTION: &str = "ISToggleStoveAction";
const LIGHT_ACTION: &str = "ISToggleLightAction";
const EQUIP_ACTION: &str = "ISEquipWeaponAction";
const UNEQUIP_ACTION: &str = "ISUnequipAction";
const WEAR_ACTION: &str = "ISWearClothing";
const EAT_ACTION: &str = "ISEatFoodAction";

const MAX_ACTION_BYTES: usize = 4096;
const MAX_NAME: usize = 128;
const MAX_GARAGE_PARTS: usize = 32;

const CLASS_STOVE: u8 = 16;
const CLASS_DOOR: u8 = 17;
const CLASS_WINDOW: u8 = 26;
const CLASS_LIGHT_SWITCH: u8 = 29;

/// `0x0059 SmashWindow` action byte: smash an intact window.
pub const SMASH_WINDOW_ACTION_SMASH: u8 = 0;
/// `0x0059 SmashWindow` action byte: remove broken glass shards from a smashed window.
pub const SMASH_WINDOW_ACTION_REMOVE_GLASS: u8 = 1;

/// `0x0079 GeneralAction` (C->S, 4 B payload): `transaction_id: u8, state: u8 (0 = cancel), player_ref: i16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneralActionPacket {
    pub transaction_id: u8,
    pub state: u8,
    pub player_ref: i16,
}

impl GeneralActionPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let state = r.read_u8()?;
        let player_ref = r.read_i16_be()?;
        r.ensure_eof()?;
        require(state <= 3 && player_ref >= 0, "general action")?;
        Ok(Self {
            transaction_id,
            state,
            player_ref,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.state <= 3 && self.player_ref >= 0, "general action")?;
        let mut w = PacketWriter::with_capacity(4);
        w.write_u8(self.transaction_id);
        w.write_u8(self.state);
        w.write_i16_be(self.player_ref);
        Ok(frame(packet_id::GENERAL_ACTION, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NetTimedActionPacket {
    pub transaction_id: u8,
    pub player_ref: i16,
    pub action: TimedAction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimedAction {
    Medical(MedicalAction),
    Forage(ForageAction),
    Fitness {
        character_id: i16,
        action: FitnessAction,
    },
    Vehicle {
        character_id: i16,
        action: VehicleTimedAction,
    },
    Maintenance(MaintenanceAction),
    Handcraft(HandcraftAction),
    House(HouseAction),
    OpenCloseDoor {
        character_id: i16,
        square: SquareCoord,
        object_index: i16,
    },
    OpenCloseWindow {
        character_id: i16,
        square: SquareCoord,
        object_index: i16,
    },
    ToggleStove {
        character_id: i16,
        square: SquareCoord,
        object_index: i16,
    },
    ToggleLight {
        character_id: i16,
        square: SquareCoord,
        object_index: i16,
    },
    AttachHotbar {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
        slot: String,
        slot_index: u8,
        slot_def: super::LuaTable,
    },
    EquipWeapon {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
        max_time_init: Option<i64>,
        primary: bool,
        two_hands: bool,
        always_turn_on: bool,
    },
    Unequip {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
        max_time_init: Option<i64>,
        reason: Option<String>,
    },
    WearClothing {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
    },
    ClothingExtra {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
        extra: String,
    },
    EatFood {
        character_id: i16,
        item_container: ContainerId,
        item_id: i32,
        percentage: f64,
    },
    /// Validated but unsupported requests are only eligible for Reject (except `ISWaitWhileGettingUp`).
    Other {
        name: String,
        arguments: Bytes,
    },
    Accept {
        duration_ms: i64,
    },
    Done,
    Reject,
}

fn validate_target(square: SquareCoord, index: i16) -> Result<(), ProtocolError> {
    require(
        SquareCoord::is_valid_z(square.z) && (0..=127).contains(&index),
        "door target",
    )
}

#[derive(Debug, Clone)]
enum ArgVal {
    Int(i64),
    Str(String),
    Float(f64),
    Bool(bool),
    Item(ContainerId, i32),
    Container(ContainerId),
    Object(SquareCoord, i16),
    Character(i16, u8),
    BodyPart(i16, u8, u8),
    Vehicle(i16),
    VehiclePart(i16, String),
    VehicleWindow(i16, String),
    Null,
    Table(super::LuaTable),
    Other,
}

fn read_arg_table(
    args: &[u8],
    player_ref: i16,
    strict_door: bool,
) -> Result<(String, Vec<(String, ArgVal)>), ProtocolError> {
    let mut r = PacketReader::new(args);
    let constructor = r.read_string_limited(MAX_NAME)?;
    let count = r.read_u32_be()? as usize;
    check_limit("action arguments", count, 32)?;
    if strict_door {
        require(constructor.is_empty() && count == 2, "door arguments")?;
    }
    let mut pairs = Vec::with_capacity(count);
    for i in 0..count {
        let key_tag = r.read_u8()?;
        let key = match key_tag {
            1 => r.read_string_limited(MAX_NAME)?,
            0 if !strict_door => r.read_i32_be()?.to_string(),
            2 if !strict_door => {
                let v = r.read_f64_be()?;
                require(v.is_finite(), "action key number")?;
                v.to_string()
            }
            _ => return Err(ProtocolError::InvalidField("action key tag")),
        };
        let tag = r.read_u8()?;
        if strict_door {
            require(
                matches!((i, key.as_str(), tag), (0, "character", 8) | (1, "item", 7)),
                "door argument",
            )?;
        }
        let val = match tag {
            0 => ArgVal::Int(i64::from(r.read_i32_be()?)),
            1 => ArgVal::Str(r.read_string_limited(MAX_NAME)?),
            2 => {
                let v = r.read_f64_be()?;
                require(v.is_finite(), "action number")?;
                ArgVal::Float(v)
            }
            3 if matches!(key.as_str(), "slotDef" | "exeData" | "itemDataList") => {
                ArgVal::Table(super::chunks::read_table(&mut r, 0)?)
            }
            5 => ArgVal::Bool(r.read_bool()?),
            6 => {
                let container = ContainerId::read(&mut r)?;
                let item_id = r.read_i32_be()?;
                require(item_id > 0, "action inventory item")?;
                ArgVal::Item(container, item_id)
            }
            7 => {
                let present = r.read_bool()?;
                if present {
                    let object_index = r.read_i16_be()?;
                    let square = SquareCoord {
                        x: r.read_i32_be()?,
                        y: r.read_i32_be()?,
                        z: r.read_i8()?,
                    };
                    validate_target(square, object_index)?;
                    ArgVal::Object(square, object_index)
                } else {
                    if strict_door {
                        return Err(ProtocolError::InvalidField("missing action object"));
                    }
                    ArgVal::Null
                }
            }
            8 => {
                let id = r.read_i16_be()?;
                let slot = r.read_u8()?;
                require(
                    id >= 0 && (!strict_door || i16::from(slot) == player_ref),
                    "action character",
                )?;
                ArgVal::Character(id, slot)
            }
            9 => ArgVal::Container(ContainerId::read(&mut r)?),
            10 => {
                let id = r.read_i16_be()?;
                let slot = r.read_u8()?;
                let index = r.read_i32_be()?;
                require(id >= 0 && (0..17).contains(&index), "action body part")?;
                ArgVal::BodyPart(id, slot, index as u8)
            }
            11 => {
                let id = r.read_i16_be()?;
                let part = r.read_string_limited(MAX_NAME)?;
                require(id >= 0 && !part.is_empty(), "vehicle action part")?;
                ArgVal::VehiclePart(id, part)
            }
            12 => {
                let id = r.read_i16_be()?;
                require(id >= 0, "vehicle action id")?;
                ArgVal::Vehicle(id)
            }
            13 => {
                let _x = r.read_i32_be()?;
                let _y = r.read_i32_be()?;
                require(SquareCoord::is_valid_z(r.read_i8()?), "action tile z")?;
                ArgVal::Other
            }
            24 => {
                let id = r.read_i16_be()?;
                let part = r.read_string_limited(MAX_NAME)?;
                require(id >= 0 && !part.is_empty(), "vehicle window argument")?;
                ArgVal::VehicleWindow(id, part)
            }
            27 => ArgVal::Null,
            28 => {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "action f32")?;
                ArgVal::Float(f64::from(v))
            }
            29 => ArgVal::Int(r.read_i64_be()?),
            30 => ArgVal::Int(i64::from(r.read_i16_be()?)),
            31 => ArgVal::Int(i64::from(r.read_i8()?)),
            _ => return Err(ProtocolError::InvalidField("action value tag")),
        };
        pairs.push((key, val));
    }
    r.ensure_eof()?;
    Ok((constructor, pairs))
}

fn find_char(pairs: &[(String, ArgVal)], player_ref: i16) -> Result<i16, ProtocolError> {
    pairs
        .iter()
        .find_map(|(k, v)| match (k.as_str(), v) {
            ("character", ArgVal::Character(id, slot)) if i16::from(*slot) == player_ref => {
                Some(*id)
            }
            _ => None,
        })
        .ok_or(ProtocolError::InvalidField("action character"))
}

fn find_object(
    pairs: &[(String, ArgVal)],
    keys: &[&str],
) -> Result<(SquareCoord, i16), ProtocolError> {
    pairs
        .iter()
        .find_map(|(k, v)| match v {
            ArgVal::Object(sq, idx) if keys.contains(&k.as_str()) => Some((*sq, *idx)),
            _ => None,
        })
        .ok_or(ProtocolError::InvalidField("action object"))
}

fn find_item(pairs: &[(String, ArgVal)]) -> Result<(ContainerId, i32), ProtocolError> {
    pairs
        .iter()
        .find_map(|(k, v)| match (k.as_str(), v) {
            ("item", ArgVal::Item(c, id)) => Some((c.clone(), *id)),
            _ => None,
        })
        .ok_or(ProtocolError::InvalidField("action item"))
}

fn find_opt_bool(pairs: &[(String, ArgVal)], key: &str, default: bool) -> bool {
    pairs
        .iter()
        .find_map(|(k, v)| match (k.as_str(), v) {
            (name, ArgVal::Bool(b)) if name == key => Some(*b),
            _ => None,
        })
        .unwrap_or(default)
}

fn find_opt_i64(pairs: &[(String, ArgVal)], key: &str) -> Option<i64> {
    pairs.iter().find_map(|(k, v)| {
        if k != key {
            return None;
        }
        match v {
            ArgVal::Int(n) => Some(*n),
            ArgVal::Float(f) if f.is_finite() => Some(f.trunc() as i64),
            _ => None,
        }
    })
}

fn find_opt_f64(pairs: &[(String, ArgVal)], key: &str) -> Option<f64> {
    pairs.iter().find_map(|(k, v)| {
        if k != key {
            return None;
        }
        match v {
            ArgVal::Float(f) if f.is_finite() => Some(*f),
            ArgVal::Int(n) => Some(*n as f64),
            _ => None,
        }
    })
}

fn find_opt_str(pairs: &[(String, ArgVal)], key: &str) -> Option<String> {
    pairs.iter().find_map(|(k, v)| match (k.as_str(), v) {
        (name, ArgVal::Str(s)) if name == key => Some(s.clone()),
        _ => None,
    })
}

fn parse_named_action(
    name: &str,
    args: &[u8],
    player_ref: i16,
) -> Result<Option<TimedAction>, ProtocolError> {
    if name == "ISHandcraftAction" {
        return Ok(Some(TimedAction::Handcraft(HandcraftAction::decode_args(
            args, player_ref,
        )?)));
    }
    let strict_door = name == DOOR_ACTION;
    let (_ctor, pairs) = read_arg_table(args, player_ref, strict_door)?;
    let parsed = match name {
        "ISForageAction" => {
            require(_ctor.is_empty(), "forage constructor")?;
            Some(forage_action::parse(&pairs, player_ref)?)
        }
        "ISFitnessAction" => {
            require(_ctor.is_empty(), "fitness constructor")?;
            Some(fitness::parse(&pairs, player_ref)?)
        }
        name if vehicle::known(name)
            || (name == "ISSmashWindow"
                && pairs.iter().any(|(key, v)| {
                    key == "vehiclePart" && matches!(v, ArgVal::VehiclePart(..))
                })) =>
        {
            require(_ctor.is_empty(), "vehicle constructor")?;
            Some(vehicle::parse(name, &pairs, player_ref)?)
        }
        name if house::known(name) => {
            require(_ctor.is_empty(), "house constructor")?;
            Some(TimedAction::House(house::parse(name, &pairs, player_ref)?))
        }
        name if medical::known(name) => Some(TimedAction::Medical(medical::parse(
            name, &pairs, player_ref,
        )?)),
        name if firearms::known(name) => {
            require(_ctor.is_empty(), "maintenance constructor")?;
            Some(TimedAction::Maintenance(firearms::parse(
                name, &pairs, player_ref,
            )?))
        }
        DOOR_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (square, object_index) = find_object(&pairs, &["item"])?;
            Some(TimedAction::OpenCloseDoor {
                character_id,
                square,
                object_index,
            })
        }
        WINDOW_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (square, object_index) = find_object(&pairs, &["object", "item"])?;
            Some(TimedAction::OpenCloseWindow {
                character_id,
                square,
                object_index,
            })
        }
        STOVE_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (square, object_index) = find_object(&pairs, &["object", "item"])?;
            Some(TimedAction::ToggleStove {
                character_id,
                square,
                object_index,
            })
        }
        LIGHT_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (square, object_index) = find_object(&pairs, &["object", "item"])?;
            Some(TimedAction::ToggleLight {
                character_id,
                square,
                object_index,
            })
        }
        "ISAttachItemHotbar" => {
            require(_ctor.is_empty() && pairs.len() == 5, "hotbar constructor")?;
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            let slot =
                find_opt_str(&pairs, "slot").ok_or(ProtocolError::InvalidField("hotbar slot"))?;
            let index = find_opt_f64(&pairs, "slotIndex")
                .ok_or(ProtocolError::InvalidField("hotbar index"))?;
            require(
                (1.0..=255.0).contains(&index) && index.fract() == 0.0,
                "hotbar index",
            )?;
            let slot_def = pairs
                .into_iter()
                .find_map(|(key, value)| match value {
                    ArgVal::Table(t) if key == "slotDef" => Some(t),
                    _ => None,
                })
                .ok_or(ProtocolError::InvalidField("hotbar definition"))?;
            Some(TimedAction::AttachHotbar {
                character_id,
                item_container,
                item_id,
                slot,
                slot_index: index as u8,
                slot_def,
            })
        }
        EQUIP_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            let max_time_init = find_opt_i64(&pairs, "maxTimeInit");
            let primary = find_opt_bool(&pairs, "primary", true);
            let two_hands = find_opt_bool(&pairs, "twoHands", false);
            let always_turn_on = find_opt_bool(&pairs, "alwaysTurnOn", false);
            Some(TimedAction::EquipWeapon {
                character_id,
                item_container,
                item_id,
                max_time_init,
                primary,
                two_hands,
                always_turn_on,
            })
        }
        UNEQUIP_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            let max_time_init = find_opt_i64(&pairs, "maxTimeInit");
            let reason = find_opt_str(&pairs, "reason");
            Some(TimedAction::Unequip {
                character_id,
                item_container,
                item_id,
                max_time_init,
                reason,
            })
        }
        WEAR_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            Some(TimedAction::WearClothing {
                character_id,
                item_container,
                item_id,
            })
        }
        "ISClothingExtraAction" => {
            require(
                _ctor.is_empty() && pairs.len() == 3,
                "clothing extra constructor",
            )?;
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            let extra = find_opt_str(&pairs, "extra")
                .ok_or(ProtocolError::InvalidField("clothing extra"))?;
            require(
                !extra.is_empty() && extra.len() <= MAX_NAME,
                "clothing extra",
            )?;
            Some(TimedAction::ClothingExtra {
                character_id,
                item_container,
                item_id,
                extra,
            })
        }
        EAT_ACTION => {
            let character_id = find_char(&pairs, player_ref)?;
            let (item_container, item_id) = find_item(&pairs)?;
            let percentage = find_opt_f64(&pairs, "percentage").unwrap_or(1.0);
            require(
                percentage.is_finite() && percentage > 0.0 && percentage <= 1.0,
                "eat percentage",
            )?;
            Some(TimedAction::EatFood {
                character_id,
                item_container,
                item_id,
                percentage,
            })
        }
        _ => None,
    };
    Ok(parsed)
}

fn write_object_action_args(
    w: &mut PacketWriter,
    action_name: &str,
    obj_key: &str,
    character_id: i16,
    player_ref: i16,
    square: SquareCoord,
    object_index: i16,
) -> Result<(), ProtocolError> {
    require(character_id >= 0, "action character")?;
    validate_target(square, object_index)?;
    w.write_pz_string_i16(action_name)?;
    w.write_pz_string_i16("")?;
    w.write_i32_be(2);
    w.write_u8(1);
    w.write_pz_string_i16("character")?;
    w.write_u8(8);
    w.write_i16_be(character_id);
    w.write_u8(player_ref as u8);
    w.write_u8(1);
    w.write_pz_string_i16(obj_key)?;
    w.write_u8(7);
    w.write_bool(true);
    w.write_i16_be(object_index);
    w.write_i32_be(square.x);
    w.write_i32_be(square.y);
    w.write_i8(square.z);
    Ok(())
}

impl NetTimedActionPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(self.player_ref >= 0, "action player")?;
        match &self.action {
            TimedAction::OpenCloseDoor { .. }
            | TimedAction::OpenCloseWindow { .. }
            | TimedAction::ToggleStove { .. }
            | TimedAction::ToggleLight { .. }
            | TimedAction::AttachHotbar { .. }
            | TimedAction::EquipWeapon { .. }
            | TimedAction::Unequip { .. }
            | TimedAction::WearClothing { .. }
            | TimedAction::ClothingExtra { .. }
            | TimedAction::Fitness { .. }
            | TimedAction::Forage(_)
            | TimedAction::Vehicle { .. }
            | TimedAction::Maintenance(_)
            | TimedAction::Handcraft(_)
            | TimedAction::EatFood { .. }
            | TimedAction::House(_)
            | TimedAction::Medical(_)
            | TimedAction::Other { .. } => require(self.player_ref < 4, "action slot"),
            TimedAction::Accept { duration_ms } => require(*duration_ms >= -1, "action duration"),
            TimedAction::Done | TimedAction::Reject => Ok(()),
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("NetTimedAction", payload.len(), MAX_ACTION_BYTES)?;
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let state = r.read_u8()?;
        let player_ref = r.read_i16_be()?;
        let action = match state {
            0 => TimedAction::Reject,
            1 => {
                let name = r.read_string_limited(MAX_NAME)?;
                require(!name.is_empty(), "action name")?;
                let args = r.read_remaining();
                match parse_named_action(&name, args, player_ref)? {
                    Some(parsed) => parsed,
                    None => TimedAction::Other {
                        name,
                        arguments: Bytes::copy_from_slice(args),
                    },
                }
            }
            2 => TimedAction::Accept {
                duration_ms: r.read_i64_be()?,
            },
            3 => TimedAction::Done,
            _ => return Err(ProtocolError::InvalidField("action state")),
        };
        r.ensure_eof()?;
        let packet = Self {
            transaction_id,
            player_ref,
            action,
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_u8(self.transaction_id);
        w.write_u8(match self.action {
            TimedAction::Reject => 0,
            TimedAction::Accept { .. } => 2,
            TimedAction::Done => 3,
            _ => 1,
        });
        w.write_i16_be(self.player_ref);
        match &self.action {
            TimedAction::OpenCloseDoor {
                character_id,
                square,
                object_index,
            } => write_object_action_args(
                &mut w,
                DOOR_ACTION,
                "item",
                *character_id,
                self.player_ref,
                *square,
                *object_index,
            )?,
            TimedAction::OpenCloseWindow {
                character_id,
                square,
                object_index,
            } => write_object_action_args(
                &mut w,
                WINDOW_ACTION,
                "object",
                *character_id,
                self.player_ref,
                *square,
                *object_index,
            )?,
            TimedAction::ToggleStove {
                character_id,
                square,
                object_index,
            } => write_object_action_args(
                &mut w,
                STOVE_ACTION,
                "object",
                *character_id,
                self.player_ref,
                *square,
                *object_index,
            )?,
            TimedAction::ToggleLight {
                character_id,
                square,
                object_index,
            } => write_object_action_args(
                &mut w,
                LIGHT_ACTION,
                "object",
                *character_id,
                self.player_ref,
                *square,
                *object_index,
            )?,
            TimedAction::AttachHotbar {
                character_id,
                item_container,
                item_id,
                slot,
                slot_index,
                slot_def,
            } => {
                require(
                    *character_id >= 0
                        && *item_id > 0
                        && *slot_index != 0
                        && !slot.is_empty()
                        && slot.len() <= MAX_NAME,
                    "hotbar arguments",
                )?;
                w.write_pz_string_i16("ISAttachItemHotbar")?;
                w.write_pz_string_i16("")?;
                w.write_i32_be(5);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
                w.write_u8(1);
                w.write_pz_string_i16("slot")?;
                w.write_u8(1);
                w.write_pz_string_i16(slot)?;
                w.write_u8(1);
                w.write_pz_string_i16("slotIndex")?;
                w.write_u8(2);
                w.write_f64_be(f64::from(*slot_index));
                w.write_u8(1);
                w.write_pz_string_i16("slotDef")?;
                w.write_u8(3);
                super::chunks::write_table(&mut w, slot_def, 0)?;
                check_limit("NetTimedAction", w.len(), MAX_ACTION_BYTES)?;
            }
            TimedAction::EquipWeapon {
                character_id,
                item_container,
                item_id,
                max_time_init,
                primary,
                two_hands,
                always_turn_on,
            } => {
                require(*character_id >= 0 && *item_id > 0, "equip args")?;
                w.write_pz_string_i16(EQUIP_ACTION)?;
                w.write_pz_string_i16("")?;
                let mut count = 5i32;
                if max_time_init.is_some() {
                    count += 1;
                }
                w.write_i32_be(count);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
                if let Some(t) = max_time_init {
                    w.write_u8(1);
                    w.write_pz_string_i16("maxTimeInit")?;
                    w.write_u8(2);
                    w.write_f64_be(*t as f64);
                }
                for (k, v) in [
                    ("primary", *primary),
                    ("twoHands", *two_hands),
                    ("alwaysTurnOn", *always_turn_on),
                ] {
                    w.write_u8(1);
                    w.write_pz_string_i16(k)?;
                    w.write_u8(5);
                    w.write_bool(v);
                }
            }
            TimedAction::Unequip {
                character_id,
                item_container,
                item_id,
                max_time_init,
                reason,
            } => {
                require(*character_id >= 0 && *item_id > 0, "unequip args")?;
                w.write_pz_string_i16(UNEQUIP_ACTION)?;
                w.write_pz_string_i16("")?;
                let count = 2 + i32::from(max_time_init.is_some()) + i32::from(reason.is_some());
                w.write_i32_be(count);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
                if let Some(t) = max_time_init {
                    w.write_u8(1);
                    w.write_pz_string_i16("maxTimeInit")?;
                    w.write_u8(2);
                    w.write_f64_be(*t as f64);
                }
                if let Some(reason_str) = reason {
                    check_limit("unequip reason", reason_str.len(), MAX_NAME)?;
                    w.write_u8(1);
                    w.write_pz_string_i16("reason")?;
                    w.write_u8(1);
                    w.write_pz_string_i16(reason_str)?;
                }
            }
            TimedAction::WearClothing {
                character_id,
                item_container,
                item_id,
            } => {
                require(*character_id >= 0 && *item_id > 0, "wear args")?;
                w.write_pz_string_i16(WEAR_ACTION)?;
                w.write_pz_string_i16("")?;
                w.write_i32_be(2);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
            }
            TimedAction::ClothingExtra {
                character_id,
                item_container,
                item_id,
                extra,
            } => {
                require(
                    *character_id >= 0
                        && *item_id > 0
                        && !extra.is_empty()
                        && extra.len() <= MAX_NAME,
                    "clothing extra arguments",
                )?;
                w.write_pz_string_i16("ISClothingExtraAction")?;
                w.write_pz_string_i16("")?;
                w.write_i32_be(3);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
                w.write_u8(1);
                w.write_pz_string_i16("extra")?;
                w.write_u8(1);
                w.write_pz_string_i16(extra)?;
            }
            TimedAction::EatFood {
                character_id,
                item_container,
                item_id,
                percentage,
            } => {
                require(
                    *character_id >= 0
                        && *item_id > 0
                        && percentage.is_finite()
                        && *percentage > 0.0
                        && *percentage <= 1.0,
                    "eat args",
                )?;
                w.write_pz_string_i16(EAT_ACTION)?;
                w.write_pz_string_i16("")?;
                w.write_i32_be(3);
                write_char_kv(&mut w, *character_id, self.player_ref as u8)?;
                write_item_kv(&mut w, item_container, *item_id)?;
                w.write_u8(1);
                w.write_pz_string_i16("percentage")?;
                w.write_u8(2);
                w.write_f64_be(*percentage);
            }
            TimedAction::Vehicle {
                character_id,
                action,
            } => action.write(&mut w, self.player_ref as u8, *character_id)?,
            TimedAction::Fitness {
                character_id,
                action,
            } => action.write(&mut w, self.player_ref as u8, *character_id)?,
            TimedAction::Forage(a) => a.write(&mut w, self.player_ref as u8)?,
            TimedAction::Maintenance(a) => a.write(&mut w, self.player_ref as u8)?,
            TimedAction::Handcraft(a) => a.write(&mut w, self.player_ref)?,
            TimedAction::House(action) => action.write(&mut w, self.player_ref as u8)?,
            TimedAction::Medical(medical) => medical.encode_args(&mut w, self.player_ref as u8)?,
            TimedAction::Other { name, arguments } => {
                require(
                    !name.is_empty()
                        && !medical::known(name)
                        && !house::known(name)
                        && !firearms::known(name)
                        && !vehicle::known(name),
                    "other action name",
                )?;
                require(
                    !matches!(
                        name.as_str(),
                        DOOR_ACTION
                            | WINDOW_ACTION
                            | STOVE_ACTION
                            | LIGHT_ACTION
                            | EQUIP_ACTION
                            | UNEQUIP_ACTION
                            | WEAR_ACTION
                            | EAT_ACTION
                            | "ISAttachItemHotbar"
                            | "ISClothingExtraAction"
                            | "ISHandcraftAction"
                            | "ISForageAction"
                            | "ISFitnessAction"
                    ),
                    "other action name",
                )?;
                check_limit("action name", name.len(), MAX_NAME)?;
                w.write_pz_string_i16(name)?;
                check_limit(
                    "action arguments",
                    arguments.len(),
                    MAX_ACTION_BYTES - w.len(),
                )?;
                read_arg_table(arguments, self.player_ref, false)?;
                w.write_bytes(arguments);
            }
            TimedAction::Accept { duration_ms } => w.write_i64_be(*duration_ms),
            TimedAction::Done | TimedAction::Reject => (),
        }
        Ok(frame(packet_id::NET_TIMED_ACTION, w))
    }
}

fn write_char_kv(w: &mut PacketWriter, character_id: i16, slot: u8) -> Result<(), ProtocolError> {
    w.write_u8(1);
    w.write_pz_string_i16("character")?;
    w.write_u8(8);
    w.write_i16_be(character_id);
    w.write_u8(slot);
    Ok(())
}

fn write_item_kv(
    w: &mut PacketWriter,
    container: &ContainerId,
    item_id: i32,
) -> Result<(), ProtocolError> {
    w.write_u8(1);
    w.write_pz_string_i16("item")?;
    w.write_u8(6);
    container.write(w)?;
    w.write_i32_be(item_id);
    Ok(())
}

/// One `NetObject` entry (`12 B`: `kind=1`, `i16 object_index`, `i32 x`, `i32 y`, `i8 z`) used in
/// `0x00C5` multi-part `GarageDoor` part lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetObjectRef {
    pub square: SquareCoord,
    pub object_index: i16,
}

/// `0x00C5 SyncIsoObject` for `IsoDoor` (`class_id = 17`):
/// - Single door & DoubleDoor: `28 B` (`has_parts = false`)
/// - GarageDoor (`N` parts): `29 + 12*N` B (`65 B` for 3 parts, `77 B` for 4 parts)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncIsoObjectPacket {
    pub square: SquareCoord,
    pub object_index: i16,
    pub is_open: bool,
    pub locked: bool,
    pub locked_by_key: bool,
    /// Wire offset `19`: transient locked-toggle attempt feedback flag.
    pub was_trying_toggle_locked_door: bool,
    /// Wire offset `20`: transient barricaded-toggle attempt feedback flag.
    pub was_trying_toggle_barricaded_door: bool,
    pub health: i32,
    /// Wire offsets `25..27`: actor online ID (`-1` when none).
    pub last_player_online_id: i16,
    /// Wire offset `27`: `has_parts` (`!parts.is_empty()`), followed by `i8 count` + `NetObjectRef`s.
    pub parts: Vec<NetObjectRef>,
}

impl SyncIsoObjectPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        match SyncIsoObject::decode(payload)? {
            SyncIsoObject::Door(door) => Ok(door),
            _ => Err(ProtocolError::InvalidField("door sync type")),
        }
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        SyncIsoObject::Door(self.clone()).encode()
    }
}

/// Typed `0x00C5 SyncIsoObject` variants covering interactive `Door` (`17`), `Stove` (`16`),
/// `Window` (`26`), and `LightSwitch` (`29`) per `03-world-chunks-objects.md` §1.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncIsoObject {
    Door(SyncIsoObjectPacket),
    Generator {
        square: SquareCoord,
        object_index: i16,
        fuel: f32,
        condition: i32,
        activated: bool,
        connected: bool,
    },
    Curtain {
        square: SquareCoord,
        object_index: i16,
        open: bool,
    },
    /// `class_id = 16`, `state = activated`, exact `24 B` payload (`16 B` prefix + `i32` + `f32`).
    Stove {
        square: SquareCoord,
        object_index: i16,
        activated: bool,
        seconds_timer: i32,
        max_temperature: f32,
    },
    /// `class_id = 26`, `state = 0`, exact `25 B` payload (`16 B` prefix + `5*bool` + `i32`).
    Window {
        square: SquareCoord,
        object_index: i16,
        open: bool,
        destroyed: bool,
        locked: bool,
        perma_locked: bool,
        glass_removed: bool,
        health: i32,
    },
    /// `class_id = 29`, `state = activated`, exact `16 B` payload (prefix only).
    LightSwitch {
        square: SquareCoord,
        object_index: i16,
        activated: bool,
    },
}

impl SyncIsoObject {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let square = SquareCoord {
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            z: i8::try_from(r.read_i32_be()?)
                .map_err(|_| ProtocolError::InvalidField("iso object z"))?,
        };
        let object_index = i16::from(r.read_i8()?);
        validate_target(square, object_index)?;
        require(r.read_bool()?, "iso object exist")?;
        let state = r.read_u8()?;
        let class_id = r.read_u8()?;

        let obj = match class_id {
            8 => {
                require(state <= 1, "curtain state")?;
                Self::Curtain {
                    square,
                    object_index,
                    open: state == 1,
                }
            }
            CLASS_STOVE => {
                require(state <= 1, "stove state")?;
                let seconds_timer = r.read_i32_be()?;
                let max_temperature = r.read_f32_be()?;
                require(max_temperature.is_finite(), "stove maxTemperature")?;
                Self::Stove {
                    square,
                    object_index,
                    activated: state == 1,
                    seconds_timer,
                    max_temperature,
                }
            }
            CLASS_DOOR => {
                require(state == 0, "door state")?;
                let is_open = r.read_bool()?;
                let locked = r.read_bool()?;
                let locked_by_key = r.read_bool()?;
                let was_trying_toggle_locked_door = r.read_bool()?;
                let was_trying_toggle_barricaded_door = r.read_bool()?;
                let health = r.read_i32_be()?;
                let last_player_online_id = r.read_i16_be()?;
                require(last_player_online_id >= -1, "door lastPlayerOnlineId")?;
                let has_parts = r.read_bool()?;
                let mut parts = Vec::new();
                if has_parts {
                    let raw_count = r.read_i8()?;
                    let count = usize::try_from(raw_count)
                        .map_err(|_| ProtocolError::InvalidField("garage part count"))?;
                    require((1..=MAX_GARAGE_PARTS).contains(&count), "garage part count")?;
                    require(r.remaining() == count * 12, "garage part bytes")?;
                    parts.reserve_exact(count);
                    for _ in 0..count {
                        require(r.read_u8()? == 1, "garage part kind")?;
                        let part_index = r.read_i16_be()?;
                        let part_square = SquareCoord {
                            x: r.read_i32_be()?,
                            y: r.read_i32_be()?,
                            z: r.read_i8()?,
                        };
                        validate_target(part_square, part_index)?;
                        require(part_square.z == square.z, "garage part z")?;
                        parts.push(NetObjectRef {
                            square: part_square,
                            object_index: part_index,
                        });
                    }
                }
                Self::Door(SyncIsoObjectPacket {
                    square,
                    object_index,
                    is_open,
                    locked,
                    locked_by_key,
                    was_trying_toggle_locked_door,
                    was_trying_toggle_barricaded_door,
                    health,
                    last_player_online_id,
                    parts,
                })
            }
            22 => {
                require(state == 0, "generator state")?;
                let fuel = r.read_f32_be()?;
                let condition = r.read_i32_be()?;
                let activated = r.read_bool()?;
                let connected = r.read_bool()?;
                require(
                    (0.0..=10.0).contains(&fuel) && (0..=100).contains(&condition),
                    "generator condition",
                )?;
                Self::Generator {
                    square,
                    object_index,
                    fuel,
                    condition,
                    activated,
                    connected,
                }
            }
            CLASS_WINDOW => {
                require(state == 0, "window state")?;
                let open = r.read_bool()?;
                let destroyed = r.read_bool()?;
                let locked = r.read_bool()?;
                let perma_locked = r.read_bool()?;
                let glass_removed = r.read_bool()?;
                let health = r.read_i32_be()?;
                Self::Window {
                    square,
                    object_index,
                    open,
                    destroyed,
                    locked,
                    perma_locked,
                    glass_removed,
                    health,
                }
            }
            CLASS_LIGHT_SWITCH => {
                require(state <= 1, "lightswitch state")?;
                Self::LightSwitch {
                    square,
                    object_index,
                    activated: state == 1,
                }
            }
            _ => return Err(ProtocolError::InvalidField("iso object class")),
        };
        r.ensure_eof()?;
        Ok(obj)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::with_capacity(32);
        let write_prefix = |w: &mut PacketWriter,
                            square: SquareCoord,
                            object_index: i16,
                            state: u8,
                            class_id: u8|
         -> Result<(), ProtocolError> {
            validate_target(square, object_index)?;
            w.write_i32_be(square.x);
            w.write_i32_be(square.y);
            w.write_i32_be(i32::from(square.z));
            w.write_i8(object_index as i8);
            w.write_bool(true);
            w.write_u8(state);
            w.write_u8(class_id);
            Ok(())
        };

        match self {
            Self::Curtain {
                square,
                object_index,
                open,
            } => {
                write_prefix(&mut w, *square, *object_index, u8::from(*open), 8)?;
            }
            Self::Door(door) => {
                require(door.last_player_online_id >= -1, "door lastPlayerOnlineId")?;
                check_limit("garage parts", door.parts.len(), MAX_GARAGE_PARTS)?;
                write_prefix(&mut w, door.square, door.object_index, 0, CLASS_DOOR)?;
                w.write_bool(door.is_open);
                w.write_bool(door.locked);
                w.write_bool(door.locked_by_key);
                w.write_bool(door.was_trying_toggle_locked_door);
                w.write_bool(door.was_trying_toggle_barricaded_door);
                w.write_i32_be(door.health);
                w.write_i16_be(door.last_player_online_id);
                if door.parts.is_empty() {
                    w.write_bool(false);
                } else {
                    w.write_bool(true);
                    w.write_i8(door.parts.len() as i8);
                    for part in &door.parts {
                        validate_target(part.square, part.object_index)?;
                        require(part.square.z == door.square.z, "garage part z")?;
                        w.write_u8(1);
                        w.write_i16_be(part.object_index);
                        w.write_i32_be(part.square.x);
                        w.write_i32_be(part.square.y);
                        w.write_i8(part.square.z);
                    }
                }
            }
            Self::Stove {
                square,
                object_index,
                activated,
                seconds_timer,
                max_temperature,
            } => {
                require(max_temperature.is_finite(), "stove maxTemperature")?;
                write_prefix(
                    &mut w,
                    *square,
                    *object_index,
                    u8::from(*activated),
                    CLASS_STOVE,
                )?;
                w.write_i32_be(*seconds_timer);
                w.write_f32_be(*max_temperature);
            }
            Self::Generator {
                square,
                object_index,
                fuel,
                condition,
                activated,
                connected,
            } => {
                require(
                    (0.0..=10.0).contains(fuel) && (0..=100).contains(condition),
                    "generator condition",
                )?;
                write_prefix(&mut w, *square, *object_index, 0, 22)?;
                w.write_f32_be(*fuel);
                w.write_i32_be(*condition);
                w.write_bool(*activated);
                w.write_bool(*connected);
            }
            Self::Window {
                square,
                object_index,
                open,
                destroyed,
                locked,
                perma_locked,
                glass_removed,
                health,
            } => {
                write_prefix(&mut w, *square, *object_index, 0, CLASS_WINDOW)?;
                w.write_bool(*open);
                w.write_bool(*destroyed);
                w.write_bool(*locked);
                w.write_bool(*perma_locked);
                w.write_bool(*glass_removed);
                w.write_i32_be(*health);
            }
            Self::LightSwitch {
                square,
                object_index,
                activated,
            } => {
                write_prefix(
                    &mut w,
                    *square,
                    *object_index,
                    u8::from(*activated),
                    CLASS_LIGHT_SWITCH,
                )?;
            }
        }
        Ok(frame(packet_id::SYNC_ISO_OBJECT, w))
    }
}

/// `0x0059 SmashWindow` (Bidirectional, exact `13 B` payload):
/// `NetObject` (`kind=1`, `object_index: i16 BE`, `x: i32 BE`, `y: i32 BE`, `z: i8`) + `action: u8`
/// (`0` = smash window, `1` = remove broken glass).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmashWindowPacket {
    pub square: SquareCoord,
    pub object_index: i16,
    pub action: u8,
}

impl SmashWindowPacket {
    pub const PAYLOAD_LEN: usize = 13;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_u8()? == 1, "smash window net object kind")?;
        let object_index = r.read_i16_be()?;
        let square = SquareCoord {
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            z: r.read_i8()?,
        };
        require(
            SquareCoord::is_valid_z(square.z) && object_index >= 0,
            "window target",
        )?;
        let action = r.read_u8()?;
        require(
            action <= SMASH_WINDOW_ACTION_REMOVE_GLASS,
            "smash window action",
        )?;
        r.ensure_eof()?;
        Ok(Self {
            square,
            object_index,
            action,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            SquareCoord::is_valid_z(self.square.z) && self.object_index >= 0,
            "window target",
        )?;
        require(
            self.action <= SMASH_WINDOW_ACTION_REMOVE_GLASS,
            "smash window action",
        )?;
        let mut w = PacketWriter::with_capacity(Self::PAYLOAD_LEN);
        w.write_u8(1);
        w.write_i16_be(self.object_index);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i8(self.square.z);
        w.write_u8(self.action);
        Ok(frame(packet_id::SMASH_WINDOW, w))
    }
}

/// `0x0089 AddBrokenGlass` (Bidirectional, exact `9 B` payload):
/// `Tile` (`x: i32 BE`, `y: i32 BE`, `z: i8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddBrokenGlassPacket {
    pub square: SquareCoord,
}

impl AddBrokenGlassPacket {
    pub const PAYLOAD_LEN: usize = 9;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let square = SquareCoord {
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            z: r.read_i8()?,
        };
        require(SquareCoord::is_valid_z(square.z), "broken glass z")?;
        r.ensure_eof()?;
        Ok(Self { square })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(SquareCoord::is_valid_z(self.square.z), "broken glass z")?;
        let mut w = PacketWriter::with_capacity(Self::PAYLOAD_LEN);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i8(self.square.z);
        Ok(frame(packet_id::ADD_BROKEN_GLASS, w))
    }
}

#[cfg(test)]
#[path = "doors_tests.rs"]
mod tests;
