//! Build `42.23.0` player visuals, equipment, climb/vault states, and item stats/deletes
//! (`0x0010`, `0x0011`, `0x0012`, `0x0013`, `0x0057`, `0x0080`, `0x0088`).

use barricade_core::{OnlineId, SquareCoord};
use bytes::Bytes;

use super::{
    ContainerId, HumanVisual, ItemVisual, MAX_ITEM_BLOB_BYTES, MIN_EXTRA_DATA_BYTES, frame,
    packet_id, require,
};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_LIST: usize = 127;
const MAX_PATCHES: usize = 18;
const MAX_TEXT: usize = 256;
const MAX_STATE_BYTES: usize = 4096;
const MAX_SYNC_BYTES: usize = 32_768;
const MAX_P_DEPTH: usize = 16;
const MAX_P_ENTRIES: usize = 256;

/// `0x0010 HumanVisual` (C/S): `CP (i16), HumanVisual`.
#[derive(Debug, Clone, PartialEq)]
pub struct HumanVisualPacket {
    pub player_id: i16,
    pub visual: HumanVisual,
}

impl HumanVisualPacket {
    pub fn with_online_id(mut self, online_id: OnlineId) -> Self {
        self.player_id = online_id.0;
        self
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("HumanVisual", payload.len(), 16_384)?;
        let mut r = PacketReader::new(payload);
        let player_id = r.read_i16_be()?;
        require(player_id >= 0, "human visual player")?;
        let visual = HumanVisual::read(&mut r)?;
        r.ensure_eof()?;
        Ok(Self { player_id, visual })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "human visual player")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        self.visual.write(&mut w)?;
        Ok(frame(packet_id::HUMAN_VISUAL, w))
    }
}

/// Tailoring patch record shared by `0x0011 SyncClothing` and `0x0012 SyncVisuals`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClothingPatch {
    pub blood_part: u8,
    pub tailor_level: i8,
    pub fabric: u8,
    pub had_hole: bool,
}

fn read_patches(r: &mut PacketReader<'_>) -> Result<Vec<ClothingPatch>, ProtocolError> {
    let count = usize::from(r.read_u8()?);
    check_limit("clothing patches", count, MAX_PATCHES)?;
    require(count <= r.remaining() / 4, "clothing patches")?;
    let mut patches = Vec::with_capacity(count);
    for _ in 0..count {
        let blood_part = r.read_u8()?;
        let tailor_level = r.read_i8()?;
        let fabric = r.read_u8()?;
        let had_hole = r.read_bool()?;
        require(
            blood_part <= 17 && (1..=3).contains(&fabric),
            "clothing patch",
        )?;
        patches.push(ClothingPatch {
            blood_part,
            tailor_level,
            fabric,
            had_hole,
        });
    }
    Ok(patches)
}

fn write_patches(w: &mut PacketWriter, patches: &[ClothingPatch]) -> Result<(), ProtocolError> {
    check_limit("clothing patches", patches.len(), MAX_PATCHES)?;
    w.write_u8(patches.len() as u8);
    for patch in patches {
        require(
            patch.blood_part <= 17 && (1..=3).contains(&patch.fabric),
            "clothing patch",
        )?;
        w.write_u8(patch.blood_part);
        w.write_i8(patch.tailor_level);
        w.write_u8(patch.fabric);
        w.write_bool(patch.had_hole);
    }
    Ok(())
}

/// One worn clothing description inside `0x0011 SyncClothing`.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncClothingItem {
    pub item_id: i32,
    pub full_type: String,
    pub body_location: String,
    pub texture_choice: i32,
    pub base_texture: i32,
    pub tint: [f32; 4],
    pub patches: Vec<ClothingPatch>,
}

/// `0x0011 SyncClothing` (C/S): full worn clothing set (`04-player-state-sync.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncClothingPacket {
    pub player_id: i16,
    pub items: Vec<SyncClothingItem>,
}

impl SyncClothingPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("SyncClothing", payload.len(), 16_384)?;
        let mut r = PacketReader::new(payload);
        let player_id = r.read_i16_be()?;
        require(player_id >= 0, "sync clothing player")?;
        let count = usize::from(r.read_u8()?);
        check_limit("sync clothing items", count, MAX_LIST)?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let item_id = r.read_i32_be()?;
            let full_type = r.read_string_limited(MAX_TEXT)?;
            let body_location = r.read_string_limited(MAX_TEXT)?;
            let texture_choice = r.read_i32_be()?;
            let base_texture = r.read_i32_be()?;
            let mut tint = [0.0f32; 4];
            for c in &mut tint {
                *c = r.read_f32_be()?;
                require(c.is_finite() && (0.0..=1.0).contains(c), "clothing tint")?;
            }
            let patches = read_patches(&mut r)?;
            require(
                item_id > 0 && !full_type.is_empty() && !body_location.is_empty(),
                "sync clothing item",
            )?;
            items.push(SyncClothingItem {
                item_id,
                full_type,
                body_location,
                texture_choice,
                base_texture,
                tint,
                patches,
            });
        }
        r.ensure_eof()?;
        Ok(Self { player_id, items })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "sync clothing player")?;
        check_limit("sync clothing items", self.items.len(), MAX_LIST)?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        w.write_u8(self.items.len() as u8);
        for item in &self.items {
            require(
                item.item_id > 0
                    && !item.full_type.is_empty()
                    && item.full_type.len() <= MAX_TEXT
                    && !item.body_location.is_empty()
                    && item.body_location.len() <= MAX_TEXT,
                "sync clothing item",
            )?;
            w.write_i32_be(item.item_id);
            w.write_pz_string_i16(&item.full_type)?;
            w.write_pz_string_i16(&item.body_location)?;
            w.write_i32_be(item.texture_choice);
            w.write_i32_be(item.base_texture);
            for &c in &item.tint {
                require(c.is_finite() && (0.0..=1.0).contains(&c), "clothing tint")?;
                w.write_f32_be(c);
            }
            write_patches(&mut w, &item.patches)?;
        }
        check_limit("SyncClothing", w.len(), 16_384)?;
        Ok(frame(packet_id::SYNC_CLOTHING, w))
    }
}

/// One of 18 `BloodBodyPartType` visual records inside `0x0012 SyncVisuals` (12 B).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VisualBodyPart {
    pub basic_patch: bool,
    pub denim_patch: bool,
    pub leather_patch: bool,
    pub hole: bool,
    pub dirt: f32,
    pub blood: f32,
}

/// Per-item entry inside `0x0012 SyncVisuals`.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncVisualItem {
    pub parts: [VisualBodyPart; 18],
    pub patches: Vec<ClothingPatch>,
    pub clothing_state: Option<(f32, f32, i32)>,
}

/// `0x0012 SyncVisuals` (C/S): dirt, blood, holes, patches, and weapon blood (`04-player-state-sync.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncVisualsPacket {
    pub player_id: i16,
    pub items: Vec<SyncVisualItem>,
    pub primary_weapon: Option<(i32, f32)>,
}

impl SyncVisualsPacket {
    pub fn with_online_id(mut self, online_id: OnlineId) -> Self {
        self.player_id = online_id.0;
        self
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("SyncVisuals", payload.len(), MAX_SYNC_BYTES)?;
        let mut r = PacketReader::new(payload);
        let player_id = r.read_i16_be()?;
        require(player_id >= 0, "sync visuals player")?;
        let count = usize::from(r.read_u8()?);
        check_limit("sync visuals items", count, MAX_LIST)?;
        require(count <= r.remaining() / 218, "sync visuals items")?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let mut parts = [VisualBodyPart::default(); 18];
            for part in &mut parts {
                part.basic_patch = r.read_bool()?;
                part.denim_patch = r.read_bool()?;
                part.leather_patch = r.read_bool()?;
                part.hole = r.read_bool()?;
                part.dirt = r.read_f32_be()?;
                part.blood = r.read_f32_be()?;
                require(
                    part.dirt.is_finite() && part.blood.is_finite(),
                    "visual float",
                )?;
            }
            let patches = read_patches(&mut r)?;
            let clothing_state = if r.read_bool()? {
                let dirtiness = r.read_f32_be()?;
                let blood_level = r.read_f32_be()?;
                let condition = r.read_i32_be()?;
                require(
                    dirtiness.is_finite() && blood_level.is_finite(),
                    "visual clothing float",
                )?;
                Some((dirtiness, blood_level, condition))
            } else {
                None
            };
            items.push(SyncVisualItem {
                parts,
                patches,
                clothing_state,
            });
        }
        let primary_weapon = if r.read_bool()? {
            let weapon_id = r.read_i32_be()?;
            let blood_level = r.read_f32_be()?;
            require(
                weapon_id > 0 && blood_level.is_finite(),
                "visual weapon blood",
            )?;
            Some((weapon_id, blood_level))
        } else {
            None
        };
        r.ensure_eof()?;
        Ok(Self {
            player_id,
            items,
            primary_weapon,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "sync visuals player")?;
        check_limit("sync visuals items", self.items.len(), MAX_LIST)?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        w.write_u8(self.items.len() as u8);
        for item in &self.items {
            for part in &item.parts {
                require(
                    part.dirt.is_finite() && part.blood.is_finite(),
                    "visual float",
                )?;
                w.write_bool(part.basic_patch);
                w.write_bool(part.denim_patch);
                w.write_bool(part.leather_patch);
                w.write_bool(part.hole);
                w.write_f32_be(part.dirt);
                w.write_f32_be(part.blood);
            }
            write_patches(&mut w, &item.patches)?;
            if let Some((dirtiness, blood_level, condition)) = item.clothing_state {
                require(
                    dirtiness.is_finite() && blood_level.is_finite(),
                    "visual clothing float",
                )?;
                w.write_bool(true);
                w.write_f32_be(dirtiness);
                w.write_f32_be(blood_level);
                w.write_i32_be(condition);
            } else {
                w.write_bool(false);
            }
        }
        if let Some((weapon_id, blood_level)) = self.primary_weapon {
            require(
                weapon_id > 0 && blood_level.is_finite(),
                "visual weapon blood",
            )?;
            w.write_bool(true);
            w.write_i32_be(weapon_id);
            w.write_f32_be(blood_level);
        } else {
            w.write_bool(false);
        }
        Ok(frame(packet_id::SYNC_VISUALS, w))
    }
}

/// `0x0013 Equip` (C->S, exact 10 B payload): `CP (i16), i32 primary_id, i32 secondary_id` (`-1` clears).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EquipRequest {
    pub player_id: i16,
    pub primary_id: i32,
    pub secondary_id: i32,
}

impl EquipRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player_id = r.read_i16_be()?;
        let primary_id = r.read_i32_be()?;
        let secondary_id = r.read_i32_be()?;
        r.ensure_eof()?;
        require(
            player_id >= 0 && primary_id >= -1 && secondary_id >= -1,
            "equip request",
        )?;
        Ok(Self {
            player_id,
            primary_id,
            secondary_id,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            self.player_id >= 0 && self.primary_id >= -1 && self.secondary_id >= -1,
            "equip request",
        )?;
        let mut w = PacketWriter::with_capacity(10);
        w.write_i16_be(self.player_id);
        w.write_i32_be(self.primary_id);
        w.write_i32_be(self.secondary_id);
        Ok(frame(packet_id::EQUIP, w))
    }
}

/// `EquipPacket.HandStatus` (`0` Empty, `1` `Item + ?IV`, `2` SameAsPrimary on secondary only).
#[derive(Debug, Clone, PartialEq)]
pub enum HandStatus {
    Empty,
    Item {
        item_blob: Bytes,
        visual: Option<Box<ItemVisual>>,
    },
    SameAsPrimary,
}

impl HandStatus {
    #[must_use]
    pub fn item(item_blob: impl Into<Bytes>) -> Self {
        Self::Item {
            item_blob: item_blob.into(),
            visual: None,
        }
    }

    fn read(r: &mut PacketReader<'_>, allow_same: bool) -> Result<Self, ProtocolError> {
        match r.read_u8()? {
            0 => Ok(Self::Empty),
            1 => {
                let len_raw = r.read_i32_be()?;
                let len = usize::try_from(len_raw)
                    .map_err(|_| ProtocolError::InvalidField("equip item len"))?;
                require(
                    (MIN_EXTRA_DATA_BYTES..=MAX_ITEM_BLOB_BYTES).contains(&len),
                    "equip item len",
                )?;
                let item_blob = Bytes::copy_from_slice(r.read_bytes_exact(len)?);
                let visual = if r.read_bool()? {
                    Some(Box::new(ItemVisual::read(r)?))
                } else {
                    None
                };
                Ok(Self::Item { item_blob, visual })
            }
            2 if allow_same => Ok(Self::SameAsPrimary),
            _ => Err(ProtocolError::InvalidField("equip hand status")),
        }
    }

    fn write(&self, w: &mut PacketWriter, allow_same: bool) -> Result<(), ProtocolError> {
        match self {
            Self::Empty => w.write_u8(0),
            Self::Item { item_blob, visual } => {
                require(
                    (MIN_EXTRA_DATA_BYTES..=MAX_ITEM_BLOB_BYTES).contains(&item_blob.len()),
                    "equip item len",
                )?;
                w.write_u8(1);
                w.write_i32_be(item_blob.len() as i32);
                w.write_bytes(item_blob);
                if let Some(vis) = visual {
                    w.write_bool(true);
                    vis.write(w)?;
                } else {
                    w.write_bool(false);
                }
            }
            Self::SameAsPrimary => {
                require(allow_same, "equip hand status")?;
                w.write_u8(2);
            }
        }
        Ok(())
    }
}

/// `0x0013 Equip` (S->C): `CP (i16 online_id), Hand primary, Hand secondary`.
#[derive(Debug, Clone, PartialEq)]
pub struct EquipSync {
    pub online_id: OnlineId,
    pub primary: HandStatus,
    pub secondary: HandStatus,
}

impl EquipSync {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("EquipSync", payload.len(), 65_536)?;
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require(online_id.0 >= 0, "equip online ID")?;
        let primary = HandStatus::read(&mut r, false)?;
        let secondary = HandStatus::read(&mut r, !matches!(primary, HandStatus::Empty))?;
        r.ensure_eof()?;
        Ok(Self {
            online_id,
            primary,
            secondary,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "equip online ID")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.online_id.0);
        self.primary.write(&mut w, false)?;
        self.secondary
            .write(&mut w, !matches!(self.primary, HandStatus::Empty))?;
        Ok(frame(packet_id::EQUIP, w))
    }
}

/// Known Build `42.23.0` climb and vault AI states transported on `0x0057 State`.
pub const CLIMB_VAULT_STATES: &[&str] = &[
    "zombie.ai.states.ClimbOverFenceState",
    "zombie.ai.states.ClimbOverWallState",
    "zombie.ai.states.ClimbThroughWindowState",
    "zombie.ai.states.ClimbState",
    "zombie.ai.states.ClimbDownState",
];

/// `0x0057 State` (C/S): character AI state transitions including Climb/Vault
/// (`XYZ, Char, state_class, is_sub_state, P params, Vars events, stage`).
#[derive(Debug, Clone, PartialEq)]
pub struct StatePacket {
    pub x: f32,
    pub y: f32,
    /// Note: climbing states carry fractional Z; checked finite in `-32.0..=32.0`.
    pub z: f32,
    pub char_online_id: i16,
    /// `CharacterID` kind: `0` unknown, `1` player, `2` zombie, `3` animal.
    pub char_kind: u8,
    pub state_class: String,
    pub is_sub_state: bool,
    /// Validated `PZNetKahluaTable` (`P`) raw bytes preserved verbatim for relay.
    pub params_raw: Bytes,
    pub events: Vec<(String, String)>,
    /// `0` Enter, `1` Execute, `2` Exit.
    pub stage: i32,
}

impl StatePacket {
    #[must_use]
    pub fn is_climb_or_vault_state(&self) -> bool {
        CLIMB_VAULT_STATES.contains(&self.state_class.as_str())
    }

    /// Extract only the two stock falling-state parameter types. The rest of the table
    /// stays opaque for forwarding; a duplicate or mistyped injury parameter is rejected.
    pub fn landing_params(&self) -> Result<(bool, Option<f32>, bool), ProtocolError> {
        let mut r = PacketReader::new(&self.params_raw);
        let mut budget = MAX_P_ENTRIES;
        let count = usize::try_from(r.read_i32_be()?)
            .map_err(|_| ProtocolError::InvalidField("state params"))?;
        check_limit("state params", count, budget)?;
        budget -= count;
        let (mut trip, mut speed, mut climb) = (None, None, None);
        for _ in 0..count {
            let key = match r.read_u8()? {
                1 => Some(r.read_string_limited(MAX_TEXT)?),
                0 => {
                    r.read_i32_be()?;
                    None
                }
                2 => {
                    require(r.read_f64_be()?.is_finite(), "state param key")?;
                    None
                }
                _ => return Err(ProtocolError::InvalidField("state param key")),
            };
            let tag = r.read_u8()?;
            match key.as_deref() {
                Some("bump_fall") => {
                    require(tag == 5 && trip.is_none(), "bump fall")?;
                    trip = Some(r.read_bool()?);
                }
                Some("landing_impact") => {
                    require(tag == 28 && speed.is_none(), "landing impact")?;
                    let v = r.read_f32_be()?;
                    require(v.is_finite(), "landing speed")?;
                    speed = Some(v);
                }
                Some("climbing") => {
                    require(tag == 5 && climb.is_none(), "landing climbing")?;
                    climb = Some(r.read_bool()?);
                }
                _ => skip_p_value(&mut r, tag, 0, &mut budget)?,
            }
        }
        r.ensure_eof()?;
        Ok((trip.unwrap_or(false), speed, climb.unwrap_or(false)))
    }

    #[must_use]
    pub fn with_player_online_id(mut self, online_id: OnlineId) -> Self {
        self.char_online_id = online_id.0;
        self.char_kind = 1;
        self
    }

    fn validate_header(&self) -> Result<(), ProtocolError> {
        require(
            self.x.is_finite()
                && self.y.is_finite()
                && self.z.is_finite()
                && (-32.0..=32.0).contains(&self.z),
            "state position",
        )?;
        require(
            self.char_online_id >= 0 && self.char_kind <= 3,
            "state character",
        )?;
        require(
            !self.state_class.is_empty() && self.state_class.len() <= MAX_TEXT,
            "state class",
        )?;
        require((0..=2).contains(&self.stage), "state stage")?;
        check_limit("state events", self.events.len(), MAX_LIST)
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("StatePacket", payload.len(), MAX_STATE_BYTES)?;
        let mut r = PacketReader::new(payload);
        let x = r.read_f32_be()?;
        let y = r.read_f32_be()?;
        let z = r.read_f32_be()?;
        let char_online_id = r.read_i16_be()?;
        let char_kind = r.read_u8()?;
        let state_class = r.read_string_limited(MAX_TEXT)?;
        let is_sub_state = r.read_bool()?;

        let p_start = r.position();
        let mut budget = MAX_P_ENTRIES;
        skip_p_table(&mut r, 0, &mut budget)?;
        let p_end = r.position();
        let params_raw = Bytes::copy_from_slice(&payload[p_start..p_end]);

        let events = read_vars(&mut r)?;
        let stage = r.read_i32_be()?;
        r.ensure_eof()?;

        let packet = Self {
            x,
            y,
            z,
            char_online_id,
            char_kind,
            state_class,
            is_sub_state,
            params_raw,
            events,
            stage,
        };
        packet.validate_header()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate_header()?;
        let mut p_check = PacketReader::new(&self.params_raw);
        let mut budget = MAX_P_ENTRIES;
        skip_p_table(&mut p_check, 0, &mut budget)?;
        p_check.ensure_eof()?;

        let mut w = PacketWriter::with_capacity(64 + self.params_raw.len());
        w.write_f32_be(self.x);
        w.write_f32_be(self.y);
        w.write_f32_be(self.z);
        w.write_i16_be(self.char_online_id);
        w.write_u8(self.char_kind);
        w.write_pz_string_i16(&self.state_class)?;
        w.write_bool(self.is_sub_state);
        w.write_bytes(&self.params_raw);
        write_vars(&mut w, &self.events)?;
        w.write_i32_be(self.stage);
        check_limit("StatePacket", w.len(), MAX_STATE_BYTES)?;
        Ok(frame(packet_id::STATE, w))
    }
}

fn read_vars(r: &mut PacketReader<'_>) -> Result<Vec<(String, String)>, ProtocolError> {
    let raw_count = r.read_i32_be()?;
    let count =
        usize::try_from(raw_count).map_err(|_| ProtocolError::InvalidField("vars count"))?;
    check_limit("vars", count, MAX_LIST)?;
    require(count <= r.remaining() / 4, "vars count")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let k = r.read_string_limited(MAX_TEXT)?;
        let v = r.read_string_limited(MAX_TEXT)?;
        out.push((k, v));
    }
    Ok(out)
}

fn write_vars(w: &mut PacketWriter, vars: &[(String, String)]) -> Result<(), ProtocolError> {
    check_limit("vars", vars.len(), MAX_LIST)?;
    w.write_i32_be(vars.len() as i32);
    for (k, v) in vars {
        check_limit("var key", k.len(), MAX_TEXT)?;
        check_limit("var val", v.len(), MAX_TEXT)?;
        w.write_pz_string_i16(k)?;
        w.write_pz_string_i16(v)?;
    }
    Ok(())
}

fn skip_k_table(
    r: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut usize,
) -> Result<(), ProtocolError> {
    require(depth < MAX_P_DEPTH, "K table depth")?;
    let count = usize::try_from(r.read_i32_be()?)
        .map_err(|_| ProtocolError::InvalidField("K table len"))?;
    check_limit("K table len", count, *budget)?;
    *budget -= count;
    for _ in 0..count {
        match r.read_u8()? {
            0 => {
                let _ = r.read_string_limited(MAX_TEXT)?;
            }
            1 => require(r.read_f64_be()?.is_finite(), "K key f64")?,
            _ => return Err(ProtocolError::InvalidField("K key tag")),
        }
        match r.read_u8()? {
            0 => {
                let _ = r.read_string_limited(MAX_TEXT)?;
            }
            1 => require(r.read_f64_be()?.is_finite(), "K val f64")?,
            2 => skip_k_table(r, depth + 1, budget)?,
            3 => {
                r.read_bool()?;
            }
            _ => return Err(ProtocolError::InvalidField("K val tag")),
        }
    }
    Ok(())
}

fn skip_p_table(
    r: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut usize,
) -> Result<(), ProtocolError> {
    require(depth < MAX_P_DEPTH, "P table depth")?;
    let count = usize::try_from(r.read_i32_be()?)
        .map_err(|_| ProtocolError::InvalidField("P table len"))?;
    check_limit("P table len", count, *budget)?;
    *budget -= count;
    for _ in 0..count {
        match r.read_u8()? {
            0 => {
                let _ = r.read_i32_be()?;
            }
            1 => {
                let _ = r.read_string_limited(MAX_TEXT)?;
            }
            2 => require(r.read_f64_be()?.is_finite(), "P key f64")?,
            _ => return Err(ProtocolError::InvalidField("P key tag")),
        }
        let tag = r.read_u8()?;
        skip_p_value(r, tag, depth, budget)?;
    }
    Ok(())
}

fn skip_p_value(
    r: &mut PacketReader<'_>,
    tag: u8,
    depth: usize,
    budget: &mut usize,
) -> Result<(), ProtocolError> {
    match tag {
        0 | 15 | 20 | 32 | 37 | 39 => {
            let _ = r.read_i32_be()?;
        }
        1 | 14 | 18 | 22 | 25 | 33 => {
            let _ = r.read_string_limited(MAX_TEXT)?;
        }
        2 => require(r.read_f64_be()?.is_finite(), "P f64")?,
        3 => skip_k_table(r, depth + 1, budget)?,
        4 => skip_p_table(r, depth + 1, budget)?,
        5 => {
            r.read_bool()?;
        }
        6 => {
            let _ = ContainerId::read(r)?;
            let _ = r.read_i32_be()?;
        }
        7 => match r.read_u8()? {
            0 => {}
            1 => {
                let _ = r.read_i16_be()?;
                let _ = r.read_i32_be()?;
                let _ = r.read_i32_be()?;
                require(SquareCoord::is_valid_z(r.read_i8()?), "P NetObject z")?;
            }
            _ => return Err(ProtocolError::InvalidField("P NetObject kind")),
        },
        8 => {
            let _ = r.read_i16_be()?;
            let _ = r.read_i8()?;
        }
        9 => {
            let _ = ContainerId::read(r)?;
        }
        10 => {
            let _ = r.read_i16_be()?;
            let _ = r.read_i8()?;
            let _ = r.read_i32_be()?;
        }
        11 | 24 => {
            let _ = r.read_i16_be()?;
            let _ = r.read_string_limited(MAX_TEXT)?;
        }
        12 | 17 | 30 | 35 => {
            let _ = r.read_i16_be()?;
        }
        13 => {
            let _ = r.read_i32_be()?;
            let _ = r.read_i32_be()?;
            require(SquareCoord::is_valid_z(r.read_i8()?), "P tile z")?;
        }
        16 => {
            let _ = r.read_i16_be()?;
            let _ = r.read_u8()?;
        }
        19 => {
            let _ = r.read_i64_be()?;
            let _ = r.read_string_limited(MAX_TEXT)?;
        }
        23 => {
            let owner = r.read_u8()?;
            require(matches!(owner, 6 | 7), "P fluid owner")?;
            skip_p_value(r, owner, depth + 1, budget)?;
        }
        26 => {
            let len = usize::try_from(r.read_i32_be()?)
                .map_err(|_| ProtocolError::InvalidField("P list len"))?;
            check_limit("P list", len, *budget)?;
            *budget -= len;
            for _ in 0..len {
                let elem_tag = r.read_u8()?;
                skip_p_value(r, elem_tag, depth + 1, budget)?;
            }
        }
        27 => {}
        28 => require(r.read_f32_be()?.is_finite(), "P f32")?,
        29 => {
            let _ = r.read_i64_be()?;
        }
        31 => {
            let _ = r.read_i8()?;
        }
        34 => {
            // WindowClimb: 4*i32 + i8 z + 2*i32 + 2*u8 = 27 bytes.
            for _ in 0..4 {
                let _ = r.read_i32_be()?;
            }
            require(SquareCoord::is_valid_z(r.read_i8()?), "P window climb z")?;
            let _ = r.read_i32_be()?;
            let _ = r.read_i32_be()?;
            let _ = r.read_u8()?;
            let _ = r.read_u8()?;
        }
        36 => {
            let _ = r.read_i64_be()?;
            let _ = r.read_i16_be()?;
        }
        38 => {
            let _ = read_vars(r)?;
        }
        40 => {
            let _ = r.read_i32_be()?;
            let _ = r.read_i32_be()?;
        }
        _ => return Err(ProtocolError::InvalidField("P value tag")),
    }
    Ok(())
}

/// Food stats sub-record inside `0x0088 ItemStats` (`05-items-inventory-loot.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct FoodItemStats {
    pub hung_change: Option<f32>,
    pub nutrition: Option<[f32; 4]>,
    pub thirst_change: Option<f32>,
    pub unhappy_change: Option<f32>,
    pub boredom_change: Option<f32>,
    pub poison_power: i8,
    pub base_hunger: Option<f32>,
    pub display_name: String,
    pub actual_weight_unmodded: f32,
}

/// `0x0088 ItemStats` (Both): updates condition, uses, delta, heat, and optional food portion stats.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemStatsPacket {
    pub container: ContainerId,
    pub item_id: i32,
    pub condition: i32,
    pub uses: i32,
    pub used_delta: f32,
    pub heat: f32,
    pub food: Option<FoodItemStats>,
    pub wet_cooldown: Option<f32>,
}

impl ItemStatsPacket {
    pub(super) fn write_common_fields(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(
            self.item_id > 0 && self.used_delta.is_finite() && self.heat.is_finite(),
            "item stats",
        )?;
        self.container.write(w)?;
        w.write_i32_be(self.item_id);
        w.write_i32_be(self.condition);
        w.write_i32_be(self.uses);
        w.write_f32_be(self.used_delta);
        Ok(())
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        Self::decode_with_thermal(payload).map(|(packet, _)| packet)
    }

    pub fn decode_with_thermal(
        payload: &[u8],
    ) -> Result<(Self, super::FoodThermal), ProtocolError> {
        check_limit("ItemStats", payload.len(), 4096)?;
        let mut r = PacketReader::new(payload);
        let container = ContainerId::read(&mut r)?;
        let item_id = r.read_i32_be()?;
        require(item_id > 0, "item stats ID")?;
        let condition = r.read_i32_be()?;
        let uses = r.read_i32_be()?;
        let used_delta = r.read_f32_be()?;
        require(used_delta.is_finite(), "item stats usedDelta")?;
        require(!r.read_bool()?, "item stats fluid container unsupported")?;
        let heat = r.read_f32_be()?;
        require(heat.is_finite(), "item stats heat")?;
        let mut thermal = super::FoodThermal {
            heat,
            ..Default::default()
        };
        let food = if r.read_bool()? {
            let mask = r.read_u32_be()?;
            thermal.cooked = mask & 4 != 0;
            thermal.burnt = mask & 8 != 0;
            require(mask & !0x03FF_FFFF == 0, "item stats food mask")?;
            if mask & 0x0000_0010 != 0 {
                thermal.cooking_time = r.read_f32_be()?;
                require(thermal.cooking_time.is_finite(), "cookingTime")?;
            }
            if mask & 0x0000_0020 != 0 {
                require(r.read_f32_be()?.is_finite(), "minutesToCook")?;
            }
            if mask & 0x0000_0040 != 0 {
                require(r.read_f32_be()?.is_finite(), "minutesToBurn")?;
            }
            let hung_change = if mask & 0x0000_0080 != 0 {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "hungChange")?;
                Some(v)
            } else {
                None
            };
            let nutrition = if mask & 0x0000_0100 != 0 {
                let vals = [
                    r.read_f32_be()?,
                    r.read_f32_be()?,
                    r.read_f32_be()?,
                    r.read_f32_be()?,
                ];
                require(vals.iter().all(|v| v.is_finite()), "food nutrition")?;
                Some(vals)
            } else {
                None
            };
            let thirst_change = if mask & 0x0000_0200 != 0 {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "thirstChange")?;
                Some(v)
            } else {
                None
            };
            if mask & 0x0000_0400 != 0 {
                let _ = r.read_i32_be()?;
            }
            if mask & 0x0000_0800 != 0 {
                require(r.read_f32_be()?.is_finite(), "painReduction")?;
            }
            if mask & 0x0000_1000 != 0 {
                require(r.read_f32_be()?.is_finite(), "endChange")?;
            }
            if mask & 0x0000_2000 != 0 {
                let _ = r.read_i32_be()?;
            }
            if mask & 0x0000_4000 != 0 {
                require(r.read_f32_be()?.is_finite(), "stressChange")?;
            }
            if mask & 0x0000_8000 != 0 {
                require(r.read_f32_be()?.is_finite(), "fatigueChange")?;
            }
            let unhappy_change = if mask & 0x0001_0000 != 0 {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "unhappyChange")?;
                Some(v)
            } else {
                None
            };
            let boredom_change = if mask & 0x0002_0000 != 0 {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "boredomChange")?;
                Some(v)
            } else {
                None
            };
            let poison_power = if mask & 0x0004_0000 != 0 {
                r.read_i8()?
            } else {
                0
            };
            if mask & 0x0008_0000 != 0 {
                let _ = r.read_i8()?;
            }
            let base_hunger = if mask & 0x0020_0000 != 0 {
                let v = r.read_f32_be()?;
                require(v.is_finite(), "baseHunger")?;
                Some(v)
            } else {
                None
            };
            if mask & 0x0040_0000 != 0 {
                let n = usize::from(r.read_u8()?);
                for _ in 0..n {
                    let _ = r.read_string_limited(MAX_TEXT)?;
                }
            }
            if mask & 0x0080_0000 != 0 {
                let n = usize::from(r.read_u8()?);
                for _ in 0..n {
                    let _ = r.read_string_limited(MAX_TEXT)?;
                }
            }
            if mask & 0x0200_0000 != 0 {
                let _ = r.read_i32_be()?;
            }
            let display_name = r.read_string_limited(MAX_TEXT)?;
            let actual_weight_unmodded = r.read_f32_be()?;
            require(
                actual_weight_unmodded.is_finite() && actual_weight_unmodded >= 0.0,
                "food weight",
            )?;
            Some(FoodItemStats {
                hung_change,
                nutrition,
                thirst_change,
                unhappy_change,
                boredom_change,
                poison_power,
                base_hunger,
                display_name,
                actual_weight_unmodded,
            })
        } else {
            None
        };
        let wet_cooldown = if r.read_bool()? {
            let v = r.read_f32_be()?;
            require(v.is_finite(), "wetCooldown")?;
            Some(v)
        } else {
            None
        };
        r.ensure_eof()?;
        Ok((
            Self {
                container,
                item_id,
                condition,
                uses,
                used_delta,
                heat,
                food,
                wet_cooldown,
            },
            thermal,
        ))
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.encode_item_stats(
            super::FoodThermal {
                heat: self.heat,
                ..Default::default()
            },
            0.0,
            0.0,
        )
    }

    /// The receiver clears absent cooking thresholds, so preserve the script values when updating food.
    pub fn encode_with_cooking(
        &self,
        thermal: super::FoodThermal,
        minutes_to_cook: f32,
        minutes_to_burn: f32,
    ) -> Result<GamePacketFrame, ProtocolError> {
        require(
            self.food.is_some()
                && minutes_to_cook.is_finite()
                && minutes_to_cook >= 0.0
                && minutes_to_burn.is_finite()
                && minutes_to_burn >= 0.0,
            "food cooking thresholds",
        )?;
        self.encode_item_stats(thermal, minutes_to_cook, minutes_to_burn)
    }

    fn encode_item_stats(
        &self,
        t: super::FoodThermal,
        minutes_to_cook: f32,
        minutes_to_burn: f32,
    ) -> Result<GamePacketFrame, ProtocolError> {
        require(t.valid() && t.heat == self.heat, "food temperature")?;
        let mut w = PacketWriter::with_capacity(64);
        self.write_common_fields(&mut w)?;
        w.write_bool(false); // no FluidContainer delta
        w.write_f32_be(self.heat);
        if let Some(food) = &self.food {
            w.write_bool(true);
            let mut mask = 0x0004_0000u32
                | (u32::from(t.cooked) << 2)
                | (u32::from(t.burnt) << 3)
                | (u32::from(t.cooking_time != 0.0) << 4)
                | (u32::from(minutes_to_cook != 0.0) << 5)
                | (u32::from(minutes_to_burn != 0.0) << 6); // poisonPower always written by stock ItemStatsPacket
            if food.hung_change.is_some() {
                mask |= 0x0000_0080;
            }
            if food.nutrition.is_some() {
                mask |= 0x0000_0100;
            }
            if food.thirst_change.is_some() {
                mask |= 0x0000_0200;
            }
            if food.unhappy_change.is_some() {
                mask |= 0x0001_0000;
            }
            if food.boredom_change.is_some() {
                mask |= 0x0002_0000;
            }
            if food.base_hunger.is_some() {
                mask |= 0x0020_0000;
            }
            w.write_u32_be(mask);
            if t.cooking_time != 0.0 {
                w.write_f32_be(t.cooking_time);
            }
            if minutes_to_cook != 0.0 {
                w.write_f32_be(minutes_to_cook);
            }
            if minutes_to_burn != 0.0 {
                w.write_f32_be(minutes_to_burn);
            }
            if let Some(v) = food.hung_change {
                require(v.is_finite(), "hungChange")?;
                w.write_f32_be(v);
            }
            if let Some(vals) = food.nutrition {
                for v in vals {
                    require(v.is_finite(), "food nutrition")?;
                    w.write_f32_be(v);
                }
            }
            if let Some(v) = food.thirst_change {
                require(v.is_finite(), "thirstChange")?;
                w.write_f32_be(v);
            }
            if let Some(v) = food.unhappy_change {
                require(v.is_finite(), "unhappyChange")?;
                w.write_f32_be(v);
            }
            if let Some(v) = food.boredom_change {
                require(v.is_finite(), "boredomChange")?;
                w.write_f32_be(v);
            }
            w.write_i8(food.poison_power);
            if let Some(v) = food.base_hunger {
                require(v.is_finite(), "baseHunger")?;
                w.write_f32_be(v);
            }
            check_limit("food displayName", food.display_name.len(), MAX_TEXT)?;
            w.write_pz_string_i16(&food.display_name)?;
            require(
                food.actual_weight_unmodded.is_finite() && food.actual_weight_unmodded >= 0.0,
                "food weight",
            )?;
            w.write_f32_be(food.actual_weight_unmodded);
        } else {
            w.write_bool(false);
        }
        if let Some(wet) = self.wet_cooldown {
            require(wet.is_finite(), "wetCooldown")?;
            w.write_bool(true);
            w.write_f32_be(wet);
        } else {
            w.write_bool(false);
        }
        Ok(frame(packet_id::ITEM_STATS, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::{InventoryItem, PacketDecode, PlayerStatsPacket, SyncItemDeletePacket};

    fn check_truncations<T>(body: &[u8], decode: fn(&[u8]) -> Result<T, ProtocolError>) -> T {
        for n in 0..body.len() {
            assert!(decode(&body[..n]).is_err(), "truncated prefix {n}");
        }
        assert!(decode(&[body, &[0]].concat()).is_err());
        decode(body).unwrap()
    }

    #[test]
    fn human_visual_sync_clothing_and_sync_visuals_roundtrip() {
        let hv = HumanVisualPacket {
            player_id: 2,
            visual: HumanVisual::default(),
        };
        let hf = hv.encode().unwrap();
        assert_eq!(hf.id, packet_id::HUMAN_VISUAL);
        assert_eq!(
            check_truncations(&hf.payload, HumanVisualPacket::decode),
            hv
        );

        let clothing = SyncClothingPacket {
            player_id: 3,
            items: vec![SyncClothingItem {
                item_id: 42,
                full_type: "Base.Gloves_LeatherGloves".to_owned(),
                body_location: "base:hands".to_owned(),
                texture_choice: 0,
                base_texture: -1,
                tint: [1.0, 1.0, 1.0, 1.0],
                patches: vec![ClothingPatch {
                    blood_part: 0,
                    tailor_level: 3,
                    fabric: 3,
                    had_hole: false,
                }],
            }],
        };
        let cf = clothing.encode().unwrap();
        assert_eq!(cf.id, packet_id::SYNC_CLOTHING);
        assert_eq!(
            check_truncations(&cf.payload, SyncClothingPacket::decode),
            clothing
        );

        let visuals = SyncVisualsPacket {
            player_id: 3,
            items: vec![SyncVisualItem {
                parts: [VisualBodyPart::default(); 18],
                patches: Vec::new(),
                clothing_state: Some((0.25, 0.5, 9)),
            }],
            primary_weapon: Some((77, 0.4)),
        };
        let vf = visuals.encode().unwrap();
        assert_eq!(vf.id, packet_id::SYNC_VISUALS);
        assert_eq!(
            check_truncations(&vf.payload, SyncVisualsPacket::decode),
            visuals
        );
    }

    #[test]
    fn equip_request_and_sync_cover_all_hand_statuses() {
        let req = EquipRequest {
            player_id: 0,
            primary_id: 55,
            secondary_id: 55,
        };
        let rf = req.encode().unwrap();
        assert_eq!(rf.id, packet_id::EQUIP);
        assert_eq!(rf.payload.len(), 10);
        assert_eq!(check_truncations(&rf.payload, EquipRequest::decode), req);

        let blob = InventoryItem::hand_weapon(55, 10, Some(90))
            .to_raw_blob()
            .unwrap();
        let sync = EquipSync {
            online_id: OnlineId(1),
            primary: HandStatus::Item {
                item_blob: blob,
                visual: None,
            },
            secondary: HandStatus::SameAsPrimary,
        };
        let sf = sync.encode().unwrap();
        assert_eq!(sf.id, packet_id::EQUIP);
        assert_eq!(check_truncations(&sf.payload, EquipSync::decode), sync);

        // Secondary SameAsPrimary when primary is Empty must be rejected.
        let bad = EquipSync {
            online_id: OnlineId(1),
            primary: HandStatus::Empty,
            secondary: HandStatus::SameAsPrimary,
        };
        assert!(bad.encode().is_err());
    }

    #[test]
    fn state_packet_0057_supports_climb_vault_and_window_climb_params() {
        // Build a P table with a tag 34 (WindowClimb) param + tag 2 (f64 strain).
        let mut p = PacketWriter::new();
        p.write_i32_be(2);
        // Pair 1: "strain" -> f64(1.5)
        p.write_u8(1);
        p.write_pz_string_i16("strain").unwrap();
        p.write_u8(2);
        p.write_f64_be(1.5);
        // Pair 2: "window" -> tag 34 (27 bytes)
        p.write_u8(1);
        p.write_pz_string_i16("window").unwrap();
        p.write_u8(34);
        for v in [10692, 9384, 10693, 9384] {
            p.write_i32_be(v);
        }
        p.write_i8(0);
        p.write_i32_be(10693);
        p.write_i32_be(9384);
        p.write_u8(1);
        p.write_u8(0x01);

        let pkt = StatePacket {
            x: 10692.5,
            y: 9384.5,
            z: 0.5,
            char_online_id: 2,
            char_kind: 1,
            state_class: "zombie.ai.states.ClimbThroughWindowState".to_owned(),
            is_sub_state: false,
            params_raw: p.finish(),
            events: vec![("ClimbWindowOutcome".to_owned(), "success".to_owned())],
            stage: 0,
        };
        assert!(pkt.is_climb_or_vault_state());
        let frame = pkt.encode().unwrap();
        assert_eq!(frame.id, packet_id::STATE);
        assert_eq!(check_truncations(&frame.payload, StatePacket::decode), pkt);

        let mut bad_stage = pkt;
        bad_stage.stage = 3;
        assert!(bad_stage.encode().is_err());
    }

    #[test]
    fn sync_item_delete_item_stats_and_player_stats_roundtrip() {
        let del = SyncItemDeletePacket {
            container: ContainerId::PlayerInventory(2),
            item_ids: vec![11, 22],
        };
        let df = del.encode().unwrap();
        assert_eq!(df.id, packet_id::SYNC_ITEM_DELETE);
        assert_eq!(
            check_truncations(&df.payload, SyncItemDeletePacket::decode),
            del
        );

        let stats = ItemStatsPacket {
            container: ContainerId::PlayerInventory(2),
            item_id: 11,
            condition: 100,
            uses: 1,
            used_delta: 0.5,
            heat: 1.0,
            food: Some(FoodItemStats {
                hung_change: Some(-0.08),
                nutrition: Some([47.5, 0.235, 0.155, 12.565]),
                thirst_change: Some(-0.035),
                unhappy_change: None,
                boredom_change: None,
                poison_power: 0,
                base_hunger: Some(-0.16),
                display_name: "Apple".to_owned(),
                actual_weight_unmodded: 0.1,
            }),
            wet_cooldown: None,
        };
        let isf = stats.encode().unwrap();
        assert_eq!(isf.id, packet_id::ITEM_STATS);
        assert_eq!(
            check_truncations(&isf.payload, ItemStatsPacket::decode),
            stats
        );

        let mut ps = PlayerStatsPacket::healthy_default(OnlineId(2));
        ps.stats[7] = 0.08; // hunger
        ps.stats[19] = 0.10; // thirst
        ps.nutrition[0] = 1850.0; // calories
        ps.health_from_food_timer = 1200.0;
        let pf = ps.encode().unwrap();
        assert_eq!(pf.id, packet_id::PLAYER_STATS);
        assert_eq!(pf.payload.len(), PlayerStatsPacket::PAYLOAD_LEN);
        assert_eq!(
            check_truncations(&pf.payload, PlayerStatsPacket::decode),
            ps
        );
        let mut bad_timer = ps;
        bad_timer.health_from_food_timer = f32::NAN;
        assert!(bad_timer.encode().is_err());
    }
}
