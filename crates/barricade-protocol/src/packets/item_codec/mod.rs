//! Universal Build `42.23.0` (`WorldVersion 253`) `InventoryItem` wire encoder.
//!
//! Pure data module with zero I/O and zero dependency on `barricade-formats`. Callers map
//! script definitions into [`ItemWireSpec`] and encode blobs for `0x007D`
//! (`AddInventoryItemToContainer`).

use super::{AlarmClockState, ItemVisual, MAX_ITEM_BLOB_BYTES, chunks::read_table, require};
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

/// Non-default food state shared by stored item saves and live item stats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FoodThermal {
    pub heat: f32,
    pub cooking_time: f32,
    pub cooked: bool,
    pub burnt: bool,
}
impl Default for FoodThermal {
    fn default() -> Self {
        Self {
            heat: 1.0,
            cooking_time: 0.0,
            cooked: false,
            burnt: false,
        }
    }
}
impl FoodThermal {
    pub fn valid(self) -> bool {
        (0.0..=10.0).contains(&self.heat)
            && (0.0..=1_000_000.0).contains(&self.cooking_time)
            && !(self.cooked && self.burnt)
    }
}

mod hand_fields;
pub use hand_fields::WeaponWireState;

/// Cosmetic state captured from validated owned-item visuals; it never carries gameplay condition, ammo or contents.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ItemAppearanceWire {
    /// ItemVisual arrays in stock save order: blood, dirt, holes, basic, denim, leather.
    pub overlays: [[u8; 18]; 6],
    pub clothing_dirt: f32,
    pub clothing_blood: f32,
    pub weapon_blood: f32,
    pub custom_color: Option<[u8; 4]>,
}

impl ItemAppearanceWire {
    pub fn valid(self) -> bool {
        (0.0..=100.0).contains(&self.clothing_dirt)
            && (0.0..=100.0).contains(&self.clothing_blood)
            && (0.0..=1.0).contains(&self.weapon_blood)
    }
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
    pub thermal: FoodThermal,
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
    pub weapon_state: WeaponWireState,
    pub cyclic_rate_multiplier: f32,
    pub min_sight_range: f32,
    pub max_sight_range: f32,
    // Container fields
    /// Installed vehicle item: current contents and nominal maximum, independent of bag capacity.
    pub part_capacity: Option<(f32, i32)>,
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
    /// Optional base texture and texture choice indices in the B42 ItemVisual.
    pub visual_textures: [Option<u8>; 2],
    /// A concrete hue prevents item visuals from re-rolling on every deserialize.
    pub visual_hue: Option<f32>,
    pub appearance: ItemAppearanceWire,
    /// InventoryItem model and icon variant, independent of the clothing ItemVisual.
    pub model_index: Option<i32>,
    /// v253 alarm time and ringing state for clocks and watches.
    pub alarm: AlarmClockState,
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
            thermal: FoodThermal::default(),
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
            weapon_state: Default::default(),
            cyclic_rate_multiplier: 0.0,
            min_sight_range: 2.0,
            max_sight_range: 6.0,
            part_capacity: None,
            capacity: 0,
            weight_reduction: 0,
            contents: Vec::new(),
            num_pages: 0,
            can_be_write: false,
            learned_recipes: Vec::new(),
            body_location: None,
            clothing_item: None,
            visual_tint: None,
            visual_textures: [None; 2],
            visual_hue: None,
            appearance: Default::default(),
            model_index: None,
            alarm: AlarmClockState::default(),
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

    require(spec.appearance.valid(), "item cosmetic state")?;
    let uses = drainable_uses(spec)?;
    // Java `InventoryItem.load` reads condition as signed `i8`; clamp to 127 so values never
    // sign-extend negative and break the item.
    let cond_max = spec.condition_max.clamp(1, i32::from(i8::MAX)) as u8;
    let clamped_cond = spec.condition.min(u16::from(cond_max)) as u8;
    let condition_byte = (clamped_cond != cond_max).then_some(clamped_cond);

    // Emit H 0x08 (ItemVisual) ONLY when an explicit RGB tint is provided, preventing the
    // `ItemVisual(mask = 0x00)` NPE inside `InventoryItem.synchWithVisual` on 114 vanilla items.
    // Stock InventoryItem.synchWithVisual expects a tint. White preserves the selected texture.
    let tint = spec.visual_tint.or_else(|| {
        (spec.visual_textures.iter().any(Option::is_some)
            || spec.visual_hue.is_some()
            || spec.appearance.overlays.iter().flatten().any(|v| *v != 0))
        .then_some([255; 3])
    });
    let visual_tint = match spec.class {
        WireItemClass::Clothing | WireItemClass::AlarmClockClothing => tint,
        WireItemClass::Container
            if spec.body_location.is_some() || spec.clothing_item.is_some() =>
        {
            tint
        }
        _ => None,
    };

    let mut bh1: u8 = 0x40;
    let color = spec.appearance.custom_color;
    if let Some(rgba) = color {
        bh1 |= 0x02;
        if rgba != [255; 4] {
            bh1 |= 0x10;
        }
    }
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
    if let Some((amount, max)) = spec.part_capacity {
        require(
            max > 0 && (0.0..=max as f32).contains(&amount),
            "vehicle item capacity",
        )?;
        bh1 |= 0x20;
        bh2 |= 0x0020_0000;
    }
    if color.is_some_and(|rgba| rgba[..3] != [255; 3]) {
        bh2 |= 0x800;
    }
    if spec.current_ammo != 0 {
        bh2 |= ITEM_BH2_CURRENT_AMMO;
    }
    if let Some(index) = spec.model_index {
        require(index >= 0, "item model index")?;
        bh2 |= 0x2000_0000;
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

    if bh1 & 0x10 != 0
        && let Some(rgba) = color
    {
        w.write_bytes(&rgba);
    }
    if let Some((amount, _)) = spec.part_capacity {
        w.write_f32_be(amount);
    }
    w.write_u32_be(bh2);
    if bh2 & 0x800 != 0
        && let Some(rgba) = color
    {
        w.write_bytes(&rgba[..3]);
    }
    if spec.current_ammo != 0 {
        w.write_i32_be(spec.current_ammo);
    }
    if let Some((_, max)) = spec.part_capacity {
        w.write_i32_be(max);
    }
    if let Some(index) = spec.model_index {
        w.write_i32_be(index);
    }

    match spec.class {
        WireItemClass::Normal
        | WireItemClass::Drainable
        | WireItemClass::WeaponPart
        | WireItemClass::KeyRing => {}
        WireItemClass::Weapon => write_weapon_trailer(&mut w, spec)?,
        WireItemClass::Food => write_food_trailer(&mut w, spec)?,
        WireItemClass::Clothing => write_clothing_trailer(&mut w, spec.appearance),
        WireItemClass::Literature => write_literature_trailer(&mut w, spec)?,
        WireItemClass::Container => write_container_trailer(&mut w, spec)?,
        WireItemClass::Key => write_key_trailer(&mut w, spec),
        WireItemClass::AlarmClock => spec.alarm.write(&mut w)?,
        WireItemClass::AlarmClockClothing => {
            write_clothing_trailer(&mut w, spec.appearance);
            spec.alarm.write(&mut w)?;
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
        // Stock torch and vehicle batteries keep the item when depleted. The
        // latter have UseDelta=.00001, hence up to 100,000 actual uses.
        let valid = match (spec.class, spec.full_type.as_deref()) {
            (WireItemClass::Drainable, Some("Base.BlowTorch")) => (0..=10_000).contains(&uses),
            (
                WireItemClass::Drainable,
                Some("Base.CarBattery1" | "Base.CarBattery2" | "Base.CarBattery3"),
            ) => (0..=100_000).contains(&uses),
            _ => (1..=10_000).contains(&uses),
        };
        require(valid, "drainable remaining uses")?;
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
    let [base, choice] = spec.visual_textures;
    w.write_u8(
        1 | (u8::from(base.is_some()) << 1)
            | (u8::from(choice.is_some()) << 2)
            | (u8::from(spec.visual_hue.is_some()) << 3),
    );
    w.write_pz_string_i16(full_type)?;
    w.write_pz_string_i16("")?; // alternate_model
    w.write_pz_string_i16(clothing_item)?;
    w.write_bytes(&rgb);
    for index in spec.visual_textures.into_iter().flatten() {
        w.write_u8(index);
    }
    if let Some(hue) = spec.visual_hue {
        require(
            hue.is_finite() && (-1.0..=1.0).contains(&hue),
            "item visual hue",
        )?;
        w.write_f32_be(hue);
    }
    for arr in &spec.appearance.overlays {
        if arr.iter().all(|v| *v == 0) {
            w.write_u8(0);
        } else {
            w.write_u8(arr.len() as u8);
            w.write_bytes(arr);
        }
    }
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
    let mut weapon_bh = spec.weapon_state.header()?;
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
    if spec.appearance.weapon_blood != 0.0 {
        weapon_bh |= 0x0004_0000;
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
    spec.weapon_state.write_parts(w)?;
    if let Some(mode) = fire_mode {
        w.write_pz_string_i16(mode)?;
    }
    if weapon_bh & 0x0000_1000 != 0 {
        w.write_f32_be(spec.cyclic_rate_multiplier);
    }
    if weapon_bh & 0x0002_0000 != 0 {
        w.write_f32_be(spec.max_angle);
    }
    if weapon_bh & 0x0004_0000 != 0 {
        w.write_f32_be(spec.appearance.weapon_blood);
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

    let t = spec.thermal;
    require(t.valid(), "food temperature")?;
    let mut food_bh2 = u32::from(t.heat != 1.0)
        | (u32::from(t.cooking_time != 0.0) << 2)
        | (u32::from(t.cooked) << 3)
        | (u32::from(t.burnt) << 4);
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
        if t.heat != 1.0 {
            w.write_f32_be(t.heat);
        }
        if t.cooking_time != 0.0 {
            w.write_f32_be(t.cooking_time);
        }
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

fn write_clothing_trailer(w: &mut PacketWriter, appearance: ItemAppearanceWire) {
    let flags = (u8::from(appearance.clothing_dirt != 0.0) * 2)
        | (u8::from(appearance.clothing_blood != 0.0) * 4);
    w.write_u8(flags);
    if flags & 2 != 0 {
        w.write_f32_be(appearance.clothing_dirt);
    }
    if flags & 4 != 0 {
        w.write_f32_be(appearance.clothing_blood);
    }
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
mod tests;
