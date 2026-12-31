//! Adapter mapping `barricade_formats::ItemCatalog` definitions to `barricade_protocol` wire specs.

use std::collections::BTreeMap;

use barricade_formats::{ItemCatalog, ItemClass, ItemDef, ItemTypedStats};
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, InventoryItem, ItemWireSpec, STARTER_ITEM_BASE,
    VehicleContainerWire, WeaponWireState, WireItemClass, WorldDictWireEntry,
    world_dict_ordered_short_names,
};

use crate::ServerError;
use crate::config::ConfigError;
use crate::world::{
    CharacterSnapshot, ContainerKey, ItemId, ItemRecord, WORLD_DICT_FLAG_OBSOLETE,
    WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA, WorldDictEntry, WorldState,
};

/// Maps all catalog items to persisted `WorldDictionary` short IDs and Build `42.23.0` wire specs.
#[derive(Debug, Clone)]
pub struct ItemFactory {
    catalog: ItemCatalog,
    registry_ids: BTreeMap<String, i16>,
    id_to_full_type: BTreeMap<i16, String>,
    dict_entries: Vec<WorldDictEntry>,
    next_dict_info_id: i16,
    clothing_choices: BTreeMap<String, ClothingChoices>,
}

/// The stock clothing XML gives the legal texture counts and tint/hue policy. These are
/// not yet available through the read-only formats public API (outfit assets are private).
#[derive(Debug, Clone, Copy)]
struct ClothingChoices {
    base: u8,
    texture: u8,
    tint: bool,
    hue: bool,
}

impl ClothingChoices {
    fn from_xml(xml: &str) -> Self {
        let count = |tag: &str| xml.matches(&format!("<{tag}>")).count().min(128) as u8;
        Self {
            base: count("m_BaseTextures"),
            texture: count("textureChoices"),
            tint: xml.contains("<m_AllowRandomTint>true</m_AllowRandomTint>"),
            hue: xml.contains("<m_AllowRandomHue>true</m_AllowRandomHue>"),
        }
    }
    fn resolve(self, id: i32) -> ([Option<u8>; 2], [u8; 3], f32) {
        let hash = barricade_formats::loot::mix64(id as u64);
        let select = |count, shift| {
            if count == 0 {
                None
            } else {
                Some(((hash >> shift) % u64::from(count)) as u8)
            }
        };
        // Match native outfit tint's H [0,1), S [0,0.6), B [0.2,0.9) ranges.
        let tint = if self.tint {
            let unit = |shift: u32| ((hash >> shift) & 0xFFFFu64) as f32 / 65536.0;
            let h = unit(0) * 6.0;
            let s = unit(16) * 0.6;
            let v = 0.2 + unit(32) * 0.7;
            let f = h - h.floor();
            let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
            let rgb = match h as u32 {
                0 => [v, t, p],
                1 => [q, v, p],
                2 => [p, v, t],
                3 => [p, q, v],
                4 => [t, p, v],
                _ => [v, p, q],
            };
            rgb.map(|c| (c * 255.0).round() as u8)
        } else {
            [255; 3]
        };
        let hue = if self.hue {
            ((hash >> 48) % 200) as f32 / 100.0 - 1.0
        } else {
            0.0
        };
        ([select(self.base, 0), select(self.texture, 16)], tint, hue)
    }
}

/// Build 42 uses one model index for model/sprite and the matching IconsForTexture entry.
/// Choose from the intersection of real script lists, once by immutable item identity.
fn model_variant(def: &ItemDef, id: i32) -> Option<i32> {
    let count = |key| {
        def.property(key)
            .map(|value| value.split(';').filter(|v| !v.trim().is_empty()).count())
            .filter(|n| *n > 0)
    };
    let models = [
        "WeaponSpritesByIndex",
        "StaticModelsByIndex",
        "WorldStaticModelsByIndex",
    ]
    .into_iter()
    .filter_map(count)
    .min()?;
    let variants = count("IconsForTexture").map_or(models, |icons| icons.min(models));
    let index = barricade_formats::loot::mix64(id as u64) % variants as u64;
    i32::try_from(index).ok()
}

impl ItemFactory {
    /// Builds an [`ItemFactory`] from a loaded [`ItemCatalog`], seeding a fresh `WorldDictionary`
    /// in Build `42.23.0` Java `HashMap` bucket order (`stock_42_23_order`).
    pub fn from_catalog(catalog: ItemCatalog) -> Result<Self, ServerError> {
        let ordered_base: Vec<String> = catalog
            .stock_42_23_order()
            .into_iter()
            .filter(|ft| catalog.get(ft).is_some_and(|def| def.module == "Base"))
            .map(str::to_owned)
            .collect();
        if ordered_base.is_empty() {
            return Err(
                ConfigError::Invalid("no Base items found under game_dir/media/scripts").into(),
            );
        }
        let mut entries = Vec::with_capacity(ordered_base.len());
        let mut next_id = 0i16;
        for full_type in ordered_base {
            entries.push(WorldDictEntry {
                id: next_id,
                full_type,
                flags: WORLD_DICT_FLAG_VANILLA,
            });
            next_id = next_id
                .checked_add(1)
                .ok_or(ProtocolError::InvalidField("item count"))?;
        }
        Self::from_catalog_and_world_dict(catalog, &entries, next_id)
    }

    /// Builds an [`ItemFactory`] adopting an authoritative persisted `WorldDictionary` table
    /// (preserving exact IDs and tombstoned/removed entries verbatim across restarts/mod updates).
    pub fn from_catalog_and_world_dict(
        catalog: ItemCatalog,
        entries: &[WorldDictEntry],
        next_dict_info_id: i16,
    ) -> Result<Self, ServerError> {
        if entries.is_empty() {
            return Err(
                ConfigError::Invalid("persisted WorldDictionary has no item entries").into(),
            );
        }
        let mut registry_ids = BTreeMap::new();
        let mut id_to_full_type = BTreeMap::new();
        for entry in entries {
            if entry.id < 0 || entry.id >= next_dict_info_id {
                return Err(ProtocolError::InvalidField("item registry ID").into());
            }
            if id_to_full_type
                .insert(entry.id, entry.full_type.clone())
                .is_some()
            {
                return Err(ProtocolError::InvalidField("duplicate item registry ID").into());
            }
            let active = (entry.flags & (WORLD_DICT_FLAG_REMOVED | WORLD_DICT_FLAG_OBSOLETE)) == 0;
            if active {
                registry_ids.insert(entry.full_type.clone(), entry.id);
            }
        }
        Ok(Self {
            catalog,
            registry_ids,
            id_to_full_type,
            dict_entries: entries.to_vec(),
            next_dict_info_id,
            clothing_choices: BTreeMap::new(),
        })
    }

    /// Load only script-linked stock XML files. The generated item's immutable ID and these
    /// bounded asset choices determine appearance on every transfer, including after reload.
    pub(crate) fn load_clothing_choices(&mut self, game: &std::path::Path) -> std::io::Result<()> {
        let root = game.join("media/clothing/clothingItems");
        for (full_type, def) in self.catalog.iter() {
            let Some(name) = def.property("ClothingItem").filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            }) else {
                continue;
            };
            let file = root.join(format!("{name}.xml"));
            if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
                continue;
            }
            let xml = std::fs::read_to_string(file)?;
            self.clothing_choices
                .insert(full_type.to_owned(), ClothingChoices::from_xml(&xml));
        }
        Ok(())
    }

    /// Minimal built-in catalog used by headless tests when `game_dir == None`.
    pub fn fallback_catalog() -> Result<ItemCatalog, ServerError> {
        const FALLBACK_SCRIPT: &str = r#"
module Base {
    item Sheet { ItemType = base:normal, Weight = 1.0, Tags = base:isfirefuel;base:isfiretinder;base:sheet, }
    item SheetRope { ItemType = base:normal, Weight = 0.8, Tags = base:rope;base:isfirefuel;base:isfiretinder, }
    item Nails { ItemType = base:normal, Weight = 0.05, Tags = base:fishinghook;base:hasmetal, }
    item Screwdriver { ItemType = base:weapon, Weight = 0.5, ConditionMax = 10, IconsForTexture = Screwdriver_Blue;Screwdriver, WeaponSpritesByIndex = Screwdriver;Screwdriver_Red, Tags = base:screwdriver;base:hasmetal, }
    item Plank { ItemType = base:weapon, Weight = 3.0, ConditionMax = 10, TreeDamage = 0, Tags = base:nomaintenancexp;base:isfirefuel;base:repairwithglue;base:repairwithtape, }
    item BlowTorch { ItemType = base:drainable, Weight = 1.0, Tags = base:blowtorch, UseDelta = 0.1, }
    item SheetMetal { ItemType = base:normal, Weight = 2.0, Tags = base:smeltablesteellarge;base:hasmetal, }
    item MetalBar { ItemType = base:weapon, Weight = 1.5, ConditionMax = 8, TreeDamage = 0, Tags = base:hasmetal;base:nomaintenancexp;base:killanimal;base:smeltablesteelmediumplus, }
    item Log { ItemType = base:normal, Weight = 9.0, Tags = base:isfirefuel;base:log, }
    item Sapling { ItemType = base:weapon, Weight = 2.0, ConditionMax = 5, TreeDamage = 0, Tags = base:woodhandle;base:longstick;base:nomaintenancexp;base:isfirefuel;base:repairwithglue;base:repairwithtape;base:carvelongstick;base:makewoodcharcoallarge, }
    item TreeBranch2 { Weight = 2.0, ItemType = base:weapon, ConditionMax = 5, TreeDamage = 0, Tags = base:woodhandle;base:nomaintenancexp;base:isfirefuel;base:repairwithglue;base:repairwithtape;base:makewoodcharcoallarge, }
    item Twigs { ItemType = base:normal, Weight = 0.2, Tags = base:isfirefuel;base:isfiretinder, }
    item Splinters { ItemType = base:normal, Weight = 0.2, Tags = base:isfirefuel;base:isfiretinder, }
    item BookCarpentry1 { ItemType = base:literature, Weight = 1.0, LvlSkillTrained = 1, NumLevelsTrained = 2, NumberOfPages = 220, SkillTrained = Carpentry, }
    item Magazine { ItemType = base:literature, Weight = 0.5, BoredomChange = -20, StressChange = -15, Tags = base:magazine, }
    item MagazineCrossword { ItemType = base:literature, Weight = 0.5, BoredomChange = -20, StressChange = -15, Tags = base:consumeonread;base:magazine, }
    item Pills { ItemType = base:drainable, Weight = 0.2, UseDelta = 0.1, Tags = base:consumable, }
    item PillsBeta { ItemType = base:drainable, Weight = 0.2, UseDelta = 0.1, Tags = base:consumable, }
    item PillsVitamins { ItemType = base:drainable, Weight = 0.2, UseDelta = 0.2, StressChange = 1, Tags = base:consumable, }
    item PillsAntiDep { ItemType = base:drainable, Weight = 0.2, UseDelta = 0.1, Tags = base:consumable, }
    item PillsSleepingTablets { ItemType = base:drainable, Weight = 0.2, UseDelta = 0.1, Tags = base:consumable, }
    item LargeBranch { ItemType = base:weapon, Weight = 6.0, ConditionMax = 10, TreeDamage = 1, Tags = base:isfirefuel;base:repairwithglue;base:repairwithtape;base:nomaintenancexp, }
    item Apple {
        ItemType = base:food,
        Weight = 0.2,
        ConditionMax = 100,
        HungerChange = -16,
        ThirstChange = -7,
        Calories = 95,
        Proteins = 0.47,
        Lipids = 0.31,
        Carbohydrates = 25.13,
        DaysFresh = 5,
        DaysTotallyRotten = 8,
    }
    item Axe {
        ItemType = base:weapon,
        Weight = 3.0,
        ConditionMax = 100,
        MaxRange = 1.2,
        MaxDamage = 2.0,
        DoorDamage = 35,
        TreeDamage = 35,
        Tags = base:choptree;base:cutplant;base:removebarricade;base:sharpenable;base:killanimal;base:repairwithtape;base:repairwithglue;base:hasmetal,
        AttachmentType = BigWeapon,
    }
    item Pistol {
        ItemType = base:weapon,
        Weight = 1.5,
        ConditionMax = 10,
        ClipSize = 15,
        MaxAmmo = 15,
        MaxDamage = 1.0,
        MaxRange = 15.0,
        IsAimedFirearm = true,
    }
    item Bag_DuffelBag {
        ItemType = base:container,
        Weight = 1.0,
        ConditionMax = 100,
        Capacity = 18,
        WeightReduction = 65,
        CanBeEquipped = base:back,
        ClothingItem = Bag_DuffelBag,
    }
    item Bandage {
        ItemType = base:normal,
        CanBandage = true,
        BandagePower = 4.0,
        ReplaceOnUse = Base.BandageDirty,
        Weight = 0.1,
        ConditionMax = 100,
    }
    item BandageDirty {
        ItemType = base:normal,
        CanBandage = true,
        BandagePower = 0.5,
        ItemAfterCleaning = Base.Bandage,
        Tags = base:canbewashed;base:reusablebandage,
        Weight = 0.1,
    }
    item BaseballBat {
        ItemType = base:weapon,
        Weight = 2.0,
        ConditionMax = 100,
    }
    item Jacket_Black {
        ItemType = base:clothing,
        Weight = 2.0,
        BodyLocation = base:jacket,
        ClothingItem = Jacket_Black,
    }
    item Belt2 {
        ItemType = base:clothing,
        Weight = 0.2,
        ConditionMax = 100,
        BodyLocation = base:belt,
        ClothingItem = Belt,
    }
    item BerryGeneric1 {
        ItemType = base:food,
        Weight = 0.1,
        ConditionMax = 100,
        HungerChange = -10,
        Calories = 40,
        DaysFresh = 3,
        DaysTotallyRotten = 6,
    }
    item Book {
        ItemType = base:literature,
        Weight = 0.5,
        ConditionMax = 100,
        NumberOfPages = 220,
    }
    item Hammer {
        ItemType = base:weapon,
        Tags = base:hammer;base:removebarricade;base:hastoolhead;base:killanimal;base:repairwithglue;base:repairwithtape;base:hasmetal,
        Weight = 1.5,
        ConditionMax = 100,
    }
    item Hat_GolfHat {
        ItemType = base:clothing,
        Weight = 0.2,
        ConditionMax = 100,
        BodyLocation = base:hat,
    }
    item MushroomGeneric5 {
        ItemType = base:food,
        Weight = 0.1,
        ConditionMax = 100,
        HungerChange = -10,
        Calories = 35,
        DaysFresh = 3,
        DaysTotallyRotten = 6,
    }
    item Shirt_CropTopTINT {
        ItemType = base:clothing,
        Weight = 0.3,
        ConditionMax = 100,
        BodyLocation = base:tanktop,
    }
    item Shirt_HawaiianTINT {
        ItemType = base:clothing,
        Weight = 0.4,
        ConditionMax = 100,
        BodyLocation = base:shortsleeveshirt,
    }
    item Shoes_Strapped {
        ItemType = base:clothing,
        Weight = 0.8,
        ConditionMax = 100,
        BodyLocation = base:shoes,
    }
    item Socks_Long {
        ItemType = base:clothing,
        Weight = 0.1,
        ConditionMax = 100,
        BodyLocation = base:socks,
    }
    item Trousers_Denim {
        ItemType = base:clothing,
        Weight = 1.0,
        ConditionMax = 100,
        BodyLocation = base:pants,
    }
    item BottleCrafted {
        ItemType = base:normal,
        Weight = 0.1,
        Tags = base:glass;base:glassbottle;base:cookable,
        component FluidContainer {
            ContainerName = Bottle,
            Capacity = 1.0,
        }
    }
    item WaterBottle {
        ItemType = base:normal,
        Weight = 0.8,
        ConditionMax = 100,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(FALLBACK_SCRIPT)?;
        Ok(catalog)
    }

    /// Minimal built-in factory used by headless tests when `game_dir == None`.
    pub fn fallback_minimal() -> Result<Self, ServerError> {
        Self::from_catalog(Self::fallback_catalog()?)
    }

    #[must_use]
    pub fn catalog(&self) -> &ItemCatalog {
        &self.catalog
    }

    #[must_use]
    pub fn registry_ids(&self) -> &BTreeMap<String, i16> {
        &self.registry_ids
    }

    #[must_use]
    pub fn next_dict_info_id(&self) -> i16 {
        self.next_dict_info_id
    }

    /// Returns persisted `WorldDictionary` wire entries (preserving IDs and removed/obsolete flags)
    /// for `connection_details_with_dictionary` (`0x002B/0`).
    pub fn wire_dict_entries(&self) -> Result<Vec<WorldDictWireEntry<'_>>, ProtocolError> {
        let mut out = Vec::with_capacity(self.dict_entries.len());
        for entry in &self.dict_entries {
            let short_name = entry
                .full_type
                .strip_prefix("Base.")
                .unwrap_or(&entry.full_type);
            if short_name.is_empty() || short_name.contains('.') {
                return Err(ProtocolError::InvalidField("item name"));
            }
            out.push(WorldDictWireEntry {
                id: entry.id,
                short_name,
                flags: entry.flags,
            });
        }
        Ok(out)
    }

    /// Returns the ordered short names matching contiguous `registry_ids` for `connection_details`.
    pub fn ordered_short_names(&self) -> Result<Vec<&str>, ProtocolError> {
        world_dict_ordered_short_names(&self.registry_ids)
    }

    /// Returns `true` when `full_type` can be safely minted into world loot containers.
    ///
    /// Explicitly excludes `ItemClass::Animal` (`Base.Animal` requires >=259B `IsoAnimal` payload)
    /// and unsupported `ItemClass::KeyRing`, as well as removed/unknown dictionary entries.
    #[must_use]
    pub fn is_mintable(&self, full_type: &str) -> bool {
        let Some(def) = self.lookup_def(full_type) else {
            return false;
        };
        if !self.registry_ids.contains_key(&def.full_type) {
            return false;
        }
        !matches!(
            def.typed_stats().class,
            ItemClass::Animal | ItemClass::KeyRing
        )
    }

    /// Resolves `"Base.<short>"` or `"<short>"` to its active `WorldDictionary` short ID.
    #[must_use]
    pub fn registry_id(&self, full_type: &str) -> Option<i16> {
        if let Some(&id) = self.registry_ids.get(full_type) {
            return Some(id);
        }
        if !full_type.contains('.') {
            return self.registry_ids.get(&format!("Base.{full_type}")).copied();
        }
        None
    }

    /// Returns `(body_location, clothing_item)` for a `WorldDictionary` short ID.
    #[must_use]
    pub fn worn_metadata(&self, registry_id: i16) -> Option<(String, Option<String>)> {
        let full_type = self.id_to_full_type.get(&registry_id)?;
        let def = self.catalog.get(full_type)?;
        Some((
            self.body_location_for_type(full_type)?,
            get_non_empty_prop_ci(def, "ClothingItem"),
        ))
    }

    pub(crate) fn is_alarm_watch(&self, registry_id: i16) -> Option<bool> {
        let def = self.catalog.get(self.id_to_full_type.get(&registry_id)?)?;
        Some(def.typed_stats().class == ItemClass::AlarmClockClothing)
    }

    /// Returns the safely clamped full condition (signed `i8::MAX` = 127) for freshly minted items.
    #[must_use]
    pub fn default_condition(&self, full_type: &str) -> u16 {
        let Some(def) = self.lookup_def(full_type) else {
            return ItemRecord::DEFAULT_CONDITION;
        };
        let max_cond = def.typed_stats().condition_max.clamp(1, i32::from(i8::MAX));
        max_cond as u16
    }

    /// Returns the item's script weight (default `1.0`).
    #[must_use]
    pub fn item_weight(&self, full_type: &str) -> f32 {
        self.lookup_def(full_type)
            .map_or(1.0, |def| def.typed_stats().weight)
    }

    /// Returns typed stats if the item exists in the loaded catalog.
    #[must_use]
    pub fn typed_stats(&self, full_type: &str) -> Option<ItemTypedStats> {
        self.lookup_def(full_type).map(ItemDef::typed_stats)
    }

    /// Returns `true` when the item's catalog class is `ItemClass::Food`.
    #[must_use]
    pub fn is_food(&self, full_type: &str) -> bool {
        self.lookup_def(full_type)
            .is_some_and(|def| def.typed_stats().class == ItemClass::Food)
    }

    /// Returns the item's wearable `BodyLocation` (`base:hands`, `base:pants`, etc.), if wearable.
    #[must_use]
    pub fn body_location_for_type(&self, full_type: &str) -> Option<String> {
        let def = self.lookup_def(full_type)?;
        let class = def.typed_stats().class;
        let wearable = def.property("Tags").is_some_and(|s| {
            s.split(';')
                .any(|tag| tag.trim().eq_ignore_ascii_case("base:wearable"))
        });
        if (class == ItemClass::Container || wearable)
            && let Some(slot) = get_non_empty_prop_ci(def, "CanBeEquipped")
        {
            return Some(slot);
        }
        matches!(class, ItemClass::Clothing | ItemClass::AlarmClockClothing)
            .then(|| get_non_empty_prop_ci(def, "BodyLocation"))
            .flatten()
    }

    pub(crate) fn clothing_extra_slot(&self, source: &str, target: &str) -> Option<String> {
        let def = self.lookup_def(source)?;
        let (module, short) = target.split_once('.')?;
        let same = def.full_type == target
            && matches!(
                def.typed_stats().class,
                ItemClass::Clothing | ItemClass::AlarmClockClothing | ItemClass::Container
            )
            && get_non_empty_prop_ci(def, "ClothingExtraSubmenu").is_some();
        if !same {
            let options = def.property("ClothingItemExtraOption")?.split(';');
            let listed = def
                .property("ClothingItemExtra")?
                .split(';')
                .zip(options)
                .any(|(s, option)| {
                    let name = s.trim();
                    !option.trim().is_empty()
                        && (name == target || (module == def.module && name == short))
                });
            if !listed {
                return None;
            }
        }
        self.registry_id(target)?;
        self.body_location_for_type(target)
    }

    /// Returns a human-readable display name for `full_type`.
    #[must_use]
    pub fn display_name(&self, full_type: &str) -> String {
        if let Some(def) = self.lookup_def(full_type)
            && let Some(name) = get_non_empty_prop_ci(def, "DisplayName")
        {
            return name;
        }
        full_type
            .strip_prefix("Base.")
            .unwrap_or(full_type)
            .to_owned()
    }

    /// Encodes a world [`ItemRecord`] into raw `InventoryItem.save` bytes (for `0x0081` & `0x0013`).
    pub fn encode_wire_item_blob(
        &self,
        record: &ItemRecord,
        world: &WorldState,
    ) -> Result<Option<Vec<u8>>, ProtocolError> {
        let Some(item) = self.encode_wire_item(record, world)? else {
            return Ok(None);
        };
        Ok(Some(item.to_raw_blob()?.to_vec()))
    }

    /// Builds a complete [`ItemWireSpec`] for any item in the loaded catalog.
    #[must_use]
    pub fn build_wire_spec(
        &self,
        full_type: &str,
        item_id: i32,
        condition: u16,
    ) -> Option<ItemWireSpec> {
        let def = self.lookup_def(full_type)?;
        let registry_id = *self.registry_ids.get(&def.full_type)?;
        let stats = def.typed_stats();
        let class = map_item_class(&stats.class);
        let condition_max = stats.condition_max.clamp(1, i32::from(i8::MAX));
        let clamped_condition = condition.min(condition_max as u16);
        let use_delta = if class == WireItemClass::WeaponPart
            && !stats.has_explicit_use_delta
            && !stats.uses_battery
        {
            1.0
        } else {
            stats.use_delta
        };

        let appearance = self
            .clothing_choices
            .get(&def.full_type)
            .map(|choices| choices.resolve(item_id));
        Some(ItemWireSpec {
            remaining_uses: None,
            item_id,
            registry_id,
            class,
            full_type: Some(def.full_type.clone()),
            condition: clamped_condition,
            condition_max,
            weight: stats.weight,
            max_ammo: stats.max_ammo,
            current_ammo: 0,
            use_delta,
            thermal: Default::default(),
            food_age: 0.0,
            food_last_aged: -1.0,
            hunger_change: stats.hunger_change,
            thirst_change: stats.thirst_change,
            calories: stats.calories,
            proteins: stats.proteins,
            lipids: stats.lipids,
            carbohydrates: stats.carbohydrates,
            unhappy_change: stats.unhappy_change,
            boredom_change: stats.boredom_change,
            is_cookable: stats.is_cookable,
            dangerous_uncooked: stats.dangerous_uncooked,
            stress_change: stats.stress_change,
            fatigue_change: stats.fatigue_change,
            endurance_change: stats.endurance_change,
            pain_reduction: stats.pain_reduction,
            flu_reduction: stats.flu_reduction,
            food_sickness_change: stats.food_sickness_change,
            poison_power: stats.poison_power,
            days_fresh: stats.days_fresh,
            days_totally_rotten: stats.days_totally_rotten,
            min_damage: stats.min_damage,
            max_damage: stats.max_damage,
            max_range: stats.max_range,
            min_range_ranged: stats.min_range_ranged,
            clip_size: stats.clip_size,
            recoil_delay: stats.recoil_delay,
            aiming_time: stats.aiming_time,
            reload_time: stats.reload_time,
            hit_chance: stats.hit_chance,
            min_angle: stats.min_angle,
            max_angle: stats.max_angle,
            weapon_state: Default::default(),
            fire_mode: stats.fire_mode,
            cyclic_rate_multiplier: stats.cyclic_rate_multiplier,
            min_sight_range: stats.min_sight_range,
            max_sight_range: stats.max_sight_range,
            part_capacity: None,
            capacity: stats.capacity,
            weight_reduction: stats.weight_reduction,
            contents: Vec::new(),
            num_pages: stats.num_pages,
            can_be_write: stats.can_be_write,
            learned_recipes: Vec::new(),
            body_location: stats.body_location,
            clothing_item: stats.clothing_item,
            visual_tint: appearance.map(|(_, tint, _)| tint),
            visual_textures: appearance.map_or([None; 2], |(textures, _, _)| textures),
            visual_hue: appearance.map(|(_, _, hue)| hue),
            appearance: Default::default(),
            model_index: model_variant(def, item_id),
            alarm: Default::default(),
            key_id: -1,
            number_of_key: if stats.is_padlock { 2 } else { 0 },
            world_sprite: get_non_empty_prop_ci(def, "WorldObjectSprite"),
            moveable_light: None,
            radio_device_data: None,
            map_id: get_non_empty_prop_ci(def, "Map"),
            map_fonts: Vec::new(),
            map_symbols: Vec::new(),
            extra_data: None,
        })
    }

    /// Encodes a world [`ItemRecord`] into a wire [`InventoryItem`] ready for `0x007D`.
    pub fn encode_wire_item(
        &self,
        record: &ItemRecord,
        world: &WorldState,
    ) -> Result<Option<InventoryItem>, ProtocolError> {
        self.encode_projected(record, world, &[], 0)
    }

    /// Recheck the projected load of every destination bag (including its enclosing bags)
    /// at both reservation and commit. Two pending deposits cannot overbook the same gap.
    #[cfg(test)]
    pub(crate) fn bags_fit(
        &self,
        world: &WorldState,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
    ) -> bool {
        self.bags_fit_for(world, moves, None)
    }

    pub(crate) fn bags_fit_for(
        &self,
        world: &WorldState,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        character: Option<&CharacterSnapshot>,
    ) -> bool {
        let mut checked = std::collections::BTreeSet::new();
        for &(_, _, mut dest) in moves {
            for _ in 0..8 {
                let ContainerKey::Bag(id) = dest else { break };
                let Some(bag) = world.get_item(id) else {
                    return false;
                };
                if checked.insert(id)
                    && self
                        .projected_bag_mass(world, bag, moves, 1, character)
                        .is_none()
                {
                    return false;
                }
                dest = bag.location;
            }
            if matches!(dest, ContainerKey::Bag(_)) {
                return false;
            }
        }
        self.vehicle_cargo_fits(world, moves, character)
    }

    fn vehicle_cargo_fits(
        &self,
        world: &WorldState,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        character: Option<&CharacterSnapshot>,
    ) -> bool {
        let mut checked = std::collections::BTreeSet::new();
        for &(_, _, destination) in moves {
            let Some(
                root @ ContainerKey::VehiclePart {
                    square,
                    vehicle_id,
                    part_index,
                },
            ) = world.container_root(destination)
            else {
                continue;
            };
            let Some(capacity) = world.vehicle_cargo_capacity(root) else {
                // Older standalone v5 test/compatibility parts have no live script capacity.
                continue;
            };
            if !checked.insert(root) {
                continue;
            }
            let retained = world
                .container_items(root)
                .filter(|item| !moves.iter().any(|m| m.0 == item.id));
            let incoming = moves
                .iter()
                .filter(|m| m.2 == root)
                .filter_map(|m| world.get_item(m.0));
            let mut weight = 0.0;
            let mut snapshot = Vec::new();
            for item in retained.chain(incoming) {
                if snapshot.len() == VehicleContainerWire::MAX_ITEMS {
                    return false;
                }
                let Some(stats) = self.typed_stats(&item.full_type) else {
                    return false;
                };
                let mass = match stats.class {
                    ItemClass::Container => {
                        self.projected_bag_mass(world, item, moves, 1, character)
                    }
                    ItemClass::Food => Some(stats.weight * item.food_fraction),
                    _ => Some(stats.weight),
                };
                let Some(mass) = mass.filter(|v| v.is_finite() && *v >= 0.0) else {
                    return false;
                };
                weight += mass;
                if weight
                    > character.map_or(capacity as f32, |c| c.container_capacity(capacity as f32))
                {
                    return false;
                }
                // Encode the projected direct item, recursively including a bag's pending contents.
                let Ok(Some(wire)) = self.encode_projected(item, world, moves, 0) else {
                    return false;
                };
                snapshot.push(wire);
            }
            // A legal weight alone is insufficient: this entire part must also be readable
            // via a single 0x007D response. Reuse its real encoder's aggregate byte limit.
            if !snapshot.is_empty()
                && (AddInventoryItemToContainerPacket {
                    container: Some(ContainerId::Vehicle {
                        square,
                        vehicle_id,
                        part_index,
                    }),
                    items: snapshot,
                })
                .encode()
                .is_err()
            {
                return false;
            }
        }
        true
    }

    fn projected_bag_mass(
        &self,
        world: &WorldState,
        bag: &ItemRecord,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        depth: usize,
        character: Option<&CharacterSnapshot>,
    ) -> Option<f32> {
        if depth > 8 {
            return None;
        }
        let stats = self.typed_stats(&bag.full_type)?;
        if stats.class != ItemClass::Container || stats.capacity <= 0 {
            return None;
        }
        let key = ContainerKey::Bag(bag.id);
        let retained = world
            .container_items(key)
            .filter(|child| !moves.iter().any(|m| m.0 == child.id));
        let incoming = moves
            .iter()
            .filter(|m| m.2 == key)
            .filter_map(|m| world.get_item(m.0));
        let mut contents = 0.0;
        for child in retained.chain(incoming) {
            let item = self.typed_stats(&child.full_type)?;
            let mass = match item.class {
                ItemClass::Container => {
                    self.projected_bag_mass(world, child, moves, depth + 1, character)?
                }
                ItemClass::Food => item.weight * child.food_fraction,
                _ => item.weight,
            };
            if !mass.is_finite() || mass < 0.0 {
                return None;
            }
            contents += mass;
            if contents
                > character.map_or(stats.capacity as f32, |c| {
                    c.container_capacity(stats.capacity as f32)
                })
            {
                return None;
            }
        }
        Some(stats.weight + contents)
    }

    /// Validate the resulting bag before a transfer commits, including all enclosing bags.
    pub(crate) fn encode_projected(
        &self,
        record: &ItemRecord,
        world: &WorldState,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        depth: usize,
    ) -> Result<Option<InventoryItem>, ProtocolError> {
        self.projected_spec(record, world, moves, depth)?
            .as_ref()
            .map(InventoryItem::from_wire_spec)
            .transpose()
    }

    pub(crate) fn apply_weapon_state(
        &self,
        weapon: &mut ItemWireSpec,
        gun: &crate::world::life::GunState,
    ) -> Result<(), ProtocolError> {
        let mut parts = Vec::with_capacity(gun.parts.len());
        for part in gun.parts.values() {
            let def = self
                .lookup_def(&part.ty)
                .ok_or(ProtocolError::InvalidField("attached part type"))?;
            let spec = self
                .build_wire_spec(&part.ty, part.id, part.condition)
                .filter(|s| s.class == WireItemClass::WeaponPart)
                .ok_or(ProtocolError::InvalidField("attached part type"))?;
            let modifier = |key| {
                def.property(key)
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or_default()
            };
            weapon.max_range += modifier("MaxRangeModifier");
            weapon.recoil_delay =
                (weapon.recoil_delay as f32 + modifier("RecoilDelayModifier")) as i32;
            weapon.reload_time = weapon
                .reload_time
                .saturating_add(modifier("ReloadTimeModifier") as i32);
            weapon.aiming_time = weapon
                .aiming_time
                .saturating_add(modifier("AimingTimeModifier") as i32);
            weapon.hit_chance = weapon
                .hit_chance
                .saturating_add(modifier("HitChanceModifier") as i32);
            let damage = modifier("DamageModifier");
            weapon.min_damage += damage;
            weapon.max_damage += damage;
            parts.push(barricade_protocol::packets::encode_inventory_item(&spec)?);
        }
        weapon.weapon_state = WeaponWireState {
            clip: gun.clip,
            chamber: gun.chamber,
            jammed: gun.jammed,
            parts,
        };
        Ok(())
    }

    pub(crate) fn projected_spec(
        &self,
        record: &ItemRecord,
        world: &WorldState,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        depth: usize,
    ) -> Result<Option<ItemWireSpec>, ProtocolError> {
        if depth > 8 {
            return Err(ProtocolError::InvalidField("inventory depth"));
        }
        let Ok(id) = i32::try_from(record.id.0) else {
            return Ok(None);
        };
        if id <= 0 || id >= STARTER_ITEM_BASE {
            return Ok(None);
        }
        let Some(mut spec) = self.build_wire_spec(&record.full_type, id, record.condition) else {
            return Ok(None);
        };
        if let Some(visual) = world.outfit_visual(record.id) {
            if visual.tint.is_some() {
                spec.visual_tint = visual.tint;
            }
            if visual.textures.iter().any(Option::is_some) {
                spec.visual_textures = visual.textures;
            }
        }
        if let Some(sprite) = world.construction_carried_sprite(record.id) {
            spec.world_sprite = Some(sprite.to_owned());
        }
        spec.appearance = world.item_appearance(record.id);
        spec.current_ammo = i32::from(world.ammo(record.id));
        if let Some(gun) = world.gun_state(record.id) {
            self.apply_weapon_state(&mut spec, gun)?;
        }
        if spec.class == WireItemClass::Container {
            let key = ContainerKey::Bag(record.id);
            let retained = world
                .container_items(key)
                .filter(|child| !moves.iter().any(|m| m.0 == child.id));
            let incoming = moves
                .iter()
                .filter(|m| m.2 == key)
                .filter_map(|m| world.get_item(m.0));
            let mut size = 0;
            for child in retained.chain(incoming) {
                let blob = self
                    .encode_projected(child, world, moves, depth + 1)?
                    .ok_or(ProtocolError::InvalidField("bag item"))?
                    .to_raw_blob()?;
                size += blob.len() + 8;
                if size > barricade_protocol::packets::MAX_ITEM_BLOB_BYTES {
                    return Err(ProtocolError::InvalidField("bag size"));
                }
                spec.contents.push(blob.to_vec());
            }
        }
        spec.thermal = world.food_thermal(record.id);
        // The v5 remaining-fraction slot also stores drainable charges. Preserve them on reconnect.
        if spec.class == WireItemClass::Drainable && record.food_fraction < 1.0 {
            spec.remaining_uses = Some((record.food_fraction / spec.use_delta).round() as i32);
        }
        if spec.class == WireItemClass::Food && record.food_fraction != 1.0 {
            let remaining = record.food_fraction;
            if !(0.0 < remaining && remaining <= 1.0) {
                return Err(ProtocolError::InvalidField("food fraction"));
            }
            spec.weight *= remaining;
            spec.hunger_change *= remaining;
            spec.thirst_change *= remaining;
            spec.calories *= remaining;
            spec.proteins *= remaining;
            spec.lipids *= remaining;
            spec.carbohydrates *= remaining;
            spec.unhappy_change *= remaining;
            spec.boredom_change *= remaining;
        }
        Ok(Some(spec))
    }

    fn lookup_def(&self, full_type: &str) -> Option<&ItemDef> {
        if let Some(def) = self.catalog.get(full_type) {
            return Some(def);
        }
        if !full_type.contains('.') {
            return self.catalog.get(&format!("Base.{full_type}"));
        }
        None
    }
}

fn map_item_class(class: &ItemClass) -> WireItemClass {
    match class {
        ItemClass::Normal | ItemClass::Other(_) => WireItemClass::Normal,
        ItemClass::Weapon => WireItemClass::Weapon,
        ItemClass::WeaponPart => WireItemClass::WeaponPart,
        ItemClass::Food => WireItemClass::Food,
        ItemClass::Clothing => WireItemClass::Clothing,
        ItemClass::Drainable => WireItemClass::Drainable,
        ItemClass::Literature => WireItemClass::Literature,
        ItemClass::Container => WireItemClass::Container,
        ItemClass::Key => WireItemClass::Key,
        ItemClass::KeyRing => WireItemClass::KeyRing,
        ItemClass::AlarmClock => WireItemClass::AlarmClock,
        ItemClass::AlarmClockClothing => WireItemClass::AlarmClockClothing,
        ItemClass::Radio => WireItemClass::Radio,
        ItemClass::Moveable => WireItemClass::Moveable,
        ItemClass::Map => WireItemClass::Map,
        ItemClass::Animal => WireItemClass::Animal,
    }
}

fn get_non_empty_prop_ci(def: &ItemDef, key: &str) -> Option<String> {
    if let Some(val) = def.properties.get(key) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    def.properties
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use barricade_core::OnlineId;
    use barricade_protocol::packets::{
        AddInventoryItemToContainerPacket, ContainerId, PacketDecode,
    };

    use super::*;

    #[test]
    fn encodes_synthetic_items_covering_every_vanilla_item_class_and_excludes_animal_from_minting()
    {
        let script = r#"
module Base {
    item TestNormal { ItemType = base:normal, Weight = 0.5, ConditionMax = 10, }
    item TestWeapon { ItemType = base:weapon, Weight = 2.0, ConditionMax = 15, MinDamage = 0.6, MaxDamage = 1.2, MaxRange = 1.3, MinAngle = 0.72, }
    item TestWeaponPart { ItemType = base:weaponpart, Weight = 0.3, ConditionMax = 10, }
    item TestFood { ItemType = base:food, Weight = 0.2, HungerChange = -20, ThirstChange = -5, Calories = 180, Proteins = 12.0, IsCookable = true, DaysFresh = 4, DaysTotallyRotten = 9, }
    item TestClothing { ItemType = base:clothing, Weight = 0.6, BodyLocation = base:jacket, ClothingItem = Jacket_Black, }
    item TestDrainable { ItemType = base:drainable, Weight = 0.8, UseDelta = 0.125, }
    item TestLiterature { ItemType = base:literature, Weight = 0.5, NumberOfPages = 220, CanBeWrite = true, }
    item TestContainer { ItemType = base:container, Weight = 1.2, Capacity = 18, WeightReduction = 65, BodyLocation = base:back, ClothingItem = Bag_Hiking, }
    item TestKey { ItemType = base:key, Weight = 0.05, Padlock = true, }
    item TestKeyRing { ItemType = base:keyring, Weight = 0.1, Capacity = 1, WeightReduction = 85, }
    item TestAlarmClock { ItemType = base:alarmclock, Weight = 0.5, }
    item TestAlarmClockClothing { ItemType = base:alarmclockclothing, Weight = 0.1, BodyLocation = base:leftwrist, ClothingItem = Watch_Black, }
    item TestRadio { ItemType = base:radio, Weight = 1.5, WorldObjectSprite = appliances_radio_01_8, UseDelta = 0.00015, }
    item TestMoveable { ItemType = base:moveable, Weight = 5.0, WorldObjectSprite = appliances_television_01_4, }
    item TestMap { ItemType = base:map, Weight = 0.1, Map = MuldraughMap, }
    item TestAnimal { ItemType = base:animal, Weight = 2.5, }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();
        let factory = ItemFactory::from_catalog(catalog).unwrap();
        assert_eq!(factory.registry_ids().len(), 16);
        assert!(!factory.is_mintable("Base.TestAnimal"));
        assert!(!factory.is_mintable("Base.TestKeyRing"));
        assert!(factory.is_mintable("Base.TestWeapon"));
        assert_eq!(
            factory
                .build_wire_spec("Base.TestKey", 1, 10)
                .unwrap()
                .number_of_key,
            2
        );

        for (next_id, (full_type, def)) in (1u64..).zip(factory.catalog().iter()) {
            let cond = factory.default_condition(full_type);
            let record = ItemRecord {
                food_fraction: 1.0,
                id: ItemId(next_id),
                full_type: full_type.to_owned(),
                condition: cond,
                location: ContainerKey::PlayerInventory(OnlineId(0)),
            };
            if def.typed_stats().class == ItemClass::Animal {
                assert!(
                    factory
                        .encode_wire_item(&record, &WorldState::default())
                        .is_err()
                );
                continue;
            }
            let wire = factory
                .encode_wire_item(&record, &WorldState::default())
                .unwrap()
                .unwrap();
            let packet = AddInventoryItemToContainerPacket {
                container: Some(ContainerId::PlayerInventory(0)),
                items: vec![wire],
            };
            let frame = packet.encode().unwrap();
            let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
            assert_eq!(decoded, packet, "failed 0x007D roundtrip for {full_type}");
        }

        // Verify fallback_minimal classifies WaterBottle as Build 42.23.0 base:normal.
        let fallback = ItemFactory::fallback_minimal().unwrap();
        assert_eq!(
            fallback
                .catalog()
                .get("Base.WaterBottle")
                .unwrap()
                .typed_stats()
                .class,
            ItemClass::Normal
        );
    }

    fn cargo_world() -> (WorldState, ContainerKey, ContainerKey, ContainerId) {
        let catalog = barricade_formats::VehicleCatalog::parse_vehicles_str(
            r#"
module Base {
    vehicle CarNormal {
        mass = 800, engineForce = 4000, maxSpeed = 90, extents = 0.9 0.7 2.6,
        passenger FrontLeft {} passenger FrontRight {}
        part TruckBed { container { capacity = 150, } }
        part GasTank { container { capacity = 40, contentType = Gasoline, } }
    }
}"#,
        )
        .unwrap();
        let mut world = WorldState::default();
        world
            .configure_vehicles(catalog, true, true, |_| None)
            .unwrap();
        let vehicle = world.vehicles().next().unwrap();
        let vehicle_id = vehicle.id;
        let square = vehicle.square();
        let pos = barricade_core::WorldPos {
            x: vehicle.motion.pos[0],
            y: vehicle.motion.pos[1],
            z: square.z,
        };
        let part_index = world.vehicle_part_index(vehicle_id, "TruckBed").unwrap();
        let cargo = ContainerKey::VehiclePart {
            square,
            vehicle_id,
            part_index,
        };
        let wire = ContainerId::Vehicle {
            square,
            vehicle_id,
            part_index,
        };
        assert!(world.spawn_player(OnlineId(1), barricade_core::PeerId(1), "player".into(), pos));
        (
            world,
            cargo,
            ContainerKey::PlayerInventory(OnlineId(1)),
            wire,
        )
    }

    #[test]
    fn cargo_rejects_the_513th_direct_item_with_weight_to_spare() {
        let factory = ItemFactory::fallback_minimal().unwrap();
        let (mut world, cargo, inventory, wire) = cargo_world();
        for _ in 0..VehicleContainerWire::MAX_ITEMS - 1 {
            world.mint_item("Base.Nails", 10, cargo).unwrap();
        }
        let first = world.mint_item("Base.Nails", 10, inventory).unwrap();
        let last = world.mint_item("Base.Nails", 10, inventory).unwrap();
        assert!(factory.bags_fit(&world, &[(first, inventory, cargo)]));
        world
            .transfer_item(first, inventory, cargo, OnlineId(1))
            .unwrap();
        assert!(!factory.bags_fit(&world, &[(last, inventory, cargo)]));
        assert_eq!(world.get_item(last).unwrap().location, inventory);
        let old = AddInventoryItemToContainerPacket {
            container: Some(wire),
            items: world
                .container_items(cargo)
                .map(|r| factory.encode_wire_item(r, &world).unwrap().unwrap())
                .collect(),
        };
        assert_eq!(old.items.len(), VehicleContainerWire::MAX_ITEMS);
        assert!(old.encode().is_ok());
    }

    #[test]
    fn nested_cargo_growth_cannot_make_the_existing_part_snapshot_unreadable() {
        // A small mass per item isolates the real packet byte bound from the weight bound.
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(r#"
module Base {
    item Tiny { ItemType = base:normal, Weight = 0.001, ConditionMax = 10, }
    item TestBag { ItemType = base:container, Weight = 1.0, Capacity = 18, WeightReduction = 65, BodyLocation = base:back, ClothingItem = Bag_Hiking, }
}"#).unwrap();
        let factory = ItemFactory::from_catalog(catalog).unwrap();
        let (mut world, cargo, inventory, wire) = cargo_world();
        let bags: Vec<_> = (0..8)
            .map(|_| world.mint_item("Base.TestBag", 10, cargo).unwrap())
            .collect();
        for bag in bags {
            let destination = ContainerKey::Bag(bag);
            for _ in 0..8 {
                let moves: Vec<_> = (0..64)
                    .map(|_| {
                        (
                            world.mint_item("Base.Tiny", 10, inventory).unwrap(),
                            inventory,
                            destination,
                        )
                    })
                    .collect();
                if factory.bags_fit(&world, &moves) {
                    world.transfer_batch(&moves, OnlineId(1)).unwrap();
                    continue;
                }
                // Every projected bag still fits its own item codec; only the full part is too large.
                let packet = |projection: &[(ItemId, ContainerKey, ContainerKey)]| {
                    AddInventoryItemToContainerPacket {
                        container: Some(wire.clone()),
                        items: world
                            .container_items(cargo)
                            .map(|r| {
                                factory
                                    .encode_projected(r, &world, projection, 0)
                                    .unwrap()
                                    .unwrap()
                            })
                            .collect(),
                    }
                };
                let before = packet(&[]);
                assert!(before.encode().is_ok());
                assert!(packet(&moves).encode().is_err());
                assert_eq!(packet(&[]), before);
                assert!(
                    moves
                        .iter()
                        .all(|(id, _, _)| world.get_item(*id).unwrap().location == inventory)
                );
                return;
            }
        }
        panic!("projected nested cargo never reached the actual packet byte limit");
    }
}
