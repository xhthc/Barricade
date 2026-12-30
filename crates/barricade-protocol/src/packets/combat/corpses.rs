//! Death records and v253 player/zombie corpses.
use barricade_core::SquareCoord;

use crate::codec::check_limit;
use crate::packets::chunks::{LuaTable, read_table, write_table};
use crate::packets::{
    HumanVisual, InventoryItem, MAX_ITEMS, PacketDecode, PacketEncode, SurvivorDesc, frame,
    packet_id, read_tile, read_xyz, require, write_tile, write_xyz,
};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

#[path = "world_sound.rs"]
mod world_sound;
pub use world_sound::WorldSoundPacket;

const MAX_BYTES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterId {
    Unknown,
    Player(i16),
    Zombie(i16),
    Animal(i16),
}

impl CharacterId {
    fn parts(self) -> Result<(i16, u8), ProtocolError> {
        match self {
            Self::Unknown => Ok((-1, 0)),
            Self::Player(id @ 0..=1023) => Ok((id, 1)),
            Self::Zombie(id) if id != -1 => Ok((id, 2)),
            Self::Animal(id) if id != -1 => Ok((id, 3)),
            _ => Err(ProtocolError::InvalidField("character ID")),
        }
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let id = r.read_i16_be()?;
        let character = match r.read_u8()? {
            0 if id == -1 => Self::Unknown,
            1 => Self::Player(id),
            2 => Self::Zombie(id),
            3 => Self::Animal(id),
            _ => return Err(ProtocolError::InvalidField("character type")),
        };
        character.parts()?;
        Ok(character)
    }

    fn write(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        let (id, kind) = self.parts()?;
        w.write_i16_be(id);
        w.write_u8(kind);
        Ok(())
    }
}

fn read_body_id(r: &mut PacketReader<'_>) -> Result<i16, ProtocolError> {
    let id = r.read_i16_be()?;
    require(id != -1 && r.read_u8()? == 4, "dead body ID")?;
    Ok(id)
}

fn write_body_id(w: &mut PacketWriter, id: i16) -> Result<(), ProtocolError> {
    require(id != -1, "dead body ID")?;
    w.write_i16_be(id);
    w.write_u8(4);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeathRecord {
    pub position: [f32; 3],
    pub body_id: i16,
    pub victim: CharacterId,
    pub killer: CharacterId,
    pub angle: f32,
    pub fall_on_front: bool,
    pub reanimate_time: f32,
    pub index: i16,
}

impl DeathRecord {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.victim != CharacterId::Unknown
                && self.angle.is_finite()
                && self.reanimate_time.is_finite()
                && self.index >= 0,
            "death record",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let record = Self {
            position: read_xyz(r)?,
            body_id: read_body_id(r)?,
            victim: CharacterId::read(r)?,
            killer: CharacterId::read(r)?,
            angle: r.read_f32_be()?,
            fall_on_front: r.read_bool()?,
            reanimate_time: r.read_f32_be()?,
            index: r.read_i16_be()?,
        };
        record.validate()?;
        Ok(record)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        write_xyz(w, self.position)?;
        write_body_id(w, self.body_id)?;
        self.victim.write(w)?;
        self.killer.write(w)?;
        w.write_f32_be(self.angle);
        w.write_bool(self.fall_on_front);
        w.write_f32_be(self.reanimate_time);
        w.write_i16_be(self.index);
        Ok(())
    }
}

/// Saved item groups plus indices into the expanded item order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpseInventory {
    pub container_type: String,
    pub explored: bool,
    pub items: Vec<InventoryItem>,
    pub looted: bool,
    pub capacity: i32,
    pub worn: Vec<(String, i16)>,
    pub attached: Vec<(String, i16)>,
}

impl Default for CorpseInventory {
    fn default() -> Self {
        Self {
            container_type: "inventorymale".into(),
            explored: false,
            items: Vec::new(),
            looted: false,
            capacity: 12,
            worn: Vec::new(),
            attached: Vec::new(),
        }
    }
}

impl CorpseInventory {
    fn validate(&self) -> Result<(), ProtocolError> {
        check_limit("corpse container", self.container_type.len(), 256)?;
        check_limit("corpse item groups", self.items.len(), MAX_ITEMS)?;
        let mut count = 0;
        for item in &self.items {
            count += item.stack_count();
            check_limit("corpse items", count, MAX_ITEMS)?;
        }
        for links in [&self.worn, &self.attached] {
            check_limit("corpse links", links.len(), 127)?;
            for (name, index) in links {
                require(
                    !name.is_empty()
                        && name.len() <= 256
                        && *index >= 0
                        && (*index as usize) < count,
                    "corpse item link",
                )?;
            }
        }
        Ok(())
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let container_type = r.read_string_limited(256)?;
        let explored = r.read_bool()?;
        let count = usize::from(r.read_u16_be()?);
        check_limit("corpse item groups", count, MAX_ITEMS)?;
        require(count <= r.remaining() / 16, "corpse item count")?;
        let items = (0..count)
            .map(|_| InventoryItem::read(r))
            .collect::<Result<_, _>>()?;
        let looted = r.read_bool()?;
        let capacity = r.read_i32_be()?;
        let mut links = || -> Result<Vec<_>, ProtocolError> {
            let count = usize::from(r.read_u8()?);
            check_limit("corpse links", count, 127)?;
            require(count <= r.remaining() / 4, "corpse links")?;
            (0..count)
                .map(|_| Ok((r.read_string_limited(256)?, r.read_i16_be()?)))
                .collect()
        };
        let inventory = Self {
            container_type,
            explored,
            items,
            looted,
            capacity,
            worn: links()?,
            attached: links()?,
        };
        inventory.validate()?;
        Ok(inventory)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        w.write_pz_string_i16(&self.container_type)?;
        w.write_bool(self.explored);
        w.write_u16_be(self.items.len() as u16);
        for item in &self.items {
            item.write(w)?;
        }
        w.write_bool(self.looted);
        w.write_i32_be(self.capacity);
        for links in [&self.worn, &self.attached] {
            w.write_u8(links.len() as u8);
            for (name, index) in links {
                w.write_pz_string_i16(name)?;
                w.write_i16_be(*index);
            }
        }
        check_limit("corpse inventory", w.len(), MAX_BYTES)
    }
}

macro_rules! death_packet {
    ($name:ident,$kind:ident,$id:ident) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            pub death: DeathRecord,
            pub inventory: CorpseInventory,
        }

        impl PacketDecode for $name {
            fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
                check_limit("death packet", payload.len(), MAX_BYTES)?;
                let mut r = PacketReader::new(payload);
                let death = DeathRecord::read(&mut r)?;
                require(matches!(death.victim, CharacterId::$kind(_)), "victim type")?;
                let inventory = CorpseInventory::read(&mut r)?;
                r.ensure_eof()?;
                Ok(Self { death, inventory })
            }
        }

        impl PacketEncode for $name {
            fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
                require(
                    matches!(self.death.victim, CharacterId::$kind(_)),
                    "victim type",
                )?;
                let mut w = PacketWriter::new();
                self.death.write(&mut w)?;
                self.inventory.write(&mut w)?;
                Ok(frame(packet_id::$id, w))
            }
        }
    };
}

death_packet!(ZombieDeathPacket, Zombie, ZOMBIE_DEATH);
death_packet!(PlayerDeathPacket, Player, PLAYER_DEATH);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveCorpseFromMapPacket {
    pub body_id: i16,
    pub character: CharacterId,
}

impl PacketDecode for RemoveCorpseFromMapPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let body_id = read_body_id(&mut r)?;
        let character = CharacterId::read(&mut r)?;
        require(character != CharacterId::Unknown, "corpse character")?;
        r.ensure_eof()?;
        Ok(Self { body_id, character })
    }
}

impl PacketEncode for RemoveCorpseFromMapPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.character != CharacterId::Unknown, "corpse character")?;
        let mut w = PacketWriter::with_capacity(6);
        write_body_id(&mut w, self.body_id)?;
        self.character.write(&mut w)?;
        Ok(frame(packet_id::REMOVE_CORPSE_FROM_MAP, w))
    }
}

/// HumanVisual corpses only. Animal genetics and AnimalVisual have distinct unframed layouts.
#[derive(Debug, Clone, PartialEq)]
pub struct AddCorpseToMapPacket {
    pub body_id: i16,
    pub online_id: i16,
    pub square: SquareCoord,
    pub offset: [f32; 2],
    pub position: [f32; 3],
    pub direction: i32,
    pub mod_data: Option<LuaTable>,
    pub female: bool,
    pub was_zombie: bool,
    pub outfit_id: i32,
    pub descriptor: Option<SurvivorDesc>,
    pub visual: HumanVisual,
    pub container: Option<(i32, CorpseInventory)>,
    pub death_time: f32,
    pub reanimate_time: f32,
    pub flags: u8,
    pub skeleton: bool,
    pub angle: f32,
    pub rot: [u8; 2],
    pub rotten_texture: String,
    pub skeleton_icon: String,
    pub crawling: bool,
    pub fake_dead: bool,
    /// Bone index, translation, rotation, scale.
    pub ragdoll: Option<Vec<(i32, [f32; 10])>>,
    pub object_index: i32,
    pub special: bool,
    pub world: bool,
}

impl AddCorpseToMapPacket {
    pub fn from_death(death: &DeathRecord, square: SquareCoord) -> Result<Self, ProtocolError> {
        death.validate()?;
        require(
            !matches!(death.victim, CharacterId::Animal(_)),
            "animal corpse",
        )?;
        let (online_id, kind) = death.victim.parts()?;
        Ok(Self {
            body_id: death.body_id,
            online_id,
            square,
            offset: [0.0; 2],
            position: death.position,
            direction: 0,
            mod_data: None,
            female: false,
            was_zombie: kind == 2,
            outfit_id: 0,
            descriptor: None,
            visual: HumanVisual::default(),
            container: None,
            death_time: 0.0,
            reanimate_time: death.reanimate_time,
            flags: u8::from(death.fall_on_front),
            skeleton: false,
            angle: death.angle,
            rot: [0; 2],
            rotten_texture: String::new(),
            skeleton_icon: String::new(),
            crawling: false,
            fake_dead: false,
            ragdoll: None,
            object_index: -1,
            special: false,
            world: false,
        })
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..8).contains(&self.direction)
                && self.flags <= 3
                && self.object_index >= -1
                && self
                    .offset
                    .into_iter()
                    .chain([self.death_time, self.reanimate_time, self.angle])
                    .all(f32::is_finite),
            "corpse state",
        )?;
        if let Some(bones) = &self.ragdoll {
            check_limit("ragdoll bones", bones.len(), 256)?;
            for (index, values) in bones {
                require(
                    (0..256).contains(index) && values.iter().all(|v| v.is_finite()),
                    "ragdoll transform",
                )?;
            }
        }
        Ok(())
    }
}

impl PacketDecode for AddCorpseToMapPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("add corpse", payload.len(), MAX_BYTES)?;
        let mut r = PacketReader::new(payload);
        let body_id = read_body_id(&mut r)?;
        let online_id = r.read_i16_be()?;
        let square = read_tile(&mut r)?;
        require(r.read_bool()? && r.read_u8()? == 11, "dead body factory")?;
        let offset = [r.read_f32_be()?, r.read_f32_be()?];
        let position = read_xyz(&mut r)?;
        let direction = r.read_i32_be()?;
        let mod_data = r.read_bool()?.then(|| read_table(&mut r, 0)).transpose()?;
        let female = r.read_bool()?;
        let was_zombie = r.read_bool()?;
        require(!r.read_bool()?, "animal corpse")?;
        require(
            read_body_id(&mut r)? == body_id && r.read_bool()?,
            "remote corpse identity",
        )?;
        let outfit_id = r.read_i32_be()?;
        let descriptor = r
            .read_bool()?
            .then(|| SurvivorDesc::read(&mut r))
            .transpose()?;
        require(r.read_u8()? == 0, "corpse visual type")?;
        let visual = HumanVisual::read(&mut r)?;
        let container = if r.read_bool()? {
            Some((r.read_i32_be()?, CorpseInventory::read(&mut r)?))
        } else {
            None
        };
        let death_time = r.read_f32_be()?;
        let reanimate_time = r.read_f32_be()?;
        let flags = r.read_u8()?;
        let skeleton = r.read_bool()?;
        let angle = r.read_f32_be()?;
        let rot = [r.read_u8()?, r.read_u8()?];
        let rotten_texture = r.read_pz_string_i16()?;
        let skeleton_icon = r.read_pz_string_i16()?;
        let crawling = r.read_bool()?;
        let fake_dead = r.read_bool()?;
        let ragdoll = if r.read_bool()? {
            let count = r.read_u32_be()? as usize;
            check_limit("ragdoll bones", count, 256)?;
            require(count <= r.remaining() / 44, "ragdoll size")?;
            let mut bones = Vec::with_capacity(count);
            for _ in 0..count {
                let index = r.read_i32_be()?;
                let mut values = [0.0; 10];
                for v in &mut values {
                    *v = r.read_f32_be()?;
                }
                bones.push((index, values));
            }
            Some(bones)
        } else {
            None
        };
        require(
            r.read_i32_be()? == square.x
                && r.read_i32_be()? == square.y
                && r.read_i32_be()? == i32::from(square.z),
            "corpse trailer square",
        )?;
        let packet = Self {
            body_id,
            online_id,
            square,
            offset,
            position,
            direction,
            mod_data,
            female,
            was_zombie,
            outfit_id,
            descriptor,
            visual,
            container,
            death_time,
            reanimate_time,
            flags,
            skeleton,
            angle,
            rot,
            rotten_texture,
            skeleton_icon,
            crawling,
            fake_dead,
            ragdoll,
            object_index: r.read_i32_be()?,
            special: r.read_bool()?,
            world: r.read_bool()?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for AddCorpseToMapPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        write_body_id(&mut w, self.body_id)?;
        w.write_i16_be(self.online_id);
        write_tile(&mut w, self.square)?;
        w.write_bytes(&[1, 11]);
        for v in self.offset {
            w.write_f32_be(v);
        }
        write_xyz(&mut w, self.position)?;
        w.write_i32_be(self.direction);
        w.write_bool(self.mod_data.is_some());
        if let Some(table) = &self.mod_data {
            write_table(&mut w, table, 0)?;
        }
        w.write_bool(self.female);
        w.write_bool(self.was_zombie);
        w.write_bool(false);
        write_body_id(&mut w, self.body_id)?;
        w.write_bool(true);
        w.write_i32_be(self.outfit_id);
        w.write_bool(self.descriptor.is_some());
        if let Some(desc) = &self.descriptor {
            desc.write(&mut w)?;
        }
        w.write_u8(0);
        self.visual.write(&mut w)?;
        w.write_bool(self.container.is_some());
        if let Some((id, inventory)) = &self.container {
            w.write_i32_be(*id);
            inventory.write(&mut w)?;
        }
        w.write_f32_be(self.death_time);
        w.write_f32_be(self.reanimate_time);
        w.write_u8(self.flags);
        w.write_bool(self.skeleton);
        w.write_f32_be(self.angle);
        w.write_bytes(&self.rot);
        w.write_pz_string_i16(&self.rotten_texture)?;
        w.write_pz_string_i16(&self.skeleton_icon)?;
        w.write_bool(self.crawling);
        w.write_bool(self.fake_dead);
        w.write_bool(self.ragdoll.is_some());
        if let Some(bones) = &self.ragdoll {
            w.write_u32_be(bones.len() as u32);
            for (index, values) in bones {
                w.write_i32_be(*index);
                for &v in values {
                    w.write_f32_be(v);
                }
            }
        }
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i32_be(i32::from(self.square.z));
        w.write_i32_be(self.object_index);
        w.write_bool(self.special);
        w.write_bool(self.world);
        check_limit("add corpse", w.len(), MAX_BYTES)?;
        Ok(frame(packet_id::ADD_CORPSE_TO_MAP, w))
    }
}
