//! Plain non-map item snapshots for 0x95 and the single-water subset of 0x88.
//! Sharpness has **no presence byte**; vanilla looks up InventoryItem.hasSharpness on its target.
//! Do not reconstruct a customized item's state from a condition value alone.
use super::{ContainerId, ItemStatsPacket, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterContainerFields {
    pub capacity: f32,
    pub amount: f32,
    pub tainted: bool,
}
impl WaterContainerFields {
    fn valid(self) -> Result<(), ProtocolError> {
        require(
            self.capacity.is_finite()
                && self.capacity > 0.0
                && self.amount.is_finite()
                && (0.0..=self.capacity).contains(&self.amount),
            "water amount",
        )
    }
    fn write(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.valid()?;
        // Portable plain container, canPlayerEmpty=1, no filters or mods. 0x06 denotes a single fluid.
        let mask = 64 | u16::from(self.capacity != 1.0) | if self.amount > 0.0 { 6 } else { 0 };
        w.write_u16_be(mask);
        if mask & 1 != 0 {
            w.write_f32_be(self.capacity)
        }
        if mask & 2 != 0 {
            w.write_u8(1);
            w.write_u8(if self.tainted { 4 } else { 1 });
            w.write_f32_be(self.amount)
        }
        Ok(())
    }
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let m = r.read_u16_be()?;
        require(
            m & !0x47 == 0 && m & 0x40 != 0 && matches!(m & 6, 0 | 6),
            "water container flags",
        )?;
        let capacity = if m & 1 != 0 { r.read_f32_be()? } else { 1.0 };
        let (amount, tainted) = if m & 2 != 0 {
            require(r.read_u8()? == 1, "water fluid flags")?;
            let k = r.read_u8()?;
            require(matches!(k, 1 | 4), "water type")?;
            (r.read_f32_be()?, k == 4)
        } else {
            (0.0, false)
        };
        let out = Self {
            capacity,
            amount,
            tainted,
        };
        out.valid()?;
        Ok(out)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct WaterItemStatsPacket {
    pub stats: ItemStatsPacket,
    pub fluid: WaterContainerFields,
}
impl WaterItemStatsPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let s = &self.stats;
        require(
            s.food.is_none() && s.wet_cooldown.is_none(),
            "plain water item",
        )?;
        let mut w = PacketWriter::new();
        s.write_common_fields(&mut w)?;
        w.write_bool(true);
        self.fluid.write(&mut w)?;
        w.write_f32_be(s.heat);
        w.write_bool(false);
        w.write_bool(false);
        Ok(frame(packet_id::ITEM_STATS, w))
    }
}
/// Whether the authoritative target inventory item has the Sharpness attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharpnessLayout {
    Plain,
    Sharp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncItemFieldsPacket {
    pub player_id: i16,
    pub container: ContainerId,
    pub item_id: i32,
    pub condition: i32,
    pub head_condition: i32,
    pub remote_control_id: i32,
    pub uses: i32,
    pub current_ammo_count: i32,
    pub repaired: i32,
    pub tainted_water: bool,
    pub wetness: f32,
    pub dirtiness: f32,
    pub blood: f32,
    pub custom_color: bool,
    pub color: i32,
    pub hunger_change: f32,
    pub actual_weight: f32,
    pub weight: f32,
    pub already_read_pages: i32,
    pub custom_name: Option<String>,
    pub custom_pages: Vec<String>,
    pub attached_slot: i32,
    pub attached_slot_type: String,
    pub attached_to_model: String,
    pub fluid: Option<WaterContainerFields>,
    pub sharpness: Option<f32>,
    pub favorite: bool,
}
impl SyncItemFieldsPacket {
    /// Initialize a NEW plain server-owned item. Existing item-specific state must be supplied by its owner.
    #[must_use]
    pub fn plain(
        player_id: i16,
        container: ContainerId,
        item_id: i32,
        condition: i32,
        weight: f32,
    ) -> Self {
        Self {
            player_id,
            container,
            item_id,
            condition,
            head_condition: 0,
            remote_control_id: -1,
            uses: 1,
            current_ammo_count: 0,
            repaired: 0,
            tainted_water: false,
            wetness: 0.0,
            dirtiness: 0.0,
            blood: 0.0,
            custom_color: false,
            color: -1,
            hunger_change: 0.0,
            actual_weight: weight,
            weight,
            already_read_pages: 0,
            custom_name: None,
            custom_pages: Vec::new(),
            attached_slot: -1,
            attached_slot_type: String::new(),
            attached_to_model: String::new(),
            fluid: None,
            sharpness: None,
            favorite: false,
        }
    }
    fn check(&self) -> Result<(), ProtocolError> {
        require(
            self.player_id >= 0
                && self.item_id > 0
                && self.custom_pages.len() <= 127
                && self.sharpness.is_none_or(f32::is_finite)
                && [
                    self.wetness,
                    self.dirtiness,
                    self.blood,
                    self.hunger_change,
                    self.actual_weight,
                    self.weight,
                ]
                .into_iter()
                .all(f32::is_finite),
            "sync item fields",
        )
    }
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.encode_fluid_type(None)
    }
    /// A known pure petrol container uses FluidType 2; never project it as drinking water.
    pub fn encode_petrol(
        &self,
        capacity: f32,
        amount: f32,
    ) -> Result<GamePacketFrame, ProtocolError> {
        require(self.fluid.is_none(), "multiple item fluids")?;
        self.encode_fluid_type(Some((capacity, amount)))
    }
    fn encode_fluid_type(
        &self,
        petrol: Option<(f32, f32)>,
    ) -> Result<GamePacketFrame, ProtocolError> {
        self.check()?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        self.container.write(&mut w)?;
        for v in [
            self.item_id,
            self.condition,
            self.head_condition,
            self.remote_control_id,
            self.uses,
            self.current_ammo_count,
            self.repaired,
        ] {
            w.write_i32_be(v)
        }
        w.write_bool(self.tainted_water);
        for v in [self.wetness, self.dirtiness, self.blood] {
            w.write_f32_be(v)
        }
        w.write_bool(self.custom_color);
        w.write_i32_be(self.color);
        for v in [self.hunger_change, self.actual_weight, self.weight] {
            w.write_f32_be(v)
        }
        w.write_i32_be(self.already_read_pages);
        fn string(w: &mut PacketWriter, s: &str) -> Result<(), ProtocolError> {
            require(
                w.len() + 2 + s.len() <= 60_000 && s.len() <= 8192,
                "item field text",
            )?;
            w.write_pz_string_i16(s)
        }
        w.write_bool(self.custom_name.is_some());
        if let Some(s) = &self.custom_name {
            string(&mut w, s)?
        }
        w.write_u8(self.custom_pages.len() as u8);
        for s in &self.custom_pages {
            string(&mut w, s)?
        }
        w.write_i32_be(self.attached_slot);
        string(&mut w, &self.attached_slot_type)?;
        string(&mut w, &self.attached_to_model)?;
        w.write_bool(self.fluid.is_some() || petrol.is_some());
        if let Some((capacity, amount)) = petrol {
            require(
                capacity.is_finite() && capacity > 0.0 && (0.0..=capacity).contains(&amount),
                "petrol amount",
            )?;
            w.write_u16_be(64 | u16::from(capacity != 1.0) | if amount > 0.0 { 6 } else { 0 });
            if capacity != 1.0 {
                w.write_f32_be(capacity);
            }
            if amount > 0.0 {
                w.write_u8(1);
                w.write_u8(2);
                w.write_f32_be(amount);
            }
        } else if let Some(f) = self.fluid {
            f.write(&mut w)?
        }
        if let Some(v) = self.sharpness {
            w.write_f32_be(v)
        }
        w.write_bool(false);
        w.write_bool(self.favorite);
        w.write_bool(false);
        w.write_u8(0);
        w.write_bool(false);
        require(w.len() <= 60_000, "item snapshot size")?;
        Ok(frame(packet_id::SYNC_ITEM_FIELDS, w))
    }
    /// Native parsing consults the target item before consuming the untagged sharpness float.
    /// Unsupported mod-data, visual, patch and map tails fail closed rather than being dropped.
    pub fn decode(bytes: &[u8], layout: SharpnessLayout) -> Result<Self, ProtocolError> {
        require(bytes.len() <= 60_000, "item snapshot size")?;
        let mut r = PacketReader::new(bytes);
        let player_id = r.read_i16_be()?;
        let container = ContainerId::read(&mut r)?;
        let item_id = r.read_i32_be()?;
        let condition = r.read_i32_be()?;
        let head_condition = r.read_i32_be()?;
        let remote_control_id = r.read_i32_be()?;
        let uses = r.read_i32_be()?;
        let current_ammo_count = r.read_i32_be()?;
        let repaired = r.read_i32_be()?;
        let tainted_water = r.read_bool()?;
        let wetness = r.read_f32_be()?;
        let dirtiness = r.read_f32_be()?;
        let blood = r.read_f32_be()?;
        let custom_color = r.read_bool()?;
        let color = r.read_i32_be()?;
        let hunger_change = r.read_f32_be()?;
        let actual_weight = r.read_f32_be()?;
        let weight = r.read_f32_be()?;
        let already_read_pages = r.read_i32_be()?;
        let custom_name = if r.read_bool()? {
            Some(r.read_string_limited(8192)?)
        } else {
            None
        };
        let n = r.read_u8()?;
        require(
            n <= 127 && r.remaining() >= usize::from(n) * 2,
            "custom pages",
        )?;
        let mut custom_pages = Vec::with_capacity(n.into());
        for _ in 0..n {
            custom_pages.push(r.read_string_limited(8192)?)
        }
        let attached_slot = r.read_i32_be()?;
        let attached_slot_type = r.read_string_limited(8192)?;
        let attached_to_model = r.read_string_limited(8192)?;
        let fluid = if r.read_bool()? {
            Some(WaterContainerFields::read(&mut r)?)
        } else {
            None
        };
        let sharpness = if layout == SharpnessLayout::Sharp {
            Some(r.read_f32_be()?)
        } else {
            None
        };
        require(!r.read_bool()?, "item snapshot moddata")?;
        let favorite = r.read_bool()?;
        require(
            !r.read_bool()? && r.read_u8()? == 0 && !r.read_bool()?,
            "item visual/patch/map tail",
        )?;
        r.ensure_eof()?;
        let out = Self {
            player_id,
            container,
            item_id,
            condition,
            head_condition,
            remote_control_id,
            uses,
            current_ammo_count,
            repaired,
            tainted_water,
            wetness,
            dirtiness,
            blood,
            custom_color,
            color,
            hunger_change,
            actual_weight,
            weight,
            already_read_pages,
            custom_name,
            custom_pages,
            attached_slot,
            attached_slot_type,
            attached_to_model,
            fluid,
            sharpness,
            favorite,
        };
        out.check()?;
        Ok(out)
    }
}

impl super::PacketDecode for WaterItemStatsPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(bytes);
        let container = ContainerId::read(&mut r)?;
        let item_id = r.read_i32_be()?;
        let condition = r.read_i32_be()?;
        let uses = r.read_i32_be()?;
        let used_delta = r.read_f32_be()?;
        require(
            item_id > 0 && used_delta.is_finite() && r.read_bool()?,
            "plain water item",
        )?;
        let fluid = WaterContainerFields::read(&mut r)?;
        let heat = r.read_f32_be()?;
        require(
            heat.is_finite() && !r.read_bool()? && !r.read_bool()?,
            "water stats suffix",
        )?;
        r.ensure_eof()?;
        Ok(Self {
            stats: ItemStatsPacket {
                container,
                item_id,
                condition,
                uses,
                used_delta,
                heat,
                food: None,
                wet_cooldown: None,
            },
            fluid,
        })
    }
}

/// A passive capture without an item dictionary can only decode the frame if exactly one
/// of the two legal native layouts consumes the complete payload. Prefer the two-argument
/// decoder when the target item is known; neither path authorizes client-side state changes.
impl super::PacketDecode for SyncItemFieldsPacket {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let plain = Self::decode(bytes, SharpnessLayout::Plain);
        let sharp = Self::decode(bytes, SharpnessLayout::Sharp);
        match (plain, sharp) {
            (Ok(p), Err(_)) | (Err(_), Ok(p)) => Ok(p),
            (Err(e), Err(_)) => Err(e),
            (Ok(_), Ok(_)) => Err(ProtocolError::InvalidField(
                "ambiguous sharpness: item context required",
            )),
        }
    }
}
