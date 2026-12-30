//! Outbound Build 42.23 events used by the house/survival actions.
use super::{frame, packet_id, read_tile, require, write_tile};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
use barricade_core::SquareCoord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallingTreePacket {
    pub square: SquareCoord,
    pub clip_index: i32,
}
impl FallingTreePacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        write_tile(&mut w, self.square)?;
        w.write_pz_string_i16("FallingTree")?;
        w.write_i32_be(self.clip_index);
        Ok(frame(packet_id::PLAY_WORLD_SOUND, w))
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PlayerEffectsPacket {
    pub player_id: i16,
    pub sleeping_effect: f32,
    pub sleeping_delta: f32,
    pub sleeping_pills_taken: i32,
    pub beta_effect: f32,
    pub beta_delta: f32,
    pub depress_effect: f32,
    pub depress_delta: f32,
    pub pain_effect: f32,
    pub pain_delta: f32,
}
impl PlayerEffectsPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.player_id >= 0
                && [
                    self.sleeping_effect,
                    self.sleeping_delta,
                    self.beta_effect,
                    self.beta_delta,
                    self.depress_effect,
                    self.depress_delta,
                    self.pain_effect,
                    self.pain_delta,
                ]
                .into_iter()
                .all(f32::is_finite),
            "player effects",
        )
    }
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(38);
        w.write_i16_be(self.player_id);
        w.write_f32_be(self.sleeping_effect);
        w.write_f32_be(self.sleeping_delta);
        w.write_i32_be(self.sleeping_pills_taken);
        for v in [
            self.beta_effect,
            self.beta_delta,
            self.depress_effect,
            self.depress_delta,
            self.pain_effect,
            self.pain_delta,
        ] {
            w.write_f32_be(v)
        }
        Ok(frame(packet_id::PLAYER_EFFECTS, w))
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AddXpMultiplierPacket {
    pub player_id: i16,
    pub perk: u8,
    pub multiplier: f32,
    pub min_level: i32,
    pub max_level: i32,
}
impl AddXpMultiplierPacket {
    fn valid(&self) -> Result<(), ProtocolError> {
        require(
            self.player_id >= 0
                && self.perk <= 127
                && self.multiplier.is_finite()
                && self.min_level <= self.max_level,
            "xp multiplier",
        )
    }
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.valid()?;
        let mut w = PacketWriter::with_capacity(15);
        w.write_i16_be(self.player_id);
        w.write_u8(self.perk);
        w.write_f32_be(self.multiplier);
        w.write_i32_be(self.min_level);
        w.write_i32_be(self.max_level);
        Ok(frame(packet_id::ADD_XP_MULTIPLIER, w))
    }
}
/// Full mask 0x07, not a single-book delta: recipe strings, trait registry keys, book types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPlayerFieldsPacket {
    pub player_id: i16,
    pub recipes: Vec<String>,
    pub traits: Vec<String>,
    pub read_books: Vec<String>,
}
impl SyncPlayerFieldsPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "player fields target")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        w.write_u8(7);
        for list in [&self.recipes, &self.traits, &self.read_books] {
            require(list.len() <= 1024, "player field count")?;
            w.write_i32_be(list.len() as i32);
            for s in list {
                require(
                    !s.is_empty() && s.len() <= 256 && w.len() + 2 + s.len() <= 60_000,
                    "player field name",
                )?;
                w.write_pz_string_i16(s)?;
            }
        }
        require(w.len() <= 60_000, "player fields size")?;
        Ok(frame(packet_id::SYNC_PLAYER_FIELDS, w))
    }
}

/// S->C ClientCommand (0xC6), without the C->S local-slot prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerLuaCommandPacket {
    Rested,
    ReadLiterature { item_id: i32, player_id: i16 },
}
impl ServerLuaCommandPacket {
    pub fn encode(self) -> Result<GamePacketFrame, ProtocolError> {
        use super::{LuaValue as L, chunks::write_table};
        let mut w = PacketWriter::new();
        match self {
            Self::Rested => {
                w.write_pz_string_i16("character")?;
                w.write_pz_string_i16("rested")?;
                w.write_bool(false);
            }
            Self::ReadLiterature { item_id, player_id } => {
                require(item_id > 0 && player_id >= 0, "literature command")?;
                w.write_pz_string_i16("literature")?;
                w.write_pz_string_i16("readLiterature")?;
                w.write_bool(true);
                write_table(
                    &mut w,
                    &vec![
                        (L::String("itemId".into()), L::Number(f64::from(item_id))),
                        (
                            L::String("playerOnlineId".into()),
                            L::Number(f64::from(player_id)),
                        ),
                    ],
                    0,
                )?;
            }
        }
        Ok(frame(packet_id::CLIENT_COMMAND, w))
    }
}

impl super::PacketDecode for FallingTreePacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(bytes);
        let square = read_tile(&mut r)?;
        require(
            r.read_string_limited(11)? == "FallingTree",
            "tree sound name",
        )?;
        let clip_index = r.read_i32_be()?;
        r.ensure_eof()?;
        Ok(Self { square, clip_index })
    }
}

impl super::PacketDecode for PlayerEffectsPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(bytes);
        let s = Self {
            player_id: r.read_i16_be()?,
            sleeping_effect: r.read_f32_be()?,
            sleeping_delta: r.read_f32_be()?,
            sleeping_pills_taken: r.read_i32_be()?,
            beta_effect: r.read_f32_be()?,
            beta_delta: r.read_f32_be()?,
            depress_effect: r.read_f32_be()?,
            depress_delta: r.read_f32_be()?,
            pain_effect: r.read_f32_be()?,
            pain_delta: r.read_f32_be()?,
        };
        r.ensure_eof()?;
        s.validate()?;
        Ok(s)
    }
}

impl super::PacketDecode for AddXpMultiplierPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(bytes);
        let s = Self {
            player_id: r.read_i16_be()?,
            perk: r.read_u8()?,
            multiplier: r.read_f32_be()?,
            min_level: r.read_i32_be()?,
            max_level: r.read_i32_be()?,
        };
        r.ensure_eof()?;
        s.valid()?;
        Ok(s)
    }
}

impl super::PacketDecode for SyncPlayerFieldsPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        require(bytes.len() <= 60_000, "player fields size")?;
        let mut r = PacketReader::new(bytes);
        let player_id = r.read_i16_be()?;
        require(
            player_id >= 0 && r.read_u8()? == 7,
            "player fields target/mask",
        )?;
        let mut list = || -> Result<Vec<String>, ProtocolError> {
            let n = r.read_i32_be()?;
            require(
                (0..=1024).contains(&n) && n as usize <= r.remaining() / 2,
                "player field count",
            )?;
            let mut v = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let s = r.read_string_limited(256)?;
                require(!s.is_empty(), "player field name")?;
                v.push(s)
            }
            Ok(v)
        };
        let out = Self {
            player_id,
            recipes: list()?,
            traits: list()?,
            read_books: list()?,
        };
        r.ensure_eof()?;
        Ok(out)
    }
}

impl super::PacketDecode for ServerLuaCommandPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        use super::{LuaValue as L, chunks::read_table};
        let mut r = PacketReader::new(bytes);
        let module = r.read_string_limited(16)?;
        let cmd = r.read_string_limited(16)?;
        let out = match (module.as_str(), cmd.as_str(), r.read_bool()?) {
            ("character", "rested", false) => Self::Rested,
            ("literature", "readLiterature", true) => {
                require(bytes.len() <= 256, "literature args size")?;
                let table = read_table(&mut r, 0)?;
                require(table.len() == 2, "literature args")?;
                let int = |key: &str, max: i32| -> Result<i32, ProtocolError> {
                    table
                        .iter()
                        .find_map(|(k, v)| match (k, v) {
                            (L::String(k), L::Number(n))
                                if k == key
                                    && n.fract() == 0.0
                                    && (0.0..=f64::from(max)).contains(n) =>
                            {
                                Some(*n as i32)
                            }
                            _ => None,
                        })
                        .ok_or(ProtocolError::InvalidField("literature arg"))
                };
                let item_id = int("itemId", i32::MAX)?;
                let player_id = int("playerOnlineId", i32::from(i16::MAX))? as i16;
                require(item_id > 0, "literature item")?;
                Self::ReadLiterature { item_id, player_id }
            }
            _ => return Err(ProtocolError::InvalidField("survival server command")),
        };
        r.ensure_eof()?;
        Ok(out)
    }
}
