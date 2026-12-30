//! Build 42.23 zombie authority, simulation, replication and actions.

use barricade_core::SquareCoord;

use crate::codec::check_limit;
use crate::packets::{PacketDecode, PacketEncode, frame, packet_id, read_xyz, require, write_xyz};
use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

// The normal queue drains 300, but extra updates and requested snapshots can share a batch.
pub(crate) const MAX_ZOMBIE_BATCH_BYTES: usize = 65_536;
const MIN_RECORD_BYTES: usize = 26;

/// `0x002D` replaces the entire set of zombies assigned to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieListPacket {
    pub ids: Vec<i16>,
}

/// `0x0032` removes zombies from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieDeleteOnClientPacket {
    pub ids: Vec<i16>,
}

/// `0x0033` requests snapshots for missing zombies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieRequestPacket {
    pub ids: Vec<i16>,
}

// Zombie IDs wrap through negative shorts. Only -1 is reserved.
fn validate_zombie_id(id: i16) -> Result<(), ProtocolError> {
    require(id != -1, "zombie ID")
}

macro_rules! impl_id_list {
    ($ty:ident, $id:ident, $max_ids:expr) => {
        impl $ty {
            pub(crate) const MAX_BYTES: usize = 2 + 2 * $max_ids;
        }

        impl PacketDecode for $ty {
            fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
                check_limit("zombie IDs", payload.len(), Self::MAX_BYTES)?;
                let mut r = PacketReader::new(payload);
                let count = usize::from(r.read_u16_be()?);
                require(count * 2 == r.remaining(), "zombie ID count")?;
                let mut ids = Vec::with_capacity(count);
                for _ in 0..count {
                    let id = r.read_i16_be()?;
                    validate_zombie_id(id)?;
                    ids.push(id);
                }
                Ok(Self { ids })
            }
        }

        impl PacketEncode for $ty {
            fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
                check_limit("zombie ID count", self.ids.len(), $max_ids)?;
                let mut w = PacketWriter::with_capacity(2 + self.ids.len() * 2);
                w.write_i16_be(
                    i16::try_from(self.ids.len())
                        .map_err(|_| ProtocolError::InvalidField("zombie ID count"))?,
                );
                for &id in &self.ids {
                    validate_zombie_id(id)?;
                    w.write_i16_be(id);
                }
                Ok(frame(packet_id::$id, w))
            }
        }
    };
}

impl_id_list!(ZombieListPacket, ZOMBIE_LIST, 16_384);
impl_id_list!(ZombieDeleteOnClientPacket, ZOMBIE_DELETE_ON_CLIENT, 16_384);
impl_id_list!(ZombieRequestPacket, ZOMBIE_REQUEST, 2047);

/// `0x002E` / `0x002F` client simulation batch.
#[derive(Debug, Clone, PartialEq)]
pub struct ZombieSimulationPacket {
    pub records: Vec<ZombiePacketRecord>,
}

/// `0x0030` / `0x0031` server snapshot batch, possibly empty.
#[derive(Debug, Clone, PartialEq)]
pub struct ZombieSynchronizationPacket {
    pub neighbor: bool,
    pub records: Vec<ZombiePacketRecord>,
}

/// A batch can use either delivery mode, but its direction fixes the valid opcode pair.
pub trait ZombieBatchEncode {
    /// # Errors
    /// Rejects an opcode for the wrong direction, malformed records or an oversized batch.
    fn encode(&self, id: PacketId) -> Result<GamePacketFrame, ProtocolError>;
}

impl PacketDecode for ZombieSimulationPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("zombie simulation", payload.len(), MAX_ZOMBIE_BATCH_BYTES)?;
        let records = read_records(&mut PacketReader::new(payload))?;
        Ok(Self { records })
    }
}

impl ZombieBatchEncode for ZombieSimulationPacket {
    fn encode(&self, id: PacketId) -> Result<GamePacketFrame, ProtocolError> {
        require(
            matches!(
                id,
                packet_id::ZOMBIE_SIMULATION_UNRELIABLE | packet_id::ZOMBIE_SIMULATION_RELIABLE
            ),
            "zombie simulation opcode",
        )?;
        let mut w = PacketWriter::new();
        write_records(&mut w, &self.records)?;
        Ok(frame(id, w))
    }
}

impl PacketDecode for ZombieSynchronizationPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit(
            "zombie synchronization",
            payload.len(),
            MAX_ZOMBIE_BATCH_BYTES,
        )?;
        let mut r = PacketReader::new(payload);
        let neighbor = r.read_bool()?;
        let records = read_records(&mut r)?;
        Ok(Self { neighbor, records })
    }
}

impl ZombieBatchEncode for ZombieSynchronizationPacket {
    fn encode(&self, id: PacketId) -> Result<GamePacketFrame, ProtocolError> {
        require(
            matches!(
                id,
                packet_id::ZOMBIE_SYNCHRONIZATION_UNRELIABLE
                    | packet_id::ZOMBIE_SYNCHRONIZATION_RELIABLE
            ),
            "zombie synchronization opcode",
        )?;
        let mut w = PacketWriter::new();
        w.write_bool(self.neighbor);
        write_records(&mut w, &self.records)?;
        Ok(frame(id, w))
    }
}

fn read_records(r: &mut PacketReader<'_>) -> Result<Vec<ZombiePacketRecord>, ProtocolError> {
    let count = usize::from(r.read_u16_be()?);
    require(
        count <= r.remaining() / MIN_RECORD_BYTES,
        "zombie record count",
    )?;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        records.push(ZombiePacketRecord::read(r)?);
    }
    r.ensure_eof()?;
    Ok(records)
}

fn write_records(
    w: &mut PacketWriter,
    records: &[ZombiePacketRecord],
) -> Result<(), ProtocolError> {
    let max_count = (MAX_ZOMBIE_BATCH_BYTES - w.len() - 2) / MIN_RECORD_BYTES;
    check_limit("zombie record count", records.len(), max_count)?;
    w.write_i16_be(
        i16::try_from(records.len())
            .map_err(|_| ProtocolError::InvalidField("zombie record count"))?,
    );
    for record in records {
        record.write(w)?;
        check_limit("zombie batch", w.len(), MAX_ZOMBIE_BATCH_BYTES)?;
    }
    Ok(())
}

/// Presence preserves the exact update mask even for explicitly sent defaults.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ZombiePacketRecord {
    pub zombie_id: i16,
    pub x: f32,
    pub y: f32,
    pub outfit: i32,
    pub health: i16,
    pub walk: u8,
    pub variables: Option<u16>,
    pub z: Option<i8>,
    pub target: Option<ZombieTarget>,
    pub facing: f32,
    pub movement: Option<ZombieMovement>,
    pub state: Option<u8>,
    pub body_id: Option<i16>,
    pub goal: Option<ZombieGoal>,
    pub grapple: Option<ZombieGrapple>,
    pub skin_texture_index: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieTarget {
    pub player_id: i16,
    pub time_since_seen_flesh: i16,
    pub target_angle: i16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZombieMovement {
    pub speed_mod: i16,
    pub prediction: i8,
    pub real_x: f32,
    pub real_y: f32,
    pub real_z: i8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZombieGoal {
    None,
    Character(i16),
    Location([f32; 3]),
    Sound([f32; 3]),
    VehicleAdjacent,
    VehicleArea,
    VehicleSeat,
    SitOnFurniture,
    GrabCorpse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieGrapple {
    pub grappler: i16,
    pub shared_grapple_type: String,
}

impl ZombieGoal {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        Ok(match r.read_u8()? {
            0 => Self::None,
            1 => Self::Character(r.read_i16_be()?),
            2 => Self::Location(read_xyz(r)?),
            3 => Self::Sound(read_xyz(r)?),
            4 => Self::VehicleAdjacent,
            5 => Self::VehicleArea,
            6 => Self::VehicleSeat,
            7 => Self::SitOnFurniture,
            8 => Self::GrabCorpse,
            _ => return Err(ProtocolError::InvalidField("zombie goal")),
        })
    }

    fn write(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        match self {
            Self::None => w.write_u8(0),
            Self::Character(player) => {
                w.write_u8(1);
                w.write_i16_be(player);
            }
            Self::Location(xyz) | Self::Sound(xyz) => {
                w.write_u8(if matches!(self, Self::Location(_)) {
                    2
                } else {
                    3
                });
                write_xyz(w, xyz)?;
            }
            Self::VehicleAdjacent => w.write_u8(4),
            Self::VehicleArea => w.write_u8(5),
            Self::VehicleSeat => w.write_u8(6),
            Self::SitOnFurniture => w.write_u8(7),
            Self::GrabCorpse => w.write_u8(8),
        }
        Ok(())
    }
}

impl ZombiePacketRecord {
    fn validate(&self) -> Result<(), ProtocolError> {
        validate_zombie_id(self.zombie_id)?;
        require(
            self.x.is_finite() && self.y.is_finite() && self.facing.is_finite(),
            "zombie position or facing",
        )?;
        require(self.walk <= 12, "zombie walk")?;
        require(self.variables.is_none_or(|v| v <= 0x3fff), "zombie flags")?;
        require(self.z.is_none_or(SquareCoord::is_valid_z), "zombie floor")?;
        if let Some(target) = self.target {
            require((-1..=1023).contains(&target.player_id), "zombie target")?;
        }
        if let Some(m) = self.movement {
            require((0..=8).contains(&m.prediction), "zombie prediction")?;
            require(
                m.real_x.is_finite() && m.real_y.is_finite() && SquareCoord::is_valid_z(m.real_z),
                "zombie real position",
            )?;
        }
        require(self.state.is_none_or(|state| state <= 40), "zombie state")?;
        if let Some(ZombieGoal::Character(player)) = self.goal {
            require((0..=1023).contains(&player), "zombie goal player")?;
        }
        if let Some(grapple) = &self.grapple {
            require((-1..=1023).contains(&grapple.grappler), "zombie grappler")?;
        }
        Ok(())
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let zombie_id = r.read_i16_be()?;
        let mask = r.read_u8()?;
        let mut record = Self {
            zombie_id,
            x: r.read_f32_be()?,
            y: r.read_f32_be()?,
            outfit: r.read_i32_be()?,
            health: r.read_i16_be()?,
            walk: r.read_u8()?,
            ..Self::default()
        };
        if mask & 0x08 != 0 {
            record.variables = Some(r.read_u16_be()?);
        }
        if mask & 0x40 != 0 {
            record.z = Some(r.read_i8()?);
        }
        if mask & 0x02 != 0 {
            record.target = Some(ZombieTarget {
                player_id: r.read_i16_be()?,
                time_since_seen_flesh: r.read_i16_be()?,
                target_angle: r.read_i16_be()?,
            });
        }
        record.facing = r.read_f32_be()?;
        if mask & 0x04 != 0 {
            record.movement = Some(ZombieMovement {
                speed_mod: r.read_i16_be()?,
                prediction: r.read_i8()?,
                real_x: r.read_f32_be()?,
                real_y: r.read_f32_be()?,
                real_z: r.read_i8()?,
            });
        }
        if mask & 0x01 != 0 {
            record.state = Some(r.read_u8()?);
        }
        if mask & 0x20 != 0 {
            record.body_id = Some(r.read_i16_be()?);
            require(r.read_u8()? == 4, "zombie dead body type")?;
        }
        if mask & 0x10 != 0 {
            record.goal = Some(ZombieGoal::read(r)?);
        }
        if mask & 0x80 != 0 {
            record.grapple = Some(ZombieGrapple {
                grappler: r.read_i16_be()?,
                shared_grapple_type: r.read_pz_string_i16()?,
            });
        }
        record.skin_texture_index = r.read_i32_be()?;
        record.validate()?;
        Ok(record)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        let mask = u8::from(self.state.is_some())
            | (u8::from(self.target.is_some()) << 1)
            | (u8::from(self.movement.is_some()) << 2)
            | (u8::from(self.variables.is_some()) << 3)
            | (u8::from(self.goal.is_some()) << 4)
            | (u8::from(self.body_id.is_some()) << 5)
            | (u8::from(self.z.is_some()) << 6)
            | (u8::from(self.grapple.is_some()) << 7);
        w.write_i16_be(self.zombie_id);
        w.write_u8(mask);
        w.write_f32_be(self.x);
        w.write_f32_be(self.y);
        w.write_i32_be(self.outfit);
        w.write_i16_be(self.health);
        w.write_u8(self.walk);
        if let Some(variables) = self.variables {
            w.write_u16_be(variables);
        }
        if let Some(z) = self.z {
            w.write_i8(z);
        }
        if let Some(target) = self.target {
            w.write_i16_be(target.player_id);
            w.write_i16_be(target.time_since_seen_flesh);
            w.write_i16_be(target.target_angle);
        }
        w.write_f32_be(self.facing);
        if let Some(m) = self.movement {
            w.write_i16_be(m.speed_mod);
            w.write_i8(m.prediction);
            w.write_f32_be(m.real_x);
            w.write_f32_be(m.real_y);
            w.write_i8(m.real_z);
        }
        if let Some(state) = self.state {
            w.write_u8(state);
        }
        if let Some(body_id) = self.body_id {
            w.write_i16_be(body_id);
            w.write_u8(4);
        }
        if let Some(goal) = self.goal {
            goal.write(w)?;
        }
        if let Some(grapple) = &self.grapple {
            w.write_i16_be(grapple.grappler);
            w.write_pz_string_i16(&grapple.shared_grapple_type)?;
        }
        w.write_i32_be(self.skin_texture_index);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZombieStaggerPacket {
    pub zombie_id: i16,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub direction: f32,
}

impl PacketDecode for ZombieStaggerPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let zombie_id = r.read_i16_be()?;
        validate_zombie_id(zombie_id)?;
        let [x, y, z] = read_xyz(&mut r)?;
        let direction = r.read_f32_be()?;
        require(direction.is_finite(), "stagger direction")?;
        r.ensure_eof()?;
        Ok(Self {
            zombie_id,
            x,
            y,
            z,
            direction,
        })
    }
}

impl PacketEncode for ZombieStaggerPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        validate_zombie_id(self.zombie_id)?;
        require(self.direction.is_finite(), "stagger direction")?;
        let mut w = PacketWriter::with_capacity(18);
        w.write_i16_be(self.zombie_id);
        write_xyz(&mut w, [self.x, self.y, self.z])?;
        w.write_f32_be(self.direction);
        Ok(frame(packet_id::ZOMBIE_STAGGER, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlowFactorPacket {
    pub player_id: i16,
    pub slow_timer: f32,
    pub slow_factor: f32,
}

impl SlowFactorPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require((0..=1023).contains(&self.player_id), "slow factor player")?;
        require(
            self.slow_timer.is_finite() && self.slow_factor.is_finite(),
            "slow factor",
        )
    }
}

impl PacketDecode for SlowFactorPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            player_id: r.read_i16_be()?,
            slow_timer: r.read_f32_be()?,
            slow_factor: r.read_f32_be()?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for SlowFactorPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(10);
        w.write_i16_be(self.player_id);
        w.write_f32_be(self.slow_timer);
        w.write_f32_be(self.slow_factor);
        Ok(frame(packet_id::SLOW_FACTOR, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieControlPacket {
    pub zombie_id: i16,
    pub player_id: i16,
}

impl ZombieControlPacket {
    fn validate(self) -> Result<(), ProtocolError> {
        validate_zombie_id(self.zombie_id)?;
        require(
            (-1..=1023).contains(&self.player_id),
            "zombie control player",
        )
    }
}

impl PacketDecode for ZombieControlPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            zombie_id: r.read_i16_be()?,
            player_id: r.read_i16_be()?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for ZombieControlPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(4);
        w.write_i16_be(self.zombie_id);
        w.write_i16_be(self.player_id);
        Ok(frame(packet_id::ZOMBIE_CONTROL, w))
    }
}

/// `MovingObject` always has an ID; only kinds 1, 6 and 7 carry a tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumpPacket {
    pub zombie_id: i16,
    pub thump: u8,
    pub object_type: u8,
    pub object_id: i16,
    pub tile: Option<SquareCoord>,
}

impl ThumpPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        validate_zombie_id(self.zombie_id)?;
        require(self.thump <= 3, "thump animation")?;
        let valid = match (self.object_type, self.tile) {
            (1 | 6 | 7, Some(tile)) => self.object_id >= 0 && SquareCoord::is_valid_z(tile.z),
            (0, None) => true,
            (2, None) => (0..=1023).contains(&self.object_id),
            (3 | 4, None) => self.object_id != -1,
            (5, None) => (0..i16::MAX).contains(&self.object_id),
            _ => false,
        };
        require(valid, "thump moving object")
    }
}

impl PacketDecode for ThumpPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let zombie_id = r.read_i16_be()?;
        let thump = r.read_u8()?;
        let object_type = r.read_u8()?;
        let object_id = r.read_i16_be()?;
        let tile = if matches!(object_type, 1 | 6 | 7) {
            Some(SquareCoord {
                x: r.read_i32_be()?,
                y: r.read_i32_be()?,
                z: r.read_i8()?,
            })
        } else {
            None
        };
        r.ensure_eof()?;
        let packet = Self {
            zombie_id,
            thump,
            object_type,
            object_id,
            tile,
        };
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for ThumpPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(15);
        w.write_i16_be(self.zombie_id);
        w.write_u8(self.thump);
        w.write_u8(self.object_type);
        w.write_i16_be(self.object_id);
        if let Some(tile) = self.tile {
            w.write_i32_be(tile.x);
            w.write_i32_be(tile.y);
            w.write_i8(tile.z);
        }
        Ok(frame(packet_id::THUMP, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieFallPacket {
    pub zombie_id: i16,
    pub front: bool,
}

impl PacketDecode for ZombieFallPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let zombie_id = r.read_i16_be()?;
        validate_zombie_id(zombie_id)?;
        let front = r.read_bool()?;
        r.ensure_eof()?;
        Ok(Self { zombie_id, front })
    }
}

impl PacketEncode for ZombieFallPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        validate_zombie_id(self.zombie_id)?;
        let mut w = PacketWriter::with_capacity(3);
        w.write_i16_be(self.zombie_id);
        w.write_bool(self.front);
        Ok(frame(packet_id::ZOMBIE_FALL, w))
    }
}
