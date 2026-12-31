//! Build 42.23 construction transactions and moveable timed actions.
use std::collections::BTreeMap;

use barricade_core::SquareCoord;

use super::write_argument_key as write_key;
#[cfg(test)]
use super::write_tile;
use super::{ContainerId, frame, packet_id, read_tile, require};
use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

pub const BUILD_ACTION: PacketId = PacketId(0x007b);
pub(crate) const MAX_BUILD_ACTION_BYTES: usize = 4096;
const MAX_ENTRIES: usize = 32;
const MAX_NAME: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub struct BuildActionPacket {
    pub transaction_id: u8,
    pub player_ref: i16,
    pub action: BuildActionState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BuildActionState {
    Reject,
    Request(BuildRequest),
    Accept { duration_ms: i64 },
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuildRequest {
    pub square: SquareCoord,
    pub north: bool,
    pub sprite: String,
    pub object_type: String,
    pub entity: Option<String>,
    pub character_id: Option<i16>,
}

#[derive(Debug)]
enum Value {
    Text(String),
    ObjectInfo(String),
    Number(i64),
    Object(SquareCoord, i16),
    Square(SquareCoord),
    Item(ContainerId, i32),
    Character(i16, u8),
    Table(BTreeMap<String, Value>),
    Ignored,
}

type Table = BTreeMap<String, Value>;

fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("construction arguments")
}

fn table(r: &mut PacketReader<'_>, depth: usize) -> Result<Table, ProtocolError> {
    require(depth <= 4, "construction table depth")?;
    let count = r.read_u32_be()? as usize;
    require(count <= MAX_ENTRIES, "construction table count")?;
    let mut result = BTreeMap::new();
    for _ in 0..count {
        let key = match r.read_u8()? {
            1 => r.read_string_limited(MAX_NAME)?,
            0 => r.read_i32_be()?.to_string(),
            2 => {
                let v = r.read_f64_be()?;
                require(v.is_finite(), "construction numeric key")?;
                v.to_string()
            }
            _ => return Err(invalid()),
        };
        let tag = r.read_u8()?;
        let val = value(r, tag, depth)?;
        require(
            result.insert(key, val).is_none(),
            "construction duplicate argument",
        )?;
    }
    Ok(result)
}

fn value(r: &mut PacketReader<'_>, tag: u8, depth: usize) -> Result<Value, ProtocolError> {
    require(depth <= 4, "construction value depth")?;
    Ok(match tag {
        0 => Value::Number(i64::from(r.read_i32_be()?)),
        1 => Value::Text(r.read_string_limited(MAX_NAME)?),
        2 => {
            let n = r.read_f64_be()?;
            require(n.is_finite(), "construction number")?;
            Value::Number(n as i64)
        }
        3 => {
            super::chunks::read_table(r, 0)?;
            Value::Ignored
        }
        4 => Value::Table(table(r, depth + 1)?),
        5 => {
            r.read_bool()?;
            Value::Ignored
        }
        6 => {
            let container = ContainerId::read(r)?;
            let id = r.read_i32_be()?;
            require(id > 0, "construction item")?;
            Value::Item(container, id)
        }
        7 => {
            if r.read_bool()? {
                let index = r.read_i16_be()?;
                let square = read_tile(r)?;
                require((0..=127).contains(&index), "construction object index")?;
                Value::Object(square, index)
            } else {
                Value::Ignored
            }
        }
        8 => {
            let id = r.read_i16_be()?;
            let slot = r.read_u8()?;
            require(id >= 0 && slot < 4, "construction character")?;
            Value::Character(id, slot)
        }
        9 => {
            ContainerId::read(r)?;
            Value::Ignored
        }
        13 => Value::Square(read_tile(r)?),
        18 => Value::ObjectInfo(r.read_string_limited(MAX_NAME)?),
        26 => {
            let count = r.read_u32_be()? as usize;
            require(count <= MAX_ENTRIES, "construction array length")?;
            for _ in 0..count {
                let ty = r.read_u8()?;
                value(r, ty, depth + 1)?;
            }
            Value::Ignored
        }
        27 => Value::Ignored,
        28 => {
            let n = r.read_f32_be()?;
            require(n.is_finite(), "construction float")?;
            Value::Number(n as i64)
        }
        29 => Value::Number(r.read_i64_be()?),
        30 => Value::Number(i64::from(r.read_i16_be()?)),
        31 => Value::Number(i64::from(r.read_i8()?)),
        // IsoDirections is a four-byte enum ordinal.
        32 => Value::Number(i64::from(r.read_i32_be()?)),
        _ => return Err(invalid()),
    })
}

fn text<'a>(table: &'a Table, key: &str) -> Option<&'a str> {
    match table.get(key)? {
        Value::Text(s) | Value::ObjectInfo(s) => Some(s),
        _ => None,
    }
}

fn character(table: &Table, player_ref: i16) -> Result<Option<i16>, ProtocolError> {
    match table.get("character") {
        Some(Value::Character(id, slot)) if i16::from(*slot) == player_ref => Ok(Some(*id)),
        None | Some(Value::Ignored) => Ok(None),
        _ => Err(invalid()),
    }
}

fn integer_tile(n: f32) -> Result<i32, ProtocolError> {
    require(
        n.is_finite() && n.fract() == 0.0 && (-16_777_216.0..=16_777_216.0).contains(&n),
        "build tile",
    )?;
    Ok(n as i32)
}

fn request(r: &mut PacketReader<'_>, player_ref: i16) -> Result<BuildRequest, ProtocolError> {
    let square = SquareCoord {
        x: integer_tile(r.read_f32_be()?)?,
        y: integer_tile(r.read_f32_be()?)?,
        z: i8::try_from(integer_tile(r.read_f32_be()?)?).map_err(|_| invalid())?,
    };
    require(SquareCoord::is_valid_z(square.z), "build level")?;
    let north = r.read_bool()?;
    let sprite = r.read_string_limited(MAX_NAME)?;
    require(!sprite.is_empty(), "build sprite")?;
    let values = table(r, 0)?;
    let object_type = text(&values, "Type").ok_or_else(invalid)?.to_owned();
    let Some(Value::Table(args)) = values.get("Arguments") else {
        return Err(invalid());
    };
    let entity = text(args, "objectInfo").or_else(|| text(&values, "Name"));
    if object_type == "ISBuildIsoEntity" {
        require(entity.is_some_and(|s| !s.is_empty()), "build entity")?;
        if let (Some(a), Some(b)) = (text(args, "objectInfo"), text(&values, "Name")) {
            require(a == b, "build object name mismatch")?;
        }
    }
    Ok(BuildRequest {
        square,
        north,
        sprite,
        object_type,
        entity: entity.map(str::to_owned),
        character_id: character(args, player_ref)?,
    })
}

fn write_text(w: &mut PacketWriter, key: &str, tag: u8, val: &str) -> Result<(), ProtocolError> {
    require(
        val.len() <= MAX_NAME && !val.is_empty(),
        "construction string",
    )?;
    write_key(w, key, tag)?;
    w.write_pz_string_i16(val)
}

fn write_character(w: &mut PacketWriter, id: i16, slot: i16) -> Result<(), ProtocolError> {
    require(id >= 0 && (0..4).contains(&slot), "construction character")?;
    write_key(w, "character", 8)?;
    w.write_i16_be(id);
    w.write_u8(slot as u8);
    Ok(())
}

impl BuildActionPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        require(
            payload.len() <= MAX_BUILD_ACTION_BYTES,
            "build action length",
        )?;
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let state = r.read_u8()?;
        let player_ref = r.read_i16_be()?;
        require(player_ref >= 0, "build actor")?;
        let action = match state {
            0 => BuildActionState::Reject,
            1 => {
                require(player_ref < 4, "build slot")?;
                BuildActionState::Request(request(&mut r, player_ref)?)
            }
            2 => {
                let duration_ms = r.read_i64_be()?;
                require(duration_ms >= -1, "build duration")?;
                BuildActionState::Accept { duration_ms }
            }
            3 => BuildActionState::Done,
            _ => return Err(invalid()),
        };
        r.ensure_eof()?;
        Ok(Self {
            transaction_id,
            player_ref,
            action,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_ref >= 0, "build actor")?;
        let mut w = PacketWriter::new();
        w.write_u8(self.transaction_id);
        w.write_u8(match self.action {
            BuildActionState::Reject => 0,
            BuildActionState::Request(_) => 1,
            BuildActionState::Accept { .. } => 2,
            BuildActionState::Done => 3,
        });
        w.write_i16_be(self.player_ref);
        match &self.action {
            BuildActionState::Request(a) => {
                require(
                    self.player_ref < 4 && SquareCoord::is_valid_z(a.square.z),
                    "build actor or tile",
                )?;
                for n in [a.square.x as f32, a.square.y as f32, f32::from(a.square.z)] {
                    integer_tile(n)?;
                    w.write_f32_be(n);
                }
                w.write_bool(a.north);
                require(
                    !a.sprite.is_empty() && a.sprite.len() <= MAX_NAME,
                    "build sprite",
                )?;
                w.write_pz_string_i16(&a.sprite)?;
                w.write_u32_be(if a.entity.is_some() { 3 } else { 2 });
                write_text(&mut w, "Type", 1, &a.object_type)?;
                if let Some(entity) = &a.entity {
                    write_text(&mut w, "Name", 1, entity)?;
                }
                write_key(&mut w, "Arguments", 4)?;
                w.write_u32_be(u32::from(a.character_id.is_some()) + u32::from(a.entity.is_some()));
                if let Some(id) = a.character_id {
                    write_character(&mut w, id, self.player_ref)?;
                }
                if let Some(entity) = &a.entity {
                    write_text(&mut w, "objectInfo", 18, entity)?;
                }
            }
            BuildActionState::Accept { duration_ms } => {
                require(*duration_ms >= -1, "build duration")?;
                w.write_i64_be(*duration_ms);
            }
            _ => {}
        }
        Ok(frame(BUILD_ACTION, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveableMode {
    Pickup,
    Place,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MoveableActionRequest {
    pub transaction_id: u8,
    pub player_ref: i16,
    pub character_id: i16,
    pub square: SquareCoord,
    pub mode: MoveableMode,
    pub sprite: String,
    pub object_index: Option<i16>,
    pub item: Option<(ContainerId, i32)>,
}

impl MoveableActionRequest {
    /// Returns None for unrelated NetTimedAction packets. A named moveable request
    /// is decoded and validated here before the generic timed action parser.
    pub fn decode(payload: &[u8]) -> Result<Option<Self>, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        if r.read_u8()? != 1 {
            return Ok(None);
        }
        let player_ref = r.read_i16_be()?;
        if r.read_string_limited(MAX_NAME)? != "ISMoveablesAction" {
            return Ok(None);
        }
        require(
            payload.len() <= MAX_BUILD_ACTION_BYTES && (0..4).contains(&player_ref),
            "moveable request",
        )?;
        require(
            r.read_string_limited(MAX_NAME)?.is_empty(),
            "moveable constructor",
        )?;
        let args = table(&mut r, 0)?;
        r.ensure_eof()?;
        let character_id = character(&args, player_ref)?.ok_or_else(invalid)?;
        let Some(Value::Square(square)) = args.get("square") else {
            return Err(invalid());
        };
        let sprite = text(&args, "origSpriteName")
            .ok_or_else(invalid)?
            .to_owned();
        require(!sprite.is_empty(), "moveable sprite")?;
        if let Some(Value::Number(direction)) = args.get("direction") {
            require((0..=8).contains(direction), "moveable direction")?;
        }
        let mode = match text(&args, "mode") {
            Some("pickup") => MoveableMode::Pickup,
            Some("place") => MoveableMode::Place,
            _ => return Err(invalid()),
        };
        let (object_index, item) = match mode {
            MoveableMode::Pickup => {
                let Some(Value::Object(target, index)) = args.get("object") else {
                    return Err(invalid());
                };
                require(target == square, "moveable target")?;
                (Some(*index), None)
            }
            MoveableMode::Place => {
                let Some(Value::Item(container, id)) = args.get("item") else {
                    return Err(invalid());
                };
                (None, Some((container.clone(), *id)))
            }
        };
        Ok(Some(Self {
            transaction_id,
            player_ref,
            character_id,
            square: *square,
            mode,
            sprite,
            object_index,
            item,
        }))
    }

    #[cfg(test)]
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_u8(self.transaction_id);
        w.write_u8(1);
        w.write_i16_be(self.player_ref);
        w.write_pz_string_i16("ISMoveablesAction")?;
        w.write_pz_string_i16("")?;
        w.write_u32_be(5);
        write_character(&mut w, self.character_id, self.player_ref)?;
        write_key(&mut w, "square", 13)?;
        write_tile(&mut w, self.square)?;
        write_text(&mut w, "origSpriteName", 1, &self.sprite)?;
        match self.mode {
            MoveableMode::Pickup => {
                write_text(&mut w, "mode", 1, "pickup")?;
                write_key(&mut w, "object", 7)?;
                w.write_bool(true);
                let idx = self.object_index.ok_or_else(invalid)?;
                require((0..=127).contains(&idx), "moveable index")?;
                w.write_i16_be(idx);
                write_tile(&mut w, self.square)?;
            }
            MoveableMode::Place => {
                write_text(&mut w, "mode", 1, "place")?;
                write_key(&mut w, "item", 6)?;
                let (container, id) = self.item.as_ref().ok_or_else(invalid)?;
                require(*id > 0, "moveable item")?;
                container.write(&mut w)?;
                w.write_i32_be(*id);
            }
        }
        Ok(frame(packet_id::NET_TIMED_ACTION, w))
    }
}

/// The class-18 save body uses a long bit header following the IsoObject body.
/// Only fields owned by the server's construction state are encoded here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstructedObjectPacket {
    pub square: SquareCoord,
    pub object_index: i16,
    pub sprite_id: i32,
    pub max_health: i32,
    pub health: i32,
    pub north: bool,
    pub flags: u64,
    pub open_sprite: Option<i32>,
    pub furniture: bool,
}

impl ConstructedObjectPacket {
    pub const DOOR: u64 = 1 << 9;
    pub const DOOR_FRAME: u64 = 1 << 10;
    const CONTAINER: u64 = 1 << 13;
    pub const FLOOR: u64 = 1 << 14;
    pub const CAN_PASS_THROUGH: u64 = 1 << 16;
    pub const DISMANTLABLE: u64 = 1 << 17;
    pub const BLOCK_ALL: u64 = 1 << 23;
    pub const THUMPABLE: u64 = 1 << 24;
    pub const HOPPABLE: u64 = 1 << 25;
    pub const FLAGS: u64 = Self::DOOR
        | Self::DOOR_FRAME
        | Self::CONTAINER
        | Self::FLOOR
        | Self::CAN_PASS_THROUGH
        | Self::DISMANTLABLE
        | Self::BLOCK_ALL
        | Self::THUMPABLE
        | Self::HOPPABLE;

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            SquareCoord::is_valid_z(self.square.z)
                && (0..=127).contains(&self.object_index)
                && self.sprite_id >= 0,
            "constructed object location",
        )?;
        let mut w = PacketWriter::new();
        w.write_bool(true);
        w.write_u8(if self.furniture { 0 } else { 18 });
        w.write_i32_be(self.sprite_id);
        w.write_u8(0); // IsoObject: no optional superclass fields.
        if !self.furniture {
            require(
                self.max_health > 0
                    && self.health > 0
                    && self.health <= self.max_health
                    && self.flags & !Self::FLAGS == 0,
                "constructed object health or flags",
            )?;
            let flags = self.flags
                | (u64::from(self.north) << 2)
                | (1 << 3)
                | (1 << 4)
                | (1 << 5)
                | (u64::from(self.open_sprite.is_some()) << 6);
            w.write_u64_be(flags);
            w.write_i32_be(self.max_health);
            w.write_i32_be(self.health);
            w.write_i32_be(self.sprite_id);
            if let Some(open) = self.open_sprite {
                require(open >= 0, "constructed door sprite")?;
                w.write_i32_be(open);
            }
        }
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i32_be(i32::from(self.square.z));
        w.write_i32_be(i32::from(self.object_index));
        w.write_bool(!self.furniture);
        w.write_bool(false);
        Ok(frame(packet_id::ADD_ITEM_TO_MAP, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> SquareCoord {
        SquareCoord { x: 10, y: 20, z: 0 }
    }

    #[test]
    fn native_build_request_and_response() {
        let packet = BuildActionPacket {
            transaction_id: 4,
            player_ref: 0,
            action: BuildActionState::Request(BuildRequest {
                square: square(),
                north: true,
                sprite: "walls_exterior_wooden_01_44".into(),
                object_type: "ISBuildIsoEntity".into(),
                entity: Some("WoodenWallLvl1".into()),
                character_id: Some(19),
            }),
        };
        let wire = packet.encode().unwrap();
        assert_eq!(wire.id, BUILD_ACTION);
        assert_eq!(BuildActionPacket::decode(&wire.payload).unwrap(), packet);
        let mut bad = wire.payload.to_vec();
        bad.push(0);
        assert!(BuildActionPacket::decode(&bad).is_err());
        let reply = BuildActionPacket {
            action: BuildActionState::Accept { duration_ms: 2000 },
            ..packet
        };
        assert_eq!(reply.encode().unwrap().payload.len(), 12);
    }

    #[test]
    fn moveable_pickup_and_place_requests() {
        let pickup = MoveableActionRequest {
            transaction_id: 1,
            player_ref: 0,
            character_id: 1,
            square: square(),
            mode: MoveableMode::Pickup,
            sprite: "fixtures_01_2".into(),
            object_index: Some(2),
            item: None,
        };
        assert_eq!(
            MoveableActionRequest::decode(&pickup.encode().unwrap().payload).unwrap(),
            Some(pickup.clone())
        );
        let place = MoveableActionRequest {
            mode: MoveableMode::Place,
            object_index: None,
            item: Some((ContainerId::PlayerInventory(1), 35)),
            ..pickup
        };
        assert_eq!(
            MoveableActionRequest::decode(&place.encode().unwrap().payload).unwrap(),
            Some(place)
        );
    }

    #[test]
    fn class18_remote_save_has_native_header() {
        let obj = ConstructedObjectPacket {
            square: square(),
            object_index: 2,
            sprite_id: 4000,
            max_health: 500,
            health: 500,
            north: true,
            flags: ConstructedObjectPacket::THUMPABLE,
            open_sprite: None,
            furniture: false,
        };
        let frame = obj.encode().unwrap();
        assert_eq!(&frame.payload[..7], &[1, 18, 0, 0, 15, 160, 0]);
        assert_eq!(frame.payload.len(), 45);
    }
}
