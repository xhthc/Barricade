//! Wave-2 static objects. An AddItemToMap always ends in the same 18-byte square/list trailer.
//! The existing ground-item codec handles class 6; these variants are the server-created subset.
use super::{HouseTarget, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
use barricade_core::SquareCoord;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BarricadeHealth {
    pub planks: [i16; 4],
    pub metal: i16,
    pub bars: i16,
}
impl BarricadeHealth {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut planks = [0; 4];
        for hp in &mut planks {
            *hp = r.read_i16_be()?;
        }
        Ok(Self {
            planks,
            metal: r.read_i16_be()?,
            bars: r.read_i16_be()?,
        })
    }
    fn write(self, w: &mut PacketWriter) {
        for hp in self.planks {
            w.write_i16_be(hp)
        }
        w.write_i16_be(self.metal);
        w.write_i16_be(self.bars);
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseObjectChange {
    State(BarricadeHealth),
    AddSheet(bool),
    RemoveSheet,
    SetCurtainOpen(bool),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectChangePacket {
    pub target: HouseTarget,
    pub change: HouseObjectChange,
}
fn integer_square(v: f32) -> Result<i32, ProtocolError> {
    require(
        v.is_finite()
            && v.fract() == 0.0
            && f64::from(v) >= f64::from(i32::MIN)
            && f64::from(v) <= f64::from(i32::MAX),
        "object change square",
    )?;
    Ok(v as i32)
}
impl ObjectChangePacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let s = self.target.square;
        require(
            self.target.object_index >= 0
                && SquareCoord::is_valid_z(s.z)
                && integer_square(s.x as f32)? == s.x
                && integer_square(s.y as f32)? == s.y,
            "object change target",
        )?;
        let mut w = PacketWriter::with_capacity(30);
        w.write_u8(0);
        w.write_f32_be(s.x as f32);
        w.write_f32_be(s.y as f32);
        w.write_f32_be(f32::from(s.z));
        w.write_i32_be(i32::from(self.target.object_index));
        match self.change {
            HouseObjectChange::State(v) => {
                w.write_u8(10);
                v.write(&mut w)
            }
            HouseObjectChange::AddSheet(b) => {
                w.write_u8(18);
                w.write_bool(b)
            }
            HouseObjectChange::RemoveSheet => w.write_u8(19),
            HouseObjectChange::SetCurtainOpen(b) => {
                w.write_u8(20);
                w.write_bool(b)
            }
        }
        Ok(frame(packet_id::OBJECT_CHANGE, w))
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum HouseMapObject {
    Barricade {
        direction: u8,
        health: BarricadeHealth,
    },
    Curtain {
        sprite_id: i32,
        alternate_sprite_id: i32,
        open: bool,
        north: bool,
        health: i32,
        barricade_strength: i32,
    },
    Stump {
        sprite_id: i32,
    },
    SheetRope {
        sprite_id: i32,
        health: f32,
        material: String,
    },
}
#[derive(Debug, Clone, PartialEq)]
pub struct AddMapObjectPacket {
    pub square: SquareCoord,
    pub object_index: i32,
    pub special: bool,
    pub object: HouseMapObject,
}
impl AddMapObjectPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            self.object_index >= 0 && SquareCoord::is_valid_z(self.square.z),
            "map object target",
        )?;
        let mut w = PacketWriter::new();
        w.write_bool(true);
        match &self.object {
            HouseMapObject::Barricade { direction, health } => {
                require(matches!(direction, 0 | 2 | 4 | 6), "barricade direction")?;
                w.write_u8(27);
                w.write_u8(*direction);
                w.write_u8(4);
                health.write(&mut w);
            }
            HouseMapObject::Curtain {
                sprite_id,
                alternate_sprite_id,
                open,
                north,
                health,
                barricade_strength,
            } => {
                w.write_u8(8);
                w.write_i32_be(*sprite_id);
                w.write_u8(0);
                w.write_bool(*open);
                w.write_bool(*north);
                w.write_i32_be(*health);
                w.write_i32_be(*barricade_strength);
                w.write_i32_be(*alternate_sprite_id);
            }
            HouseMapObject::Stump { sprite_id } => {
                w.write_u8(0);
                w.write_i32_be(*sprite_id);
                w.write_u8(0);
            }
            HouseMapObject::SheetRope {
                sprite_id,
                health,
                material,
            } => {
                require(
                    health.is_finite() && !material.is_empty() && material.len() <= 128,
                    "sheet rope",
                )?;
                w.write_u8(0);
                w.write_i32_be(*sprite_id);
                w.write_u8(0x44);
                w.write_u8(8);
                w.write_pz_string_i16(material)?;
                w.write_i16_be(64);
                w.write_f32_be(*health);
            }
        }
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i32_be(i32::from(self.square.z));
        w.write_i32_be(self.object_index);
        w.write_bool(self.special);
        w.write_bool(false);
        Ok(frame(packet_id::ADD_ITEM_TO_MAP, w))
    }
}

impl super::PacketDecode for ObjectChangePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_u8()? == 0, "object change target type")?;
        let square = SquareCoord {
            x: integer_square(r.read_f32_be()?)?,
            y: integer_square(r.read_f32_be()?)?,
            z: i8::try_from(integer_square(r.read_f32_be()?)?)
                .map_err(|_| ProtocolError::InvalidField("object change z"))?,
        };
        let object_index = i16::try_from(r.read_i32_be()?)
            .map_err(|_| ProtocolError::InvalidField("object change index"))?;
        require(
            object_index >= 0 && SquareCoord::is_valid_z(square.z),
            "object change target",
        )?;
        let change = match r.read_u8()? {
            10 => HouseObjectChange::State(BarricadeHealth::read(&mut r)?),
            18 => HouseObjectChange::AddSheet(r.read_bool()?),
            19 => HouseObjectChange::RemoveSheet,
            20 => HouseObjectChange::SetCurtainOpen(r.read_bool()?),
            _ => return Err(ProtocolError::InvalidField("object change")),
        };
        r.ensure_eof()?;
        Ok(Self {
            target: HouseTarget {
                square,
                object_index,
            },
            change,
        })
    }
}

impl super::PacketDecode for AddMapObjectPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_bool()?, "map object missing")?;
        let object = match r.read_u8()? {
            27 => {
                let direction = r.read_u8()?;
                require(
                    matches!(direction, 0 | 2 | 4 | 6) && r.read_u8()? == 4,
                    "barricade header",
                )?;
                HouseMapObject::Barricade {
                    direction,
                    health: BarricadeHealth::read(&mut r)?,
                }
            }
            8 => {
                let sprite_id = r.read_i32_be()?;
                require(r.read_u8()? == 0, "curtain super flags")?;
                HouseMapObject::Curtain {
                    sprite_id,
                    open: r.read_bool()?,
                    north: r.read_bool()?,
                    health: r.read_i32_be()?,
                    barricade_strength: r.read_i32_be()?,
                    alternate_sprite_id: r.read_i32_be()?,
                }
            }
            0 => {
                let sprite_id = r.read_i32_be()?;
                match r.read_u8()? {
                    0 => HouseMapObject::Stump { sprite_id },
                    0x44 => {
                        require(r.read_u8()? == 8, "sheet rope name flags")?;
                        let material = r.read_string_limited(128)?;
                        require(
                            !material.is_empty() && r.read_i16_be()? == 64,
                            "sheet rope flags",
                        )?;
                        let health = r.read_f32_be()?;
                        require(health.is_finite(), "sheet rope health")?;
                        HouseMapObject::SheetRope {
                            sprite_id,
                            health,
                            material,
                        }
                    }
                    _ => return Err(ProtocolError::InvalidField("map object super flags")),
                }
            }
            _ => return Err(ProtocolError::InvalidField("map object class")),
        };
        let square = SquareCoord {
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            z: i8::try_from(r.read_i32_be()?)
                .map_err(|_| ProtocolError::InvalidField("map object z"))?,
        };
        let object_index = r.read_i32_be()?;
        let special = r.read_bool()?;
        require(
            SquareCoord::is_valid_z(square.z) && object_index >= 0 && !r.read_bool()?,
            "map object target",
        )?;
        r.ensure_eof()?;
        Ok(Self {
            square,
            object_index,
            special,
            object,
        })
    }
}
