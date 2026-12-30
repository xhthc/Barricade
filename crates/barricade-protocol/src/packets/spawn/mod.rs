//! Character creation, v253 profile data, and world entry.

use barricade_core::{OnlineId, SquareCoord, WorldPos};
use bytes::Bytes;

use super::chunks::{LuaTable, read_table, write_table};
use super::{MAX_ITEM_BLOB_BYTES, frame, packet_id, require};

mod medical_body;
use medical_body::read_body_part;
mod stats;
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
pub use stats::{BodyPartState, PlayerHealthPacket, PlayerStatsPacket};

const MAX_LIST: usize = 127;
const MAX_TEXT: usize = 256;
const MAX_PLAYER: usize = 128 * 1024;
/// Top 1024 blocks of 128 IDs are reserved for per-session hands and clothing.
pub const STARTER_ITEM_BASE: i32 = 0x7ffe_0000;

fn text(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    r.read_string_limited(MAX_TEXT)
}

fn write_text(w: &mut PacketWriter, value: &str) -> Result<(), ProtocolError> {
    check_limit("player string", value.len(), MAX_TEXT)?;
    w.write_pz_string_i16(value)
}

fn count(n: usize) -> Result<u8, ProtocolError> {
    check_limit("player collection", n, MAX_LIST)?;
    Ok(n as u8)
}

fn read_floats<const N: usize>(r: &mut PacketReader<'_>) -> Result<[f32; N], ProtocolError> {
    let mut values = [0.0; N];
    for v in &mut values {
        *v = r.read_f32_be()?;
        require(v.is_finite(), "non-finite float")?;
    }
    Ok(values)
}

fn floats(w: &mut PacketWriter, values: &[f32]) -> Result<(), ProtocolError> {
    for &v in values {
        require(v.is_finite(), "non-finite float")?;
        w.write_f32_be(v);
    }
    Ok(())
}

pub(super) fn read_pos(r: &mut PacketReader<'_>) -> Result<WorldPos, ProtocolError> {
    let [x, y, z] = read_floats(r)?;
    require(
        z == f32::from(z as i8) && SquareCoord::is_valid_z(z as i8),
        "world floor",
    )?;
    Ok(WorldPos { x, y, z: z as i8 })
}

pub(super) fn write_pos(w: &mut PacketWriter, pos: WorldPos) -> Result<(), ProtocolError> {
    require(SquareCoord::is_valid_z(pos.z), "world floor")?;
    floats(w, &[pos.x, pos.y, f32::from(pos.z)])
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SurvivorDesc {
    pub id: i32,
    pub forename: String,
    pub surname: String,
    pub torso: String,
    pub gender: i32,
    pub profession: String,
    pub extras: Option<Vec<String>>,
    pub xp_boosts: Vec<(String, i32)>,
    pub voice_prefix: String,
    pub voice_pitch: f32,
    pub voice_type: u8,
}

impl SurvivorDesc {
    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let id = r.read_i32_be()?;
        let forename = text(r)?;
        let surname = text(r)?;
        let torso = text(r)?;
        let gender = r.read_i32_be()?;
        require(matches!(gender, 0 | 1), "descriptor gender")?;
        let profession = text(r)?;
        let extras = match r.read_u32_be()? {
            0 => None,
            1 => {
                let n = r.read_u32_be()? as usize;
                Some(read_strings(r, n)?)
            }
            _ => return Err(ProtocolError::InvalidField("descriptor extras")),
        };
        let mut xp_boosts = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            xp_boosts.push((text(r)?, r.read_i32_be()?));
        }
        let voice_prefix = text(r)?;
        let [voice_pitch] = read_floats(r)?;
        let voice_type = count(r.read_u32_be()? as usize)?;
        Ok(Self {
            id,
            forename,
            surname,
            torso,
            gender,
            profession,
            extras,
            xp_boosts,
            voice_prefix,
            voice_pitch,
            voice_type,
        })
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(matches!(self.gender, 0 | 1), "descriptor gender")?;
        w.write_i32_be(self.id);
        for s in [&self.forename, &self.surname, &self.torso] {
            write_text(w, s)?;
        }
        w.write_i32_be(self.gender);
        write_text(w, &self.profession)?;
        w.write_i32_be(i32::from(self.extras.is_some()));
        if let Some(extras) = &self.extras {
            write_strings(w, extras)?;
        }
        w.write_u32_be(u32::from(count(self.xp_boosts.len())?));
        for (perk, boost) in &self.xp_boosts {
            write_text(w, perk)?;
            w.write_i32_be(*boost);
        }
        write_text(w, &self.voice_prefix)?;
        floats(w, &[self.voice_pitch])?;
        w.write_u32_be(u32::from(count(self.voice_type.into())?));
        Ok(())
    }
}

fn read_strings(r: &mut PacketReader<'_>, n: usize) -> Result<Vec<String>, ProtocolError> {
    (0..count(n)?).map(|_| text(r)).collect()
}

fn write_strings(w: &mut PacketWriter, strings: &[String]) -> Result<(), ProtocolError> {
    w.write_u32_be(u32::from(count(strings.len())?));
    for s in strings {
        write_text(w, s)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct WornItem {
    pub body_location: String,
    pub item_type: String,
    pub texture: String,
    pub color: [f32; 4],
    pub texture_indices: [i32; 2],
    pub tint: [f32; 4],
}

impl WornItem {
    pub fn full_type(&self) -> String {
        if self.item_type.contains('.') {
            self.item_type.clone()
        } else {
            format!("Base.{}", self.item_type)
        }
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            !self.body_location.is_empty() && !self.item_type.is_empty(),
            "worn item",
        )?;
        require(
            self.texture_indices.iter().all(|i| (-1..=127).contains(i)),
            "texture index",
        )?;
        require(
            self.color
                .iter()
                .chain(&self.tint)
                .all(|c| (0.0..=1.0).contains(c)),
            "worn color",
        )
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let item = Self {
            body_location: text(r)?,
            item_type: text(r)?,
            texture: text(r)?,
            color: read_floats(r)?,
            texture_indices: [r.read_i32_be()?, r.read_i32_be()?],
            tint: read_floats(r)?,
        };
        item.validate()?;
        Ok(item)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        for s in [&self.body_location, &self.item_type, &self.texture] {
            write_text(w, s)?;
        }
        floats(w, &self.color)?;
        for index in self.texture_indices {
            w.write_i32_be(index);
        }
        floats(w, &self.tint)
    }
}

fn read_overlays<const N: usize>(r: &mut PacketReader<'_>) -> Result<[Vec<u8>; N], ProtocolError> {
    let mut arrays = std::array::from_fn(|_| Vec::new());
    for bytes in &mut arrays {
        let n = count(r.read_u8()?.into())?;
        *bytes = r.read_bytes_exact(n.into())?.to_vec();
    }
    Ok(arrays)
}

fn write_overlays(w: &mut PacketWriter, arrays: &[Vec<u8>]) -> Result<(), ProtocolError> {
    for bytes in arrays {
        w.write_u8(count(bytes.len())?);
        w.write_bytes(bytes);
    }
    Ok(())
}

fn mask<T>(fields: &[Option<T>]) -> u8 {
    fields
        .iter()
        .rev()
        .fold(0, |bits, v| (bits << 1) | u8::from(v.is_some()))
}

fn rgb(r: &mut PacketReader<'_>) -> Result<[u8; 3], ProtocolError> {
    Ok([r.read_u8()?, r.read_u8()?, r.read_u8()?])
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemVisual {
    pub full_type: String,
    pub alternate_model: String,
    pub clothing_item: String,
    pub tint: Option<[u8; 3]>,
    pub textures: [Option<u8>; 2],
    pub hue: Option<f32>,
    pub decal: Option<String>,
    pub overlays: [Vec<u8>; 6],
}

impl ItemVisual {
    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let flags = r.read_u8()?;
        require(flags & !0x1f == 0, "item visual mask")?;
        Ok(Self {
            full_type: text(r)?,
            alternate_model: text(r)?,
            clothing_item: text(r)?,
            tint: (flags & 1 != 0).then(|| rgb(r)).transpose()?,
            textures: [
                (flags & 2 != 0).then(|| r.read_u8()).transpose()?,
                (flags & 4 != 0).then(|| r.read_u8()).transpose()?,
            ],
            hue: (flags & 8 != 0)
                .then(|| read_floats::<1>(r))
                .transpose()?
                .map(|[v]| v),
            decal: (flags & 16 != 0).then(|| text(r)).transpose()?,
            overlays: read_overlays(r)?,
        })
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        let flags = u8::from(self.tint.is_some())
            | (mask(&self.textures) << 1)
            | (u8::from(self.hue.is_some()) << 3)
            | (u8::from(self.decal.is_some()) << 4);
        w.write_u8(flags);
        for s in [&self.full_type, &self.alternate_model, &self.clothing_item] {
            write_text(w, s)?;
        }
        if let Some(tint) = self.tint {
            w.write_bytes(&tint);
        }
        for index in self.textures.into_iter().flatten() {
            w.write_u8(index);
        }
        if let Some(hue) = self.hue {
            floats(w, &[hue])?;
        }
        if let Some(decal) = &self.decal {
            write_text(w, decal)?;
        }
        write_overlays(w, &self.overlays)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HumanVisual {
    /// Beard, hair, skin (mask order).
    pub colors: [Option<[u8; 3]>; 3],
    pub body_hair: u8,
    pub skin_index: u8,
    pub rot_stage: u8,
    /// Beard model, hair model, skin texture (mask order).
    pub styles: [Option<String>; 3],
    pub overlays: [Vec<u8>; 3],
    pub body_visuals: Vec<ItemVisual>,
    pub unattached_hair: String,
    pub natural_colors: [Option<[u8; 3]>; 2],
}

impl HumanVisual {
    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut v = Self::default();
        let flags = r.read_u8()?;
        require(flags & !0x7e == 0, "human visual mask")?;
        // HumanVisual.save writes hair before beard, and texture before both models.
        let hair = (flags & 4 != 0).then(|| rgb(r)).transpose()?;
        let beard = (flags & 2 != 0).then(|| rgb(r)).transpose()?;
        let skin = (flags & 8 != 0).then(|| rgb(r)).transpose()?;
        v.colors = [beard, hair, skin];
        v.body_hair = r.read_u8()?;
        v.skin_index = r.read_u8()?;
        v.rot_stage = r.read_u8()?;
        let texture = (flags & 64 != 0).then(|| text(r)).transpose()?;
        let beard = (flags & 16 != 0).then(|| text(r)).transpose()?;
        let hair = (flags & 32 != 0).then(|| text(r)).transpose()?;
        v.styles = [beard, hair, texture];
        v.overlays = read_overlays(r)?;
        for _ in 0..count(r.read_u8()?.into())? {
            v.body_visuals.push(ItemVisual::read(r)?);
        }
        v.unattached_hair = text(r)?;
        let natural = r.read_u8()?;
        require(natural & !6 == 0, "natural color mask")?;
        for (i, c) in v.natural_colors.iter_mut().enumerate().rev() {
            if natural & (2 << i) != 0 {
                *c = Some(rgb(r)?);
            }
        }
        Ok(v)
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        w.write_u8((mask(&self.colors) << 1) | (mask(&self.styles) << 4));
        let [beard, hair, skin] = &self.colors;
        for color in [hair, beard, skin].into_iter().flatten() {
            w.write_bytes(color);
        }
        w.write_bytes(&[self.body_hair, self.skin_index, self.rot_stage]);
        let [beard, hair, texture] = &self.styles;
        for style in [texture, beard, hair].into_iter().flatten() {
            write_text(w, style)?;
        }
        write_overlays(w, &self.overlays)?;
        w.write_u8(count(self.body_visuals.len())?);
        for item in &self.body_visuals {
            item.write(w)?;
        }
        write_text(w, &self.unattached_hair)?;
        w.write_u8(mask(&self.natural_colors) << 1);
        for color in self.natural_colors.iter().rev().flatten() {
            w.write_bytes(color);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CreatePlayerRequest {
    pub slot: u8,
    pub spawn_region: String,
    pub descriptor: SurvivorDesc,
    pub worn: Vec<WornItem>,
    pub visual: HumanVisual,
    pub traits: Vec<String>,
}

impl CreatePlayerRequest {
    pub const MAX_BYTES: usize = 32 * 1024;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("CreatePlayer request", payload.len(), Self::MAX_BYTES)?;
        let mut r = PacketReader::new(payload);
        let slot = r.read_u8()?;
        require(slot < 4, "player slot")?;
        let spawn_region = text(&mut r)?;
        let descriptor = SurvivorDesc::read(&mut r)?;
        let mut worn = Vec::new();
        for _ in 0..count(r.read_u16_be()?.into())? {
            worn.push(WornItem::read(&mut r)?);
        }
        let visual = HumanVisual::read(&mut r)?;
        let n = r.read_u16_be()?;
        let traits = read_strings(&mut r, n.into())?;
        r.ensure_eof()?;
        Ok(Self {
            slot,
            spawn_region,
            descriptor,
            worn,
            visual,
            traits,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.slot < 4, "player slot")?;
        let mut w = PacketWriter::new();
        w.write_u8(self.slot);
        write_text(&mut w, &self.spawn_region)?;
        self.descriptor.write(&mut w)?;
        w.write_u16_be(count(self.worn.len())?.into());
        for item in &self.worn {
            item.write(&mut w)?;
        }
        self.visual.write(&mut w)?;
        w.write_u16_be(count(self.traits.len())?.into());
        for s in &self.traits {
            write_text(&mut w, s)?;
        }
        check_limit("CreatePlayer request", w.len(), Self::MAX_BYTES)?;
        Ok(frame(packet_id::CREATE_PLAYER, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpawnItemKind {
    /// An authoritative inventory item included in a reconnect profile.
    WorldItem(Bytes),
    Clothing {
        visual: Box<ItemVisual>,
        last_update: f32,
    },
    IdentityCard {
        name: String,
        number: String,
    },
    KeyRing {
        name: String,
        container_id: i32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpawnItem {
    pub registry_id: i16,
    pub item_id: i32,
    pub kind: SpawnItemKind,
}

impl SpawnItem {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        require(r.read_u32_be()? == 1, "starter stack count")?;
        let length = r.read_u32_be()? as usize;
        check_limit("saved item", length, MAX_ITEM_BLOB_BYTES)?;
        let raw = r.read_bytes_exact(length)?;
        let mut item = PacketReader::new(raw);
        let registry_id = item.read_i16_be()?;
        require(
            registry_id >= 0 && item.read_u8()? == 0xff,
            "starter item header",
        )?;
        let item_id = item.read_i32_be()?;
        require(item_id > 0, "starter item id")?;
        if item_id < STARTER_ITEM_BASE {
            validate_hotbar_blob(raw)?;
            return Ok(Self {
                registry_id,
                item_id,
                kind: SpawnItemKind::WorldItem(Bytes::copy_from_slice(raw)),
            });
        }
        check_limit("starter item", length, 2048)?;
        let kind = match item.read_u8()? {
            0x48 => {
                let visual = Box::new(ItemVisual::read(&mut item)?);
                require(
                    item.read_u32_be()? == 0x0200_2000
                        && item.read_i32_be()? == 0
                        && item.read_u8()? == 0x10,
                    "clothing flags",
                )?;
                let [last_update] = read_floats(&mut item)?;
                SpawnItemKind::Clothing {
                    visual,
                    last_update,
                }
            }
            0x40 => {
                require(item.read_u32_be()? == 0x0200_2008, "named item flags")?;
                let name = text(&mut item)?;
                require(item.read_i32_be()? == 0, "named item state")?;
                match item.read_u16_be()? {
                    0x40 => SpawnItemKind::IdentityCard {
                        name,
                        number: text(&mut item)?,
                    },
                    0xffff => {
                        require(item.read_u16_be()? == 0xffff, "key ring header")?;
                        let container_id = item.read_i32_be()?;
                        require(
                            text(&mut item)? == "KeyRing" && item.read_i64_be()? == 1,
                            "empty key ring",
                        )?;
                        SpawnItemKind::KeyRing { name, container_id }
                    }
                    _ => return Err(ProtocolError::InvalidField("named starter item")),
                }
            }
            _ => return Err(ProtocolError::InvalidField("starter item flags")),
        };
        item.ensure_eof()?;
        Ok(Self {
            registry_id,
            item_id,
            kind,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(
            self.registry_id >= 0 && self.item_id > 0,
            "starter item ids",
        )?;
        let mut item = PacketWriter::new();
        item.write_i16_be(self.registry_id);
        item.write_u8(0xff);
        item.write_i32_be(self.item_id);
        match &self.kind {
            SpawnItemKind::WorldItem(raw) => {
                let mut reader = PacketReader::new(raw);
                require(
                    reader.read_i16_be()? == self.registry_id
                        && reader.read_u8()? == 0xff
                        && reader.read_i32_be()? == self.item_id
                        && self.item_id < STARTER_ITEM_BASE,
                    "saved item IDs",
                )?;
                validate_hotbar_blob(raw)?;
                w.write_u32_be(1);
                w.write_u32_be(raw.len() as u32);
                w.write_bytes(raw);
                return Ok(());
            }
            SpawnItemKind::Clothing {
                visual,
                last_update,
            } => {
                item.write_u8(0x48); // ItemVisual and extended item flags
                visual.write(&mut item)?;
                item.write_u32_be(0x0200_2000);
                item.write_i32_be(0);
                item.write_u8(0x10);
                floats(&mut item, &[*last_update])?;
            }
            SpawnItemKind::IdentityCard { name, .. } | SpawnItemKind::KeyRing { name, .. } => {
                item.write_u8(0x40);
                item.write_u32_be(0x0200_2008);
                write_text(&mut item, name)?;
                item.write_i32_be(0);
                if let SpawnItemKind::IdentityCard { number, .. } = &self.kind {
                    item.write_u16_be(0x40);
                    write_text(&mut item, number)?;
                } else if let SpawnItemKind::KeyRing { container_id, .. } = &self.kind {
                    item.write_i32_be(-1);
                    item.write_i32_be(*container_id);
                    write_text(&mut item, "KeyRing")?;
                    item.write_i64_be(1);
                }
            }
        }
        check_limit("starter item", item.len(), 2048)?;
        w.write_u32_be(1);
        w.write_u32_be(item.len() as u32);
        w.write_bytes(item.as_slice());
        Ok(())
    }
}

/// Validate the generated hotbar item's common header, keeping the class trailer opaque.
fn validate_hotbar_blob(raw: &[u8]) -> Result<(), ProtocolError> {
    check_limit("saved item", raw.len(), MAX_ITEM_BLOB_BYTES)?;
    let mut r = PacketReader::new(raw);
    require(
        r.read_i16_be()? >= 0
            && r.read_u8()? == 0xff
            && (1..STARTER_ITEM_BASE).contains(&r.read_i32_be()?),
        "saved item header",
    )?;
    let flags = r.read_u8()?;
    require(
        matches!(flags & !4, 0x40 | 0x41 | 0x48 | 0x49),
        "saved item flags",
    )?;
    if flags & 1 != 0 {
        r.read_i32_be()?;
    }
    if flags & 4 != 0 {
        r.read_u8()?;
    }
    if flags & 8 != 0 {
        ItemVisual::read(&mut r)?;
    }
    let mask = r.read_u32_be()?;
    require(mask & !0x0002_0000 == 0x021c_0000, "saved item hotbar mask")?;
    if mask & 0x0002_0000 != 0 {
        r.read_i32_be()?;
    }
    require(
        (1..=255).contains(&r.read_i32_be()?)
            && !r.read_string_limited(128)?.is_empty()
            && !r.read_string_limited(128)?.is_empty(),
        "saved item hotbar fields",
    )?;
    Ok(())
}

/// Barricade's v253 character layout. Inventory deltas are synchronized separately at join.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatePlayerResponse {
    pub slot: u8,
    pub pos: WorldPos,
    pub descriptor: SurvivorDesc,
    pub visual: HumanVisual,
    pub inventory: Vec<SpawnItem>,
    pub traits: Vec<String>,
    // Keep validated variable-length records intact across checkpoints.
    body_parts: Bytes,
    xp: Bytes,
    pub worn: Vec<(String, u16)>,
    // korsai-ignore[field-leak]: decoded wire packet DTO field with no invariant tying it to private body_parts/xp blobs
    pub display_name: String,
}

const STARTING_PERKS: [&str; 2] = ["Fitness", "Strength"];

fn starter_item_id(descriptor_id: i32, index: usize) -> i32 {
    STARTER_ITEM_BASE + (descriptor_id - 1) * 128 + index as i32 + 1
}

/// Starter visual linked to its saved inventory index and this session's item ID.
pub struct StarterWorn<'a> {
    pub index: u16,
    pub item_id: i32,
    pub location: &'a str,
    pub visual: &'a ItemVisual,
}

impl CreatePlayerResponse {
    /// Resolve the reserved ID only against this character's actual inventory.
    pub fn starter_clothing(&self, id: i32) -> Option<(u16, &SpawnItem)> {
        self.inventory.iter().enumerate().find_map(|(i, entry)| {
            if entry.item_id != id || !matches!(entry.kind, SpawnItemKind::Clothing { .. }) {
                return None;
            }
            Some((u16::try_from(i).ok()?, entry))
        })
    }

    /// Resolve every worn reference, failing closed rather than omitting unknown clothing.
    pub fn starter_outfit(&self) -> impl Iterator<Item = Result<StarterWorn<'_>, ProtocolError>> {
        self.worn.iter().map(|(slot, idx)| {
            let item = self
                .inventory
                .get(usize::from(*idx))
                .ok_or(ProtocolError::InvalidField("worn item index"))?;
            let SpawnItemKind::Clothing { visual, .. } = &item.kind else {
                return Err(ProtocolError::InvalidField("worn item class"));
            };
            Ok(StarterWorn {
                index: *idx,
                item_id: item.item_id,
                location: slot,
                visual,
            })
        })
    }

    /// Remove conflicting starter slots and optionally equip another owned starter.
    pub fn replace_starter_worn(
        &mut self,
        location: &str,
        index: Option<u16>,
        conflicts: impl Fn(&str, &str) -> bool,
    ) -> Result<Vec<u16>, ProtocolError> {
        if let Some(idx) = index {
            require(
                self.inventory
                    .get(usize::from(idx))
                    .is_some_and(|s| matches!(s.kind, SpawnItemKind::Clothing { .. })),
                "worn item class",
            )?;
        }
        let mut removed = Vec::new();
        self.worn.retain(|(slot, idx)| {
            if conflicts(slot, location) {
                removed.push(*idx);
                false
            } else {
                true
            }
        });
        if let Some(idx) = index {
            self.worn.push((location.to_owned(), idx));
        }
        Ok(removed)
    }

    /// Removes only the named starter from the outfit; it stays inside the inventory.
    pub fn remove_starter_worn(&mut self, id: i32) -> bool {
        let Some((idx, _)) = self.starter_clothing(id) else {
            return false;
        };
        let before = self.worn.len();
        self.worn.retain(|(_, index)| *index != idx);
        before != self.worn.len()
    }

    /// Resolve against the very same dictionary advertised in ConnectionDetails.
    /// Each positive, server-assigned descriptor ID reserves 128 consecutive item IDs.
    pub fn from_request(
        request: &CreatePlayerRequest,
        descriptor_id: i32,
        pos: WorldPos,
        username: &str,
        mut resolve: impl FnMut(&str) -> Option<i16>,
    ) -> Result<Self, ProtocolError> {
        require((1..=1024).contains(&descriptor_id), "server descriptor id")?;
        count(request.worn.len())?;
        let mut descriptor = request.descriptor.clone();
        descriptor.id = descriptor_id;
        for perk in STARTING_PERKS {
            if !descriptor.xp_boosts.iter().any(|(name, _)| name == perk) {
                descriptor.xp_boosts.push((perk.into(), 3));
            }
        }
        count(descriptor.xp_boosts.len())?;
        let mut inventory = Vec::new();
        let mut worn = Vec::new();
        for (index, item) in request.worn.iter().enumerate() {
            item.validate()?;
            let full_type = item.full_type();
            let registry_id = resolve(&full_type)
                .filter(|id| *id >= 0)
                .ok_or(ProtocolError::InvalidField("unknown worn item"))?;
            let [r, g, b, _] = item.tint;
            let visual = ItemVisual {
                clothing_item: full_type
                    .split_once('.')
                    .map_or(&full_type[..], |(_, name)| name)
                    .to_owned(),
                full_type,
                tint: Some([r, g, b].map(|c| (c * 255.0).round() as u8)),
                textures: item.texture_indices.map(|n| u8::try_from(n).ok()),
                hue: Some(0.0),
                ..Default::default()
            };
            inventory.push(SpawnItem {
                registry_id,
                item_id: starter_item_id(descriptor_id, index),
                kind: SpawnItemKind::Clothing {
                    visual: Box::new(visual),
                    last_update: 0.0,
                },
            });
            worn.push((item.body_location.clone(), index as u16));
        }
        Ok(Self {
            slot: request.slot,
            pos,
            descriptor,
            visual: request.visual.clone(),
            inventory,
            traits: request.traits.clone(),
            body_parts: fresh_body_parts(),
            xp: starting_xp()?,
            worn,
            display_name: username.into(),
        })
    }

    /// Body locations and registry IDs of the worn items in this saved player.
    pub fn worn_registry_ids(&self) -> impl Iterator<Item = (&str, i16)> + Clone {
        self.worn.iter().filter_map(|(location, index)| {
            self.inventory
                .get(usize::from(*index))
                .map(|item| (location.as_str(), item.registry_id))
        })
    }

    /// Apply the authoritative position and remap reserved starter IDs to this session.
    pub fn bind_session(
        &mut self,
        online_id: OnlineId,
        pos: WorldPos,
    ) -> Result<(), ProtocolError> {
        require((0..1024).contains(&online_id.0), "server descriptor id")?;
        count(self.inventory.len())?;
        self.pos = pos;
        self.descriptor.id = i32::from(online_id.0) + 1;
        for (index, item) in self.inventory.iter_mut().enumerate() {
            if item.item_id >= STARTER_ITEM_BASE {
                item.item_id = starter_item_id(self.descriptor.id, index);
            }
        }
        Ok(())
    }

    /// Resolve each worn slot and visual through the indexed item's catalog entry.
    pub fn resolve_worn(
        &mut self,
        metadata: impl Fn(i16) -> Option<(String, Option<String>)>,
    ) -> Result<(), ProtocolError> {
        for (slot, index) in &mut self.worn {
            let item = self
                .inventory
                .get_mut(usize::from(*index))
                .ok_or(ProtocolError::InvalidField("worn inventory index"))?;
            let SpawnItemKind::Clothing { visual, .. } = &mut item.kind else {
                return Err(ProtocolError::InvalidField("worn item class"));
            };
            let (location, model) = metadata(item.registry_id)
                .ok_or(ProtocolError::InvalidField("item is not wearable"))?;
            *slot = location;
            if let Some(model) = model {
                visual.clothing_item = model;
            }
        }
        Ok(())
    }

    fn remote_appearance(&self) -> Result<PlayerAppearance, ProtocolError> {
        let mut items = Vec::new();
        self.visit_worn(|visual| items.push(visual.clone()))?;
        Ok(PlayerAppearance {
            descriptor: self.descriptor.clone(),
            visual: self.visual.clone(),
            items,
            traits: self.traits.clone(),
            xp: self.xp.clone(),
        })
    }

    fn visit_worn(&self, mut visit: impl FnMut(&ItemVisual)) -> Result<(), ProtocolError> {
        let mut used = [false; MAX_LIST];
        count(self.inventory.len())?;
        for (name, index) in &self.worn {
            let i = usize::from(*index);
            let Some((SpawnItemKind::Clothing { visual, .. }, seen)) = self
                .inventory
                .get(i)
                .map(|item| &item.kind)
                .zip(used.get_mut(i))
            else {
                return Err(ProtocolError::InvalidField("worn inventory index"));
            };
            require(!name.is_empty() && !*seen, "worn inventory index")?;
            *seen = true;
            visit(visual);
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_u8(self.slot);
        self.write_character(&mut w, &fresh_stats())?;
        Ok(frame(packet_id::CREATE_PLAYER, w))
    }

    /// Include a real owned item before the client creates its hotbar UI.
    /// The caller uses a transient clone and avoids resending the same item on join.
    pub fn add_saved_inventory_item(&mut self, raw: Bytes) -> Result<(), ProtocolError> {
        count(self.inventory.len() + 1)?;
        validate_hotbar_blob(&raw)?;
        let mut reader = PacketReader::new(&raw);
        let registry_id = reader.read_i16_be()?;
        reader.read_u8()?;
        let item_id = reader.read_i32_be()?;
        require(
            !self.inventory.iter().any(|entry| entry.item_id == item_id),
            "saved inventory item",
        )?;
        self.inventory.push(SpawnItem {
            item_id,
            registry_id,
            kind: SpawnItemKind::WorldItem(raw),
        });
        Ok(())
    }

    /// Encode the unframed `IsoPlayer.save` stream used by slot-based profile replies.
    pub fn encode_saved(&self, stats: &PlayerStatsPacket) -> Result<Vec<u8>, ProtocolError> {
        let mut w = PacketWriter::new();
        self.write_character(&mut w, stats)?;
        Ok(w.finish().into())
    }

    fn write_character(
        &self,
        w: &mut PacketWriter,
        stats: &PlayerStatsPacket,
    ) -> Result<(), ProtocolError> {
        require(self.slot < 4, "player slot")?;
        self.visit_worn(|_| {})?;
        w.write_bytes(&[1, 1]);
        w.write_f32_be(0.0);
        w.write_f32_be(0.0);
        write_pos(w, self.pos)?;
        w.write_i32_be(5);
        w.write_bool(false); // No object mod table
        w.write_bool(true); // Descriptor present
        self.descriptor.write(w)?;
        self.visual.write(w)?;
        write_text(w, "none")?;
        w.write_bool(true);
        w.write_u16_be(count(self.inventory.len())?.into());
        for item in &self.inventory {
            item.write(w)?;
        }
        write_stats(w, stats)?;
        w.write_bytes(&self.body_parts);
        write_main_and_thermo(w, stats)?;
        write_strings(w, &self.traits)?;
        w.write_bytes(&self.xp);
        write_effects(w);
        w.write_u8(count(self.worn.len())?);
        for (location, index) in &self.worn {
            write_text(w, location)?;
            w.write_u16_be(*index);
        }
        write_settings(w, stats)?;
        write_text(w, &self.display_name)?;
        PlayerTrailer::fresh(self.descriptor.voice_type as i8).write(w)?;
        check_limit("CreatePlayer response", w.len(), MAX_PLAYER)
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("CreatePlayer response", payload.len(), MAX_PLAYER)?;
        let (&slot, blob) = payload
            .split_first()
            .ok_or(ProtocolError::InvalidField("player slot"))?;
        Self::decode_saved(slot, blob, &fresh_stats())
    }

    /// Check the saved v253 stream against the profile's separately persisted statistics.
    pub fn decode_saved(
        slot: u8,
        payload: &[u8],
        stats: &PlayerStatsPacket,
    ) -> Result<Self, ProtocolError> {
        check_limit("saved player", payload.len(), MAX_PLAYER)?;
        let mut r = PacketReader::new(payload);
        require(
            slot < 4 && r.read_bytes_exact(2)? == [1, 1] && r.read_u64_be()? == 0,
            "player header",
        )?;
        let pos = read_pos(&mut r)?;
        require(
            r.read_i32_be()? == 5 && !r.read_bool()? && r.read_bool()?,
            "fresh player flags",
        )?;
        let descriptor = SurvivorDesc::read(&mut r)?;
        let visual = HumanVisual::read(&mut r)?;
        require(text(&mut r)? == "none" && r.read_bool()?, "root inventory")?;
        let mut inventory = Vec::new();
        for _ in 0..count(r.read_u16_be()?.into())? {
            inventory.push(SpawnItem::read(&mut r)?);
        }
        let mut expected = PacketWriter::new();
        write_stats(&mut expected, stats)?;
        match_fresh(&mut r, expected)?;
        let start = r.position();
        for _ in 0..17 {
            read_body_part(&mut r)?;
        }
        let body_parts = Bytes::copy_from_slice(
            payload
                .get(start..r.position())
                .ok_or(ProtocolError::InvalidField("body parts"))?,
        );
        let mut main = PacketWriter::new();
        write_main_and_thermo(&mut main, stats)?;
        match_fresh(&mut r, main)?;
        let n = r.read_u32_be()? as usize;
        let traits = read_strings(&mut r, n)?;
        let xp = read_xp(&mut r, payload)?;
        let mut progress = PacketWriter::new();
        write_effects(&mut progress);
        match_fresh(&mut r, progress)?;
        let mut worn = Vec::new();
        for _ in 0..count(r.read_u8()?.into())? {
            worn.push((text(&mut r)?, r.read_u16_be()?));
        }
        let mut settings = PacketWriter::new();
        write_settings(&mut settings, stats)?;
        match_fresh(&mut r, settings)?;
        let display_name = text(&mut r)?;
        let trailer = PlayerTrailer::read(&mut r)?;
        require(
            trailer == PlayerTrailer::fresh(descriptor.voice_type as i8),
            "fresh character trailer",
        )?;
        r.ensure_eof()?;
        let result = Self {
            slot,
            pos,
            descriptor,
            visual,
            inventory,
            traits,
            body_parts,
            xp,
            worn,
            display_name,
        };
        result.visit_worn(|_| {})?;
        Ok(result)
    }
}

fn match_fresh(r: &mut PacketReader<'_>, expected: PacketWriter) -> Result<(), ProtocolError> {
    require(
        r.read_bytes_exact(expected.len())? == expected.as_slice(),
        "fresh character state",
    )
}

fn fresh_stats() -> PlayerStatsPacket {
    let mut stats = PlayerStatsPacket::healthy_default(OnlineId(0));
    stats.nutrition[0] = 800.0;
    stats
}

fn write_stats(w: &mut PacketWriter, stats: &PlayerStatsPacket) -> Result<(), ProtocolError> {
    w.write_bool(false); // Looted
    w.write_i32_be(50); // Capacity
    w.write_bool(false); // Asleep
    w.write_f32_be(-1.0); // Wake time
    floats(w, &stats.stats)
}

fn fresh_body_parts() -> Bytes {
    let mut w = PacketWriter::with_capacity(17 * 93);
    for _ in 0..17 {
        w.write_bytes(&[0; 8]); // Injuries
        w.write_f32_be(100.0);
        w.write_bool(false); // Infection
        w.write_bytes(&[0; 7 * 4]); // Injury timers and pain
        w.write_bytes(&[0, 1, 0]); // Glass, bandage XP, stitches
        w.write_f32_be(0.0);
        w.write_bytes(&[1, 1]); // Stitch and splint XP
        w.write_f32_be(0.0); // Fracture
        w.write_bytes(&[0, 0]); // Splint, bullet
        w.write_f32_be(0.0); // Burn
        w.write_bool(false);
        w.write_f32_be(0.0); // Last burn wash
        w.write_bytes(&[0; 4]); // Empty splint and bandage names
        w.write_bytes(&[0; 6 * 4]); // Cut, wetness, stiffness, treatments
    }
    w.finish()
}

fn write_main_and_thermo(
    w: &mut PacketWriter,
    stats: &PlayerStatsPacket,
) -> Result<(), ProtocolError> {
    stats.write_main(w)?;
    w.write_bool(true); // Thermoregulator
    for v in [37.0, 1.5, 1.5, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0] {
        w.write_f32_be(v);
    }
    w.write_i32_be(17);
    for part in 0..17 {
        w.write_i32_be(part);
        w.write_f32_be(37.0);
        w.write_f32_be(33.0);
        w.write_bytes(&[0; 7 * 4]); // Thermal deltas
    }
    Ok(())
}

fn starting_xp() -> Result<Bytes, ProtocolError> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[0; 3 * 4]); // Total XP, level and previous level
    w.write_i32_be(2);
    for perk in STARTING_PERKS {
        write_text(&mut w, perk)?;
        w.write_f32_be(37500.0);
    }
    w.write_i32_be(2);
    for perk in STARTING_PERKS {
        write_text(&mut w, perk)?;
        w.write_i32_be(5);
    }
    w.write_i32_be(0); // XP multipliers
    Ok(w.finish())
}

fn read_xp(r: &mut PacketReader<'_>, payload: &[u8]) -> Result<Bytes, ProtocolError> {
    let start = r.position();
    read_floats::<1>(r)?; // Total XP
    r.read_i32_be()?;
    r.read_i32_be()?;
    for _ in 0..count(r.read_u32_be()? as usize)? {
        text(r)?;
        read_floats::<1>(r)?;
    }
    for _ in 0..count(r.read_u32_be()? as usize)? {
        text(r)?;
        r.read_i32_be()?;
    }
    for _ in 0..count(r.read_u32_be()? as usize)? {
        text(r)?;
        read_floats::<1>(r)?;
        r.read_i8()?;
        r.read_i8()?;
    }
    payload
        .get(start..r.position())
        .map(Bytes::copy_from_slice)
        .ok_or(ProtocolError::InvalidField("experience"))
}

fn write_effects(w: &mut PacketWriter) {
    w.write_i32_be(-1);
    w.write_i32_be(-1);
    w.write_bool(false); // Fire
    for v in [0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0] {
        w.write_f32_be(v);
    }
    w.write_bytes(&[0; 5 * 4]); // Books, infection reduction, recipes, sleep and smoking
    w.write_f32_be(-1.0); // Beard growth
    w.write_f32_be(-1.0); // Hair growth
    w.write_bytes(&[0; 15]); // Character status flags
    w.write_bytes(&[0; 20]); // Reading history, last pet time, cheats
    w.write_f64_be(0.0); // Hours survived
    w.write_i32_be(0); // Kills
}

fn write_settings(w: &mut PacketWriter, stats: &PlayerStatsPacket) -> Result<(), ProtocolError> {
    w.write_i16_be(-1); // Empty hands
    w.write_i16_be(-1);
    w.write_i32_be(0); // Survivor kills
    floats(w, &stats.nutrition)?;
    w.write_bool(false); // Muted
    w.write_i16_be(0); // Empty tag
    for _ in 0..3 {
        w.write_f32_be(1.0);
    }
    Ok(())
}

/// Build `42.23.0` `Fitness.save/load` collections (`WorldVersion 253`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerFitness {
    pub pending_stiffness: Vec<(String, f32)>,
    pub stiffness_timer: Vec<(String, i32)>,
    pub regularity: Vec<(String, f32)>,
    pub bodypart_to_inc_stiffness: Vec<String>,
    pub exe_timer: Vec<(String, i64)>,
}

impl PlayerFitness {
    pub fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        w.write_u32_be(u32::from(count(self.pending_stiffness.len())?));
        for (group, value) in &self.pending_stiffness {
            write_text(w, group)?;
            floats(w, &[*value])?;
        }
        w.write_u32_be(u32::from(count(self.stiffness_timer.len())?));
        for (group, timer) in &self.stiffness_timer {
            write_text(w, group)?;
            w.write_i32_be(*timer);
        }
        w.write_u32_be(u32::from(count(self.regularity.len())?));
        for (exercise, reg) in &self.regularity {
            write_text(w, exercise)?;
            floats(w, &[*reg])?;
        }
        write_strings(w, &self.bodypart_to_inc_stiffness)?;
        w.write_u32_be(u32::from(count(self.exe_timer.len())?));
        for (exercise, timer) in &self.exe_timer {
            write_text(w, exercise)?;
            w.write_i64_be(*timer);
        }
        Ok(())
    }

    pub fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut pending_stiffness = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let group = text(r)?;
            let [value] = read_floats(r)?;
            pending_stiffness.push((group, value));
        }
        let mut stiffness_timer = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let group = text(r)?;
            let timer = r.read_i32_be()?;
            stiffness_timer.push((group, timer));
        }
        let mut regularity = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let exercise = text(r)?;
            let [reg] = read_floats(r)?;
            regularity.push((exercise, reg));
        }
        let inc_len = r.read_u32_be()? as usize;
        let bodypart_to_inc_stiffness = read_strings(r, inc_len)?;
        let mut exe_timer = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let exercise = text(r)?;
            let timer = r.read_i64_be()?;
            exe_timer.push((exercise, timer));
        }
        Ok(Self {
            pending_stiffness,
            stiffness_timer,
            regularity,
            bodypart_to_inc_stiffness,
            exe_timer,
        })
    }
}

/// Build `42.23.0` `IsoPlayer.save` trailing fields after `displayName`.
///
/// Matches exact wire order: `showTag:B, factionPvP:B, autoDrink:B, extraInfoFlags:PlayerCheats(i32 + u8[]),
/// hasVehicle:B, mechanics:list32((i64,i64)), Fitness, readBooks:list16(i16), knownMediaLines:list16(str),
/// voiceType:i8 (1 byte), craftHistory:list32(...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerTrailer {
    pub show_tag: bool,
    pub faction_pvp: bool,
    pub auto_drink: bool,
    pub extra_info_flags: Vec<u8>,
    pub has_vehicle: bool,
    pub mechanics_history: Vec<(i64, i64)>,
    pub fitness: PlayerFitness,
    pub read_books: Vec<i16>,
    pub known_media_lines: Vec<String>,
    pub voice_type: i8,
}

impl PlayerTrailer {
    #[must_use]
    pub fn fresh(voice_type: i8) -> Self {
        Self {
            show_tag: true,
            faction_pvp: false,
            auto_drink: true,
            extra_info_flags: Vec::new(),
            has_vehicle: false,
            mechanics_history: Vec::new(),
            fitness: PlayerFitness::default(),
            read_books: Vec::new(),
            known_media_lines: Vec::new(),
            voice_type,
        }
    }

    pub fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(!self.has_vehicle, "fresh player vehicle state")?;
        w.write_bool(self.show_tag);
        w.write_bool(self.faction_pvp);
        w.write_bool(self.auto_drink);
        // PlayerCheats.save writes i32 count followed by u8 cheat ordinals (4 bytes when empty).
        w.write_u32_be(u32::from(count(self.extra_info_flags.len())?));
        w.write_bytes(&self.extra_info_flags);
        w.write_bool(self.has_vehicle);
        w.write_u32_be(u32::from(count(self.mechanics_history.len())?));
        for &(item_id, value) in &self.mechanics_history {
            w.write_i64_be(item_id);
            w.write_i64_be(value);
        }
        self.fitness.write(w)?;
        w.write_u16_be(u16::from(count(self.read_books.len())?));
        for &book_id in &self.read_books {
            w.write_i16_be(book_id);
        }
        w.write_u16_be(u16::from(count(self.known_media_lines.len())?));
        for guid in &self.known_media_lines {
            write_text(w, guid)?;
        }
        // Build 42.23.0 IsoPlayer.save/load writes voiceType as a single signed byte (i8).
        w.write_i8(self.voice_type);
        w.write_i32_be(0); // Craft history
        Ok(())
    }

    pub fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let show_tag = r.read_bool()?;
        let faction_pvp = r.read_bool()?;
        let auto_drink = r.read_bool()?;
        let cheat_count = usize::from(count(r.read_u32_be()? as usize)?);
        let extra_info_flags = r.read_bytes_exact(cheat_count)?.to_vec();
        let has_vehicle = r.read_bool()?;
        require(!has_vehicle, "fresh player vehicle state")?;
        let mech_count = usize::from(count(r.read_u32_be()? as usize)?);
        let mut mechanics_history = Vec::with_capacity(mech_count);
        for _ in 0..mech_count {
            mechanics_history.push((r.read_i64_be()?, r.read_i64_be()?));
        }
        let fitness = PlayerFitness::read(r)?;
        let book_count = usize::from(count(r.read_u16_be()?.into())?);
        let mut read_books = Vec::with_capacity(book_count);
        for _ in 0..book_count {
            read_books.push(r.read_i16_be()?);
        }
        let media_count = usize::from(count(r.read_u16_be()?.into())?);
        let mut known_media_lines = Vec::with_capacity(media_count);
        for _ in 0..media_count {
            known_media_lines.push(text(r)?);
        }
        let voice_type = r.read_i8()?;
        let craft_count = r.read_i32_be()?;
        require(craft_count == 0, "fresh player craft history")?;
        Ok(Self {
            show_tag,
            faction_pvp,
            auto_drink,
            extra_info_flags,
            has_vehicle,
            mechanics_history,
            fitness,
            read_books,
            known_media_lines,
            voice_type,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerConnectRequest {
    pub slot: u8,
    pub chunk_grid_width: u8,
}

impl PlayerConnectRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        match *payload {
            [slot @ 0..=3, chunk_grid_width @ 12..=20] => Ok(Self {
                slot,
                chunk_grid_width,
            }),
            _ => Err(ProtocolError::InvalidField("PlayerConnect")),
        }
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let fields = [self.slot, self.chunk_grid_width];
        Self::decode(&fields)?;
        let mut w = PacketWriter::new();
        w.write_bytes(&fields);
        Ok(frame(packet_id::PLAYER_CONNECT, w))
    }
}

fn user_role(w: &mut PacketWriter) -> Result<(), ProtocolError> {
    write_text(w, "user")?;
    write_text(w, "Have no capabilities.")?;
    floats(w, &[0.9, 0.9, 0.9, 1.0])?;
    w.write_i32_be(2000);
    w.write_bytes(&[1, 1, 1]); // LoginOnServer, read-only
    Ok(())
}

fn read_user_role(r: &mut PacketReader<'_>) -> Result<(), ProtocolError> {
    let mut role = PacketWriter::new();
    user_role(&mut role)?;
    require(
        r.read_bytes_exact(role.len())? == role.as_slice(),
        "default player role",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerRolePacket {
    pub online_id: OnlineId,
}

impl super::PacketDecode for PlayerRolePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require(online_id.0 >= 0, "online id")?;
        read_user_role(&mut r)?;
        r.ensure_eof()?;
        Ok(Self { online_id })
    }
}

impl PlayerRolePacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "online id")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.online_id.0);
        user_role(&mut w)?;
        Ok(frame(packet_id::PLAYER_ROLE, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalPlayerClock {
    pub slot: u8,
    pub multiplier: f32,
    pub nights_survived: i32,
    pub target_zombies: i32,
    pub previous_time: f32,
    pub time_of_day: f32,
    pub date: [i32; 3],
    pub mod_data: Option<LuaTable>,
}

impl LocalPlayerClock {
    fn read(r: &mut PacketReader<'_>, slot: u8) -> Result<Self, ProtocolError> {
        require(slot < 4, "local player slot")?;
        let [multiplier] = read_floats(r)?;
        let nights_survived = r.read_i32_be()?;
        let target_zombies = r.read_i32_be()?;
        let [previous_time, time_of_day] = read_floats(r)?;
        let date = [r.read_i32_be()?, r.read_i32_be()?, r.read_i32_be()?];
        require(r.read_bytes_exact(12)? == [0; 12], "legacy clock fields")?;
        let mod_data = r.read_bool()?.then(|| read_table(r, 0)).transpose()?;
        Ok(Self {
            slot,
            multiplier,
            nights_survived,
            target_zombies,
            previous_time,
            time_of_day,
            date,
            mod_data,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.slot < 4, "local player slot")?;
        floats(w, &[self.multiplier])?;
        w.write_i32_be(self.nights_survived);
        w.write_i32_be(self.target_zombies);
        floats(w, &[self.previous_time, self.time_of_day])?;
        for n in self.date {
            w.write_i32_be(n);
        }
        w.write_bytes(&[0; 12]);
        w.write_bool(self.mod_data.is_some());
        if let Some(table) = &self.mod_data {
            write_table(w, table, 0)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerAppearance {
    pub descriptor: SurvivorDesc,
    pub visual: HumanVisual,
    pub items: Vec<ItemVisual>,
    pub traits: Vec<String>,
    xp: Bytes,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectedPlayerKind {
    Local(LocalPlayerClock),
    Remote(Box<PlayerAppearance>),
}

/// ConnectedPacket.write stores remote attachment models, types and instance IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedAttachment {
    pub location: String,
    pub full_type: String,
    pub item_id: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectedPlayerPacket {
    pub kind: ConnectedPlayerKind,
    pub online_id: OnlineId,
    pub bare_hands_id: i32,
    pub pos: WorldPos,
    pub username: String,
    pub display_name: String,
    pub chat_color: [f32; 3],
    pub attachments: Vec<ConnectedAttachment>,
    pub levels: [i32; 3],
}

impl ConnectedPlayerPacket {
    pub fn local(slot: u8, online_id: OnlineId, pos: WorldPos, username: &str) -> Self {
        Self {
            kind: ConnectedPlayerKind::Local(LocalPlayerClock {
                slot,
                multiplier: 1.0,
                nights_survived: 0,
                target_zombies: 750,
                previous_time: 9.0,
                time_of_day: 9.0,
                date: [8, 6, 1993],
                mod_data: Some(Vec::new()),
            }),
            online_id,
            bare_hands_id: STARTER_ITEM_BASE.saturating_add(i32::from(online_id.0) * 128),
            pos,
            username: username.into(),
            display_name: username.into(),
            chat_color: [1.0; 3],
            attachments: Vec::new(),
            levels: [0; 3],
        }
    }

    /// Remote joins carry the indexed worn visuals in place of local save state.
    pub fn remote(
        online_id: OnlineId,
        pos: WorldPos,
        username: &str,
        player: &CreatePlayerResponse,
    ) -> Result<Self, ProtocolError> {
        Ok(Self {
            kind: ConnectedPlayerKind::Remote(Box::new(player.remote_appearance()?)),
            ..Self::local(player.slot, online_id, pos, username)
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "online id")?;
        let mut w = PacketWriter::new();
        if let ConnectedPlayerKind::Local(clock) = &self.kind {
            w.write_i16_be(-1);
            w.write_u8(clock.slot);
        }
        w.write_i16_be(self.online_id.0);
        if let ConnectedPlayerKind::Local(clock) = &self.kind {
            clock.write(&mut w)?;
        }
        w.write_i32_be(self.bare_hands_id);
        write_pos(&mut w, self.pos)?;
        write_text(&mut w, &self.username)?;
        if let ConnectedPlayerKind::Remote(appearance) = &self.kind {
            appearance.descriptor.write(&mut w)?;
            appearance.visual.write(&mut w)?;
            w.write_u16_be(count(appearance.items.len())?.into());
            for item in &appearance.items {
                item.write(&mut w)?;
            }
        }
        w.write_bytes(&[1, 1]); // Safety enabled, last value
        w.write_bytes(&[0; 12]); // Safety timers and empty cheat list
        user_role(&mut w)?;
        w.write_u32_be(0); // Extra flags
        if let ConnectedPlayerKind::Remote(appearance) = &self.kind {
            write_strings(&mut w, &appearance.traits)?;
            w.write_bytes(&appearance.xp);
        }
        write_text(&mut w, "")?;
        floats(&mut w, &[1.0; 3])?;
        w.write_f64_be(0.0);
        w.write_i32_be(0);
        write_text(&mut w, &self.display_name)?;
        floats(&mut w, &self.chat_color)?;
        w.write_bytes(&[1, 0, 1]);
        w.write_i32_be(i32::from(count(self.attachments.len())?));
        for attachment in &self.attachments {
            require(
                attachment.item_id > 0
                    && !attachment.location.is_empty()
                    && !attachment.full_type.is_empty(),
                "connected attachment",
            )?;
            write_text(&mut w, &attachment.location)?;
            write_text(&mut w, &attachment.full_type)?;
            w.write_i32_be(attachment.item_id);
        }
        for level in self.levels {
            w.write_i32_be(level);
        }
        check_limit("ConnectedPlayer", w.len(), 65536)?;
        Ok(frame(packet_id::CONNECTED_PLAYER, w))
    }
}

impl super::PacketDecode for ConnectedPlayerPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("ConnectedPlayer", payload.len(), 65536)?;
        let mut r = PacketReader::new(payload);
        let id = r.read_i16_be()?;
        let (online_id, clock) = if id == -1 {
            let slot = r.read_u8()?;
            let id = r.read_i16_be()?;
            (OnlineId(id), Some(LocalPlayerClock::read(&mut r, slot)?))
        } else {
            (OnlineId(id), None)
        };
        require(online_id.0 >= 0, "online id")?;
        let bare_hands_id = r.read_i32_be()?;
        let pos = read_pos(&mut r)?;
        let username = text(&mut r)?;
        let mut kind = if let Some(clock) = clock {
            ConnectedPlayerKind::Local(clock)
        } else {
            let descriptor = SurvivorDesc::read(&mut r)?;
            let visual = HumanVisual::read(&mut r)?;
            let mut items = Vec::new();
            for _ in 0..count(r.read_u16_be()?.into())? {
                items.push(ItemVisual::read(&mut r)?);
            }
            ConnectedPlayerKind::Remote(Box::new(PlayerAppearance {
                descriptor,
                visual,
                items,
                traits: Vec::new(),
                xp: Bytes::new(),
            }))
        };
        require(
            r.read_bytes_exact(2)? == [1, 1] && r.read_bytes_exact(12)? == [0; 12],
            "initial safety",
        )?;
        read_user_role(&mut r)?;
        require(r.read_u32_be()? == 0, "extra info flags")?;
        if let ConnectedPlayerKind::Remote(appearance) = &mut kind {
            let n = r.read_u32_be()? as usize;
            appearance.traits = read_strings(&mut r, n)?;
            appearance.xp = read_xp(&mut r, payload)?;
        }
        require(
            text(&mut r)?.is_empty() && read_floats::<3>(&mut r)? == [1.0; 3],
            "initial player tag",
        )?;
        require(
            r.read_u64_be()? == 0 && r.read_i32_be()? == 0,
            "initial lifetime",
        )?;
        let display_name = text(&mut r)?;
        let chat_color = read_floats(&mut r)?;
        require(
            r.read_bytes_exact(3)? == [1, 0, 1],
            "initial player settings",
        )?;
        let mut attachments = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let location = text(&mut r)?;
            let full_type = text(&mut r)?;
            let item_id = r.read_i32_be()?;
            require(
                item_id > 0 && !location.is_empty() && !full_type.is_empty(),
                "connected attachment",
            )?;
            attachments.push(ConnectedAttachment {
                location,
                full_type,
                item_id,
            });
        }
        let levels = [r.read_i32_be()?, r.read_i32_be()?, r.read_i32_be()?];
        r.ensure_eof()?;
        Ok(Self {
            kind,
            online_id,
            bare_hands_id,
            pos,
            username,
            display_name,
            chat_color,
            attachments,
            levels,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerMapPacket {
    pub slot: u8,
    pub x: i32,
    pub y: i32,
    pub chunk_grid_width: u8,
    pub loaded: [bool; 9],
}

impl ServerMapPacket {
    pub fn initial(slot: u8, pos: WorldPos) -> Self {
        Self {
            slot,
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            chunk_grid_width: 13,
            loaded: [true; 9],
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let slot = r.read_u8()?;
        let x = r.read_i32_be()?;
        let y = r.read_i32_be()?;
        let chunk_grid_width = r.read_u8()?;
        require(
            slot < 4 && (12..=20).contains(&chunk_grid_width),
            "ServerMap header",
        )?;
        let mut loaded = [false; 9];
        for b in &mut loaded {
            *b = r.read_bool()?;
        }
        require(r.read_u32_be()? == 0, "corrupt chunk count")?;
        r.ensure_eof()?;
        Ok(Self {
            slot,
            x,
            y,
            chunk_grid_width,
            loaded,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            self.slot < 4 && (12..=20).contains(&self.chunk_grid_width),
            "ServerMap slot",
        )?;
        let mut w = PacketWriter::new();
        w.write_u8(self.slot);
        w.write_i32_be(self.x);
        w.write_i32_be(self.y);
        w.write_u8(self.chunk_grid_width);
        for b in self.loaded {
            w.write_bool(b);
        }
        w.write_u32_be(0); // No corrupt chunks
        Ok(frame(packet_id::SERVER_MAP, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetaDataPacket;

impl MetaDataPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        require(payload == [0; 16], "empty MetaData")?;
        Ok(Self)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        for _ in 0..4 {
            w.write_i32_be(0);
        }
        Ok(frame(packet_id::META_DATA, w))
    }
}

/// Subtype zero, initial variables without an active weather period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClimateManagerPacket {
    pub variables: [f32; 13],
    pub colors: [[f32; 4]; 4],
    pub snow: bool,
    pub air_snow_wind: [f32; 6],
    pub daily_fog: bool,
    pub fog_strength: f32,
    pub winter_sprites: bool,
}

impl Default for ClimateManagerPacket {
    fn default() -> Self {
        Self {
            // Clear morning, ambient/daylight 0.85 and view distance 42.
            variables: [
                0.04, 0.35, 0.0, 0.0, 12.0, 0.0, 0.2, 0.0, 0.25, 0.85, 42.0, 0.85, 0.55,
            ],
            colors: [
                [0.58, 0.08, 0.14, 0.2],
                [0.4, 0.44, 0.49, 0.56],
                [0.9, 0.9, 0.95, 1.0],
                [0.9, 0.9, 0.95, 1.0],
            ],
            snow: false,
            air_snow_wind: [0.0, 0.0, 0.0, 0.0, 0.0, 0.2],
            daily_fog: false,
            fog_strength: 0.0,
            winter_sprites: false,
        }
    }
}

impl ClimateManagerPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_u8()? == 0, "climate subtype")?;
        let variables = read_floats(&mut r)?;
        let mut colors = [[0.0; 4]; 4];
        for color in &mut colors {
            *color = read_floats(&mut r)?;
        }
        let snow = r.read_bool()?;
        let air_snow_wind = read_floats(&mut r)?;
        let daily_fog = r.read_bool()?;
        let [fog_strength] = read_floats(&mut r)?;
        let winter_sprites = r.read_bool()?;
        require(!r.read_bool()?, "active weather period")?;
        r.ensure_eof()?;
        Ok(Self {
            variables,
            colors,
            snow,
            air_snow_wind,
            daily_fog,
            fog_strength,
            winter_sprites,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::with_capacity(149);
        w.write_u8(0);
        floats(&mut w, &self.variables)?;
        for color in &self.colors {
            floats(&mut w, color)?;
        }
        w.write_bool(self.snow);
        floats(&mut w, &self.air_snow_wind)?;
        w.write_bool(self.daily_fog);
        floats(&mut w, &[self.fog_strength])?;
        w.write_bool(self.winter_sprites);
        w.write_bool(false);
        Ok(frame(packet_id::CLIMATE_MANAGER, w))
    }
}

#[cfg(test)]
mod tests;
