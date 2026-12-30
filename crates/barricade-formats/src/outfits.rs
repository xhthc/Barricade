//! Clean-room Project Zomboid Build 42.23 vanilla zombie outfit resolver.
//!
//! Parses `media/clothing/clothing.xml` and `media/clothing/clothingItems/*.xml`
//! into an [`OutfitCatalog`] that deterministically resolves any vanilla
//! `PersistentOutfits` `outfit_id` into concrete catalog clothing items, body
//! locations, texture indices, and RGB tints.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::catalog::ItemCatalog;
use crate::error::FormatError;

/// Maximum size in bytes accepted for `clothing.xml` (16 MiB).
const MAX_CLOTHING_XML_BYTES: usize = 16 * 1024 * 1024;

/// Maximum size in bytes accepted for a single `clothingItems/*.xml` file (256 KiB).
const MAX_CLOTHING_ITEM_XML_BYTES: usize = 256 * 1024;

/// Maximum number of `clothingItems/*.xml` files scanned from one game directory.
const MAX_CLOTHING_ITEM_FILES: usize = 16_384;

/// Maximum nested XML element depth allowed while parsing outfit definitions.
const MAX_XML_DEPTH: usize = 32;

/// Bit 31 of `PersistentOutfits` `outfit_id`: `1` for female, `0` for male.
const FEMALE_BIT: u32 = 0x8000_0000;

/// Bit 15 of `PersistentOutfits` `outfit_id`: `1` when hats have fallen off.
const NO_HAT_BIT: u32 = 0x0000_8000;

/// Bitmask for bits 16..=30 (`outfit_index`) after shifting right by 16.
const OUTFIT_INDEX_MASK: u32 = 0x7FFF;

/// Bitmask for bits 0..=14 (`seed`, 1..=500 in vanilla `PersistentOutfits`).
const SEED_MASK: u32 = 0x7FFF;

/// One concrete clothing item resolved for a zombie `outfit_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOutfitItem {
    /// Fully qualified item type verified present in [`ItemCatalog`] (e.g. `"Base.Shoes_Black"`).
    pub full_type: String,
    /// Non-empty body location slot (from `BodyLocation` or `CanBeEquipped`).
    pub body_location: String,
    /// Zero-based index into `<textureChoices>`, or `-1` when the item has none.
    pub texture_choice: i32,
    /// Zero-based index into `<m_BaseTextures>`, or `-1` when the item has none.
    pub base_texture: i32,
    /// Deterministic RGB tint when `<m_AllowRandomTint>true</m_AllowRandomTint>` is set.
    pub tint_rgb: Option<[u8; 3]>,
}

#[derive(Debug, Clone)]
struct OutfitDef {
    name: String,
    top: bool,
    pants: bool,
    allow_pants_hue: bool,
    allow_pants_tint: bool,
    allow_top_tint: bool,
    allow_tshirt_decal: bool,
    items: Vec<ClothingItemRef>,
}

#[derive(Debug, Clone)]
struct ClothingItemRef {
    item_guid: String,
    probability: f32,
    sub_items: Vec<ClothingItemRef>,
}

#[derive(Debug, Clone)]
struct ClothingAsset {
    full_type: String,
    body_location: String,
    chance_to_fall: i32,
    allow_random_tint: bool,
    base_texture_count: usize,
    texture_choice_count: usize,
    spawn_with: Vec<String>,
}

#[derive(Debug, Clone)]
struct CatalogClothingTarget {
    full_type: String,
    body_location: String,
    chance_to_fall: i32,
}

/// Loaded Build 42.23 vanilla outfit registry and `clothingItems` GUID catalog.
#[derive(Debug, Clone, Default)]
pub struct OutfitCatalog {
    /// Case-folded outfit names in exact `PersistentOutfits` index order
    /// (sorted female outfits first, then sorted male-only outfits).
    indexed_names: Vec<String>,
    female_by_name: BTreeMap<String, OutfitDef>,
    male_by_name: BTreeMap<String, OutfitDef>,
    assets_by_guid: BTreeMap<String, ClothingAsset>,
    assets_by_stem: BTreeMap<String, ClothingAsset>,
    exclusive_locations: BTreeSet<(String, String)>,
}

impl OutfitCatalog {
    /// Loads `media/clothing/clothing.xml` and `media/clothing/clothingItems/*.xml`
    /// from `game_dir`, linking clothing GUIDs against `catalog`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if the required XML files cannot be read, exceed size or
    /// file-count limits, or contain malformed XML.
    // korsai-ignore[unwired-code]: public Sprint-10 outfit loader consumed by barricade-server corpse resolution
    pub fn load_from_game_dir(game_dir: &Path, catalog: &ItemCatalog) -> Result<Self, FormatError> {
        let clothing_dir = game_dir.join("media").join("clothing");
        let clothing_xml_path = clothing_dir.join("clothing.xml");
        let clothing_items_dir = clothing_dir.join("clothingItems");

        let xml_meta = fs::metadata(&clothing_xml_path)?;
        if xml_meta.len() > MAX_CLOTHING_XML_BYTES as u64 {
            return Err(FormatError::LimitExceeded {
                kind: "clothing.xml bytes",
                len: usize::try_from(xml_meta.len()).unwrap_or(usize::MAX),
                max: MAX_CLOTHING_XML_BYTES,
            });
        }
        let clothing_xml = fs::read_to_string(&clothing_xml_path)?;

        let items_meta = fs::metadata(&clothing_items_dir)?;
        if !items_meta.is_dir() {
            return Err(FormatError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!(
                    "clothingItems path is not a directory: {}",
                    clothing_items_dir.display()
                ),
            )));
        }

        let mut entries = Vec::new();
        for entry_res in fs::read_dir(&clothing_items_dir)? {
            entries.push(entry_res?.path());
        }
        entries.sort();

        let mut raw_item_xmls = Vec::new();
        for path in entries {
            let meta = fs::metadata(&path)?;
            if !meta.is_file() || !is_xml_file(&path) {
                continue;
            }
            if raw_item_xmls.len() >= MAX_CLOTHING_ITEM_FILES {
                return Err(FormatError::LimitExceeded {
                    kind: "clothingItems XML files",
                    len: raw_item_xmls.len() + 1,
                    max: MAX_CLOTHING_ITEM_FILES,
                });
            }
            if meta.len() > MAX_CLOTHING_ITEM_XML_BYTES as u64 {
                return Err(FormatError::LimitExceeded {
                    kind: "clothingItem XML bytes",
                    len: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                    max: MAX_CLOTHING_ITEM_XML_BYTES,
                });
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let content = fs::read_to_string(&path)?;
            raw_item_xmls.push((stem.to_owned(), content));
        }

        let mut catalog = Self::from_xml_sources(&clothing_xml, &raw_item_xmls, catalog)?;
        let body_locations_lua = game_dir
            .join("media")
            .join("lua")
            .join("shared")
            .join("NPCs")
            .join("BodyLocations.lua");
        if let Ok(meta) = fs::metadata(&body_locations_lua)
            && meta.is_file()
            && meta.len() <= MAX_CLOTHING_XML_BYTES as u64
            && let Ok(lua_src) = fs::read_to_string(&body_locations_lua)
        {
            catalog.exclusive_locations = parse_body_location_exclusions(&lua_src);
        }
        Ok(catalog)
    }

    /// Parses `clothing.xml` and `(stem, xml)` clothing item definitions against `catalog`.
    fn from_xml_sources(
        clothing_xml: &str,
        clothing_item_xmls: &[(String, String)],
        catalog: &ItemCatalog,
    ) -> Result<Self, FormatError> {
        let (mut female_outfits, mut male_outfits) = parse_clothing_xml(clothing_xml)?;

        // Match PersistentOutfits.initOutfitList: Java String.compareTo (UTF-16/ASCII ordinal)
        // registering female outfits first, then male outfits sharing indices by case-folded name.
        female_outfits.sort_by(|a, b| a.name.cmp(&b.name));
        male_outfits.sort_by(|a, b| a.name.cmp(&b.name));

        let mut indexed_names = Vec::with_capacity(female_outfits.len() + male_outfits.len());
        let mut seen_ci = BTreeSet::new();
        let mut female_by_name = BTreeMap::new();
        let mut male_by_name = BTreeMap::new();

        for outfit in female_outfits {
            let key = outfit.name.to_ascii_lowercase();
            if seen_ci.insert(key.clone()) {
                indexed_names.push(key.clone());
            }
            female_by_name.entry(key).or_insert(outfit);
        }
        for outfit in male_outfits {
            let key = outfit.name.to_ascii_lowercase();
            if seen_ci.insert(key.clone()) {
                indexed_names.push(key.clone());
            }
            male_by_name.entry(key).or_insert(outfit);
        }

        let catalog_index = build_catalog_clothing_index(catalog);
        let mut assets_by_guid = BTreeMap::new();
        let mut assets_by_stem = BTreeMap::new();

        for (stem, xml) in clothing_item_xmls {
            let parsed = parse_clothing_item_xml(xml)?;
            let stem_ci = stem.to_ascii_lowercase();
            let Some(target) = catalog_index.get(&stem_ci) else {
                continue;
            };
            let asset = ClothingAsset {
                full_type: target.full_type.clone(),
                body_location: target.body_location.clone(),
                chance_to_fall: target.chance_to_fall,
                allow_random_tint: parsed.allow_random_tint,
                base_texture_count: parsed.base_texture_count,
                texture_choice_count: parsed.texture_choice_count,
                spawn_with: parsed.spawn_with,
            };
            if !parsed.guid.is_empty() {
                assets_by_guid
                    .entry(parsed.guid)
                    .or_insert_with(|| asset.clone());
            }
            assets_by_stem.entry(stem_ci).or_insert(asset);
        }

        Ok(Self {
            indexed_names,
            female_by_name,
            male_by_name,
            assets_by_guid,
            assets_by_stem,
            exclusive_locations: BTreeSet::new(),
        })
    }

    /// Deterministically resolves a vanilla `PersistentOutfits` `outfit_id` into concrete
    /// catalog clothing items with non-empty body locations and valid visual parameters.
    #[must_use]
    pub fn resolve_outfit_id(&self, outfit_id: i32) -> Vec<ResolvedOutfitItem> {
        if outfit_id == 0 {
            return Vec::new();
        }
        let raw = outfit_id as u32;
        let female = (raw & FEMALE_BIT) != 0;
        let no_hat = (raw & NO_HAT_BIT) != 0;
        let outfit_index = ((raw >> 16) & OUTFIT_INDEX_MASK) as usize;
        let seed = raw & SEED_MASK;

        let Some(name_ci) = self.indexed_names.get(outfit_index) else {
            return Vec::new();
        };
        let outfit = if female {
            self.female_by_name.get(name_ci)
        } else {
            self.male_by_name.get(name_ci)
        };
        let Some(outfit) = outfit else {
            return Vec::new();
        };

        let mut rng = DeterministicRng::new(female, outfit_index as u32, seed);
        let mut resolved = Vec::new();

        // 1. Default pants (matches HumanVisual.dressInOutfit + DefaultClothing.lua).
        if outfit.pants {
            let pants_stem = if outfit.allow_pants_hue {
                "trousers_defaulttexture_hue"
            } else if outfit.allow_pants_tint {
                "trousers_defaulttexture_tint"
            } else {
                "trousers_defaulttexture"
            };
            if let Some(asset) = self.assets_by_stem.get(pants_stem) {
                self.push_or_replace(&mut resolved, resolve_asset(asset, &mut rng));
            }
        }

        // 2. Default top (matches Outfit.Randomize + HumanVisual.dressInOutfit).
        if outfit.top {
            let has_tshirt = rng.next_bound(2) == 0;
            let has_tshirt_decal = rng.next_bound(4) == 0;
            let top_stem = if has_tshirt {
                if has_tshirt_decal && outfit.allow_tshirt_decal {
                    if outfit.allow_top_tint {
                        "tshirt_defaultdecal_tint"
                    } else {
                        "tshirt_defaultdecal"
                    }
                } else if outfit.allow_top_tint {
                    "tshirt_defaulttexture_tint"
                } else {
                    "tshirt_defaulttexture"
                }
            } else if outfit.allow_top_tint {
                "vest_defaulttexture_tint"
            } else {
                "vest_defaulttexture"
            };
            if let Some(asset) = self.assets_by_stem.get(top_stem) {
                self.push_or_replace(&mut resolved, resolve_asset(asset, &mut rng));
            }
        }

        // 3. Explicit outfit items (matches ClothingItemReference.randomize + m_SpawnWith).
        for item_ref in &outfit.items {
            let picked = pick_item_ref(item_ref, &mut rng);
            let active = item_ref.probability >= 1.0
                || (item_ref.probability > 0.0 && rng.next_f32() <= item_ref.probability);
            if !active {
                continue;
            }
            let Some(asset) = self.assets_by_guid.get(&picked.item_guid) else {
                continue;
            };
            if no_hat && asset.chance_to_fall > 0 {
                continue;
            }
            let primary = resolve_asset(asset, &mut rng);
            let primary_tint = primary.tint_rgb;
            let primary_tex = primary.texture_choice;
            let primary_base = primary.base_texture;
            self.push_or_replace(&mut resolved, primary);

            for spawn_guid in &asset.spawn_with {
                let Some(companion) = self.assets_by_guid.get(spawn_guid) else {
                    continue;
                };
                if no_hat && companion.chance_to_fall > 0 {
                    continue;
                }
                let mut companion_item = resolve_asset(companion, &mut rng);
                if companion.allow_random_tint && primary_tint.is_some() {
                    companion_item.tint_rgb = primary_tint;
                }
                if primary_tex >= 0 && (primary_tex as usize) < companion.texture_choice_count {
                    companion_item.texture_choice = primary_tex;
                }
                if primary_base >= 0 && (primary_base as usize) < companion.base_texture_count {
                    companion_item.base_texture = primary_base;
                }
                self.push_or_replace(&mut resolved, companion_item);
            }
        }

        resolved
    }

    /// Returns the number of male outfits loaded from `clothing.xml`.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 diagnostics accessor for OutfitCatalog
    pub fn male_outfit_count(&self) -> usize {
        self.male_by_name.len()
    }

    /// Returns the number of female outfits loaded from `clothing.xml`.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 diagnostics accessor for OutfitCatalog
    pub fn female_outfit_count(&self) -> usize {
        self.female_by_name.len()
    }

    /// Returns the number of `clothingItems/*.xml` GUIDs matched to valid catalog items.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 diagnostics accessor for OutfitCatalog
    pub fn matched_guid_count(&self) -> usize {
        self.assets_by_guid.len()
    }

    fn push_or_replace(&self, resolved: &mut Vec<ResolvedOutfitItem>, item: ResolvedOutfitItem) {
        let new_norm = normalize_body_location(&item.body_location);
        resolved.retain(|existing| {
            let existing_norm = normalize_body_location(&existing.body_location);
            existing_norm != new_norm
                && !self
                    .exclusive_locations
                    .contains(&(new_norm.clone(), existing_norm))
        });
        resolved.push(item);
    }
}

fn build_catalog_clothing_index(catalog: &ItemCatalog) -> BTreeMap<String, CatalogClothingTarget> {
    let mut index: BTreeMap<String, CatalogClothingTarget> = BTreeMap::new();
    for (full_type, def) in catalog.iter() {
        let Some(ci_name) = def
            .property("ClothingItem")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(body_location) = def
            .property("BodyLocation")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                def.property("CanBeEquipped")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        else {
            continue;
        };
        let chance_to_fall = def
            .property("ChanceToFall")
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let key = ci_name.to_ascii_lowercase();
        let target = CatalogClothingTarget {
            full_type: full_type.to_owned(),
            body_location: body_location.to_owned(),
            chance_to_fall,
        };
        match index.get(&key) {
            None => {
                index.insert(key, target);
            }
            Some(existing)
                if !existing.full_type.starts_with("Base.") && full_type.starts_with("Base.") =>
            {
                index.insert(key, target);
            }
            Some(_) => {}
        }
    }
    index
}

fn pick_item_ref<'a>(
    item_ref: &'a ClothingItemRef,
    rng: &mut DeterministicRng,
) -> &'a ClothingItemRef {
    if item_ref.sub_items.is_empty() {
        return item_ref;
    }
    let choice = rng.next_bound((item_ref.sub_items.len() + 1) as u32) as usize;
    if choice == 0 {
        return item_ref;
    }
    match item_ref.sub_items.get(choice - 1) {
        Some(sub) => pick_item_ref(sub, rng),
        None => item_ref,
    }
}

fn resolve_asset(asset: &ClothingAsset, rng: &mut DeterministicRng) -> ResolvedOutfitItem {
    let base_texture = if asset.base_texture_count > 0 {
        rng.next_bound(asset.base_texture_count as u32) as i32
    } else {
        -1
    };
    let texture_choice = if asset.texture_choice_count > 0 {
        rng.next_bound(asset.texture_choice_count as u32) as i32
    } else {
        -1
    };
    let tint_rgb = asset.allow_random_tint.then(|| random_tint_rgb(rng));

    ResolvedOutfitItem {
        full_type: asset.full_type.clone(),
        body_location: asset.body_location.clone(),
        texture_choice,
        base_texture,
        tint_rgb,
    }
}

fn normalize_body_location(raw: &str) -> String {
    let trimmed = raw.trim();
    let unprefixed = trimmed
        .split_once(':')
        .map_or(trimmed, |(_, suffix)| suffix);
    unprefixed
        .chars()
        .filter(|ch| *ch != '_')
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn parse_body_location_exclusions(lua_src: &str) -> BTreeSet<(String, String)> {
    let mut pairs = BTreeSet::new();
    for line in lua_src.lines() {
        let code = line.split("--").next().unwrap_or("").trim();
        let Some(start) = code.find("setExclusive(") else {
            continue;
        };
        let rest = code.get(start + "setExclusive(".len()..).unwrap_or("");
        let Some(end) = rest.find(')') else {
            continue;
        };
        let args = rest.get(..end).unwrap_or("");
        let Some((lhs, rhs)) = args.split_once(',') else {
            continue;
        };
        let a = extract_body_location_ident(lhs);
        let b = extract_body_location_ident(rhs);
        if !a.is_empty() && !b.is_empty() {
            pairs.insert((a.clone(), b.clone()));
            pairs.insert((b, a));
        }
    }
    pairs
}

fn extract_body_location_ident(expr: &str) -> String {
    let trimmed = expr.trim().trim_matches('"').trim_matches('\'');
    let ident = trimmed
        .rsplit_once('.')
        .map_or(trimmed, |(_, suffix)| suffix);
    normalize_body_location(ident)
}

/// Deterministic SplitMix64 generator seeded solely from `(female, outfit_index, seed)`.
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    fn new(female: bool, outfit_index: u32, seed: u32) -> Self {
        let packed = (u64::from(female) << 48)
            | (u64::from(outfit_index) << 16)
            | u64::from(seed)
            | 0xA076_1D64_0000_0000;
        let mut rng = Self {
            state: packed ^ 0x9E37_79B9_7F4A_7C15,
        };
        let _ = rng.next_u64();
        rng
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        crate::loot::mix64(self.state)
    }

    fn next_bound(&mut self, bound: u32) -> u32 {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() % u64::from(bound)) as u32
    }

    fn next_f32(&mut self) -> f32 {
        // 24-bit mantissa uniform float in [0.0, 1.0).
        let bits = (self.next_u64() >> 40) as u32;
        (bits as f32) * (1.0 / 16_777_216.0)
    }
}

/// Generates a natural clothing RGB tint matching `OutfitRNG.randomImmutableColor`:
/// `H in [0, 1)`, `S in [0, 0.6)`, `B in [0.2, 0.9)`.
fn random_tint_rgb(rng: &mut DeterministicRng) -> [u8; 3] {
    let hue = rng.next_f32();
    let sat = rng.next_f32() * 0.6;
    let val = 0.2 + rng.next_f32() * 0.7;
    hsb_to_rgb(hue, sat, val)
}

fn hsb_to_rgb(hue: f32, sat: f32, val: f32) -> [u8; 3] {
    let h = (hue.rem_euclid(1.0)) * 6.0;
    let sector = h.floor() as u32;
    let f = h - h.floor();
    let p = val * (1.0 - sat);
    let q = val * (1.0 - sat * f);
    let t = val * (1.0 - sat * (1.0 - f));
    let (r, g, b) = match sector {
        0 => (val, t, p),
        1 => (q, val, p),
        2 => (p, val, t),
        3 => (p, q, val),
        4 => (t, p, val),
        _ => (val, p, q),
    };
    [
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

// ---------------------------------------------------------------------------
// Minimal safe XML subset parser for clothing.xml and clothingItems/*.xml
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct XmlNode {
    tag: String,
    text: String,
    children: Vec<XmlNode>,
}

struct ParsedClothingItemXml {
    guid: String,
    allow_random_tint: bool,
    base_texture_count: usize,
    texture_choice_count: usize,
    spawn_with: Vec<String>,
}

fn parse_clothing_xml(xml: &str) -> Result<(Vec<OutfitDef>, Vec<OutfitDef>), FormatError> {
    if xml.len() > MAX_CLOTHING_XML_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "clothing.xml bytes",
            len: xml.len(),
            max: MAX_CLOTHING_XML_BYTES,
        });
    }
    let root = parse_xml_document(xml, "clothing.xml")?;
    if root.tag != "outfitManager" {
        return Err(FormatError::InvalidLayout {
            context: "clothing.xml",
            message: format!("expected root <outfitManager>, found <{}>", root.tag),
        });
    }

    let mut female = Vec::new();
    let mut male = Vec::new();
    for child in &root.children {
        match child.tag.as_str() {
            "m_FemaleOutfits" => {
                if let Some(outfit) = parse_outfit_node(child) {
                    female.push(outfit);
                }
            }
            "m_MaleOutfits" => {
                if let Some(outfit) = parse_outfit_node(child) {
                    male.push(outfit);
                }
            }
            _ => {}
        }
    }
    Ok((female, male))
}

fn parse_outfit_node(node: &XmlNode) -> Option<OutfitDef> {
    let mut name = String::new();
    let mut top = true;
    let mut pants = true;
    let mut allow_pants_hue = true;
    let mut allow_pants_tint = false;
    let mut allow_top_tint = true;
    let mut allow_tshirt_decal = true;
    let mut items = Vec::new();

    for child in &node.children {
        match child.tag.as_str() {
            "m_Name" => name = child.text.trim().to_owned(),
            "m_Top" => top = parse_xml_bool(&child.text, top),
            "m_Pants" => pants = parse_xml_bool(&child.text, pants),
            "m_AllowPantsHue" => allow_pants_hue = parse_xml_bool(&child.text, allow_pants_hue),
            "m_AllowPantsTint" => allow_pants_tint = parse_xml_bool(&child.text, allow_pants_tint),
            "m_AllowTopTint" => allow_top_tint = parse_xml_bool(&child.text, allow_top_tint),
            "m_AllowTShirtDecal" => {
                allow_tshirt_decal = parse_xml_bool(&child.text, allow_tshirt_decal);
            }
            "m_items" => {
                if let Some(item_ref) = parse_item_ref_node(child) {
                    items.push(item_ref);
                }
            }
            _ => {}
        }
    }

    if name.is_empty() {
        return None;
    }

    Some(OutfitDef {
        name,
        top,
        pants,
        allow_pants_hue,
        allow_pants_tint,
        allow_top_tint,
        allow_tshirt_decal,
        items,
    })
}

fn parse_item_ref_node(node: &XmlNode) -> Option<ClothingItemRef> {
    let mut item_guid = String::new();
    let mut probability = 1.0_f32;
    let mut sub_items = Vec::new();

    for child in &node.children {
        match child.tag.as_str() {
            "itemGUID" => item_guid = child.text.trim().to_ascii_lowercase(),
            "probability" => {
                if let Ok(p) = child.text.trim().parse::<f32>()
                    && p.is_finite()
                {
                    probability = p;
                }
            }
            "subItems" => {
                if let Some(sub) = parse_item_ref_node(child) {
                    sub_items.push(sub);
                }
            }
            _ => {}
        }
    }

    if item_guid.is_empty() && sub_items.is_empty() {
        return None;
    }
    Some(ClothingItemRef {
        item_guid,
        probability,
        sub_items,
    })
}

fn parse_clothing_item_xml(xml: &str) -> Result<ParsedClothingItemXml, FormatError> {
    if xml.len() > MAX_CLOTHING_ITEM_XML_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "clothingItem XML bytes",
            len: xml.len(),
            max: MAX_CLOTHING_ITEM_XML_BYTES,
        });
    }
    let root = parse_xml_document(xml, "clothingItem XML")?;
    if root.tag != "clothingItem" {
        return Err(FormatError::InvalidLayout {
            context: "clothingItem XML",
            message: format!("expected root <clothingItem>, found <{}>", root.tag),
        });
    }

    let mut guid = String::new();
    let mut allow_random_tint = false;
    let mut base_texture_count = 0usize;
    let mut texture_choice_count = 0usize;
    let mut spawn_with = Vec::new();

    for child in &root.children {
        match child.tag.as_str() {
            "m_GUID" => guid = child.text.trim().to_ascii_lowercase(),
            "m_AllowRandomTint" => {
                allow_random_tint = parse_xml_bool(&child.text, allow_random_tint);
            }
            "m_BaseTextures" if !child.text.trim().is_empty() => {
                base_texture_count = base_texture_count.saturating_add(1);
            }
            "textureChoices" if !child.text.trim().is_empty() => {
                texture_choice_count = texture_choice_count.saturating_add(1);
            }
            "m_SpawnWith" => {
                let target = child.text.trim().to_ascii_lowercase();
                if !target.is_empty() {
                    spawn_with.push(target);
                }
            }
            _ => {}
        }
    }

    Ok(ParsedClothingItemXml {
        guid,
        allow_random_tint,
        base_texture_count,
        texture_choice_count,
        spawn_with,
    })
}

fn parse_xml_bool(raw: &str, default: bool) -> bool {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        true
    } else if trimmed.eq_ignore_ascii_case("false") {
        false
    } else {
        default
    }
}

fn is_xml_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
}

struct XmlParser<'a> {
    src: &'a str,
    pos: usize,
    context: &'static str,
}

fn parse_xml_document(input: &str, context: &'static str) -> Result<XmlNode, FormatError> {
    let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = XmlParser {
        src: stripped,
        pos: 0,
        context,
    };
    parser.skip_prolog()?;
    parser.parse_element(1)
}

impl<'a> XmlParser<'a> {
    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    fn err(&self, message: impl Into<String>) -> FormatError {
        FormatError::InvalidLayout {
            context: self.context,
            message: message.into(),
        }
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        let trimmed_len = rest.trim_start().len();
        self.pos += rest.len().saturating_sub(trimmed_len);
    }

    fn skip_prolog(&mut self) -> Result<(), FormatError> {
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with("<?") {
                let Some(end) = rest.find("?>") else {
                    return Err(self.err("unterminated XML processing instruction"));
                };
                self.pos += end + 2;
            } else if rest.starts_with("<!--") {
                let Some(end) = rest.find("-->") else {
                    return Err(self.err("unterminated XML comment"));
                };
                self.pos += end + 3;
            } else {
                return Ok(());
            }
        }
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlNode, FormatError> {
        if depth > MAX_XML_DEPTH {
            return Err(FormatError::LimitExceeded {
                kind: "XML element depth",
                len: depth,
                max: MAX_XML_DEPTH,
            });
        }
        self.skip_ws();
        let rest = self.rest();
        if !rest.starts_with('<') || rest.starts_with("</") {
            return Err(self.err("expected opening XML tag"));
        }
        let Some(gt_offset) = rest.find('>') else {
            return Err(self.err("unterminated XML opening tag"));
        };
        let header = rest.get(1..gt_offset).unwrap_or("").trim();
        self.pos += gt_offset + 1;

        let (header_body, self_closing) = match header.strip_suffix('/') {
            Some(stripped) => (stripped.trim_end(), true),
            None => (header, false),
        };
        let tag = header_body
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_owned();
        if tag.is_empty() {
            return Err(self.err("empty XML tag name"));
        }
        if self_closing {
            return Ok(XmlNode {
                tag,
                text: String::new(),
                children: Vec::new(),
            });
        }

        let mut text = String::new();
        let mut children = Vec::new();
        loop {
            let cur = self.rest();
            if cur.is_empty() {
                return Err(self.err(format!("unclosed XML tag <{tag}>")));
            }
            if cur.starts_with("</") {
                let Some(end_gt) = cur.find('>') else {
                    return Err(self.err(format!("unterminated closing tag for <{tag}>")));
                };
                let close_tag = cur.get(2..end_gt).unwrap_or("").trim();
                if close_tag != tag {
                    return Err(
                        self.err(format!("mismatched closing tag </{close_tag}> for <{tag}>"))
                    );
                }
                self.pos += end_gt + 1;
                return Ok(XmlNode {
                    tag,
                    text,
                    children,
                });
            }
            if cur.starts_with("<!--") {
                let Some(end) = cur.find("-->") else {
                    return Err(self.err("unterminated XML comment"));
                };
                self.pos += end + 3;
                continue;
            }
            if cur.starts_with("<?") {
                let Some(end) = cur.find("?>") else {
                    return Err(self.err("unterminated XML processing instruction"));
                };
                self.pos += end + 2;
                continue;
            }
            if cur.starts_with('<') {
                children.push(self.parse_element(depth + 1)?);
                continue;
            }
            let next_lt = cur.find('<').unwrap_or(cur.len());
            let chunk = cur.get(..next_lt).unwrap_or("");
            self.pos += next_lt;
            if !chunk.trim().is_empty() {
                unescape_xml_into(chunk, &mut text);
            }
        }
    }
}

fn unescape_xml_into(chunk: &str, out: &mut String) {
    let mut rest = chunk;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after = rest.get(amp + 1..).unwrap_or("");
        if let Some(semi) = after.find(';') {
            let entity = after.get(..semi).unwrap_or("");
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = after.get(semi + 1..).unwrap_or("");
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_catalog() -> ItemCatalog {
        let script = r#"
module Base {
    item Trousers_DefaultTEXTURE_HUE {
        ItemType = base:clothing,
        BodyLocation = base:pants,
        ClothingItem = Trousers_DefaultTEXTURE_HUE,
    }
    item Trousers_DefaultTEXTURE {
        ItemType = base:clothing,
        BodyLocation = base:pants,
        ClothingItem = Trousers_DefaultTEXTURE,
    }
    item Tshirt_DefaultTEXTURE_TINT {
        ItemType = base:clothing,
        BodyLocation = base:tshirt,
        ClothingItem = Tshirt_DefaultTEXTURE_TINT,
    }
    item Tshirt_DefaultDECAL_TINT {
        ItemType = base:clothing,
        BodyLocation = base:tshirt,
        ClothingItem = Tshirt_DefaultDECAL_TINT,
    }
    item Vest_DefaultTEXTURE_TINT {
        ItemType = base:clothing,
        BodyLocation = base:tank_top,
        ClothingItem = Vest_DefaultTEXTURE_TINT,
    }
    item Shoes_Black {
        ItemType = base:clothing,
        BodyLocation = base:shoes,
        ClothingItem = Shoes_Black,
    }
    item Socks_Ankle {
        ItemType = base:clothing,
        BodyLocation = base:socks,
        ClothingItem = Socks_Ankle,
    }
    item Hat_BaseballCap {
        ItemType = base:clothing,
        BodyLocation = base:hat,
        ClothingItem = Hat_BaseballCap,
        ChanceToFall = 50,
    }
    item Jacket_Denim {
        ItemType = base:clothing,
        BodyLocation = base:jacket,
        ClothingItem = Jacket_Denim,
    }
    item Bag_Duffel {
        ItemType = base:container,
        CanBeEquipped = base:back,
        ClothingItem = Bag_Duffel,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();
        catalog
    }

    fn sample_clothing_items() -> Vec<(String, String)> {
        vec![
            (
                "Trousers_DefaultTEXTURE_HUE".to_owned(),
                r#"<?xml version="1.0" encoding="utf-8"?>
<clothingItem>
    <m_GUID>11111111-1111-1111-1111-111111111111</m_GUID>
    <m_AllowRandomHue>true</m_AllowRandomHue>
    <m_AllowRandomTint>false</m_AllowRandomTint>
    <m_BaseTextures>clothes/trousers_mesh/trousers_white</m_BaseTextures>
    <m_BaseTextures>clothes/trousers_mesh/trousers_denim</m_BaseTextures>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Trousers_DefaultTEXTURE".to_owned(),
                r#"<clothingItem>
    <m_GUID>11111111-1111-1111-1111-111111111112</m_GUID>
    <m_AllowRandomTint>false</m_AllowRandomTint>
    <m_BaseTextures>clothes/trousers_mesh/trousers_plain</m_BaseTextures>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Tshirt_DefaultTEXTURE_TINT".to_owned(),
                r#"<clothingItem>
    <m_GUID>22222222-2222-2222-2222-222222222221</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
    <m_BaseTextures>clothes/shirt_tshirt_textures/tshirt_white</m_BaseTextures>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Tshirt_DefaultDECAL_TINT".to_owned(),
                r#"<clothingItem>
    <m_GUID>22222222-2222-2222-2222-222222222222</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
    <m_BaseTextures>clothes/shirt_tshirt_textures/tshirt_decal</m_BaseTextures>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Vest_DefaultTEXTURE_TINT".to_owned(),
                r#"<clothingItem>
    <m_GUID>22222222-2222-2222-2222-222222222223</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
    <m_BaseTextures>clothes/shirt_tshirt_textures/vest_white</m_BaseTextures>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Shoes_Black".to_owned(),
                r#"<clothingItem>
    <m_GUID>33333333-3333-3333-3333-333333333333</m_GUID>
    <m_AllowRandomTint>false</m_AllowRandomTint>
    <textureChoices>clothes/shoes/shoes_black</textureChoices>
    <textureChoices>clothes/shoes/shoes_brown</textureChoices>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Socks_Ankle".to_owned(),
                r#"<clothingItem>
    <m_GUID>44444444-4444-4444-4444-444444444444</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Hat_BaseballCap".to_owned(),
                r#"<clothingItem>
    <m_GUID>55555555-5555-5555-5555-555555555555</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
    <textureChoices>clothes/hat/cap_red</textureChoices>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Jacket_Denim".to_owned(),
                r#"<clothingItem>
    <m_GUID>66666666-6666-6666-6666-666666666666</m_GUID>
    <m_AllowRandomTint>false</m_AllowRandomTint>
    <textureChoices>clothes/jacket/denim_blue</textureChoices>
</clothingItem>"#
                    .to_owned(),
            ),
            (
                "Bag_Duffel".to_owned(),
                r#"<clothingItem>
    <m_GUID>77777777-7777-7777-7777-777777777777</m_GUID>
    <m_AllowRandomTint>true</m_AllowRandomTint>
</clothingItem>"#
                    .to_owned(),
            ),
        ]
    }

    #[test]
    fn resolves_persistent_outfit_indices_deterministically_with_defaults_and_tints() {
        let clothing_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- test comment -->
<outfitManager>
    <m_FemaleOutfits>
        <m_Name>Zeta</m_Name>
        <m_Top>false</m_Top>
        <m_Pants>false</m_Pants>
        <m_items>
            <itemGUID>33333333-3333-3333-3333-333333333333</itemGUID>
        </m_items>
    </m_FemaleOutfits>
    <m_FemaleOutfits>
        <m_Name>Alpha</m_Name>
        <m_items>
            <itemGUID>33333333-3333-3333-3333-333333333333</itemGUID>
        </m_items>
        <m_items>
            <itemGUID>44444444-4444-4444-4444-444444444444</itemGUID>
        </m_items>
        <m_items>
            <itemGUID>55555555-5555-5555-5555-555555555555</itemGUID>
        </m_items>
    </m_FemaleOutfits>
    <m_MaleOutfits>
        <m_Name>Alpha</m_Name>
        <m_AllowPantsHue>false</m_AllowPantsHue>
        <m_items>
            <itemGUID>33333333-3333-3333-3333-333333333333</itemGUID>
        </m_items>
        <m_items>
            <probability>1.0</probability>
            <itemGUID>66666666-6666-6666-6666-666666666666</itemGUID>
            <subItems>
                <itemGUID>77777777-7777-7777-7777-777777777777</itemGUID>
            </subItems>
        </m_items>
    </m_MaleOutfits>
    <m_MaleOutfits>
        <m_Name>BetaMaleOnly</m_Name>
        <m_Top>false</m_Top>
        <m_Pants>false</m_Pants>
        <m_items>
            <itemGUID>77777777-7777-7777-7777-777777777777</itemGUID>
        </m_items>
    </m_MaleOutfits>
</outfitManager>"#;

        let catalog = sample_catalog();
        let outfits =
            OutfitCatalog::from_xml_sources(clothing_xml, &sample_clothing_items(), &catalog)
                .unwrap();

        assert_eq!(outfits.female_outfit_count(), 2);
        assert_eq!(outfits.male_outfit_count(), 2);
        assert_eq!(outfits.matched_guid_count(), 10);

        // Female sorted: [0]=Alpha, [1]=Zeta. Male-only appended: [2]=BetaMaleOnly.
        assert_eq!(outfits.resolve_outfit_id(0), Vec::new());

        let female_alpha_id = (FEMALE_BIT | 42) as i32;
        let run_a = outfits.resolve_outfit_id(female_alpha_id);
        let run_b = outfits.resolve_outfit_id(female_alpha_id);
        assert_eq!(run_a, run_b, "resolution must be strictly deterministic");
        assert_eq!(run_a.len(), 5, "pants + top + shoes + socks + hat");

        for item in &run_a {
            assert!(catalog.get(&item.full_type).is_some());
            assert!(!item.body_location.is_empty());
        }
        let socks = run_a
            .iter()
            .find(|i| i.full_type == "Base.Socks_Ankle")
            .unwrap();
        assert!(
            socks.tint_rgb.is_some(),
            "allow_random_tint must always produce a concrete RGB tint"
        );
        let shoes = run_a
            .iter()
            .find(|i| i.full_type == "Base.Shoes_Black")
            .unwrap();
        assert_eq!(shoes.tint_rgb, None);
        assert!((0..2).contains(&shoes.texture_choice));

        // NO_HAT_BIT drops items with ChanceToFall > 0.
        let female_alpha_no_hat = (FEMALE_BIT | NO_HAT_BIT | 42) as i32;
        let no_hat_items = outfits.resolve_outfit_id(female_alpha_no_hat);
        assert!(
            no_hat_items
                .iter()
                .all(|i| i.full_type != "Base.Hat_BaseballCap")
        );

        // Male-only outfit sits at index 2 and resolves CanBeEquipped = base:back.
        let male_beta_id = ((2u32 << 16) | 7) as i32;
        let beta = outfits.resolve_outfit_id(male_beta_id);
        assert_eq!(beta.len(), 1);
        assert_eq!(beta[0].full_type, "Base.Bag_Duffel");
        assert_eq!(beta[0].body_location, "base:back");
        assert!(beta[0].tint_rgb.is_some());

        // Male Alpha shares index 0 with Female Alpha, using AllowPantsHue=false.
        let male_alpha_id = 19_i32;
        let male_alpha = outfits.resolve_outfit_id(male_alpha_id);
        assert!(
            male_alpha
                .iter()
                .any(|i| i.full_type == "Base.Trousers_DefaultTEXTURE")
        );
    }

    #[test]
    fn rejects_malformed_and_mismatched_xml() {
        let catalog = sample_catalog();
        let err = OutfitCatalog::from_xml_sources(
            "<outfitManager><m_Name></wrong></outfitManager>",
            &[],
            &catalog,
        )
        .unwrap_err();
        assert!(matches!(err, FormatError::InvalidLayout { .. }));

        let wrong_root =
            OutfitCatalog::from_xml_sources("<otherRoot/>", &[], &catalog).unwrap_err();
        assert!(matches!(wrong_root, FormatError::InvalidLayout { .. }));
    }

    #[test]
    fn applies_body_location_exclusions_and_loads_from_game_dir() {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_outfits_test_{}_{}",
            std::process::id(),
            unique
        ));
        let clothing_dir = root.join("media").join("clothing");
        let items_dir = clothing_dir.join("clothingItems");
        let npcs_dir = root.join("media").join("lua").join("shared").join("NPCs");
        fs::create_dir_all(&items_dir).unwrap();
        fs::create_dir_all(&npcs_dir).unwrap();

        let script = r#"
module Base {
    item Trousers_DefaultTEXTURE_HUE {
        ItemType = base:clothing,
        BodyLocation = base:pants_skinny,
        ClothingItem = Trousers_DefaultTEXTURE_HUE,
    }
    item Skirt_Normal {
        ItemType = base:clothing,
        BodyLocation = base:skirt,
        ClothingItem = Skirt_Normal,
    }
    item ElbowPad_Left {
        ItemType = base:clothing,
        BodyLocation = base:elbow_left,
        ClothingItem = ElbowPad_Left,
    }
    item ElbowPad_Right {
        ItemType = base:clothing,
        BodyLocation = base:elbow_right,
        ClothingItem = ElbowPad_Right,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        fs::write(
            clothing_dir.join("clothing.xml"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<outfitManager>
    <m_FemaleOutfits>
        <m_Name>SkirtTest</m_Name>
        <m_Top>false</m_Top>
        <m_Pants>true</m_Pants>
        <m_items>
            <itemGUID>aaaa0000-0000-0000-0000-000000000002</itemGUID>
        </m_items>
        <m_items>
            <itemGUID>aaaa0000-0000-0000-0000-000000000003</itemGUID>
        </m_items>
    </m_FemaleOutfits>
</outfitManager>"#,
        )
        .unwrap();
        fs::write(
            items_dir.join("Trousers_DefaultTEXTURE_HUE.xml"),
            "<clothingItem><m_GUID>aaaa0000-0000-0000-0000-000000000001</m_GUID></clothingItem>",
        )
        .unwrap();
        fs::write(
            items_dir.join("Skirt_Normal.xml"),
            "<clothingItem><m_GUID>aaaa0000-0000-0000-0000-000000000002</m_GUID><m_AllowRandomTint>true</m_AllowRandomTint></clothingItem>",
        )
        .unwrap();
        fs::write(
            items_dir.join("ElbowPad_Left.xml"),
            "<clothingItem><m_GUID>aaaa0000-0000-0000-0000-000000000003</m_GUID><m_AllowRandomTint>true</m_AllowRandomTint><m_SpawnWith>aaaa0000-0000-0000-0000-000000000004</m_SpawnWith></clothingItem>",
        )
        .unwrap();
        fs::write(
            items_dir.join("ElbowPad_Right.xml"),
            "<clothingItem><m_GUID>aaaa0000-0000-0000-0000-000000000004</m_GUID><m_AllowRandomTint>true</m_AllowRandomTint></clothingItem>",
        )
        .unwrap();
        fs::write(
            npcs_dir.join("BodyLocations.lua"),
            "group:setExclusive(ItemBodyLocation.SKIRT, ItemBodyLocation.PANTS_SKINNY)\n",
        )
        .unwrap();

        let outfits = OutfitCatalog::load_from_game_dir(&root, &catalog).unwrap();
        let resolved = outfits.resolve_outfit_id((FEMALE_BIT | 1) as i32);
        assert!(
            resolved
                .iter()
                .all(|i| i.full_type != "Base.Trousers_DefaultTEXTURE_HUE"),
            "exclusive Skirt must unequip default pants_skinny: {resolved:?}"
        );
        let left = resolved
            .iter()
            .find(|i| i.full_type == "Base.ElbowPad_Left")
            .unwrap();
        let right = resolved
            .iter()
            .find(|i| i.full_type == "Base.ElbowPad_Right")
            .unwrap();
        assert!(left.tint_rgb.is_some());
        assert_eq!(
            left.tint_rgb, right.tint_rgb,
            "m_SpawnWith copies primary tint"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
