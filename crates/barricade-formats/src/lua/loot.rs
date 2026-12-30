//! Clean-room bounded parser and deterministic roller for Build 42.23.0 Lua loot tables.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::catalog::ItemCatalog;
use crate::error::FormatError;

/// Maximum accepted size for a single vanilla loot Lua file (`8 MiB`).
pub const MAX_LOOT_LUA_BYTES: usize = 8 * 1024 * 1024;

/// Maximum nested Lua table depth allowed during parsing.
pub const MAX_LUA_NESTING_DEPTH: usize = 32;

/// Maximum number of procedural or room/container loot tables retained per file.
pub const MAX_LOOT_TABLES: usize = 16_384;

/// Maximum number of item or `procList` entries retained in one table.
pub const MAX_LOOT_ENTRIES_PER_TABLE: usize = 4_096;

/// Default selection weight when a `procList` entry omits `weightChance`.
pub const DEFAULT_PROC_WEIGHT_CHANCE: f32 = 100.0;

/// Vanilla-style Build `42.23.0` loot density modifier applied to item weights (`< 100.0`) when
/// converting `ItemPickerJava` weights into per-roll probabilities (`weight * modifier / 100.0`).
pub const VANILLA_LOOT_MODIFIER: f64 = 0.6;

const MAX_LOOT_ROLLS_PER_CONTAINER: u32 = 16;

/// Returns `true` for specialized appliance or storage container types that MUST NEVER fall back
/// to generic `("room", "other")` or `("all", "other")` junk tables.
#[must_use]
pub fn is_specialized_container(container_type: &str) -> bool {
    matches!(
        container_type.to_ascii_lowercase().as_str(),
        "stove"
            | "microwave"
            | "toaster"
            | "coffeemaker"
            | "fridge"
            | "freezer"
            | "medicine"
            | "washer"
            | "dryer"
            | "clothingwasher"
            | "clothingdryer"
            | "barbecue"
            | "fireplace"
            | "oven"
            | "bin"
    )
}

/// One weighted item entry in a loot distribution table.
#[derive(Debug, Clone, PartialEq)]
pub struct LootEntry {
    pub item_type: String,
    pub weight: f32,
}

/// One named table inside `ProceduralDistributions.list`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProceduralTable {
    pub name: String,
    pub rolls: u32,
    pub items: Vec<LootEntry>,
}

/// Room-to-container loot mapping parsed from `Distributions.lua`.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomContainerLoot {
    pub room: String,
    pub container: String,
    pub procedural_lists: Vec<(String, f32)>,
    pub direct_rolls: u32,
    pub direct_items: Vec<LootEntry>,
}

/// Combined vanilla loot tables loaded from `ProceduralDistributions.lua` and `Distributions.lua`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LootTables {
    pub procedural: BTreeMap<String, ProceduralTable>,
    pub rooms: BTreeMap<(String, String), RoomContainerLoot>,
}

/// Parses `media/lua/server/Items/ProceduralDistributions.lua` into named `ProceduralTable`s.
pub fn parse_procedural_distributions(
    input: &str,
) -> Result<BTreeMap<String, ProceduralTable>, FormatError> {
    let tokens = tokenize(input)?;
    let table_start = find_table_assignment(&tokens, &["ProceduralDistributions.list"])?;
    let mut parser = LuaParser::new(&tokens, table_start);
    let root = parser.parse_table(1)?;

    let LuaValue::Table { map, .. } = root else {
        return Err(FormatError::LuaSyntax {
            line: 1,
            message: "ProceduralDistributions.list must be a table".to_owned(),
        });
    };

    let mut out = BTreeMap::new();
    for (name, value) in map {
        // Identifier aliases such as `BagsAndContainers.*` are intentionally skipped.
        let LuaValue::Table { map: entry_map, .. } = value else {
            continue;
        };

        if out.len() >= MAX_LOOT_TABLES {
            return Err(FormatError::LimitExceeded {
                kind: "procedural loot tables",
                len: out.len() + 1,
                max: MAX_LOOT_TABLES,
            });
        }

        let rolls = entry_map.get("rolls").map_or(0, parse_rolls);
        let items = match entry_map.get("items") {
            Some(LuaValue::Table { array, .. }) => parse_items_array(array)?,
            _ => Vec::new(),
        };

        out.insert(name.clone(), ProceduralTable { name, rolls, items });
    }

    Ok(out)
}

/// Parses `media/lua/server/Items/Distributions.lua` into `(room, container)` loot mappings.
pub fn parse_distributions(
    input: &str,
) -> Result<BTreeMap<(String, String), RoomContainerLoot>, FormatError> {
    let tokens = tokenize(input)?;
    let table_start =
        find_table_assignment(&tokens, &["distributionTable", "SuburbsDistributions"])?;
    let mut parser = LuaParser::new(&tokens, table_start);
    let root = parser.parse_table(1)?;

    let LuaValue::Table { map, .. } = root else {
        return Err(FormatError::LuaSyntax {
            line: 1,
            message: "distributionTable must be a table".to_owned(),
        });
    };

    let mut out = BTreeMap::new();
    for (room, room_val) in map {
        let LuaValue::Table { map: room_map, .. } = room_val else {
            continue;
        };

        // Skip top-level bags/zombie outfits that define loot directly rather than containers.
        if room_map.contains_key("rolls")
            || room_map.contains_key("items")
            || room_map.contains_key("procedural")
        {
            continue;
        }

        for (container, container_val) in room_map {
            let LuaValue::Table {
                map: container_map, ..
            } = container_val
            else {
                // Skip scalar flags such as `isShop = true`.
                continue;
            };

            let has_loot_keys = container_map.contains_key("procList")
                || container_map.contains_key("items")
                || container_map.contains_key("rolls")
                || container_map.contains_key("procedural");
            let procedural_lists = match container_map.get("procList") {
                Some(LuaValue::Table { array, .. }) => parse_proc_list(array)?,
                _ => Vec::new(),
            };
            let direct_rolls = container_map.get("rolls").map_or(0, parse_rolls);
            let direct_items = match container_map.get("items") {
                Some(LuaValue::Table { array, .. }) => parse_items_array(array)?,
                _ => Vec::new(),
            };

            // Preserve explicit empty container definitions such as `all.stove = { rolls = 1, items = {} }`
            // so `resolve_room_container` stops at the explicit empty table instead of falling back.
            if !has_loot_keys {
                continue;
            }

            if out.len() >= MAX_LOOT_TABLES {
                return Err(FormatError::LimitExceeded {
                    kind: "room container loot tables",
                    len: out.len() + 1,
                    max: MAX_LOOT_TABLES,
                });
            }

            out.insert(
                (room.clone(), container.clone()),
                RoomContainerLoot {
                    room: room.clone(),
                    container,
                    procedural_lists,
                    direct_rolls,
                    direct_items,
                },
            );
        }
    }

    Ok(out)
}

impl LootTables {
    /// Loads vanilla `ProceduralDistributions.lua` and `Distributions.lua` from a PZ game root.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let items_dir = game_dir
            .join("media")
            .join("lua")
            .join("server")
            .join("Items");
        let proc_src = read_bounded_lua(&items_dir.join("ProceduralDistributions.lua"))?;
        let dist_src = read_bounded_lua(&items_dir.join("Distributions.lua"))?;
        Ok(Self {
            procedural: parse_procedural_distributions(&proc_src)?,
            rooms: parse_distributions(&dist_src)?,
        })
    }

    /// Deterministically rolls up to `max_items` catalog-verified item `full_type`s for a
    /// `(room_name, container_type)` pair using a pure-Rust `SplitMix64` PRNG.
    #[must_use]
    pub fn roll_container_loot(
        &self,
        room_name: &str,
        container_type: &str,
        seed: u64,
        max_items: usize,
        catalog: &ItemCatalog,
    ) -> Vec<String> {
        self.roll_with_modifiers(room_name, container_type, seed, max_items, catalog, |_| {
            None
        })
    }

    /// Apply category-specific rarity to both direct and procedural rolls.
    pub fn roll_with_modifiers(
        &self,
        room_name: &str,
        container_type: &str,
        seed: u64,
        max_items: usize,
        catalog: &ItemCatalog,
        modifier: impl Fn(&str) -> Option<f32>,
    ) -> Vec<String> {
        if max_items == 0 {
            return Vec::new();
        }
        let Some(room_loot) = self.resolve_room_container(room_name, container_type) else {
            return Vec::new();
        };

        let mut rng = SplitMix64::new(seed);
        let effective_max = if container_type.eq_ignore_ascii_case("microwave") {
            max_items.min(1)
        } else {
            max_items
        };

        let mut proc_candidates: Vec<ProcCandidate<'_>> = Vec::new();
        for (table_name, chance) in &room_loot.procedural_lists {
            let weight = f64::from(*chance);
            if !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let Some(table) = self.procedural.get(table_name) else {
                continue;
            };
            let valid_items = collect_valid_entries(&table.items, catalog, &modifier);
            if !valid_items.is_empty() && table.rolls > 0 {
                proc_candidates.push(ProcCandidate {
                    table,
                    weight,
                    valid_items,
                });
            }
        }

        if !proc_candidates.is_empty() {
            let table_weights: Vec<_> = proc_candidates
                .iter()
                .map(|candidate| (candidate, candidate.weight))
                .collect();
            let Some(chosen) = pick_weighted(&table_weights, &mut rng) else {
                return Vec::new();
            };
            return roll_items_itempicker(
                &chosen.valid_items,
                chosen.table.rolls,
                effective_max,
                &mut rng,
            );
        }

        let direct_valid = collect_valid_entries(&room_loot.direct_items, catalog, &modifier);
        if !direct_valid.is_empty() && room_loot.direct_rolls > 0 {
            return roll_items_itempicker(
                &direct_valid,
                room_loot.direct_rolls,
                effective_max,
                &mut rng,
            );
        }

        Vec::new()
    }

    fn resolve_room_container(
        &self,
        room_name: &str,
        container_type: &str,
    ) -> Option<&RoomContainerLoot> {
        if let Some(found) = self.get_room_ci(room_name, container_type) {
            return Some(found);
        }
        if let Some(found) = self.get_room_ci("all", container_type) {
            return Some(found);
        }
        if is_specialized_container(container_type) {
            return None;
        }
        if let Some(found) = self.get_room_ci(room_name, "other") {
            return Some(found);
        }
        self.get_room_ci("all", "other")
    }

    fn get_room_ci(&self, room: &str, container: &str) -> Option<&RoomContainerLoot> {
        if let Some(exact) = self.rooms.get(&(room.to_owned(), container.to_owned())) {
            return Some(exact);
        }
        let room_lc = room.to_ascii_lowercase();
        let container_lc = container.to_ascii_lowercase();
        if room_lc != room || container_lc != container {
            return self.rooms.get(&(room_lc, container_lc));
        }
        None
    }
}

fn read_bounded_lua(path: &Path) -> Result<String, FormatError> {
    let meta = fs::metadata(path)?;
    if meta.len() > MAX_LOOT_LUA_BYTES as u64 {
        let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        return Err(FormatError::LimitExceeded {
            kind: "loot Lua file bytes",
            len,
            max: MAX_LOOT_LUA_BYTES,
        });
    }
    Ok(fs::read_to_string(path)?)
}

fn parse_rolls(value: &LuaValue) -> u32 {
    match value {
        LuaValue::Num(n) if n.is_finite() && *n > 0.0 => {
            let truncated = n.trunc();
            if truncated >= f64::from(u32::MAX) {
                u32::MAX
            } else {
                truncated as u32
            }
        }
        _ => 0,
    }
}

fn parse_items_array(array: &[LuaValue]) -> Result<Vec<LootEntry>, FormatError> {
    let mut items = Vec::new();
    let mut idx = 0usize;
    while idx < array.len() {
        if let (Some(LuaValue::Str(raw_name)), Some(LuaValue::Num(raw_weight))) =
            (array.get(idx), array.get(idx + 1))
        {
            if items.len() >= MAX_LOOT_ENTRIES_PER_TABLE {
                return Err(FormatError::LimitExceeded {
                    kind: "loot table item entries",
                    len: items.len() + 1,
                    max: MAX_LOOT_ENTRIES_PER_TABLE,
                });
            }
            let trimmed = raw_name.trim();
            if !trimmed.is_empty() && raw_weight.is_finite() && *raw_weight > 0.0 {
                let item_type = if trimmed.contains('.') {
                    trimmed.to_owned()
                } else {
                    format!("Base.{trimmed}")
                };
                items.push(LootEntry {
                    item_type,
                    weight: *raw_weight as f32,
                });
            }
            idx += 2;
        } else {
            // Tolerate vanilla typos such as a stray numeric token (`"Jacket_WhiteTINT", 10,7`).
            idx += 1;
        }
    }
    Ok(items)
}

fn parse_proc_list(array: &[LuaValue]) -> Result<Vec<(String, f32)>, FormatError> {
    let mut out = Vec::new();
    for entry in array {
        let LuaValue::Table { map, .. } = entry else {
            continue;
        };
        // Skip zone- or tile-restricted procedural tables (e.g. `forceForZones = "Rich"`,
        // `forceForTiles = "fixtures_sinks_..."`) so generic appliances do not inherit
        // mismatched specialty loot.
        let has_zone_or_tile_gate = matches!(
            map.get("forceForZones"),
            Some(LuaValue::Str(s)) if !s.trim().is_empty()
        ) || matches!(
            map.get("forceForTiles"),
            Some(LuaValue::Str(s)) if !s.trim().is_empty()
        );
        if has_zone_or_tile_gate {
            continue;
        }
        let Some(LuaValue::Str(name)) = map.get("name") else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let weight = match map.get("weightChance") {
            Some(LuaValue::Num(w)) if w.is_finite() && *w > 0.0 => *w as f32,
            Some(LuaValue::Num(_)) => continue,
            _ => DEFAULT_PROC_WEIGHT_CHANCE,
        };
        if out.len() >= MAX_LOOT_ENTRIES_PER_TABLE {
            return Err(FormatError::LimitExceeded {
                kind: "procList entries",
                len: out.len() + 1,
                max: MAX_LOOT_ENTRIES_PER_TABLE,
            });
        }
        out.push((trimmed.to_owned(), weight));
    }
    Ok(out)
}

fn resolve_catalog_type<'a>(raw: &str, catalog: &'a ItemCatalog) -> Option<&'a str> {
    if let Some(def) = catalog.get(raw) {
        return Some(def.full_type.as_str());
    }
    if !raw.contains('.') {
        return catalog
            .get(&format!("Base.{raw}"))
            .map(|def| def.full_type.as_str());
    }
    None
}

fn loot_key(def: &crate::ItemDef) -> &'static str {
    use crate::item_schema::{ItemClass, get_prop_ci};
    let prop = |k| get_prop_ci(&def.properties, k).unwrap_or_default();
    match prop("DisplayCategory") {
        "FirstAid" | "Bandage" | "FirstAidWeapon" => "MedicalLootNew",
        "Ammo" => "AmmoLootNew",
        "VehicleMaintenance" => "MechanicsLootNew",
        "Camping" | "Fishing" | "Trapping" => "SurvivalGearsLootNew",
        "SkillBook" => "SkillBookLoot",
        "RecipeResource" => "RecipeResourceLoot",
        "Tool" | "ToolWeapon" => "ToolLootNew",
        "Cooking" | "CookingWeapon" => "CookwareLootNew",
        "Gardening" | "GardeningWeapon" => "FarmingLootNew",
        "Material" => "MaterialLootNew",
        "Memento" => "MementoLootNew",
        "Entertainment" => "MediaLootNew",
        _ => match ItemClass::from_item_type(def.item_type.as_deref().unwrap_or_default()) {
            ItemClass::Food if prop("CannedFood").eq_ignore_ascii_case("true") => {
                "CannedFoodLootNew"
            }
            ItemClass::Food => "FoodLootNew",
            ItemClass::Weapon
                if prop("IsAimedFirearm").eq_ignore_ascii_case("true")
                    || !prop("AmmoType").is_empty() =>
            {
                "RangedWeaponLootNew"
            }
            ItemClass::Weapon => "WeaponLootNew",
            ItemClass::WeaponPart => "RangedWeaponLootNew",
            ItemClass::Literature => "LiteratureLootNew",
            ItemClass::Clothing | ItemClass::AlarmClockClothing => "ClothingLootNew",
            ItemClass::Container => "ContainerLootNew",
            ItemClass::Key | ItemClass::KeyRing => "KeyLootNew",
            _ => "OtherLootNew",
        },
    }
}

fn collect_valid_entries<'a>(
    entries: &[LootEntry],
    catalog: &'a ItemCatalog,
    lookup: &impl Fn(&str) -> Option<f32>,
) -> Vec<(&'a str, f64)> {
    let mut out = Vec::new();
    for entry in entries {
        let weight = f64::from(entry.weight);
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        if let Some(full_type) = resolve_catalog_type(&entry.item_type, catalog) {
            let modifier = catalog
                .get(full_type)
                .map(loot_key)
                .and_then(|key| lookup(key).or_else(|| lookup(key.trim_end_matches("New"))))
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map_or(VANILLA_LOOT_MODIFIER, f64::from);
            let probability = if weight >= 100.0 {
                1.0
            } else {
                (weight * modifier / 100.0).clamp(0.0, 1.0)
            };
            out.push((full_type, probability));
        }
    }
    out
}

/// Rolls items matching PZ `ItemPickerJava` per-roll independent percentage chances.
///
/// Entries with `weight >= 100.0` always spawn once per roll; lower weights test against
/// `(weight * category modifier / 100.0)`. When more items pass than `max_items`, an unbiased
/// deterministic partial Fisher-Yates shuffle selects `max_items` survivors so late-alphabet items
/// are never starved.
fn roll_items_itempicker(
    candidates: &[(&str, f64)],
    rolls: u32,
    max_items: usize,
    rng: &mut SplitMix64,
) -> Vec<String> {
    if max_items == 0 || rolls == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let capped_rolls = rolls.min(MAX_LOOT_ROLLS_PER_CONTAINER);
    let mut hits: Vec<&str> = Vec::new();
    for _ in 0..capped_rolls {
        for &(item, prob) in candidates {
            if prob >= 1.0 || rng.next_unit_f64() < prob {
                hits.push(item);
            }
        }
    }
    if hits.len() > max_items {
        let mut tail = hits.as_mut_slice();
        for _ in 0..max_items {
            let Some((first, rest)) = tail.split_first_mut() else {
                break;
            };
            let span = rest.len() + 1;
            let offset = (rng.next_u64() as usize) % span;
            if let Some(chosen) = offset.checked_sub(1).and_then(|idx| rest.get_mut(idx)) {
                std::mem::swap(first, chosen);
            }
            tail = rest;
        }
        hits.truncate(max_items);
    }
    hits.into_iter().map(str::to_owned).collect()
}

fn pick_weighted<'a, T>(items: &'a [(T, f64)], rng: &mut SplitMix64) -> Option<&'a T> {
    let mut total = 0.0_f64;
    for (_, weight) in items {
        if weight.is_finite() && *weight > 0.0 {
            total += *weight;
        }
    }
    if !total.is_finite() || total <= 0.0 {
        return None;
    }

    let target = rng.next_unit_f64() * total;
    let mut accum = 0.0_f64;
    let mut last_positive = None;
    for (item, weight) in items {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        last_positive = Some(item);
        accum += *weight;
        if target < accum {
            return Some(item);
        }
    }
    last_positive
}

struct SplitMix64 {
    state: u64,
}

/// Deterministic SplitMix64 finalizer for seeded placement, loot and combat rolls.
pub fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix64(self.state)
    }

    fn next_unit_f64(&mut self) -> f64 {
        const INV_2_53: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * INV_2_53
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokenKind {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Eq,
    Comma,
    Semicolon,
    Str(String),
    Num(f64, bool), // Preserve decimal literals for SandboxOptions' wire types.
    Ident(String),
}

#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    line: usize,
}

struct ProcCandidate<'a> {
    table: &'a ProceduralTable,
    weight: f64,
    valid_items: Vec<(&'a str, f64)>,
}

#[derive(Debug, Clone)]
enum LuaValue {
    Table {
        map: BTreeMap<String, LuaValue>,
        array: Vec<LuaValue>,
    },
    Str(String),
    Num(f64),
    Other,
}

pub(crate) fn tokenize(input: &str) -> Result<Vec<Token>, FormatError> {
    if input.len() > MAX_LOOT_LUA_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "loot Lua bytes",
            len: input.len(),
            max: MAX_LOOT_LUA_BYTES,
        });
    }

    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0usize;
    let mut line = 1usize;

    while let Some(&b) = bytes.get(pos) {
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
            }
            pos += 1;
            continue;
        }

        if b == b'-' && bytes.get(pos + 1) == Some(&b'-') {
            if bytes.get(pos + 2) == Some(&b'[') && bytes.get(pos + 3) == Some(&b'[') {
                let start_line = line;
                pos += 4;
                let mut closed = false;
                while let Some(&cb) = bytes.get(pos) {
                    if cb == b'\n' {
                        line += 1;
                    }
                    if cb == b']' && bytes.get(pos + 1) == Some(&b']') {
                        pos += 2;
                        closed = true;
                        break;
                    }
                    pos += 1;
                }
                if !closed {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unterminated block comment".to_owned(),
                    });
                }
            } else {
                pos += 2;
                while bytes.get(pos).is_some_and(|&cb| cb != b'\n') {
                    pos += 1;
                }
            }
            continue;
        }

        let single = match b {
            b'{' => Some(TokenKind::LBrace),
            b'}' => Some(TokenKind::RBrace),
            b'[' => Some(TokenKind::LBracket),
            b']' => Some(TokenKind::RBracket),
            b'(' => Some(TokenKind::LParen),
            b')' => Some(TokenKind::RParen),
            b'=' => Some(TokenKind::Eq),
            b',' => Some(TokenKind::Comma),
            b';' => Some(TokenKind::Semicolon),
            _ => None,
        };
        if let Some(kind) = single {
            tokens.push(Token { kind, line });
            pos += 1;
            continue;
        }

        if b == b'"' || b == b'\'' {
            let (s, next_pos, next_line) = read_string(input, pos, line)?;
            tokens.push(Token {
                kind: TokenKind::Str(s),
                line,
            });
            pos = next_pos;
            line = next_line;
            continue;
        }

        let is_signed_num = b == b'-' && bytes.get(pos + 1).is_some_and(u8::is_ascii_digit);
        if b.is_ascii_digit() || is_signed_num {
            let start = pos;
            if b == b'-' {
                pos += 1;
            }
            while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
            if bytes.get(pos) == Some(&b'.') && bytes.get(pos + 1).is_some_and(u8::is_ascii_digit) {
                pos += 1;
                while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                    pos += 1;
                }
            }
            let slice = input.get(start..pos).unwrap_or("");
            let value = slice.parse::<f64>().map_err(|_| FormatError::LuaSyntax {
                line,
                message: format!("invalid number literal `{slice}`"),
            })?;
            tokens.push(Token {
                kind: TokenKind::Num(value, slice.contains('.')),
                line,
            });
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = pos;
            pos += 1;
            while bytes
                .get(pos)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                pos += 1;
            }
            while bytes.get(pos) == Some(&b'.')
                && bytes
                    .get(pos + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
            {
                pos += 1;
                while bytes
                    .get(pos)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    pos += 1;
                }
            }
            tokens.push(Token {
                kind: TokenKind::Ident(input.get(start..pos).unwrap_or("").to_owned()),
                line,
            });
            continue;
        }

        let ch = input
            .get(pos..)
            .and_then(|s| s.chars().next())
            .unwrap_or('?');
        return Err(FormatError::LuaSyntax {
            line,
            message: format!("unexpected character `{ch}`"),
        });
    }

    Ok(tokens)
}

fn read_string(
    input: &str,
    start: usize,
    mut line: usize,
) -> Result<(String, usize, usize), FormatError> {
    let start_line = line;
    let mut chars = input.get(start..).unwrap_or("").char_indices();
    let Some((_, quote)) = chars.next() else {
        return Err(FormatError::LuaSyntax {
            line: start_line,
            message: "unterminated string literal".to_owned(),
        });
    };

    let mut out = String::new();
    while let Some((rel, ch)) = chars.next() {
        if ch == '\\' {
            let Some((_, escaped)) = chars.next() else {
                return Err(FormatError::LuaSyntax {
                    line: start_line,
                    message: "unterminated escape sequence".to_owned(),
                });
            };
            match escaped {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                other => out.push(other),
            }
            if escaped == '\n' {
                line += 1;
            }
            continue;
        }
        if ch == '\n' {
            line += 1;
        }
        if ch == quote {
            return Ok((out, start + rel + ch.len_utf8(), line));
        }
        out.push(ch);
    }

    Err(FormatError::LuaSyntax {
        line: start_line,
        message: "unterminated string literal".to_owned(),
    })
}

fn find_table_assignment(tokens: &[Token], names: &[&str]) -> Result<usize, FormatError> {
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        match &tok.kind {
            TokenKind::LBrace => brace_depth += 1,
            TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Ident(ident)
                if brace_depth == 0
                    && paren_depth == 0
                    && names.iter().any(|target| target == ident)
                    && matches!(tokens.get(idx + 1).map(|t| &t.kind), Some(TokenKind::Eq))
                    && matches!(
                        tokens.get(idx + 2).map(|t| &t.kind),
                        Some(TokenKind::LBrace)
                    ) =>
            {
                return Ok(idx + 2);
            }
            _ => {}
        }
    }

    Err(FormatError::LuaSyntax {
        line: 1,
        message: format!("missing top-level table assignment for {:?}", names),
    })
}

struct LuaParser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> LuaParser<'a> {
    fn new(tokens: &'a [Token], pos: usize) -> Self {
        Self { tokens, pos }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&'a Token> {
        self.tokens.get(self.pos + offset)
    }

    fn current_line(&self) -> usize {
        self.peek()
            .or_else(|| self.tokens.last())
            .map_or(1, |t| t.line)
    }

    fn parse_table(&mut self, depth: usize) -> Result<LuaValue, FormatError> {
        if depth > MAX_LUA_NESTING_DEPTH {
            return Err(FormatError::LimitExceeded {
                kind: "Lua table nesting depth",
                len: depth,
                max: MAX_LUA_NESTING_DEPTH,
            });
        }

        let Some(open) = self.peek() else {
            return Err(FormatError::LuaSyntax {
                line: self.current_line(),
                message: "expected `{`".to_owned(),
            });
        };
        if !matches!(open.kind, TokenKind::LBrace) {
            return Err(FormatError::LuaSyntax {
                line: open.line,
                message: "expected `{`".to_owned(),
            });
        }
        let open_line = open.line;
        self.pos += 1;

        let mut map = BTreeMap::new();
        let mut array = Vec::new();

        while let Some(tok) = self.peek() {
            match &tok.kind {
                TokenKind::RBrace => {
                    self.pos += 1;
                    return Ok(LuaValue::Table { map, array });
                }
                TokenKind::Comma | TokenKind::Semicolon => {
                    self.pos += 1;
                }
                TokenKind::Ident(key)
                    if matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Eq)) =>
                {
                    let key_owned = key.clone();
                    self.pos += 2;
                    let value = self.parse_value(depth)?;
                    map.insert(key_owned, value);
                    self.consume_separator();
                }
                TokenKind::LBracket
                    if matches!(self.peek_at(2).map(|t| &t.kind), Some(TokenKind::RBracket))
                        && matches!(self.peek_at(3).map(|t| &t.kind), Some(TokenKind::Eq)) =>
                {
                    let key = match self.peek_at(1).map(|t| &t.kind) {
                        Some(TokenKind::Str(s)) => Some(s.clone()),
                        Some(TokenKind::Num(n, _)) => Some(n.to_string()),
                        _ => None,
                    };
                    let Some(key_owned) = key else {
                        return Err(FormatError::LuaSyntax {
                            line: tok.line,
                            message: "unsupported bracket table key".to_owned(),
                        });
                    };
                    self.pos += 4;
                    let value = self.parse_value(depth)?;
                    map.insert(key_owned, value);
                    self.consume_separator();
                }
                _ => {
                    let value = self.parse_value(depth)?;
                    array.push(value);
                    self.consume_separator();
                }
            }
        }

        Err(FormatError::LuaSyntax {
            line: open_line,
            message: "unclosed table `{`".to_owned(),
        })
    }

    fn parse_value(&mut self, depth: usize) -> Result<LuaValue, FormatError> {
        let Some(tok) = self.peek() else {
            return Err(FormatError::LuaSyntax {
                line: self.current_line(),
                message: "unexpected EOF while parsing value".to_owned(),
            });
        };
        match &tok.kind {
            TokenKind::LBrace => self.parse_table(depth + 1),
            TokenKind::Str(s) => {
                self.pos += 1;
                Ok(LuaValue::Str(s.clone()))
            }
            TokenKind::Num(n, _) => {
                self.pos += 1;
                Ok(LuaValue::Num(*n))
            }
            TokenKind::Ident(_) => {
                self.pos += 1;
                Ok(LuaValue::Other)
            }
            other => Err(FormatError::LuaSyntax {
                line: tok.line,
                message: format!("unexpected token `{other:?}` in table value"),
            }),
        }
    }

    fn consume_separator(&mut self) {
        if matches!(
            self.peek().map(|t| &t.kind),
            Some(TokenKind::Comma | TokenKind::Semicolon)
        ) {
            self.pos += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_catalog() -> ItemCatalog {
        let script = r#"
module Base {
    item Axe { ItemType = base:weapon }
    item Bandage { ItemType = base:normal }
    item Apple { ItemType = base:food }
    item Bread { ItemType = base:food }
    item Jacket { ItemType = base:clothing }
    item Soup { ItemType = base:food }
}
module Radio {
    item WalkieTalkie1 { ItemType = base:radio }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();
        catalog
    }

    #[test]
    fn loot_overrides_affect_direct_and_procedural_chances_by_class() {
        let mut catalog = synthetic_catalog();
        catalog
            .ingest_script_str(
                "module Base { item Dressing { ItemType=base:normal, DisplayCategory=FirstAid, } }",
            )
            .unwrap();
        let tables = LootTables {
            rooms: parse_distributions(r#"distributionTable={all={shelf={rolls=1,items={"Apple",50,"Axe",50}},box={procList={{name="Med"}}}}}"#).unwrap(),
            procedural: parse_procedural_distributions(r#"ProceduralDistributions.list={Med={rolls=1,items={"Dressing",50}}}"#).unwrap(),
        };
        let cfg = crate::SandboxConfig::from_defaults([
            ("FoodLootNew".into(), "0.0".into()),
            ("WeaponLootNew".into(), "2.0".into()),
            ("MedicalLootNew".into(), "2.0".into()),
        ])
        .unwrap();
        for seed in 0..10 {
            assert_eq!(
                tables.roll_with_modifiers("all", "shelf", seed, 4, &catalog, |k| cfg.get_f32(k)),
                ["Base.Axe"]
            );
            assert_eq!(
                tables.roll_with_modifiers("all", "box", seed, 4, &catalog, |k| cfg.get_f32(k)),
                ["Base.Dressing"]
            );
        }
    }

    #[test]
    fn parses_procedural_with_comments_aliases_qualified_names_and_odd_typo() {
        let lua = r#"
-- Leading comment
ProceduralDistributions = {};
ProceduralDistributions.list = {
    --[[ block comment ]]
    KitchenStuff = {
        rolls = 3,
        items = {
            "Apple", 20,
            "Base.Bandage", 10,
            "Radio.WalkieTalkie1", 5,
            "ObsoleteItem", 99,
            "Jacket", 10,7
        },
        junk = ClutterTables.DeskJunk,
    },
    AliasEntry = BagsAndContainers.CoalSack,
}
"#;
        let parsed = parse_procedural_distributions(lua).unwrap();
        assert_eq!(parsed.len(), 1);

        let table = parsed.get("KitchenStuff").unwrap();
        assert_eq!(table.rolls, 3);
        assert_eq!(table.items.len(), 5);
        assert_eq!(table.items[0].item_type, "Base.Apple");
        assert_eq!(table.items[0].weight, 20.0);
        assert_eq!(table.items[1].item_type, "Base.Bandage");
        assert_eq!(table.items[2].item_type, "Radio.WalkieTalkie1");
        assert_eq!(table.items[3].item_type, "Base.ObsoleteItem");
        assert_eq!(table.items[4].item_type, "Base.Jacket");
        assert_eq!(table.items[4].weight, 10.0);
    }

    #[test]
    fn parses_distributions_proclist_direct_items_and_skips_non_rooms() {
        let lua = r#"
Distributions = Distributions or {};
local distributionTable = {
    Bag_Backpack = {
        rolls = 2,
        items = { "Axe", 5 },
    },
    all = {
        fridge = {
            procedural = true,
            procList = {
                { name = "FridgeGeneric", weightChance = 80 },
                { name = "FridgeRare" },
            },
        },
        bin = {
            rolls = 2,
            items = {
                "Soup", 10,
                "RemovedTrash", 50,
            },
            junk = ClutterTables.BinJunk,
        },
    },
    kitchen = {
        isShop = true,
        counter = {
            procedural = true,
            procList = {
                { name = "KitchenCounter" },
            },
        },
    },
}
table.insert(Distributions, 1, distributionTable);
SuburbsDistributions = distributionTable;
"#;
        let rooms = parse_distributions(lua).unwrap();
        assert_eq!(rooms.len(), 3);
        assert!(!rooms.contains_key(&("Bag_Backpack".to_owned(), "items".to_owned())));

        let fridge = rooms.get(&("all".to_owned(), "fridge".to_owned())).unwrap();
        assert_eq!(
            fridge.procedural_lists,
            vec![
                ("FridgeGeneric".to_owned(), 80.0),
                ("FridgeRare".to_owned(), DEFAULT_PROC_WEIGHT_CHANCE),
            ]
        );

        let bin = rooms.get(&("all".to_owned(), "bin".to_owned())).unwrap();
        assert_eq!(bin.direct_rolls, 2);
        assert_eq!(bin.direct_items.len(), 2);

        let counter = rooms
            .get(&("kitchen".to_owned(), "counter".to_owned()))
            .unwrap();
        assert_eq!(
            counter.procedural_lists,
            vec![("KitchenCounter".to_owned(), DEFAULT_PROC_WEIGHT_CHANCE)]
        );
    }

    #[test]
    fn roll_container_loot_is_deterministic_filters_catalog_and_falls_back_to_all() {
        let proc_lua = r#"
ProceduralDistributions.list = {
    FridgeGeneric = {
        rolls = 2,
        items = {
            "Apple", 100,
            "Bread", 50,
            "RemovedFood", 500,
        },
    },
    KitchenCounter = {
        rolls = 3,
        items = {
            "Axe", 40,
            "Bandage", 40,
            "Soup", 40,
        },
    },
}
"#;
        let dist_lua = r#"
local distributionTable = {
    all = {
        fridge = {
            procedural = true,
            procList = {
                { name = "FridgeGeneric" },
            },
        },
        bin = {
            rolls = 3,
            items = {
                "Soup", 100,
                "NonExistentTrash", 1000,
            },
        },
    },
    kitchen = {
        counter = {
            procedural = true,
            procList = {
                { name = "KitchenCounter" },
            },
        },
    },
}
"#;
        let tables = LootTables {
            procedural: parse_procedural_distributions(proc_lua).unwrap(),
            rooms: parse_distributions(dist_lua).unwrap(),
        };
        let catalog = synthetic_catalog();

        // Fallback kitchen/fridge -> all/fridge, filtered strictly to catalog items.
        let r1 = tables.roll_container_loot("kitchen", "fridge", 0, 3, &catalog);
        let r2 = tables.roll_container_loot("kitchen", "fridge", 0, 3, &catalog);
        assert_eq!(r1, r2);
        assert!(!r1.is_empty() && r1.len() <= 3);
        for item in &r1 {
            assert!(
                item == "Base.Apple" || item == "Base.Bread",
                "unexpected item: {item}"
            );
        }

        // Direct items fallback unknown_room/bin -> all/bin (weight=100 spawns once per roll).
        let bin_roll = tables.roll_container_loot("unknown_room", "bin", 42, 10, &catalog);
        assert_eq!(bin_roll, vec!["Base.Soup", "Base.Soup", "Base.Soup"]);

        // Different seeds produce variation across enough rolls.
        let mut saw_difference = false;
        let baseline = tables.roll_container_loot("kitchen", "counter", 1, 4, &catalog);
        for seed in 2..=32 {
            if tables.roll_container_loot("kitchen", "counter", seed, 4, &catalog) != baseline {
                saw_difference = true;
                break;
            }
        }
        assert!(saw_difference);

        // max_items = 0 returns empty immediately.
        assert!(
            tables
                .roll_container_loot("kitchen", "counter", 1, 0, &catalog)
                .is_empty()
        );
    }

    #[test]
    fn specialized_appliances_never_fall_back_to_other_junk_and_respect_empty_tables() {
        let proc_lua = r#"
ProceduralDistributions.list = {
    OtherGeneric = {
        rolls = 4,
        items = {
            "Axe", 100,
            "Jacket", 100,
        },
    },
    StoveClassy = {
        rolls = 2,
        items = {
            "Soup", 100,
        },
    },
}
"#;
        let dist_lua = r#"
local distributionTable = {
    all = {
        other = {
            procedural = true,
            procList = { { name = "OtherGeneric" } },
        },
        stove = {
            rolls = 1,
            items = {},
        },
        microwave = {
            rolls = 1,
            onlyOne = true,
            items = {
                "Soup", 4,
            },
        },
    },
    livingroom = {
        other = {
            procedural = true,
            procList = { { name = "OtherGeneric" } },
        },
    },
    kitchen = {
        stove = {
            procedural = true,
            procList = {
                { name = "StoveClassy", min = 98, max = 99, forceForZones = "Rich" },
            },
        },
    },
}
"#;
        let tables = LootTables {
            procedural: parse_procedural_distributions(proc_lua).unwrap(),
            rooms: parse_distributions(dist_lua).unwrap(),
        };
        let catalog = synthetic_catalog();

        // Specialized containers without explicit tables NEVER fall back to livingroom/other or all/other.
        for container in [
            "stove",
            "toaster",
            "coffeemaker",
            "fridge",
            "freezer",
            "medicine",
            "washer",
            "dryer",
            "clothingwasher",
            "clothingdryer",
            "barbecue",
            "fireplace",
            "oven",
            "bin",
        ] {
            for seed in 0..16 {
                let items = tables.roll_container_loot("livingroom", container, seed, 4, &catalog);
                assert!(
                    items.is_empty(),
                    "specialized container `{container}` must never pull `other` junk, got {items:?}"
                );
            }
        }
        // Rich-zone gated kitchen/stove yields empty rather than rich food or `other` junk.
        assert!(
            tables
                .roll_container_loot("kitchen", "stove", 1, 4, &catalog)
                .is_empty()
        );
        // Microwave spawns mostly empty (4 * 0.6 / 100 = 2.4%) and at most 1 food item, never `other`.
        let mut empty_count = 0usize;
        for seed in 0..100 {
            let items = tables.roll_container_loot("livingroom", "microwave", seed, 4, &catalog);
            assert!(items.len() <= 1);
            if items.is_empty() {
                empty_count += 1;
            } else {
                assert_eq!(items[0], "Base.Soup");
            }
        }
        assert!(
            empty_count >= 80,
            "expected mostly empty microwaves, got {empty_count}/100"
        );
        // Non-specialized generic container still falls back to `other` cleanly.
        assert!(
            !tables
                .roll_container_loot("livingroom", "crate", 1, 4, &catalog)
                .is_empty()
        );
    }

    #[test]
    fn rejects_excessive_nesting_and_syntax_errors() {
        let mut deep = String::from("ProceduralDistributions.list = ");
        for _ in 0..=MAX_LUA_NESTING_DEPTH {
            deep.push('{');
        }
        for _ in 0..=MAX_LUA_NESTING_DEPTH {
            deep.push('}');
        }
        let err = parse_procedural_distributions(&deep).unwrap_err();
        assert!(matches!(err, FormatError::LimitExceeded { .. }));

        let bad_comment = "ProceduralDistributions.list = { --[[ unclosed";
        let err = parse_procedural_distributions(bad_comment).unwrap_err();
        assert!(matches!(err, FormatError::LuaSyntax { .. }));

        let missing_tbl = "local unrelated = {}";
        let err = parse_distributions(missing_tbl).unwrap_err();
        assert!(matches!(err, FormatError::LuaSyntax { .. }));
    }
}
