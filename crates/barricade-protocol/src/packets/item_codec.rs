//! Universal Build `42.23.0` (`WorldVersion 253`) `InventoryItem` wire encoder.
//!
//! Pure data module with zero I/O and zero dependency on `barricade-formats`. Callers map
//! script definitions into [`ItemWireSpec`] and encode blobs for `0x007D`
//! (`AddInventoryItemToContainer`).

use super::{ItemVisual, MAX_ITEM_BLOB_BYTES, chunks::read_table, require};
use crate::codec::check_limit;
use crate::{PacketReader, PacketWriter, ProtocolError};

/// Base extended mask `E`: `0x0200_0000` (`isInitialised`, flag-only, 0 payload bytes).
///
/// Omits non-mandatory `E 0x0000_2000` (`wetCooldown = 0.0f`), saving 4 bytes per item.
pub const MANDATORY_ITEM_BH2: u32 = 0x0200_0000;

/// Extended mask bit for `i32 currentAmmoCount` when non-zero.
pub const ITEM_BH2_CURRENT_AMMO: u32 = 0x0002_0000;

/// Default Build `42.23.0` `Item.UseDelta` (`1 / 32` -> 32 uses).
pub const DEFAULT_USE_DELTA: f32 = 0.03125;

/// Valid non-empty fallback map ID for `Base.Map` items whose script omits `Map =`.
pub const DEFAULT_MAP_ID: &str = "MuldraughMap";

/// Minimum raw `InventoryItem` byte length (`R:2 + reserved:1 + itemId:4 + H:1`).
pub const MIN_EXTRA_DATA_BYTES: usize = 8;

/// Minimum `AnimalInventoryItem` raw byte length (`IsoAnimal.load` reads >= 259 bytes).
pub const MIN_ANIMAL_EXTRA_DATA_BYTES: usize = 259;

pub(super) const MAX_ITEMS: usize = 1024;

const MAX_MAP_SYMBOLS: usize = 4_096;
const MAX_LEARNED_RECIPES: usize = 1_024;
const MAX_RADIO_PRESETS: usize = 256;

/// Canonical wire item class covering every Build `42.23.0` `ItemType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireItemClass {
    Normal,
    Weapon,
    WeaponPart,
    Food,
    Clothing,
    Drainable,
    Literature,
    Container,
    Key,
    KeyRing,
    AlarmClock,
    AlarmClockClothing,
    Radio,
    Moveable,
    Map,
    Animal,
}

/// Optional `Moveable` lamp/light payload (`Moveable.save` when `isLight == true`).
#[derive(Debug, Clone, PartialEq)]
pub struct MoveableLightSpec {
    pub use_battery: bool,
    pub has_battery: bool,
    pub bulb_item: Option<String>,
    pub power: f32,
    pub delta: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

/// Explicit `radio.devices.DeviceData` payload when syncing non-default radio/TV runtime state.
#[derive(Debug, Clone, PartialEq)]
pub struct RadioDeviceDataSpec {
    pub device_name: String,
    pub two_way: bool,
    pub transmit_range: i32,
    pub mic_range: i32,
    pub mic_muted: bool,
    pub base_volume_range: f32,
    pub device_volume: f32,
    pub is_portable: bool,
    pub is_television: bool,
    pub is_high_tier: bool,
    pub is_turned_on: bool,
    pub channel: i32,
    pub min_channel: i32,
    pub max_channel: i32,
    pub is_battery_powered: bool,
    pub has_battery: bool,
    pub power_delta: f32,
    pub use_delta: f32,
    pub headphone_type: i32,
    /// When `Some(max_presets)`, emits `DevicePresets` (`has_presets = true`).
    pub max_presets: Option<i32>,
    pub presets: Vec<(String, i32)>,
    pub media_index: i16,
    /// `-1` none, `0` CD, `1` VHS (`DeviceData.load` reads signed `i8`).
    pub media_type: i8,
    pub media_item: Option<String>,
    pub no_transmit: bool,
}

/// Variant tail for one `WorldMapBaseSymbol` record (`WorldMapSymbols` v2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapSymbolKind {
    Text {
        text: String,
        translated: bool,
        font_index: u8,
    },
    Texture {
        symbol_id: String,
    },
}

/// One user-defined map symbol inside `MapItem` (`WorldMapSymbols` v2).
#[derive(Debug, Clone, PartialEq)]
pub struct MapSymbolSpec {
    pub x: f32,
    pub y: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub scale: f32,
    pub rotation: f32,
    pub rgba: [u8; 4],
    pub collide: bool,
    pub match_perspective: bool,
    pub apply_zoom: bool,
    pub min_zoom: Option<f32>,
    pub max_zoom: Option<f32>,
    pub kind: MapSymbolKind,
}

/// Pure-data specification for serializing any Build `42.23.0` `InventoryItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemWireSpec {
    pub item_id: i32,
    /// Exact `WorldDictionary` short ID sent in `0x002B/0` (`ConnectionDetails`).
    pub registry_id: i16,
    pub class: WireItemClass,
    /// Optional qualified type name (e.g. `"Base.Trousers_Denim"`) for `ItemVisual` / container type.
    pub full_type: Option<String>,
    pub condition: u16,
    pub condition_max: i32,
    pub weight: f32,
    pub max_ammo: i32,
    pub current_ammo: i32,
    /// Remaining uses from a saved item; None initializes a new item from its script.
    pub remaining_uses: Option<i32>,
    /// Drainable / `WeaponPart` per-use delta (default `0.03125` -> 32 uses).
    pub use_delta: f32,
    // Food fields
    pub food_age: f32,
    /// Server-side `lastAged` hours; defaults to `-1.0` so `Food.load` initializes to current world age.
    pub food_last_aged: f32,
    pub hunger_change: f32,
    pub thirst_change: f32,
    pub calories: f32,
    pub proteins: f32,
    pub lipids: f32,
    pub carbohydrates: f32,
    pub unhappy_change: f32,
    pub boredom_change: f32,
    pub is_cookable: bool,
    pub dangerous_uncooked: bool,
    pub stress_change: f32,
    pub fatigue_change: f32,
    pub endurance_change: f32,
    pub pain_reduction: f32,
    pub flu_reduction: i32,
    pub food_sickness_change: i32,
    pub poison_power: i32,
    pub days_fresh: i32,
    pub days_totally_rotten: i32,
    // HandWeapon fields (defaults match `HandWeapon.load` resets)
    pub min_damage: f32,
    pub max_damage: f32,
    pub max_range: f32,
    pub min_range_ranged: f32,
    pub clip_size: i32,
    pub recoil_delay: i32,
    pub aiming_time: i32,
    pub reload_time: i32,
    pub hit_chance: i32,
    pub min_angle: f32,
    pub max_angle: f32,
    pub fire_mode: Option<String>,
    pub cyclic_rate_multiplier: f32,
    pub min_sight_range: f32,
    pub max_sight_range: f32,
    // Container fields
    pub capacity: i32,
    pub weight_reduction: i32,
    /// Unstacked child blobs serialized with the same world dictionary.
    pub contents: Vec<Vec<u8>>,
    // Literature fields
    pub num_pages: i32,
    pub can_be_write: bool,
    pub learned_recipes: Vec<String>,
    // Clothing / wearable visual fields
    pub body_location: Option<String>,
    pub clothing_item: Option<String>,
    /// Explicit unsigned RGB tint; when `None`, `H 0x08` (`ItemVisual`) is omitted so the client
    /// runs `pickUninitializedValues` cleanly without `synchWithVisual` NPE on `AllowRandomTint=true`.
    pub visual_tint: Option<[u8; 3]>,
    // Key fields
    pub key_id: i32,
    pub number_of_key: u8,
    // Moveable / Radio fields
    pub world_sprite: Option<String>,
    pub moveable_light: Option<MoveableLightSpec>,
    /// When `None`, `Radio` emits `has_device_data = 0` so `Radio.load` preserves script `DeviceData`.
    pub radio_device_data: Option<RadioDeviceDataSpec>,
    // Map fields
    pub map_id: Option<String>,
    pub map_fonts: Vec<String>,
    pub map_symbols: Vec<MapSymbolSpec>,
    /// Optional pre-encoded raw `InventoryItem` blob for roundtrip preservation (`>= 8` bytes, or
    /// `>= 259` bytes for `WireItemClass::Animal`).
    ///
    /// Use [`remap_item_registry`] before encoding a blob from another dictionary.
    pub extra_data: Option<Vec<u8>>,
}

impl Default for ItemWireSpec {
    fn default() -> Self {
        Self {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            full_type: None,
            condition: 10,
            condition_max: 10,
            weight: 1.0,
            max_ammo: 0,
            current_ammo: 0,
            remaining_uses: None,
            use_delta: DEFAULT_USE_DELTA,
            food_age: 0.0,
            food_last_aged: -1.0,
            hunger_change: 0.0,
            thirst_change: 0.0,
            calories: 0.0,
            proteins: 0.0,
            lipids: 0.0,
            carbohydrates: 0.0,
            unhappy_change: 0.0,
            boredom_change: 0.0,
            is_cookable: false,
            dangerous_uncooked: false,
            stress_change: 0.0,
            fatigue_change: 0.0,
            endurance_change: 0.0,
            pain_reduction: 0.0,
            flu_reduction: 0,
            food_sickness_change: 0,
            poison_power: 0,
            days_fresh: 0,
            days_totally_rotten: 0,
            min_damage: 0.4,
            max_damage: 1.5,
            max_range: 1.0,
            min_range_ranged: 0.0,
            clip_size: 0,
            recoil_delay: 0,
            aiming_time: 0,
            reload_time: 0,
            hit_chance: 0,
            min_angle: 0.5,
            max_angle: 1.0,
            fire_mode: None,
            cyclic_rate_multiplier: 0.0,
            min_sight_range: 2.0,
            max_sight_range: 6.0,
            capacity: 0,
            weight_reduction: 0,
            contents: Vec::new(),
            num_pages: 0,
            can_be_write: false,
            learned_recipes: Vec::new(),
            body_location: None,
            clothing_item: None,
            visual_tint: None,
            key_id: -1,
            number_of_key: 0,
            world_sprite: None,
            moveable_light: None,
            radio_device_data: None,
            map_id: None,
            map_fonts: Vec::new(),
            map_symbols: Vec::new(),
            extra_data: None,
        }
    }
}

/// Encodes one Build `42.23.0` (`WorldVersion 253`) `InventoryItem` wire blob.
///
/// Produces the bytecode-verified header and class-specific trailers matching Build `42.23.0`
/// `InventoryItem.load` and all 16 subclass loaders.
///
/// A changed outer registry ID with unresolved nested references is rejected.
pub fn encode_inventory_item(spec: &ItemWireSpec) -> Result<Vec<u8>, ProtocolError> {
    require(spec.item_id > 0, "item ID")?;
    require(spec.registry_id >= 0, "item registry ID")?;
    require(spec.weight.is_finite(), "item weight")?;
    require(spec.current_ammo >= 0, "item current_ammo")?;

    if let Some(raw) = &spec.extra_data {
        let min_len = if spec.class == WireItemClass::Animal {
            MIN_ANIMAL_EXTRA_DATA_BYTES
        } else {
            MIN_EXTRA_DATA_BYTES
        };
        require(raw.len() >= min_len, "extra_data item length")?;
        check_limit("item blob", raw.len(), MAX_ITEM_BLOB_BYTES)?;
        let old = PacketReader::new(raw).read_i16_be()?;
        let mut out = if old == spec.registry_id || spec.class == WireItemClass::Animal {
            raw.clone()
        } else {
            // Only this binding is known here. A full migration must supply the rest first.
            remap_item_registry(raw, |id| {
                (id == old).then_some((spec.registry_id, spec.class))
            })?
        };
        let header = out
            .first_chunk_mut::<7>()
            .ok_or(ProtocolError::InvalidField("item header"))?;
        let [hi, lo] = spec.registry_id.to_be_bytes();
        let [a, b, c, d] = spec.item_id.to_be_bytes();
        *header = [hi, lo, 0xff, a, b, c, d];
        return Ok(out);
    }

    if spec.class == WireItemClass::Animal {
        return Err(ProtocolError::InvalidField("animal extra_data"));
    }

    let uses = drainable_uses(spec)?;
    // Java `InventoryItem.load` reads condition as signed `i8`; clamp to 127 so values never
    // sign-extend negative and break the item.
    let cond_max = spec.condition_max.clamp(1, i32::from(i8::MAX)) as u8;
    let clamped_cond = spec.condition.min(u16::from(cond_max)) as u8;
    let condition_byte = (clamped_cond != cond_max).then_some(clamped_cond);

    // Emit H 0x08 (ItemVisual) ONLY when an explicit RGB tint is provided, preventing the
    // `ItemVisual(mask = 0x00)` NPE inside `InventoryItem.synchWithVisual` on 114 vanilla items.
    let visual_tint = match spec.class {
        WireItemClass::Clothing | WireItemClass::AlarmClockClothing => spec.visual_tint,
        WireItemClass::Container
            if spec.body_location.is_some() || spec.clothing_item.is_some() =>
        {
            spec.visual_tint
        }
        _ => None,
    };

    let mut bh1: u8 = 0x40;
    if uses.is_some() {
        bh1 |= 0x01;
    }
    if condition_byte.is_some() {
        bh1 |= 0x04;
    }
    if visual_tint.is_some() {
        bh1 |= 0x08;
    }

    let mut bh2 = MANDATORY_ITEM_BH2;
    if spec.current_ammo != 0 {
        bh2 |= ITEM_BH2_CURRENT_AMMO;
    }

    let mut w = PacketWriter::with_capacity(64);
    w.write_i16_be(spec.registry_id);
    w.write_u8(0xff);
    w.write_i32_be(spec.item_id);
    w.write_u8(bh1);
    if let Some(remaining_uses) = uses {
        w.write_i32_be(remaining_uses);
    }
    if let Some(cond) = condition_byte {
        w.write_u8(cond);
    }
    if let Some(rgb) = visual_tint {
        write_tinted_item_visual(&mut w, spec, rgb)?;
    }

    w.write_u32_be(bh2);
    if spec.current_ammo != 0 {
        w.write_i32_be(spec.current_ammo);
    }

    match spec.class {
        WireItemClass::Normal
        | WireItemClass::Drainable
        | WireItemClass::WeaponPart
        | WireItemClass::KeyRing => {}
        WireItemClass::Weapon => write_weapon_trailer(&mut w, spec)?,
        WireItemClass::Food => write_food_trailer(&mut w, spec)?,
        WireItemClass::Clothing => write_clothing_trailer(&mut w),
        WireItemClass::Literature => write_literature_trailer(&mut w, spec)?,
        WireItemClass::Container => write_container_trailer(&mut w, spec)?,
        WireItemClass::Key => write_key_trailer(&mut w, spec),
        WireItemClass::AlarmClock => write_alarm_clock_trailer(&mut w),
        WireItemClass::AlarmClockClothing => {
            write_clothing_trailer(&mut w);
            write_alarm_clock_trailer(&mut w);
        }
        WireItemClass::Moveable => write_moveable_trailer(&mut w, spec)?,
        WireItemClass::Radio => write_radio_trailer(&mut w, spec)?,
        WireItemClass::Map => write_map_trailer(&mut w, spec)?,
        WireItemClass::Animal => return Err(ProtocolError::InvalidField("animal extra_data")),
    }

    check_limit("item blob", w.len(), MAX_ITEM_BLOB_BYTES)?;
    Ok(w.finish().to_vec())
}

/// Rewrite a v253 saved item, including ingredients, weapon attachments and nested bags.
/// The caller resolves each old registry ID to the new ID and the original script class.
/// Instance IDs, stack IDs and unrelated class-specific bytes are preserved.
pub fn remap_item_registry(
    raw: &[u8],
    resolve: impl Fn(i16) -> Option<(i16, WireItemClass)>,
) -> Result<Vec<u8>, ProtocolError> {
    check_limit("item blob", raw.len(), MAX_ITEM_BLOB_BYTES)?;
    let mut out = raw.to_vec();
    remap_item(raw, &mut out, &resolve, 0)?;
    Ok(out)
}

type RegistryLookup<'a> = dyn Fn(i16) -> Option<(i16, WireItemClass)> + 'a;

fn remap_id(
    r: &mut PacketReader<'_>,
    out: &mut [u8],
    resolve: &RegistryLookup<'_>,
) -> Result<WireItemClass, ProtocolError> {
    let start = r.position();
    let old = r.read_i16_be()?;
    require(old >= 0, "source registry ID")?;
    let (new, class) = resolve(old).ok_or(ProtocolError::InvalidField("unmapped registry ID"))?;
    require(new >= 0, "target registry ID")?;
    let dest = out
        .get_mut(start..)
        .and_then(<[u8]>::first_chunk_mut::<2>)
        .ok_or(ProtocolError::InvalidField("item registry offset"))?;
    *dest = new.to_be_bytes();
    Ok(class)
}

fn remap_item(
    raw: &[u8],
    out: &mut [u8],
    resolve: &RegistryLookup<'_>,
    depth: usize,
) -> Result<(), ProtocolError> {
    check_limit("nested inventory depth", depth, 8)?;
    let mut r = PacketReader::new(raw);
    let class = remap_id(&mut r, out, resolve)?;
    require(
        r.read_u8()? == 0xff && r.read_i32_be()? > 0,
        "saved item header",
    )?;
    remap_body(&mut r, out, class, resolve, depth)
}

fn remap_body(
    r: &mut PacketReader<'_>,
    out: &mut [u8],
    class: WireItemClass,
    resolve: &RegistryLookup<'_>,
    depth: usize,
) -> Result<(), ProtocolError> {
    let header = r.read_u8()?;
    require(header & 0x80 == 0, "saved item flags")?;
    if header & 1 != 0 {
        r.read_i32_be()?;
    }
    if header & 4 != 0 {
        r.read_u8()?;
    }
    if header & 8 != 0 {
        ItemVisual::read(r)?;
    }
    if header & 16 != 0 {
        r.read_bytes_exact(4)?;
    }
    if header & 32 != 0 {
        r.read_f32_be()?;
    }
    if header & 64 != 0 {
        remap_extended(r, out, resolve)?;
    }
    match class {
        WireItemClass::Container => {
            r.read_bytes_exact(8)?; // container ID and weight reduction
            r.read_pz_string_i16()?;
            r.read_bool()?;
            let groups = usize::from(r.read_u16_be()?);
            check_limit("nested item groups", groups, MAX_ITEMS)?;
            require(groups <= r.remaining() / 16, "nested items")?;
            let mut remaining = MAX_ITEMS;
            for _ in 0..groups {
                let count = r.read_u32_be()? as usize;
                require((1..=remaining).contains(&count), "nested stack count")?;
                remaining -= count;
                let blob = r.read_bytes_u32_be()?;
                let end = r.position();
                let nested = out
                    .get_mut(end - blob.len()..end)
                    .ok_or(ProtocolError::InvalidField("nested item offset"))?;
                remap_item(blob, nested, resolve, depth + 1)?;
                r.read_bytes_exact((count - 1) * 4)?;
            }
            r.read_bool()?;
            r.read_i32_be()?;
        }
        WireItemClass::Weapon => {
            let flags = r.read_u32_be()?;
            require(flags & !0x03ff_1fff == 0, "weapon flags")?;
            r.read_bytes_exact((flags & 0x3ff).count_ones() as usize * 4)?;
            if flags & 0x400 != 0 {
                let parts = r.read_u8()?;
                require(parts <= 127, "weapon parts")?;
                for _ in 0..parts {
                    require(
                        remap_id(r, out, resolve)? == WireItemClass::WeaponPart,
                        "weapon part class",
                    )?;
                    require(
                        r.read_u8()? == 0xff && r.read_i32_be()? > 0,
                        "weapon part header",
                    )?;
                    // Raw WeaponPart.save has no size prefix or subclass trailer.
                    remap_body(r, out, WireItemClass::WeaponPart, resolve, depth)?;
                }
            }
            if flags & 0x800 != 0 {
                r.read_pz_string_i16()?;
            }
            r.read_bytes_exact((flags & 0x71000).count_ones() as usize * 4)?;
            if flags & 0x400000 != 0 {
                r.read_pz_string_i16()?;
            }
            r.read_bytes_exact((flags & 0x0180_0000).count_ones() as usize * 4)?;
            if flags & 0x0200_0000 != 0 {
                let count = r.read_u8()?;
                require(count <= 127, "legacy weapon parts")?;
                for _ in 0..count {
                    require(
                        remap_id(r, out, resolve)? == WireItemClass::WeaponPart,
                        "legacy weapon part class",
                    )?;
                }
            }
        }
        // Other subclasses have no nested item registry fields after the base record.
        _ => return Ok(()),
    }
    r.ensure_eof()
}

fn remap_extended(
    r: &mut PacketReader<'_>,
    out: &mut [u8],
    resolve: &RegistryLookup<'_>,
) -> Result<(), ProtocolError> {
    let mask = r.read_u32_be()?;
    require(mask != 0 && mask & 0x8000_0200 == 0, "item extended flags")?;
    for bit in 0..31 {
        let flag = 1 << bit;
        if mask & flag == 0 {
            continue;
        }
        match flag {
            1 => {
                read_table(r, 0)?;
            }
            2 | 0x40 | 0x4000 | 0x10000 | 0x800000 | 0x0200_0000 => (),
            4 | 0x400000 => {
                r.read_i16_be()?;
            }
            8 | 0x1000 | 0x8000 | 0x80000 | 0x100000 | 0x1000_0000 => {
                r.read_pz_string_i16()?;
            }
            0x10 => {
                r.read_bytes_u32_be()?;
            }
            0x20 => {
                let count = r.read_u32_be()? as usize;
                check_limit("ingredients", count, MAX_ITEMS)?;
                require(count <= r.remaining() / 2, "ingredient count")?;
                for _ in 0..count {
                    remap_id(r, out, resolve)?;
                }
            }
            0x400 => {
                r.read_bytes_exact(8)?;
            }
            0x800 => {
                r.read_bytes_exact(3)?;
            }
            0x0400_0000 => {
                let count = r.read_u8()?;
                require(count <= 127, "item components")?;
                for _ in 0..count {
                    require(r.read_bytes_u32_be()?.len() >= 2, "component block")?;
                }
            }
            0x0800_0000 => {
                r.read_pz_string_i16()?;
                r.read_pz_string_i16()?;
                r.read_bytes_exact(8)?;
                if r.read_bool()? {
                    r.read_i32_be()?;
                }
                r.read_i64_be()?;
                r.read_bool()?;
            }
            0x4000_0000 => {
                r.read_bytes_exact(12)?;
            }
            _ => {
                r.read_bytes_exact(4)?;
            }
        }
    }
    Ok(())
}

fn drainable_uses(spec: &ItemWireSpec) -> Result<Option<i32>, ProtocolError> {
    if !matches!(
        spec.class,
        WireItemClass::Drainable | WireItemClass::WeaponPart
    ) {
        return Ok(None);
    }
    if let Some(uses) = spec.remaining_uses {
        // Base.BlowTorch has KeepOnDeplete=true: its last use leaves the ordinary
        // drainable header's explicit i32 count at zero, not the absent default (one).
        let empty_torch = uses == 0
            && spec.class == WireItemClass::Drainable
            && spec.full_type.as_deref() == Some("Base.BlowTorch");
        require(
            empty_torch || (1..=10_000).contains(&uses),
            "drainable remaining uses",
        )?;
        return Ok((uses != 1).then_some(uses));
    }
    require(spec.use_delta.is_finite(), "drainable use_delta")?;
    if spec.use_delta > 0.0 {
        let count = (1.0_f32 / spec.use_delta).floor().clamp(1.0, 10_000.0) as i32;
        Ok((count != 1).then_some(count))
    } else {
        Ok(None)
    }
}

fn short_name_from_spec(spec: &ItemWireSpec) -> &str {
    spec.full_type
        .as_deref()
        .map(|ft| ft.split_once('.').map_or(ft, |(_, s)| s))
        .unwrap_or("")
}

fn write_tinted_item_visual(
    w: &mut PacketWriter,
    spec: &ItemWireSpec,
    rgb: [u8; 3],
) -> Result<(), ProtocolError> {
    let full_type = spec.full_type.as_deref().unwrap_or("");
    let clothing_item = spec
        .clothing_item
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| short_name_from_spec(spec));
    w.write_u8(0x01); // explicit tint RGB present
    w.write_pz_string_i16(full_type)?;
    w.write_pz_string_i16("")?; // alternate_model
    w.write_pz_string_i16(clothing_item)?;
    w.write_bytes(&rgb); // unsigned RGB tint bytes
    w.write_bytes(&[0u8; 6]); // six empty overlay arrays
    Ok(())
}

fn write_weapon_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    for stat in [
        spec.max_range,
        spec.min_range_ranged,
        spec.min_damage,
        spec.max_damage,
        spec.min_angle,
        spec.max_angle,
        spec.cyclic_rate_multiplier,
        spec.min_sight_range,
        spec.max_sight_range,
    ] {
        require(stat.is_finite(), "weapon stat")?;
    }

    let fire_mode = spec.fire_mode.as_deref().filter(|s| !s.is_empty());
    let mut weapon_bh = 0u32;
    if spec.max_range != 1.0 {
        weapon_bh |= 0x0000_0001;
    }
    if spec.min_range_ranged != 0.0 {
        weapon_bh |= 0x0000_0002;
    }
    if spec.clip_size != 0 {
        weapon_bh |= 0x0000_0004;
    }
    if spec.min_damage != 0.4 {
        weapon_bh |= 0x0000_0008;
    }
    if spec.max_damage != 1.5 {
        weapon_bh |= 0x0000_0010;
    }
    if spec.recoil_delay != 0 {
        weapon_bh |= 0x0000_0020;
    }
    if spec.aiming_time != 0 {
        weapon_bh |= 0x0000_0040;
    }
    if spec.reload_time != 0 {
        weapon_bh |= 0x0000_0080;
    }
    if spec.hit_chance != 0 {
        weapon_bh |= 0x0000_0100;
    }
    if spec.min_angle != 0.5 {
        weapon_bh |= 0x0000_0200;
    }
    if fire_mode.is_some() {
        weapon_bh |= 0x0000_0800;
    }
    if spec.cyclic_rate_multiplier > 0.0 {
        weapon_bh |= 0x0000_1000;
    }
    if spec.max_angle != 1.0 {
        weapon_bh |= 0x0002_0000;
    }
    if spec.min_sight_range != 2.0 {
        weapon_bh |= 0x0080_0000;
    }
    if spec.max_sight_range != 6.0 {
        weapon_bh |= 0x0100_0000;
    }

    w.write_u32_be(weapon_bh);
    if weapon_bh & 0x0000_0001 != 0 {
        w.write_f32_be(spec.max_range);
    }
    if weapon_bh & 0x0000_0002 != 0 {
        w.write_f32_be(spec.min_range_ranged);
    }
    if weapon_bh & 0x0000_0004 != 0 {
        w.write_i32_be(spec.clip_size);
    }
    if weapon_bh & 0x0000_0008 != 0 {
        w.write_f32_be(spec.min_damage);
    }
    if weapon_bh & 0x0000_0010 != 0 {
        w.write_f32_be(spec.max_damage);
    }
    if weapon_bh & 0x0000_0020 != 0 {
        w.write_i32_be(spec.recoil_delay);
    }
    if weapon_bh & 0x0000_0040 != 0 {
        w.write_i32_be(spec.aiming_time);
    }
    if weapon_bh & 0x0000_0080 != 0 {
        w.write_i32_be(spec.reload_time);
    }
    if weapon_bh & 0x0000_0100 != 0 {
        w.write_i32_be(spec.hit_chance);
    }
    if weapon_bh & 0x0000_0200 != 0 {
        w.write_f32_be(spec.min_angle);
    }
    if let Some(mode) = fire_mode {
        w.write_pz_string_i16(mode)?;
    }
    if weapon_bh & 0x0000_1000 != 0 {
        w.write_f32_be(spec.cyclic_rate_multiplier);
    }
    if weapon_bh & 0x0002_0000 != 0 {
        w.write_f32_be(spec.max_angle);
    }
    if weapon_bh & 0x0080_0000 != 0 {
        w.write_f32_be(spec.min_sight_range);
    }
    if weapon_bh & 0x0100_0000 != 0 {
        w.write_f32_be(spec.max_sight_range);
    }
    Ok(())
}

fn write_food_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    for stat in [
        spec.food_age,
        spec.food_last_aged,
        spec.calories,
        spec.proteins,
        spec.lipids,
        spec.carbohydrates,
        spec.hunger_change,
        spec.thirst_change,
        spec.unhappy_change,
        spec.boredom_change,
        spec.stress_change,
        spec.fatigue_change,
        spec.endurance_change,
        spec.pain_reduction,
    ] {
        require(stat.is_finite(), "food stat")?;
    }

    w.write_f32_be(spec.food_age);
    // Never default to 0.0f (causes instant full-world-age spoiling on aged servers).
    let last_aged = if spec.food_last_aged == 0.0 {
        -1.0
    } else {
        spec.food_last_aged
    };
    w.write_f32_be(last_aged);

    let has_macros = spec.calories != 0.0
        || spec.proteins != 0.0
        || spec.lipids != 0.0
        || spec.carbohydrates != 0.0;

    let mut food_bh2: u32 = 0;
    if spec.is_cookable {
        food_bh2 |= 0x0000_0020;
    }
    if spec.dangerous_uncooked {
        food_bh2 |= 0x0000_0040;
    }
    if spec.poison_power != 0 {
        food_bh2 |= 0x0000_0200;
    }
    if spec.days_fresh > 0 && spec.days_fresh != 1_000_000_000 {
        food_bh2 |= 0x0000_0800;
    }
    if spec.days_totally_rotten > 0 && spec.days_totally_rotten != 1_000_000_000 {
        food_bh2 |= 0x0000_1000;
    }
    if spec.pain_reduction != 0.0 {
        food_bh2 |= 0x0000_2000;
    }
    if spec.flu_reduction != 0 {
        food_bh2 |= 0x0000_4000;
    }
    if spec.food_sickness_change != 0 {
        food_bh2 |= 0x0000_8000;
    }
    if spec.fatigue_change != 0.0 {
        food_bh2 |= 0x0100_0000;
    }
    if spec.endurance_change != 0.0 {
        food_bh2 |= 0x0200_0000;
    }
    if spec.stress_change != 0.0 {
        food_bh2 |= 0x1000_0000;
    }

    let mut food_bh1: u8 = 0;
    if has_macros {
        food_bh1 |= 0x01;
    }
    if spec.hunger_change != 0.0 {
        food_bh1 |= 0x02 | 0x04;
    }
    if spec.unhappy_change != 0.0 {
        food_bh1 |= 0x08;
    }
    if spec.boredom_change != 0.0 {
        food_bh1 |= 0x10;
    }
    if spec.thirst_change != 0.0 {
        food_bh1 |= 0x20;
    }
    if food_bh2 != 0 {
        food_bh1 |= 0x40;
    }
    w.write_u8(food_bh1);

    if has_macros {
        w.write_f32_be(spec.calories);
        w.write_f32_be(spec.proteins);
        w.write_f32_be(spec.lipids);
        w.write_f32_be(spec.carbohydrates);
    }
    if spec.hunger_change != 0.0 {
        let hunger = spec.hunger_change / 100.0;
        w.write_f32_be(hunger);
        w.write_f32_be(hunger);
    }
    if spec.unhappy_change != 0.0 {
        w.write_f32_be(spec.unhappy_change);
    }
    if spec.boredom_change != 0.0 {
        w.write_f32_be(spec.boredom_change);
    }
    if spec.thirst_change != 0.0 {
        w.write_f32_be(spec.thirst_change / 100.0);
    }

    if food_bh2 != 0 {
        w.write_u32_be(food_bh2);
        if food_bh2 & 0x0000_0200 != 0 {
            w.write_i8(
                spec.poison_power
                    .clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
            );
        }
        if food_bh2 & 0x0000_0800 != 0 {
            w.write_i32_be(spec.days_fresh);
        }
        if food_bh2 & 0x0000_1000 != 0 {
            w.write_i32_be(spec.days_totally_rotten);
        }
        if food_bh2 & 0x0000_2000 != 0 {
            w.write_f32_be(spec.pain_reduction);
        }
        if food_bh2 & 0x0000_4000 != 0 {
            w.write_i32_be(spec.flu_reduction);
        }
        if food_bh2 & 0x0000_8000 != 0 {
            w.write_i32_be(spec.food_sickness_change);
        }
        if food_bh2 & 0x0100_0000 != 0 {
            w.write_f32_be(spec.fatigue_change);
        }
        if food_bh2 & 0x0200_0000 != 0 {
            w.write_f32_be(spec.endurance_change / 100.0);
        }
        if food_bh2 & 0x1000_0000 != 0 {
            w.write_f32_be(spec.stress_change / 100.0);
        }
    }
    Ok(())
}

fn write_clothing_trailer(w: &mut PacketWriter) {
    // Clean, dry, unpatched clothing omits redundant `0x10` (`lastWetnessUpdate`).
    w.write_u8(0x00);
}

fn write_literature_trailer(
    w: &mut PacketWriter,
    spec: &ItemWireSpec,
) -> Result<(), ProtocolError> {
    check_limit(
        "learned recipes",
        spec.learned_recipes.len(),
        MAX_LEARNED_RECIPES,
    )?;

    let mut mask: u16 = 0;
    if spec.num_pages > 0 {
        mask |= 0x0001;
        if spec.num_pages >= 32_767 {
            mask |= 0x0004;
        } else if spec.num_pages >= 127 {
            mask |= 0x0002;
        }
    }
    if spec.can_be_write {
        mask |= 0x0010;
    }
    if !spec.learned_recipes.is_empty() {
        mask |= 0x0080;
    }

    w.write_u16_be(mask);
    if spec.num_pages > 0 {
        if spec.num_pages >= 32_767 {
            w.write_i32_be(spec.num_pages);
        } else if spec.num_pages >= 127 {
            w.write_i16_be(spec.num_pages as i16);
        } else {
            w.write_i8(spec.num_pages as i8);
        }
    }
    if !spec.learned_recipes.is_empty() {
        w.write_u16_be(spec.learned_recipes.len() as u16);
        for recipe in &spec.learned_recipes {
            w.write_pz_string_i16(recipe)?;
        }
    }
    Ok(())
}

fn write_container_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    let short = short_name_from_spec(spec);
    let container_type = if short.is_empty() { "container" } else { short };
    let capacity = if spec.capacity > 0 { spec.capacity } else { 1 };
    let weight_reduction = spec.weight_reduction.clamp(0, 100);

    w.write_i32_be(-1); // container_id
    w.write_i32_be(weight_reduction);
    w.write_pz_string_i16(container_type)?;
    w.write_u8(0); // is_explored
    check_limit("container items", spec.contents.len(), MAX_ITEMS)?;
    w.write_u16_be(spec.contents.len() as u16);
    for blob in &spec.contents {
        check_limit("container item", blob.len(), MAX_ITEM_BLOB_BYTES)?;
        require(blob.len() >= MIN_EXTRA_DATA_BYTES, "container item header")?;
        check_limit(
            "container bytes",
            w.len() + 8 + blob.len() + 5,
            MAX_ITEM_BLOB_BYTES,
        )?;
        w.write_u32_be(1);
        w.write_u32_be(blob.len() as u32);
        w.write_bytes(blob);
    }
    w.write_u8(0); // has_been_looted
    w.write_i32_be(capacity);
    Ok(())
}

fn write_key_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) {
    w.write_i32_be(spec.key_id);
    w.write_u8(spec.number_of_key);
}

fn write_alarm_clock_trailer(w: &mut PacketWriter) {
    w.write_i32_be(-1); // alarm_hour
    w.write_i32_be(-1); // alarm_min
    w.write_u8(0); // alarm_set
    w.write_f32_be(-1.0); // ring_since
    w.write_i32_be(-1); // force_dont_ring
}

fn write_moveable_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    w.write_pz_string_i16(spec.world_sprite.as_deref().unwrap_or(""))?;
    if let Some(light) = &spec.moveable_light {
        for stat in [light.power, light.delta, light.r, light.g, light.b] {
            require(stat.is_finite(), "moveable light stat")?;
        }
        w.write_bool(true);
        w.write_bool(light.use_battery);
        w.write_bool(light.has_battery);
        if let Some(bulb) = &light.bulb_item {
            w.write_bool(true);
            w.write_pz_string_i16(bulb)?;
        } else {
            w.write_bool(false);
        }
        w.write_f32_be(light.power);
        w.write_f32_be(light.delta);
        w.write_f32_be(light.r);
        w.write_f32_be(light.g);
        w.write_f32_be(light.b);
    } else {
        w.write_bool(false);
    }
    Ok(())
}

fn write_radio_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    write_moveable_trailer(w, spec)?;
    let Some(dev) = &spec.radio_device_data else {
        // Default/fresh radios omit DeviceData so `Radio.load` preserves script radio/TV settings.
        w.write_bool(false);
        return Ok(());
    };
    for stat in [
        dev.base_volume_range,
        dev.device_volume,
        dev.power_delta,
        dev.use_delta,
    ] {
        require(stat.is_finite(), "radio stat")?;
    }
    check_limit("radio presets", dev.presets.len(), MAX_RADIO_PRESETS)?;
    w.write_bool(true);
    w.write_pz_string_i16(&dev.device_name)?;
    w.write_bool(dev.two_way);
    w.write_i32_be(dev.transmit_range);
    w.write_i32_be(dev.mic_range);
    w.write_bool(dev.mic_muted);
    w.write_f32_be(dev.base_volume_range);
    w.write_f32_be(dev.device_volume);
    w.write_bool(dev.is_portable);
    w.write_bool(dev.is_television);
    w.write_bool(dev.is_high_tier);
    w.write_bool(dev.is_turned_on);
    w.write_i32_be(dev.channel);
    w.write_i32_be(dev.min_channel);
    w.write_i32_be(dev.max_channel);
    w.write_bool(dev.is_battery_powered);
    w.write_bool(dev.has_battery);
    w.write_f32_be(dev.power_delta);
    w.write_f32_be(dev.use_delta);
    w.write_i32_be(dev.headphone_type);
    if let Some(max_presets) = dev.max_presets {
        w.write_bool(true);
        w.write_i32_be(max_presets);
        w.write_i32_be(dev.presets.len() as i32);
        for (name, freq) in &dev.presets {
            w.write_pz_string_i16(name)?;
            w.write_i32_be(*freq);
        }
    } else {
        w.write_bool(false);
    }
    w.write_i16_be(dev.media_index);
    w.write_i8(dev.media_type);
    if let Some(media_item) = &dev.media_item {
        w.write_bool(true);
        w.write_pz_string_i16(media_item)?;
    } else {
        w.write_bool(false);
    }
    w.write_bool(dev.no_transmit);
    Ok(())
}

fn write_map_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    check_limit("map fonts", spec.map_fonts.len(), usize::from(u8::MAX))?;
    check_limit("map symbols", spec.map_symbols.len(), MAX_MAP_SYMBOLS)?;

    let map_id = spec
        .map_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_MAP_ID);
    w.write_pz_string_i16(map_id)?;
    // WorldMapSymbols.save v2: i16(2), u8(fontCount), str[fontCount], i32(symbolCount), symbol[]
    w.write_i16_be(2);
    w.write_u8(spec.map_fonts.len() as u8);
    for font in &spec.map_fonts {
        w.write_pz_string_i16(font)?;
    }
    w.write_i32_be(spec.map_symbols.len() as i32);
    for sym in &spec.map_symbols {
        for val in [
            sym.x,
            sym.y,
            sym.anchor_x,
            sym.anchor_y,
            sym.scale,
            sym.rotation,
        ] {
            require(val.is_finite(), "map symbol float")?;
        }
        let mut flags = 0u8;
        if sym.match_perspective {
            flags |= 0x01;
        }
        if sym.apply_zoom {
            flags |= 0x02;
        }
        if let Some(min_z) = sym.min_zoom {
            require(min_z.is_finite(), "map symbol min_zoom")?;
            flags |= 0x04;
        }
        if let Some(max_z) = sym.max_zoom {
            require(max_z.is_finite(), "map symbol max_zoom")?;
            flags |= 0x08;
        }
        match &sym.kind {
            MapSymbolKind::Text { .. } => w.write_i8(0),
            MapSymbolKind::Texture { .. } => w.write_i8(1),
        }
        w.write_f32_be(sym.x);
        w.write_f32_be(sym.y);
        w.write_f32_be(sym.anchor_x);
        w.write_f32_be(sym.anchor_y);
        w.write_f32_be(sym.scale);
        w.write_f32_be(sym.rotation);
        w.write_bytes(&sym.rgba);
        w.write_bool(sym.collide);
        w.write_u8(flags);
        if let Some(min_z) = sym.min_zoom {
            w.write_f32_be(min_z);
        }
        if let Some(max_z) = sym.max_zoom {
            w.write_f32_be(max_z);
        }
        match &sym.kind {
            MapSymbolKind::Text {
                text,
                translated,
                font_index,
            } => {
                require(
                    usize::from(*font_index) < spec.map_fonts.len(),
                    "map symbol font index",
                )?;
                w.write_pz_string_i16(text)?;
                w.write_bool(*translated);
                w.write_u8(*font_index);
            }
            MapSymbolKind::Texture { symbol_id } => {
                w.write_pz_string_i16(symbol_id)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PacketReader;
    use crate::packets::{
        AddInventoryItemToContainerPacket, ContainerId, InventoryItem, PacketDecode,
    };

    #[test]
    fn only_a_known_empty_blowtorch_encodes_an_explicit_zero() {
        let mut spec = ItemWireSpec {
            class: WireItemClass::Drainable,
            full_type: Some("Base.BlowTorch".into()),
            remaining_uses: Some(0),
            ..ItemWireSpec::default()
        };
        let empty = encode_inventory_item(&spec).unwrap();
        assert_eq!(&empty[8..12], &[0; 4]);
        spec.remaining_uses = Some(1);
        assert_eq!(encode_inventory_item(&spec).unwrap().len() + 4, empty.len());
        spec.remaining_uses = Some(0);
        spec.full_type = Some("Base.GLue".into());
        assert!(encode_inventory_item(&spec).is_err());
    }

    fn non_animal_classes() -> [WireItemClass; 15] {
        [
            WireItemClass::Normal,
            WireItemClass::Weapon,
            WireItemClass::WeaponPart,
            WireItemClass::Food,
            WireItemClass::Clothing,
            WireItemClass::Drainable,
            WireItemClass::Literature,
            WireItemClass::Container,
            WireItemClass::Key,
            WireItemClass::KeyRing,
            WireItemClass::AlarmClock,
            WireItemClass::AlarmClockClothing,
            WireItemClass::Radio,
            WireItemClass::Moveable,
            WireItemClass::Map,
        ]
    }

    fn sample_spec(class: WireItemClass, idx: usize) -> ItemWireSpec {
        let mut spec = ItemWireSpec {
            item_id: (idx as i32) + 100,
            registry_id: idx as i16,
            class,
            full_type: Some(format!("Base.Sample{idx}")),
            condition: 10,
            condition_max: 10,
            ..ItemWireSpec::default()
        };
        match class {
            WireItemClass::Weapon => {
                spec.min_damage = 0.6;
                spec.max_damage = 1.2;
                spec.max_range = 1.25;
                spec.min_angle = 0.72;
            }
            WireItemClass::Food => {
                spec.hunger_change = -16.0;
                spec.thirst_change = -7.0;
                spec.calories = 95.0;
                spec.proteins = 0.47;
                spec.lipids = 0.31;
                spec.carbohydrates = 25.13;
                spec.days_fresh = 5;
                spec.days_totally_rotten = 8;
            }
            WireItemClass::Clothing | WireItemClass::AlarmClockClothing => {
                spec.body_location = Some("base:pants".into());
                spec.clothing_item = Some("Trousers_Denim".into());
            }
            WireItemClass::Drainable => {
                spec.use_delta = 0.1;
            }
            WireItemClass::Literature => {
                spec.num_pages = 220;
            }
            WireItemClass::Container => {
                spec.capacity = 18;
                spec.weight_reduction = 65;
                spec.body_location = Some("base:back".into());
                spec.clothing_item = Some("Bag_DuffelBag".into());
            }
            WireItemClass::Moveable => {
                spec.world_sprite = Some("appliances_television_01_4".into());
            }
            WireItemClass::Radio => {
                spec.world_sprite = Some("appliances_radio_01_8".into());
            }
            WireItemClass::Map => {
                spec.map_id = Some("MuldraughMap".into());
            }
            WireItemClass::Normal
            | WireItemClass::WeaponPart
            | WireItemClass::Key
            | WireItemClass::KeyRing
            | WireItemClass::AlarmClock
            | WireItemClass::Animal => {}
        }
        spec
    }

    #[test]
    fn encodes_all_fifteen_non_animal_classes_and_rejects_animal_without_blob() {
        for (idx, class) in non_animal_classes().into_iter().enumerate() {
            let spec = sample_spec(class, idx);
            let blob = encode_inventory_item(&spec).unwrap();
            assert!(blob.len() >= 12, "{class:?} blob too short: {}", blob.len());
            assert_eq!(&blob[0..2], &spec.registry_id.to_be_bytes());
            assert_eq!(blob[2], 0xff);
            assert_eq!(&blob[3..7], &spec.item_id.to_be_bytes());
            assert_ne!(blob[7] & 0x40, 0, "{class:?} must set bh1 0x40");
            assert_eq!(
                blob[7] & 0x08,
                0,
                "{class:?} must omit H 0x08 ItemVisual by default"
            );
            assert!(
                blob.windows(4)
                    .any(|w| w == MANDATORY_ITEM_BH2.to_be_bytes()),
                "{class:?} missing E 0x0200_0000"
            );

            let item = InventoryItem::from_wire_spec(&spec).unwrap();
            let packet = AddInventoryItemToContainerPacket {
                container: Some(ContainerId::PlayerInventory(0)),
                items: vec![item],
            };
            let frame = packet.encode().unwrap();
            assert_eq!(frame.id.0, 125);
            let blob_len = u32::from_be_bytes(frame.payload[9..13].try_into().unwrap()) as usize;
            assert_eq!(blob_len, blob.len(), "{class:?} 0x007D length mismatch");
            let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
            assert_eq!(
                decoded, packet,
                "{class:?} 0x007D decode roundtrip mismatch"
            );
        }

        // Animal without extra_data (or with <259B extra_data) must return typed error.
        assert!(
            encode_inventory_item(&ItemWireSpec {
                class: WireItemClass::Animal,
                ..ItemWireSpec::default()
            })
            .is_err()
        );
        assert!(
            encode_inventory_item(&ItemWireSpec {
                class: WireItemClass::Animal,
                extra_data: Some(vec![0u8; 258]),
                ..ItemWireSpec::default()
            })
            .is_err()
        );
        let mut valid_animal = vec![0u8; 267];
        valid_animal[7] = 0x40;
        valid_animal[8..12].copy_from_slice(&MANDATORY_ITEM_BH2.to_be_bytes());
        let encoded_animal = encode_inventory_item(&ItemWireSpec {
            item_id: 77,
            registry_id: 12,
            class: WireItemClass::Animal,
            extra_data: Some(valid_animal),
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(encoded_animal.len(), 267);
        assert_eq!(&encoded_animal[0..2], &12i16.to_be_bytes());
        assert_eq!(&encoded_animal[3..7], &77i32.to_be_bytes());
    }

    #[test]
    fn clothing_and_wearable_container_omit_item_visual_by_default_and_tint_safely() {
        for class in [
            WireItemClass::Clothing,
            WireItemClass::AlarmClockClothing,
            WireItemClass::Container,
        ] {
            let default_spec = ItemWireSpec {
                item_id: 10,
                registry_id: 5,
                class,
                full_type: Some("Base.Shirt_HawaiianTINT".into()),
                body_location: Some("base:shirt".into()),
                clothing_item: Some("Shirt_HawaiianTINT".into()),
                ..ItemWireSpec::default()
            };
            let default_blob = encode_inventory_item(&default_spec).unwrap();
            assert_eq!(default_blob[7], 0x40, "{class:?} default must omit H 0x08");
            if class == WireItemClass::Clothing {
                // 12B base header + 1B clothing mask 0x00 (no redundant 0x10 wetCooldown).
                assert_eq!(default_blob.len(), 13);
                assert_eq!(default_blob[12], 0x00);
            }

            let tinted_spec = ItemWireSpec {
                visual_tint: Some([200, 120, 40]),
                ..default_spec
            };
            let tinted_blob = encode_inventory_item(&tinted_spec).unwrap();
            assert_eq!(tinted_blob[7], 0x48, "{class:?} tinted must set H 0x08");
            let mut r = PacketReader::new(&tinted_blob[8..]);
            assert_eq!(r.read_u8().unwrap(), 0x01); // tint mask MUST be non-zero 0x01
            assert_eq!(r.read_pz_string_i16().unwrap(), "Base.Shirt_HawaiianTINT");
            assert_eq!(r.read_pz_string_i16().unwrap(), "");
            assert_eq!(r.read_pz_string_i16().unwrap(), "Shirt_HawaiianTINT");
            assert_eq!(r.read_bytes_exact(3).unwrap(), &[200, 120, 40]);
            assert_eq!(r.read_bytes_exact(6).unwrap(), &[0u8; 6]);
            assert_eq!(r.read_u32_be().unwrap(), MANDATORY_ITEM_BH2);
        }
    }

    #[test]
    fn keyring_emits_zero_byte_tail_and_no_item_visual() {
        let blob = encode_inventory_item(&ItemWireSpec {
            item_id: 21,
            registry_id: 3,
            class: WireItemClass::KeyRing,
            body_location: Some("base:keyring".into()),
            clothing_item: Some("KeyRing".into()),
            visual_tint: Some([255, 255, 255]),
            capacity: 5,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(
            blob,
            [0, 3, 0xff, 0, 0, 0, 21, 0x40, 0x02, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn map_trailer_writes_fonts_before_symbols_and_falls_back_from_empty_id() {
        let blob = encode_inventory_item(&ItemWireSpec {
            item_id: 49,
            registry_id: 13,
            class: WireItemClass::Map,
            map_id: Some(String::new()),
            map_fonts: vec!["text-note".into(), "handwritten".into()],
            map_symbols: vec![
                MapSymbolSpec {
                    x: 100.0,
                    y: 200.0,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    scale: 1.0,
                    rotation: 0.25,
                    rgba: [255, 0, 0, 255],
                    collide: false,
                    match_perspective: true,
                    apply_zoom: false,
                    min_zoom: Some(2.0),
                    max_zoom: Some(18.0),
                    kind: MapSymbolKind::Text {
                        text: "Safehouse".into(),
                        translated: false,
                        font_index: 1,
                    },
                },
                MapSymbolSpec {
                    x: 120.0,
                    y: 210.0,
                    anchor_x: 0.5,
                    anchor_y: 0.5,
                    scale: 1.5,
                    rotation: 0.0,
                    rgba: [0, 255, 0, 255],
                    collide: true,
                    match_perspective: false,
                    apply_zoom: true,
                    min_zoom: None,
                    max_zoom: None,
                    kind: MapSymbolKind::Texture {
                        symbol_id: "Cross".into(),
                    },
                },
            ],
            ..ItemWireSpec::default()
        })
        .unwrap();

        let mut r = PacketReader::new(&blob[12..]);
        assert_eq!(r.read_pz_string_i16().unwrap(), DEFAULT_MAP_ID);
        assert_eq!(r.read_i16_be().unwrap(), 2); // symbolsVersion
        assert_eq!(r.read_u8().unwrap(), 2); // fontCount BEFORE symbolCount!
        assert_eq!(r.read_pz_string_i16().unwrap(), "text-note");
        assert_eq!(r.read_pz_string_i16().unwrap(), "handwritten");
        assert_eq!(r.read_i32_be().unwrap(), 2); // symbolCount
        // Symbol 0: Text
        assert_eq!(r.read_i8().unwrap(), 0);
        assert_eq!(r.read_f32_be().unwrap(), 100.0);
        assert_eq!(r.read_f32_be().unwrap(), 200.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.5);
        assert_eq!(r.read_f32_be().unwrap(), 0.5);
        assert_eq!(r.read_f32_be().unwrap(), 1.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.25);
        assert_eq!(r.read_bytes_exact(4).unwrap(), &[255, 0, 0, 255]);
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_u8().unwrap(), 0x01 | 0x04 | 0x08);
        assert_eq!(r.read_f32_be().unwrap(), 2.0);
        assert_eq!(r.read_f32_be().unwrap(), 18.0);
        assert_eq!(r.read_pz_string_i16().unwrap(), "Safehouse");
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_u8().unwrap(), 1);
        // Symbol 1: Texture
        assert_eq!(r.read_i8().unwrap(), 1);
        for expected in [120.0, 210.0, 0.5, 0.5, 1.5, 0.0] {
            assert_eq!(r.read_f32_be().unwrap(), expected);
        }
        assert_eq!(r.read_bytes_exact(4).unwrap(), &[0, 255, 0, 255]);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_u8().unwrap(), 0x02);
        assert_eq!(r.read_pz_string_i16().unwrap(), "Cross");
        r.ensure_eof().unwrap();
    }

    #[test]
    fn extra_data_applies_known_binding_to_nested_references() {
        // A base item with a 2-byte opaque byteData field and one ingredient of its own type.
        let raw = crate::tests::hex("0003ff000000014000000030000000020003000000010003");
        let blob = encode_inventory_item(&ItemWireSpec {
            item_id: 9,
            registry_id: 7,
            extra_data: Some(raw),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            blob,
            crate::tests::hex("0007ff000000094000000030000000020003000000010007")
        );
        // Old weapon saves can append parts as dictionary IDs alone.
        let legacy = crate::tests::hex("0001ff000000070002000000010002");
        let migrated = remap_item_registry(&legacy, |id| match id {
            1 => Some((10, WireItemClass::Weapon)),
            2 => Some((20, WireItemClass::WeaponPart)),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            migrated,
            crate::tests::hex("000aff000000070002000000010014")
        );
    }

    #[test]
    fn dictionary_remap_traverses_bags_ingredients_and_unframed_parts() {
        use WireItemClass::*;
        let weapon = crate::tests::hex(
            "0002ff0000001140000000200000000200030004000004013f800000020005ff00000012000006ff000000130407",
        );
        let mut bag = crate::tests::hex("0001ff0000001000000000070000000a000362616701000100000002");
        bag.extend((weapon.len() as i32).to_be_bytes());
        bag.extend(&weapon);
        bag.extend(crate::tests::hex("000000220000000014"));
        let resolve = |old| {
            Some((
                old + 20,
                match old {
                    1 => Container,
                    2 => Weapon,
                    3 | 4 => Food,
                    5 | 6 => WeaponPart,
                    _ => return None,
                },
            ))
        };
        let result = remap_item_registry(&bag, resolve).unwrap();
        let mut expected = bag.clone();
        for i in [1, 33, 49, 51, 62, 70] {
            expected[i] += 20;
        }
        assert_eq!(result, expected);
        for n in 0..bag.len() {
            assert!(
                remap_item_registry(&bag[..n], resolve).is_err(),
                "prefix {n}"
            );
        }
        assert!(remap_item_registry(&bag, |id| if id == 6 { None } else { resolve(id) }).is_err());
        assert!(
            remap_item_registry(&bag, |id| if id == 6 {
                Some((9, Food))
            } else {
                resolve(id)
            })
            .is_err()
        );
        assert!(
            encode_inventory_item(&ItemWireSpec {
                registry_id: 21,
                class: Container,
                extra_data: Some(bag.clone()),
                ..Default::default()
            })
            .is_err()
        );
        for _ in 0..9 {
            let mut outer =
                crate::tests::hex("0001ff0000001000000000070000000a000362616701000100000001");
            outer.extend((bag.len() as i32).to_be_bytes());
            outer.extend(bag);
            outer.extend([0; 5]);
            bag = outer;
        }
        assert!(remap_item_registry(&bag, resolve).is_err());
    }

    #[test]
    fn base_header_clamps_condition_to_i8_max_accepts_8b_extra_data_and_omits_wet_cooldown() {
        // Normal item is exact 12B (no wetCooldown 0x0000_2000).
        let normal = encode_inventory_item(&ItemWireSpec {
            item_id: 42,
            registry_id: 7,
            class: WireItemClass::Normal,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(
            normal,
            [0, 7, 0xff, 0, 0, 0, 42, 0x40, 0x02, 0x00, 0x00, 0x00]
        );

        // Condition max clamped to signed i8::MAX (127), never 255.
        let clamped_max = encode_inventory_item(&ItemWireSpec {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            condition: 200,
            condition_max: 255,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(clamped_max[7], 0x40); // 200 clamped to 127 == cond_max (127) -> omitted!

        let damaged = encode_inventory_item(&ItemWireSpec {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            condition: 126,
            condition_max: 255,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(damaged[7], 0x44);
        assert_eq!(damaged[8], 126);

        // extra_data accepts minimum valid 8-byte raw blob (H=0x00, empty tail) and rejects 7-byte.
        let raw_8b = vec![0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x05, 0x00];
        let patched = encode_inventory_item(&ItemWireSpec {
            item_id: 99,
            registry_id: 4360,
            class: WireItemClass::Normal,
            extra_data: Some(raw_8b),
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(patched.len(), 8);
        assert_eq!(&patched[0..2], &4360i16.to_be_bytes());
        assert_eq!(&patched[3..7], &99i32.to_be_bytes());
        assert_eq!(patched[7], 0x00);

        let item = InventoryItem::from_wire_spec(&ItemWireSpec {
            item_id: 99,
            registry_id: 4360,
            class: WireItemClass::Normal,
            extra_data: Some(patched),
            ..ItemWireSpec::default()
        })
        .unwrap();
        let pkt = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![item],
        };
        let decoded =
            AddInventoryItemToContainerPacket::decode(&pkt.encode().unwrap().payload).unwrap();
        assert_eq!(decoded, pkt);

        assert!(
            encode_inventory_item(&ItemWireSpec {
                extra_data: Some(vec![0u8; 7]),
                ..ItemWireSpec::default()
            })
            .is_err()
        );
    }

    #[test]
    fn encodes_weapon_food_radio_literature_drainable_weaponpart_key_and_moveable_accurately() {
        // Weapon: all 15 HandWeapon fields + E 0x0002_0000 current_ammo.
        let gun = encode_inventory_item(&ItemWireSpec {
            item_id: 1,
            registry_id: 2,
            class: WireItemClass::Weapon,
            current_ammo: 12,
            max_range: 15.0,
            min_range_ranged: 0.75,
            clip_size: 15,
            min_damage: 0.6,
            max_damage: 1.0,
            recoil_delay: 12,
            aiming_time: 25,
            reload_time: 30,
            hit_chance: 50,
            min_angle: 0.95,
            max_angle: 1.1,
            fire_mode: Some("Single".into()),
            cyclic_rate_multiplier: 1.2,
            min_sight_range: 3.0,
            max_sight_range: 9.0,
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&gun[8..]);
        assert_eq!(
            r.read_u32_be().unwrap(),
            MANDATORY_ITEM_BH2 | ITEM_BH2_CURRENT_AMMO
        );
        assert_eq!(r.read_i32_be().unwrap(), 12);
        let wmask = r.read_u32_be().unwrap();
        assert_eq!(wmask, 0x0182_1BFF);
        assert_eq!(r.read_f32_be().unwrap(), 15.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.75);
        assert_eq!(r.read_i32_be().unwrap(), 15);
        assert_eq!(r.read_f32_be().unwrap(), 0.6);
        assert_eq!(r.read_f32_be().unwrap(), 1.0);
        assert_eq!(r.read_i32_be().unwrap(), 12);
        assert_eq!(r.read_i32_be().unwrap(), 25);
        assert_eq!(r.read_i32_be().unwrap(), 30);
        assert_eq!(r.read_i32_be().unwrap(), 50);
        assert_eq!(r.read_f32_be().unwrap(), 0.95);
        assert_eq!(r.read_pz_string_i16().unwrap(), "Single");
        assert_eq!(r.read_f32_be().unwrap(), 1.2);
        assert_eq!(r.read_f32_be().unwrap(), 1.1);
        assert_eq!(r.read_f32_be().unwrap(), 3.0);
        assert_eq!(r.read_f32_be().unwrap(), 9.0);
        r.ensure_eof().unwrap();

        // Food: macros, mood, cookable/dangerous, scaled stress/endurance, lastAged=-1.0, no G 0x0010_0000.
        let steak = encode_inventory_item(&ItemWireSpec {
            item_id: 2,
            registry_id: 3,
            class: WireItemClass::Food,
            calories: 220.0,
            proteins: 31.5,
            lipids: 9.25,
            carbohydrates: 1.5,
            hunger_change: -40.0,
            thirst_change: -5.0,
            unhappy_change: 20.0,
            boredom_change: -5.0,
            is_cookable: true,
            dangerous_uncooked: true,
            days_fresh: 2,
            days_totally_rotten: 4,
            pain_reduction: 7.0,
            flu_reduction: 5,
            food_sickness_change: 28,
            fatigue_change: -15.0,
            endurance_change: 2.0,
            stress_change: -10.0,
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&steak[12..]);
        assert_eq!(r.read_f32_be().unwrap(), 0.0); // age
        assert_eq!(r.read_f32_be().unwrap(), -1.0); // lastAged != 0.0
        assert_eq!(r.read_u8().unwrap(), 0x7F); // all F bits (0x01|0x02|0x04|0x08|0x10|0x20|0x40)
        assert_eq!(r.read_f32_be().unwrap(), 220.0);
        assert_eq!(r.read_f32_be().unwrap(), 31.5);
        assert_eq!(r.read_f32_be().unwrap(), 9.25);
        assert_eq!(r.read_f32_be().unwrap(), 1.5);
        assert_eq!(r.read_f32_be().unwrap(), -0.4);
        assert_eq!(r.read_f32_be().unwrap(), -0.4);
        assert_eq!(r.read_f32_be().unwrap(), 20.0);
        assert_eq!(r.read_f32_be().unwrap(), -5.0);
        assert_eq!(r.read_f32_be().unwrap(), -0.05);
        let gmask = r.read_u32_be().unwrap();
        assert_eq!(
            gmask & 0x0010_0000,
            0,
            "must omit lastFrozenUpdate when zero"
        );
        assert_eq!(gmask, 0x1300_F860);
        assert_eq!(r.read_i32_be().unwrap(), 2);
        assert_eq!(r.read_i32_be().unwrap(), 4);
        assert_eq!(r.read_f32_be().unwrap(), 7.0);
        assert_eq!(r.read_i32_be().unwrap(), 5);
        assert_eq!(r.read_i32_be().unwrap(), 28);
        assert_eq!(r.read_f32_be().unwrap(), -15.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.02);
        assert_eq!(r.read_f32_be().unwrap(), -0.1);
        r.ensure_eof().unwrap();

        // Radio: default emits has_device_data = 0; explicit emits exact mediaType: i8 tail.
        let radio_default = encode_inventory_item(&ItemWireSpec {
            item_id: 3,
            registry_id: 4,
            class: WireItemClass::Radio,
            world_sprite: Some("appliances_com_01_16".into()),
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&radio_default[12..]);
        assert_eq!(r.read_pz_string_i16().unwrap(), "appliances_com_01_16");
        assert!(!r.read_bool().unwrap()); // isLight
        assert!(!r.read_bool().unwrap()); // hasDeviceData = 0
        r.ensure_eof().unwrap();

        let radio_custom = encode_inventory_item(&ItemWireSpec {
            item_id: 4,
            registry_id: 4,
            class: WireItemClass::Radio,
            world_sprite: Some("appliances_television_01_4".into()),
            radio_device_data: Some(RadioDeviceDataSpec {
                device_name: "TvWideScreen".into(),
                two_way: false,
                transmit_range: 0,
                mic_range: 0,
                mic_muted: false,
                base_volume_range: 15.0,
                device_volume: 0.8,
                is_portable: false,
                is_television: true,
                is_high_tier: true,
                is_turned_on: true,
                channel: 200_000,
                min_channel: 200_000,
                max_channel: 1_000_000,
                is_battery_powered: false,
                has_battery: false,
                power_delta: 0.0,
                use_delta: 0.001,
                headphone_type: -1,
                max_presets: Some(10),
                presets: vec![("Life & Living".into(), 203_200)],
                media_index: 5,
                media_type: 1, // VHS
                media_item: Some("Base.VHS_Retail".into()),
                no_transmit: true,
            }),
            ..ItemWireSpec::default()
        })
        .unwrap();
        let tail_start = radio_custom.len() - (2 + 1 + 1 + 2 + "Base.VHS_Retail".len() + 1);
        let mut r = PacketReader::new(&radio_custom[tail_start..]);
        assert_eq!(r.read_i16_be().unwrap(), 5);
        assert_eq!(r.read_i8().unwrap(), 1);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_pz_string_i16().unwrap(), "Base.VHS_Retail");
        assert!(r.read_bool().unwrap());
        r.ensure_eof().unwrap();

        // Literature: all 3 page widths + canBeWrite + learnedRecipes.
        let lit_small = encode_inventory_item(&ItemWireSpec {
            item_id: 5,
            registry_id: 6,
            class: WireItemClass::Literature,
            num_pages: 50,
            can_be_write: true,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(&lit_small[12..], &[0x00, 0x11, 50]);

        let lit_med = encode_inventory_item(&ItemWireSpec {
            item_id: 6,
            registry_id: 6,
            class: WireItemClass::Literature,
            num_pages: 220,
            learned_recipes: vec!["MakeCake".into()],
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&lit_med[12..]);
        assert_eq!(r.read_u16_be().unwrap(), 0x0083);
        assert_eq!(r.read_i16_be().unwrap(), 220);
        assert_eq!(r.read_u16_be().unwrap(), 1);
        assert_eq!(r.read_pz_string_i16().unwrap(), "MakeCake");
        r.ensure_eof().unwrap();

        let lit_large = encode_inventory_item(&ItemWireSpec {
            item_id: 7,
            registry_id: 6,
            class: WireItemClass::Literature,
            num_pages: 40_000,
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&lit_large[12..]);
        assert_eq!(r.read_u16_be().unwrap(), 0x0005);
        assert_eq!(r.read_i32_be().unwrap(), 40_000);
        r.ensure_eof().unwrap();

        // Drainable & WeaponPart: floor(), omit H 0x01 when 1, default 0.03125 -> 32 uses.
        let drain_default = encode_inventory_item(&ItemWireSpec {
            item_id: 8,
            registry_id: 7,
            class: WireItemClass::Drainable,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(drain_default[7], 0x41);
        assert_eq!(&drain_default[8..12], &32i32.to_be_bytes());

        let drain_floor = encode_inventory_item(&ItemWireSpec {
            item_id: 9,
            registry_id: 7,
            class: WireItemClass::Drainable,
            use_delta: 0.35, // 1/0.35 = 2.857 -> floor = 2 (round would give 3!)
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(drain_floor[7], 0x41);
        assert_eq!(&drain_floor[8..12], &2i32.to_be_bytes());

        let drain_one = encode_inventory_item(&ItemWireSpec {
            item_id: 10,
            registry_id: 7,
            class: WireItemClass::Drainable,
            use_delta: 1.0,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(drain_one[7], 0x40); // omitted when uses == 1

        let gun_light = encode_inventory_item(&ItemWireSpec {
            item_id: 11,
            registry_id: 8,
            class: WireItemClass::WeaponPart,
            use_delta: 0.001, // (1.0_f32 / 0.001_f32).floor() == 999 matching Java getMaxUses()
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(gun_light[7], 0x41);
        assert_eq!(&gun_light[8..12], &999i32.to_be_bytes());

        // Key: key_id + number_of_key (Base.Padlock = 2).
        let padlock = encode_inventory_item(&ItemWireSpec {
            item_id: 12,
            registry_id: 9,
            class: WireItemClass::Key,
            key_id: 555,
            number_of_key: 2,
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&padlock[12..]);
        assert_eq!(r.read_i32_be().unwrap(), 555);
        assert_eq!(r.read_u8().unwrap(), 2);
        r.ensure_eof().unwrap();

        // Moveable with lamp light block.
        let lamp = encode_inventory_item(&ItemWireSpec {
            item_id: 13,
            registry_id: 10,
            class: WireItemClass::Moveable,
            world_sprite: Some("lighting_indoor_01_2".into()),
            moveable_light: Some(MoveableLightSpec {
                use_battery: true,
                has_battery: true,
                bulb_item: Some("Base.LightBulb".into()),
                power: 1.0,
                delta: 0.0005,
                r: 1.0,
                g: 0.9,
                b: 0.8,
            }),
            ..ItemWireSpec::default()
        })
        .unwrap();
        let mut r = PacketReader::new(&lamp[12..]);
        assert_eq!(r.read_pz_string_i16().unwrap(), "lighting_indoor_01_2");
        assert!(r.read_bool().unwrap());
        assert!(r.read_bool().unwrap());
        assert!(r.read_bool().unwrap());
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_pz_string_i16().unwrap(), "Base.LightBulb");
        assert_eq!(r.read_f32_be().unwrap(), 1.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.0005);
        assert_eq!(r.read_f32_be().unwrap(), 1.0);
        assert_eq!(r.read_f32_be().unwrap(), 0.9);
        assert_eq!(r.read_f32_be().unwrap(), 0.8);
        r.ensure_eof().unwrap();
    }
}
