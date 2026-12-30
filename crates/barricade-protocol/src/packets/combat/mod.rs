//! Combat messages. ConnectionPlayer is a local slot on input and an online ID on relay.
mod corpses;
mod zombies;

pub use corpses::*;
pub use zombies::*;

use barricade_core::SquareCoord;

use super::{
    NetObjectRef, PacketDecode, PacketEncode, frame, packet_id, read_tile, read_xyz, require,
    write_tile, write_xyz,
};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

const MAX_HITS: usize = 100;
const MAX_TEXT: usize = 256;
const MAX_BATCH: usize = 65_536;

fn read_list<T>(
    r: &mut PacketReader<'_>,
    min: usize,
    read: impl Fn(&mut PacketReader<'_>) -> Result<T, ProtocolError>,
) -> Result<Vec<T>, ProtocolError> {
    let count = usize::from(r.read_u8()?);
    check_limit("combat list", count, MAX_HITS)?;
    require(count <= r.remaining() / min, "combat list size")?;
    (0..count).map(|_| read(r)).collect()
}

fn write_list<T>(
    w: &mut PacketWriter,
    values: &[T],
    write: impl Fn(&T, &mut PacketWriter) -> Result<(), ProtocolError>,
) -> Result<(), ProtocolError> {
    check_limit("combat list", values.len(), MAX_HITS)?;
    w.write_u8(values.len() as u8);
    for value in values {
        write(value, w)?;
        check_limit("combat batch", w.len(), MAX_BATCH)?;
    }
    Ok(())
}

fn text(w: &mut PacketWriter, s: &str) -> Result<(), ProtocolError> {
    check_limit("combat string", s.len(), MAX_TEXT)?;
    w.write_pz_string_i16(s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MovingObject {
    pub kind: u8,
    pub id: i16,
    pub square: Option<SquareCoord>,
}

impl MovingObject {
    fn validate(&self) -> Result<(), ProtocolError> {
        let valid = match self.kind {
            0 => true,
            1 | 6 | 7 => self.id >= 0,
            2 => (0..1024).contains(&self.id),
            3..=5 => self.id != -1,
            _ => false,
        };
        require(
            valid && self.square.is_some() == matches!(self.kind, 1 | 6 | 7),
            "moving object",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let kind = r.read_u8()?;
        let object = Self {
            kind,
            id: r.read_i16_be()?,
            square: matches!(kind, 1 | 6 | 7)
                .then(|| read_tile(r))
                .transpose()?,
        };
        object.validate()?;
        Ok(object)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        w.write_u8(self.kind);
        w.write_i16_be(self.id);
        if let Some(square) = self.square {
            write_tile(w, square)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HitInfo {
    pub object: MovingObject,
    pub window: Option<NetObjectRef>,
    pub position: [f32; 3],
    pub dot: f32,
    pub distance_squared: f32,
    pub chance: i32,
}

impl HitInfo {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.window.is_none_or(|v| v.object_index >= 0)
                && self.dot.is_finite()
                && self.distance_squared.is_finite()
                && self.distance_squared >= 0.0,
            "hit info",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let object = MovingObject::read(r)?;
        let window = if r.read_bool()? {
            Some(NetObjectRef {
                object_index: r.read_i16_be()?,
                square: read_tile(r)?,
            })
        } else {
            None
        };
        let hit = Self {
            object,
            window,
            position: read_xyz(r)?,
            dot: r.read_f32_be()?,
            distance_squared: r.read_f32_be()?,
            chance: r.read_i32_be()?,
        };
        hit.validate()?;
        Ok(hit)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        self.object.write(w)?;
        w.write_bool(self.window.is_some());
        if let Some(window) = self.window {
            w.write_i16_be(window.object_index);
            write_tile(w, window.square)?;
        }
        write_xyz(w, self.position)?;
        w.write_f32_be(self.dot);
        w.write_f32_be(self.distance_squared);
        w.write_i32_be(self.chance);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HitCharacter {
    pub id: i16,
    pub flags: u16,
    /// Character, player and zombie reactions in wire order.
    pub reactions: [String; 3],
}

impl HitCharacter {
    fn validate(&self, kind: u8) -> Result<(), ProtocolError> {
        require(
            self.flags <= 0x3f && self.id != -1 && (kind != 1 || (0..1024).contains(&self.id)),
            "hit character",
        )
    }

    fn read(r: &mut PacketReader<'_>, kind: u8) -> Result<Self, ProtocolError> {
        let id = r.read_i16_be()?;
        require(r.read_u8()? == kind, "hit character type")?;
        let c = Self {
            id,
            flags: r.read_u16_be()?,
            reactions: [
                r.read_string_limited(MAX_TEXT)?,
                r.read_string_limited(MAX_TEXT)?,
                r.read_string_limited(MAX_TEXT)?,
            ],
        };
        c.validate(kind)?;
        Ok(c)
    }

    fn write(&self, w: &mut PacketWriter, kind: u8) -> Result<(), ProtocolError> {
        self.validate(kind)?;
        w.write_i16_be(self.id);
        w.write_u8(kind);
        w.write_u16_be(self.flags);
        for reaction in &self.reactions {
            text(w, reaction)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HitPlayer {
    pub character: HitCharacter,
    pub flags: u16,
    pub charge: f32,
    pub perk_aiming: f32,
    pub combat_speed: f32,
    pub attack_type: u8,
    pub attack_flags: u8,
    pub ground_target: MovingObject,
    pub use_charge_delta: f32,
    pub recoil_delay: i32,
    pub standing: Vec<HitInfo>,
    pub prone: Vec<HitInfo>,
    pub hit_list: Vec<HitInfo>,
}

impl HitPlayer {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.flags <= 0x7f
                && self.attack_type <= 15
                && self.attack_flags <= 0x1f
                && [
                    self.charge,
                    self.perk_aiming,
                    self.combat_speed,
                    self.use_charge_delta,
                ]
                .into_iter()
                .all(f32::is_finite),
            "hit player",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let player = Self {
            character: HitCharacter::read(r, 1)?,
            flags: r.read_u16_be()?,
            charge: r.read_f32_be()?,
            perk_aiming: r.read_f32_be()?,
            combat_speed: r.read_f32_be()?,
            attack_type: r.read_u8()?,
            attack_flags: r.read_u8()?,
            ground_target: MovingObject::read(r)?,
            use_charge_delta: r.read_f32_be()?,
            recoil_delay: r.read_i32_be()?,
            standing: read_list(r, 28, HitInfo::read)?,
            prone: read_list(r, 28, HitInfo::read)?,
            hit_list: read_list(r, 28, HitInfo::read)?,
        };
        player.validate()?;
        Ok(player)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        self.character.write(w, 1)?;
        w.write_u16_be(self.flags);
        for value in [self.charge, self.perk_aiming, self.combat_speed] {
            w.write_f32_be(value);
        }
        w.write_u8(self.attack_type);
        w.write_u8(self.attack_flags);
        self.ground_target.write(w)?;
        w.write_f32_be(self.use_charge_delta);
        w.write_i32_be(self.recoil_delay);
        for list in [&self.standing, &self.prone, &self.hit_list] {
            write_list(w, list, HitInfo::write)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HitZombie {
    pub character: HitCharacter,
    pub flags: u16,
    pub attack_outcome: String,
    pub attack_position: String,
}

impl HitZombie {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let zombie = Self {
            character: HitCharacter::read(r, 2)?,
            flags: r.read_u16_be()?,
            attack_outcome: r.read_string_limited(MAX_TEXT)?,
            attack_position: r.read_string_limited(MAX_TEXT)?,
        };
        require(zombie.flags <= 0x7f, "hit zombie flags")?;
        Ok(zombie)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.flags <= 0x7f, "hit zombie flags")?;
        self.character.write(w, 2)?;
        w.write_u16_be(self.flags);
        text(w, &self.attack_outcome)?;
        text(w, &self.attack_position)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Hit {
    pub force: f32,
    pub direction: [f32; 2],
    pub head: i8,
    pub legs: bool,
    pub ignore_damage: bool,
    pub miss: bool,
    pub remove_knife: bool,
    pub damage: f32,
}

impl Hit {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.force.is_finite()
                && self.direction.into_iter().all(f32::is_finite)
                && (0.0..=200.0).contains(&self.damage),
            "hit physics",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let hit = Self {
            force: r.read_f32_be()?,
            direction: [r.read_f32_be()?, r.read_f32_be()?],
            head: r.read_i8()?,
            legs: r.read_bool()?,
            ignore_damage: r.read_bool()?,
            miss: r.read_bool()?,
            remove_knife: r.read_bool()?,
            damage: r.read_f32_be()?,
        };
        hit.validate()?;
        Ok(hit)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        w.write_f32_be(self.force);
        for v in self.direction {
            w.write_f32_be(v);
        }
        w.write_i8(self.head);
        for v in [self.legs, self.ignore_damage, self.miss, self.remove_knife] {
            w.write_bool(v);
        }
        w.write_f32_be(self.damage);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TracerInfo {
    pub range: f32,
    pub end: Option<[f32; 3]>,
    pub square: Option<SquareCoord>,
}

impl TracerInfo {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let end = r.read_bool()?;
        let square = r.read_bool()?;
        let range = r.read_f32_be()?;
        require(range.is_finite(), "tracer range")?;
        Ok(Self {
            range,
            end: end.then(|| read_xyz(r)).transpose()?,
            square: square.then(|| read_tile(r)).transpose()?,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.range.is_finite(), "tracer range")?;
        w.write_bool(self.end.is_some());
        w.write_bool(self.square.is_some());
        w.write_f32_be(self.range);
        if let Some(end) = self.end {
            write_xyz(w, end)?;
        }
        if let Some(square) = self.square {
            write_tile(w, square)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thumpable {
    pub position: [f32; 3],
    pub object_index: i32,
}

impl Thumpable {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let position = read_xyz(r)?;
        let object_index = r.read_i32_be()?;
        require(object_index >= 0, "thumpable index")?;
        Ok(Self {
            position,
            object_index,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.object_index >= 0, "thumpable index")?;
        write_xyz(w, self.position)?;
        w.write_i32_be(self.object_index);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fall {
    pub position: [f32; 3],
    pub direction: f32,
}

impl Fall {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let position = read_xyz(r)?;
        let direction = r.read_f32_be()?;
        require(direction.is_finite(), "fall direction")?;
        Ok(Self {
            position,
            direction,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.direction.is_finite(), "fall direction")?;
        write_xyz(w, self.position)?;
        w.write_f32_be(self.direction);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HitTarget {
    Square([f32; 3]),
    Object(Thumpable),
    Vehicle(i16),
    Zombie { zombie: HitZombie, fall: Fall },
    Player { player: HitPlayer, fall: Fall },
    Animal(i16),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerHitEntry {
    pub wielder: HitPlayer,
    pub hits: Vec<Hit>,
    pub tracers: Vec<TracerInfo>,
    pub target: HitTarget,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerHitPacket {
    pub player_ref: i16,
    pub weapon_id: i32,
    pub entries: Vec<PlayerHitEntry>,
}

impl PacketDecode for PlayerHitPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        use packet_id::*;
        check_limit("PlayerHit", payload.len(), MAX_BATCH)?;
        let mut r = PacketReader::new(payload);
        let player_ref = r.read_i16_be()?;
        let weapon_id = r.read_i32_be()?;
        require(
            (0..4).contains(&player_ref) && weapon_id > 0,
            "attack identity",
        )?;
        let entries = read_list(&mut r, 53, |r| {
            let id = PacketId(
                r.read_u32_be()?
                    .try_into()
                    .map_err(|_| ProtocolError::InvalidField("hit ordinal"))?,
            );
            require(
                (PLAYER_HIT_SQUARE.0..=PLAYER_HIT_ANIMAL.0).contains(&id.0),
                "hit ordinal",
            )?;
            let wielder = HitPlayer::read(r)?;
            require(r.read_i32_be()? == weapon_id, "hit weapon mismatch")?;
            let hits = read_list(r, 21, Hit::read)?;
            let tracers = read_list(r, 6, TracerInfo::read)?;
            let target = match id {
                PLAYER_HIT_SQUARE => HitTarget::Square(read_xyz(r)?),
                PLAYER_HIT_OBJECT => HitTarget::Object(Thumpable::read(r)?),
                PLAYER_HIT_VEHICLE | PLAYER_HIT_ANIMAL => {
                    let target_id = r.read_i16_be()?;
                    require(target_id != -1, "hit target ID")?;
                    if id == PLAYER_HIT_VEHICLE {
                        HitTarget::Vehicle(target_id)
                    } else {
                        HitTarget::Animal(target_id)
                    }
                }
                PLAYER_HIT_ZOMBIE => HitTarget::Zombie {
                    zombie: HitZombie::read(r)?,
                    fall: Fall::read(r)?,
                },
                PLAYER_HIT_PLAYER => HitTarget::Player {
                    player: HitPlayer::read(r)?,
                    fall: Fall::read(r)?,
                },
                _ => return Err(ProtocolError::InvalidField("hit ordinal")),
            };
            Ok(PlayerHitEntry {
                wielder,
                hits,
                tracers,
                target,
            })
        })?;
        r.ensure_eof()?;
        Ok(Self {
            player_ref,
            weapon_id,
            entries,
        })
    }
}

impl PacketEncode for PlayerHitPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        use packet_id::*;
        require(
            (0..1024).contains(&self.player_ref) && self.weapon_id > 0,
            "attack identity",
        )?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_ref);
        w.write_i32_be(self.weapon_id);
        write_list(&mut w, &self.entries, |entry, w| {
            let id = match entry.target {
                HitTarget::Square(_) => PLAYER_HIT_SQUARE,
                HitTarget::Object(_) => PLAYER_HIT_OBJECT,
                HitTarget::Vehicle(_) => PLAYER_HIT_VEHICLE,
                HitTarget::Zombie { .. } => PLAYER_HIT_ZOMBIE,
                HitTarget::Player { .. } => PLAYER_HIT_PLAYER,
                HitTarget::Animal(_) => PLAYER_HIT_ANIMAL,
            };
            w.write_u32_be(u32::from(id.0));
            entry.wielder.write(w)?;
            w.write_i32_be(self.weapon_id);
            write_list(w, &entry.hits, Hit::write)?;
            write_list(w, &entry.tracers, TracerInfo::write)?;
            match &entry.target {
                HitTarget::Square(position) => write_xyz(w, *position),
                HitTarget::Object(target) => target.write(w),
                HitTarget::Vehicle(id) | HitTarget::Animal(id) => {
                    require(*id != -1, "hit target ID")?;
                    w.write_i16_be(*id);
                    Ok(())
                }
                HitTarget::Zombie { zombie, fall } => {
                    zombie.write(w)?;
                    fall.write(w)
                }
                HitTarget::Player { player, fall } => {
                    player.write(w)?;
                    fall.write(w)
                }
            }
        })?;
        Ok(frame(PLAYER_HIT, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bite {
    pub flags: u16,
    pub direction: f32,
    pub reaction: String,
    pub body_part: i8,
}

impl Bite {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.flags <= 0x1f && self.direction.is_finite() && (-1..=16).contains(&self.body_part),
            "bite",
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZombieHitPlayerPacket {
    pub zombie: HitZombie,
    pub target: HitPlayer,
    pub bite: Bite,
}

impl PacketDecode for ZombieHitPlayerPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("ZombieHitPlayer", payload.len(), 32768)?;
        let mut r = PacketReader::new(payload);
        let zombie = HitZombie::read(&mut r)?;
        let target = HitPlayer::read(&mut r)?;
        let bite = Bite {
            flags: r.read_u16_be()?,
            direction: r.read_f32_be()?,
            reaction: r.read_string_limited(MAX_TEXT)?,
            body_part: r.read_i8()?,
        };
        bite.validate()?;
        r.ensure_eof()?;
        Ok(Self {
            zombie,
            target,
            bite,
        })
    }
}

impl PacketEncode for ZombieHitPlayerPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.bite.validate()?;
        let mut w = PacketWriter::new();
        self.zombie.write(&mut w)?;
        self.target.write(&mut w)?;
        w.write_u16_be(self.bite.flags);
        w.write_f32_be(self.bite.direction);
        text(&mut w, &self.bite.reaction)?;
        w.write_i8(self.bite.body_part);
        Ok(frame(packet_id::ZOMBIE_HIT_PLAYER, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThumpHit {
    pub zombie_id: i16,
    pub target: Thumpable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZombieHitThumpablePacket {
    pub hits: Vec<ThumpHit>,
}

impl PacketDecode for ZombieHitThumpablePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let count = usize::from(r.read_u16_be()?);
        check_limit("thump hits", count, MAX_HITS)?;
        require(r.remaining() == count * 18, "thump hit size")?;
        let mut hits = Vec::with_capacity(count);
        for _ in 0..count {
            let zombie_id = r.read_i16_be()?;
            require(
                zombie_id != -1 && !hits.iter().any(|h: &ThumpHit| h.zombie_id == zombie_id),
                "thump zombie ID",
            )?;
            hits.push(ThumpHit {
                zombie_id,
                target: Thumpable::read(&mut r)?,
            });
        }
        Ok(Self { hits })
    }
}

impl PacketEncode for ZombieHitThumpablePacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        check_limit("thump hits", self.hits.len(), MAX_HITS)?;
        let mut w = PacketWriter::new();
        w.write_u16_be(self.hits.len() as u16);
        for (i, hit) in self.hits.iter().enumerate() {
            require(
                hit.zombie_id != -1 && !self.hits[..i].iter().any(|h| h.zombie_id == hit.zombie_id),
                "thump zombie ID",
            )?;
            w.write_i16_be(hit.zombie_id);
            hit.target.write(&mut w)?;
        }
        Ok(frame(packet_id::ZOMBIE_HIT_THUMPABLE, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackCollisionCheckPacket {
    pub player_ref: i16,
    pub weapon_id: i32,
    pub hit_count: i32,
    pub flags: u16,
}

impl AttackCollisionCheckPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..4).contains(&self.player_ref)
                && self.weapon_id > 0
                && (0..=100).contains(&self.hit_count)
                && self.flags <= 3,
            "attack collision",
        )
    }
}

impl PacketDecode for AttackCollisionCheckPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            player_ref: r.read_i16_be()?,
            weapon_id: r.read_i32_be()?,
            hit_count: r.read_i32_be()?,
            flags: r.read_u16_be()?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for AttackCollisionCheckPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(12);
        w.write_i16_be(self.player_ref);
        w.write_i32_be(self.weapon_id);
        w.write_i32_be(self.hit_count);
        w.write_u16_be(self.flags);
        Ok(frame(packet_id::ATTACK_COLLISION_CHECK, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerEmptyShotPacket {
    pub player_ref: i16,
}

impl PacketDecode for PlayerEmptyShotPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player_ref = r.read_i16_be()?;
        r.ensure_eof()?;
        require((0..4).contains(&player_ref), "empty shot slot")?;
        Ok(Self { player_ref })
    }
}

impl PacketEncode for PlayerEmptyShotPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require((0..1024).contains(&self.player_ref), "empty shot player")?;
        let mut w = PacketWriter::with_capacity(2);
        w.write_i16_be(self.player_ref);
        Ok(frame(packet_id::PLAYER_EMPTY_SHOT, w))
    }
}
