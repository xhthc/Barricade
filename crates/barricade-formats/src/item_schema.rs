//! Strongly-typed Build 42.23.0 item classification and property extraction.

use std::collections::BTreeMap;
use std::fmt;

/// One item definition extracted from a script `item <short_name> { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemDef {
    pub full_type: String,
    pub module: String,
    pub short_name: String,
    pub display_name: Option<String>,
    pub item_type: Option<String>,
    pub weight: Option<f32>,
    pub properties: BTreeMap<String, String>,
}

impl ItemDef {
    /// Look up a script property without case-sensitive spelling requirements.
    #[must_use]
    pub fn property(&self, key: &str) -> Option<&str> {
        get_prop_ci(&self.properties, key)
    }

    /// Extracts strongly-typed Build 42.23.0 stats from this item definition's properties.
    #[must_use]
    pub fn typed_stats(&self) -> ItemTypedStats {
        ItemTypedStats::from_item_def(self)
    }
}

pub(crate) fn get_prop_ci<'a>(props: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    if let Some(exact) = props.get(key) {
        return Some(exact.as_str());
    }
    props
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

pub(crate) fn split_semicolon_list(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Default Build `42.23.0` `Item.UseDelta` (`1 / 32` -> 32 uses for drainables without explicit `UseDelta`).
pub const DEFAULT_USE_DELTA: f32 = 0.03125;

/// Canonical item class covering every `ItemType` present in Project Zomboid Build 42.23.0.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ItemClass {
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
    Other(String),
}

impl ItemClass {
    /// Classifies a raw script `ItemType` / `Type` value (supporting Build 42 `base:*` prefixes
    /// and legacy unprefixed names case-insensitively).
    #[must_use]
    pub fn from_item_type(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::Normal;
        }
        let unprefixed = match trimmed.split_at_checked(5) {
            Some((prefix, rest)) if prefix.eq_ignore_ascii_case("base:") => rest,
            _ => trimmed,
        };
        match unprefixed.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "weapon" => Self::Weapon,
            "weaponpart" => Self::WeaponPart,
            "food" => Self::Food,
            "clothing" => Self::Clothing,
            "drainable" => Self::Drainable,
            "literature" => Self::Literature,
            "container" => Self::Container,
            "key" => Self::Key,
            "keyring" => Self::KeyRing,
            "alarmclock" => Self::AlarmClock,
            "alarmclockclothing" => Self::AlarmClockClothing,
            "radio" => Self::Radio,
            "moveable" => Self::Moveable,
            "map" => Self::Map,
            "animal" => Self::Animal,
            _ => Self::Other(trimmed.to_owned()),
        }
    }

    /// Returns the canonical class label without the `Other(...)` wrapper.
    #[must_use]
    pub fn canonical_name(&self) -> &str {
        match self {
            Self::Normal => "Normal",
            Self::Weapon => "Weapon",
            Self::WeaponPart => "WeaponPart",
            Self::Food => "Food",
            Self::Clothing => "Clothing",
            Self::Drainable => "Drainable",
            Self::Literature => "Literature",
            Self::Container => "Container",
            Self::Key => "Key",
            Self::KeyRing => "KeyRing",
            Self::AlarmClock => "AlarmClock",
            Self::AlarmClockClothing => "AlarmClockClothing",
            Self::Radio => "Radio",
            Self::Moveable => "Moveable",
            Self::Map => "Map",
            Self::Animal => "Animal",
            Self::Other(other) => other.as_str(),
        }
    }

    /// Returns the key used in `ItemCatalog::class_histogram`, wrapping unknown types as
    /// `Other(<raw>)`.
    #[must_use]
    pub fn histogram_key(&self) -> String {
        match self {
            Self::Other(other) => format!("Other({other})"),
            _ => self.canonical_name().to_owned(),
        }
    }
}

impl fmt::Display for ItemClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.histogram_key())
    }
}

/// Parsed radio / TV script properties for `ItemClass::Radio` definitions.
#[derive(Debug, Clone, PartialEq)]
pub struct RadioScriptStats {
    pub two_way: bool,
    pub transmit_range: i32,
    pub mic_range: i32,
    pub base_volume_range: f32,
    pub is_portable: bool,
    pub is_television: bool,
    pub is_high_tier: bool,
    pub min_channel: i32,
    pub max_channel: i32,
    pub uses_battery: bool,
    pub accept_media_type: i8,
    pub no_transmit: bool,
}

/// Typed, safely parsed stats extracted from an `ItemDef`'s property map.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemTypedStats {
    pub class: ItemClass,
    pub weight: f32,
    pub condition_max: i32,
    pub max_ammo: i32,
    pub clip_size: i32,
    pub use_delta: f32,
    pub has_explicit_use_delta: bool,
    pub uses_battery: bool,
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
    pub eat_time: i32,
    pub eat_type: Option<String>,
    pub custom_context_menu: Option<String>,
    pub min_damage: f32,
    pub max_damage: f32,
    pub max_range: f32,
    pub min_range_ranged: f32,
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
    pub capacity: i32,
    pub weight_reduction: i32,
    pub num_pages: i32,
    pub can_be_write: bool,
    pub is_padlock: bool,
    pub radio: Option<RadioScriptStats>,
    pub body_location: Option<String>,
    pub clothing_item: Option<String>,
    pub display_category: Option<String>,
    pub bite_defense: f32,
    pub scratch_defense: f32,
    pub bullet_defense: f32,
    pub blood_locations: Vec<String>,
    pub bandage_power: f32,
    pub alcohol_power: f32,
    pub skill_trained: Option<String>,
    pub lvl_skill_trained: i32,
    pub max_level_trained: i32,
    pub teached_recipes: Vec<String>,
    pub magazine_type: Option<String>,
    pub ammo_type: Option<String>,
    pub attachment_type: Option<String>,
    pub attachments_provided: Vec<String>,
}

impl ItemTypedStats {
    /// Extracts strongly-typed stats from `def`, falling back safely to defaults on missing,
    /// non-finite, or malformed property values.
    #[must_use]
    pub fn from_item_def(def: &ItemDef) -> Self {
        let props = &def.properties;
        let class = def
            .item_type
            .as_deref()
            .map_or(ItemClass::Normal, ItemClass::from_item_type);
        let weight = def
            .weight
            .filter(|w| w.is_finite())
            .unwrap_or_else(|| parse_f32_prop(props, "Weight", 1.0));
        let num_pages = if get_prop_ci(props, "NumberOfPages").is_some() {
            parse_i32_prop(props, "NumberOfPages", 0)
        } else {
            parse_i32_prop(props, "NumPages", 0)
        };
        let has_explicit_use_delta = get_prop_ci(props, "UseDelta")
            .and_then(|raw| raw.trim().parse::<f32>().ok())
            .is_some_and(f32::is_finite);
        let uses_battery =
            parse_bool_prop(props, "UsesBattery", false) || has_tag_ci(props, "usesbattery");
        let radio = (class == ItemClass::Radio).then(|| RadioScriptStats {
            two_way: parse_bool_prop(props, "TwoWay", false),
            transmit_range: parse_i32_prop(props, "TransmitRange", 0),
            mic_range: parse_i32_prop(props, "MicRange", 5),
            base_volume_range: parse_f32_prop(props, "BaseVolumeRange", 15.0),
            is_portable: parse_bool_prop(props, "IsPortable", false),
            is_television: parse_bool_prop(props, "IsTelevision", false),
            is_high_tier: parse_bool_prop(props, "IsHighTier", false),
            min_channel: parse_i32_prop(props, "MinChannel", 88_000),
            max_channel: parse_i32_prop(props, "MaxChannel", 108_000),
            uses_battery,
            accept_media_type: parse_i32_prop(props, "AcceptMediaType", -1)
                .clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
            no_transmit: parse_bool_prop(props, "NoTransmit", false),
        });

        let lvl_skill_trained = parse_i32_prop(props, "LvlSkillTrained", 0);
        let max_level_trained = if get_prop_ci(props, "MaxLevelTrained").is_some() {
            parse_i32_prop(props, "MaxLevelTrained", 0)
        } else {
            let num_levels = parse_i32_prop(props, "NumLevelsTrained", 0);
            if lvl_skill_trained > 0 && num_levels > 0 {
                lvl_skill_trained.saturating_add(num_levels)
            } else {
                0
            }
        };
        let teached_recipes = get_prop_ci(props, "TeachedRecipes")
            .or_else(|| get_prop_ci(props, "LearnedRecipes"))
            .map(split_semicolon_list)
            .unwrap_or_default();

        Self {
            class,
            weight,
            condition_max: parse_i32_prop(props, "ConditionMax", 10),
            max_ammo: parse_i32_prop(props, "MaxAmmo", 0),
            clip_size: parse_i32_prop(props, "ClipSize", 0),
            use_delta: parse_f32_prop(props, "UseDelta", DEFAULT_USE_DELTA),
            has_explicit_use_delta,
            uses_battery,
            hunger_change: parse_f32_prop(props, "HungerChange", 0.0),
            thirst_change: parse_f32_prop(props, "ThirstChange", 0.0),
            calories: parse_f32_prop(props, "Calories", 0.0),
            proteins: parse_f32_prop(props, "Proteins", 0.0),
            lipids: parse_f32_prop(props, "Lipids", 0.0),
            carbohydrates: parse_f32_prop(props, "Carbohydrates", 0.0),
            unhappy_change: parse_f32_prop(props, "UnhappyChange", 0.0),
            boredom_change: parse_f32_prop(props, "BoredomChange", 0.0),
            is_cookable: parse_bool_prop(props, "IsCookable", false),
            dangerous_uncooked: parse_bool_prop(props, "DangerousUncooked", false),
            stress_change: parse_f32_prop(props, "StressChange", 0.0),
            fatigue_change: parse_f32_prop(props, "FatigueChange", 0.0),
            endurance_change: parse_f32_prop(props, "EnduranceChange", 0.0),
            pain_reduction: parse_f32_prop(props, "PainReduction", 0.0),
            flu_reduction: parse_i32_prop(props, "FluReduction", 0),
            food_sickness_change: parse_i32_prop(props, "FoodSicknessChange", 0),
            poison_power: parse_i32_prop(props, "PoisonPower", 0),
            days_fresh: parse_i32_prop(props, "DaysFresh", 0),
            days_totally_rotten: parse_i32_prop(props, "DaysTotallyRotten", 0),
            eat_time: parse_i32_prop(props, "EatTime", 0),
            eat_type: get_non_empty_prop_ci(props, "EatType"),
            custom_context_menu: get_non_empty_prop_ci(props, "CustomContextMenu"),
            min_damage: parse_f32_prop(props, "MinDamage", 0.4),
            max_damage: parse_f32_prop(props, "MaxDamage", 1.5),
            max_range: parse_f32_prop(props, "MaxRange", 1.0),
            min_range_ranged: parse_f32_prop(props, "MinRangeRanged", 0.0),
            recoil_delay: parse_i32_prop(props, "RecoilDelay", 0),
            aiming_time: parse_i32_prop(props, "AimingTime", 0),
            reload_time: parse_i32_prop(props, "ReloadTime", 0),
            hit_chance: parse_i32_prop(props, "HitChance", 0),
            min_angle: parse_f32_prop(props, "MinAngle", 0.5),
            max_angle: parse_f32_prop(props, "MaxAngle", 1.0),
            fire_mode: get_non_empty_prop_ci(props, "FireMode"),
            cyclic_rate_multiplier: parse_f32_prop(props, "CyclicRateMultiplier", 0.0),
            min_sight_range: parse_f32_prop(props, "MinSightRange", 2.0),
            max_sight_range: parse_f32_prop(props, "MaxSightRange", 6.0),
            capacity: parse_i32_prop(props, "Capacity", 0),
            weight_reduction: parse_i32_prop(props, "WeightReduction", 0),
            num_pages,
            can_be_write: parse_bool_prop(props, "CanBeWrite", false),
            is_padlock: parse_bool_prop(props, "Padlock", false),
            radio,
            body_location: get_non_empty_prop_ci(props, "BodyLocation"),
            clothing_item: get_non_empty_prop_ci(props, "ClothingItem"),
            display_category: get_non_empty_prop_ci(props, "DisplayCategory"),
            bite_defense: parse_f32_prop(props, "BiteDefense", 0.0),
            scratch_defense: parse_f32_prop(props, "ScratchDefense", 0.0),
            bullet_defense: parse_f32_prop(props, "BulletDefense", 0.0),
            blood_locations: get_prop_ci(props, "BloodLocation")
                .map(split_semicolon_list)
                .unwrap_or_default(),
            bandage_power: parse_f32_prop(props, "BandagePower", 0.0),
            alcohol_power: parse_f32_prop(props, "AlcoholPower", 0.0),
            skill_trained: get_non_empty_prop_ci(props, "SkillTrained"),
            lvl_skill_trained,
            max_level_trained,
            teached_recipes,
            magazine_type: get_non_empty_prop_ci(props, "MagazineType"),
            ammo_type: get_non_empty_prop_ci(props, "AmmoType"),
            attachment_type: get_non_empty_prop_ci(props, "AttachmentType"),
            attachments_provided: get_prop_ci(props, "AttachmentsProvided")
                .map(split_semicolon_list)
                .unwrap_or_default(),
        }
    }
}

fn parse_bool_prop(props: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
    match get_prop_ci(props, key).map(str::trim) {
        Some(raw) if raw.eq_ignore_ascii_case("true") => true,
        Some(raw) if raw.eq_ignore_ascii_case("false") => false,
        _ => default,
    }
}

fn has_tag_ci(props: &BTreeMap<String, String>, needle: &str) -> bool {
    let Some(raw) = get_prop_ci(props, "Tags") else {
        return false;
    };
    raw.split(';').any(|part| {
        let trimmed = part.trim();
        let unprefixed = trimmed
            .split_once(':')
            .map_or(trimmed, |(_, suffix)| suffix);
        unprefixed.eq_ignore_ascii_case(needle)
    })
}

pub(crate) fn parse_f32_prop(props: &BTreeMap<String, String>, key: &str, default: f32) -> f32 {
    get_prop_ci(props, key)
        .and_then(|raw| raw.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn parse_i32_prop(props: &BTreeMap<String, String>, key: &str, default: i32) -> i32 {
    let Some(raw) = get_prop_ci(props, key).map(str::trim) else {
        return default;
    };
    if let Ok(int_val) = raw.parse::<i32>() {
        return int_val;
    }
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(v))
        .map_or(default, |v| v.trunc() as i32)
}

fn get_non_empty_prop_ci(props: &BTreeMap<String, String>, key: &str) -> Option<String> {
    get_prop_ci(props, key)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ItemCatalog;

    #[test]
    fn maps_every_vanilla_item_class_and_custom_fallback() {
        let cases = [
            ("base:normal", ItemClass::Normal, "Normal"),
            ("Normal", ItemClass::Normal, "Normal"),
            ("", ItemClass::Normal, "Normal"),
            ("base:weapon", ItemClass::Weapon, "Weapon"),
            ("BASE:WeaponPart", ItemClass::WeaponPart, "WeaponPart"),
            ("food", ItemClass::Food, "Food"),
            ("base:clothing", ItemClass::Clothing, "Clothing"),
            ("base:drainable", ItemClass::Drainable, "Drainable"),
            ("base:literature", ItemClass::Literature, "Literature"),
            ("base:container", ItemClass::Container, "Container"),
            ("base:key", ItemClass::Key, "Key"),
            ("base:keyring", ItemClass::KeyRing, "KeyRing"),
            ("base:alarmclock", ItemClass::AlarmClock, "AlarmClock"),
            (
                "base:alarmclockclothing",
                ItemClass::AlarmClockClothing,
                "AlarmClockClothing",
            ),
            ("base:radio", ItemClass::Radio, "Radio"),
            ("base:moveable", ItemClass::Moveable, "Moveable"),
            ("base:map", ItemClass::Map, "Map"),
            ("base:animal", ItemClass::Animal, "Animal"),
        ];

        for (raw, expected, label) in cases {
            let parsed = ItemClass::from_item_type(raw);
            assert_eq!(parsed, expected, "raw={raw:?}");
            assert_eq!(parsed.canonical_name(), label);
            assert_eq!(parsed.histogram_key(), label);
            assert_eq!(parsed.to_string(), label);
        }

        let custom = ItemClass::from_item_type(" CustomModType ");
        assert_eq!(custom, ItemClass::Other("CustomModType".to_owned()));
        assert_eq!(custom.canonical_name(), "CustomModType");
        assert_eq!(custom.histogram_key(), "Other(CustomModType)");
        assert_eq!(custom.to_string(), "Other(CustomModType)");
    }

    #[test]
    fn extracts_typed_stats_for_multiple_item_classes() {
        let script = r#"
module Base {
    item Crowbar {
        ItemType = base:weapon,
        Weight = 2.0,
        ConditionMax = 15,
        MinDamage = 0.6,
        MaxDamage = 1.15,
        MaxRange = 1.25,
        MaxAmmo = 0,
        DisplayCategory = ToolWeapon,
    }
    item Chocolate {
        ItemType = base:food,
        Weight = 0.2,
        HungerChange = -20.0,
        ThirstChange = 5.0,
        Calories = 850.0,
        DaysFresh = 30,
        DaysTotallyRotten = 60,
    }
    item Bleacher {
        ItemType = base:drainable,
        Weight = 1.0,
        UseDelta = 0.125,
    }
    item Backpack {
        ItemType = base:container,
        Weight = 1.5,
        Capacity = 18,
        WeightReduction = 65,
    }
    item SkillBook {
        ItemType = base:literature,
        Weight = 1.0,
        NumberOfPages = 220,
    }
    item LegacyPamphlet {
        ItemType = Literature,
        NumPages = 16,
    }
    item Jacket {
        ItemType = base:clothing,
        BodyLocation = base:jacket,
        ClothingItem = Jacket_Black,
        DisplayCategory = Clothing,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let crowbar = catalog.get("Base.Crowbar").unwrap().typed_stats();
        assert_eq!(crowbar.class, ItemClass::Weapon);
        assert_eq!(crowbar.weight, 2.0);
        assert_eq!(crowbar.condition_max, 15);
        assert_eq!(crowbar.min_damage, 0.6);
        assert_eq!(crowbar.max_damage, 1.15);
        assert_eq!(crowbar.max_range, 1.25);
        assert_eq!(crowbar.display_category.as_deref(), Some("ToolWeapon"));

        let choc = catalog.get("Base.Chocolate").unwrap().typed_stats();
        assert_eq!(choc.class, ItemClass::Food);
        assert_eq!(choc.hunger_change, -20.0);
        assert_eq!(choc.thirst_change, 5.0);
        assert_eq!(choc.calories, 850.0);
        assert_eq!(choc.days_fresh, 30);
        assert_eq!(choc.days_totally_rotten, 60);

        let drain = catalog.get("Base.Bleacher").unwrap().typed_stats();
        assert_eq!(drain.class, ItemClass::Drainable);
        assert_eq!(drain.use_delta, 0.125);

        let bag = catalog.get("Base.Backpack").unwrap().typed_stats();
        assert_eq!(bag.class, ItemClass::Container);
        assert_eq!(bag.capacity, 18);
        assert_eq!(bag.weight_reduction, 65);

        let book = catalog.get("Base.SkillBook").unwrap().typed_stats();
        assert_eq!(book.class, ItemClass::Literature);
        assert_eq!(book.num_pages, 220);

        let pamphlet = catalog.get("Base.LegacyPamphlet").unwrap().typed_stats();
        assert_eq!(pamphlet.num_pages, 16);

        let jacket = catalog.get("Base.Jacket").unwrap().typed_stats();
        assert_eq!(jacket.class, ItemClass::Clothing);
        assert_eq!(jacket.body_location.as_deref(), Some("base:jacket"));
        assert_eq!(jacket.clothing_item.as_deref(), Some("Jacket_Black"));
        assert_eq!(jacket.display_category.as_deref(), Some("Clothing"));
    }

    #[test]
    fn handles_malformed_and_non_finite_properties_with_safe_defaults() {
        let mut props = BTreeMap::new();
        props.insert("Weight".to_owned(), "NaN".to_owned());
        props.insert("ConditionMax".to_owned(), "99999999999999999".to_owned());
        props.insert("MaxAmmo".to_owned(), "not_a_number".to_owned());
        props.insert("UseDelta".to_owned(), "inf".to_owned());
        props.insert("DaysFresh".to_owned(), "3.7".to_owned());
        props.insert("Capacity".to_owned(), "-inf".to_owned());
        props.insert("BodyLocation".to_owned(), "   ".to_owned());
        props.insert("ClothingItem".to_owned(), String::new());

        let def = ItemDef {
            full_type: "Mod.Weird".to_owned(),
            module: "Mod".to_owned(),
            short_name: "Weird".to_owned(),
            display_name: None,
            item_type: None,
            weight: Some(f32::INFINITY),
            properties: props,
        };

        let stats = def.typed_stats();
        assert_eq!(stats.class, ItemClass::Normal);
        assert_eq!(stats.weight, 1.0);
        assert_eq!(stats.condition_max, 10);
        assert_eq!(stats.max_ammo, 0);
        assert_eq!(stats.use_delta, DEFAULT_USE_DELTA);
        assert!(!stats.has_explicit_use_delta);
        assert_eq!(stats.days_fresh, 3);
        assert_eq!(stats.capacity, 0);
        assert_eq!(stats.body_location, None);
        assert_eq!(stats.clothing_item, None);
    }

    #[test]
    fn parses_extended_weapon_food_literature_drainable_radio_and_key_fields() {
        let script = r#"
module Base {
    item Pistol {
        ItemType = base:weapon,
        ClipSize = 15,
        MaxAmmo = 15,
        MinRangeRanged = 0.75,
        RecoilDelay = 12,
        Aimingtime = 25,
        Reloadtime = 30,
        HitChance = 50,
        MinAngle = 0.95,
        MaxAngle = 1.1,
        FireMode = Single,
        CyclicRateMultiplier = 1.25,
        MinSightRange = 3.0,
        MaxSightRange = 9.0,
    }
    item RawSteak {
        ItemType = base:food,
        Calories = 220.0,
        Proteins = 31.62,
        Lipids = 9.35,
        Carbohydrates = 1.25,
        UnhappyChange = 20.0,
        BoredomChange = -5.0,
        IsCookable = true,
        DangerousUncooked = true,
        StressChange = -10.0,
        fatigueChange = -15.0,
        enduranceChange = 2.0,
        painReduction = 7.0,
        fluReduction = 5,
        FoodSicknessChange = 28,
        PoisonPower = 4,
    }
    item PopCan {
        ItemType = base:food,
        ThirstChange = -15,
        CustomContextMenu = Drink,
        EatType = Popcan,
        Eattime = 160,
    }
    item Notebook {
        ItemType = base:literature,
        NumberOfPages = 100,
        CanBeWrite = true,
    }
    item DefaultDrainable {
        ItemType = base:drainable,
        Weight = 0.5,
    }
    item WalkieTalkie {
        ItemType = base:radio,
        TwoWay = true,
        TransmitRange = 2000,
        MicRange = 5,
        BaseVolumeRange = 10.0,
        IsPortable = true,
        IsTelevision = false,
        IsHighTier = true,
        MinChannel = 50000,
        MaxChannel = 200000,
        UsesBattery = true,
        AcceptMediaType = 0,
        NoTransmit = false,
    }
    item Padlock {
        ItemType = base:key,
        Padlock = true,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let pistol = catalog.get("Base.Pistol").unwrap().typed_stats();
        assert_eq!(pistol.clip_size, 15);
        assert_eq!(pistol.min_range_ranged, 0.75);
        assert_eq!(pistol.recoil_delay, 12);
        assert_eq!(pistol.aiming_time, 25);
        assert_eq!(pistol.reload_time, 30);
        assert_eq!(pistol.hit_chance, 50);
        assert_eq!(pistol.min_angle, 0.95);
        assert_eq!(pistol.max_angle, 1.1);
        assert_eq!(pistol.fire_mode.as_deref(), Some("Single"));
        assert_eq!(pistol.cyclic_rate_multiplier, 1.25);
        assert_eq!(pistol.min_sight_range, 3.0);
        assert_eq!(pistol.max_sight_range, 9.0);

        let steak = catalog.get("Base.RawSteak").unwrap().typed_stats();
        assert_eq!(steak.proteins, 31.62);
        assert_eq!(steak.lipids, 9.35);
        assert_eq!(steak.carbohydrates, 1.25);
        assert_eq!(steak.unhappy_change, 20.0);
        assert_eq!(steak.boredom_change, -5.0);
        assert!(steak.is_cookable);
        assert!(steak.dangerous_uncooked);
        assert_eq!(steak.stress_change, -10.0);
        assert_eq!(steak.fatigue_change, -15.0);
        assert_eq!(steak.endurance_change, 2.0);
        assert_eq!(steak.pain_reduction, 7.0);
        assert_eq!(steak.flu_reduction, 5);
        assert_eq!(steak.food_sickness_change, 28);
        assert_eq!(steak.poison_power, 4);
        assert_eq!(steak.eat_time, 0);
        assert_eq!(steak.eat_type, None);
        assert_eq!(steak.custom_context_menu, None);

        let pop = catalog.get("Base.PopCan").unwrap().typed_stats();
        assert_eq!(pop.thirst_change, -15.0);
        assert_eq!(pop.eat_time, 160);
        assert_eq!(pop.eat_type.as_deref(), Some("Popcan"));
        assert_eq!(pop.custom_context_menu.as_deref(), Some("Drink"));

        let book = catalog.get("Base.Notebook").unwrap().typed_stats();
        assert!(book.can_be_write);
        assert_eq!(book.num_pages, 100);

        let drain = catalog.get("Base.DefaultDrainable").unwrap().typed_stats();
        assert_eq!(drain.use_delta, DEFAULT_USE_DELTA);
        assert!(!drain.has_explicit_use_delta);

        let radio = catalog
            .get("Base.WalkieTalkie")
            .unwrap()
            .typed_stats()
            .radio
            .unwrap();
        assert!(radio.two_way);
        assert_eq!(radio.transmit_range, 2000);
        assert_eq!(radio.mic_range, 5);
        assert_eq!(radio.base_volume_range, 10.0);
        assert!(radio.is_portable);
        assert!(!radio.is_television);
        assert!(radio.is_high_tier);
        assert_eq!(radio.min_channel, 50_000);
        assert_eq!(radio.max_channel, 200_000);
        assert!(radio.uses_battery);
        assert_eq!(radio.accept_media_type, 0);
        assert!(!radio.no_transmit);

        let lock = catalog.get("Base.Padlock").unwrap().typed_stats();
        assert!(lock.is_padlock);
    }

    #[test]
    fn catalog_histogram_and_sorted_full_types_are_deterministic() {
        let script = r#"
module Base {
    item Zebra { ItemType = base:normal }
    item Apple { ItemType = base:food }
    item Banana { ItemType = base:food }
    item Mystery { ItemType = mod:gadget }
}
module Alpha {
    item Axe { ItemType = base:weapon }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let hist = catalog.class_histogram();
        assert_eq!(hist.get("Normal"), Some(&1));
        assert_eq!(hist.get("Food"), Some(&2));
        assert_eq!(hist.get("Weapon"), Some(&1));
        assert_eq!(hist.get("Other(mod:gadget)"), Some(&1));
        assert_eq!(hist.len(), 4);

        let sorted = catalog.sorted_full_types();
        assert_eq!(
            sorted,
            vec![
                "Alpha.Axe",
                "Base.Apple",
                "Base.Banana",
                "Base.Mystery",
                "Base.Zebra"
            ]
        );
    }

    #[test]
    fn parses_wave_3_4_defense_medical_literature_and_firearm_fields() {
        let script = r#"
module Base {
    item Vest_BulletPolice {
        ItemType = base:clothing,
        BiteDefense = 30,
        ScratchDefense = 55,
        BulletDefense = 100,
        BloodLocation = ShirtNoSleeves;Neck,
        AttachmentsProvided = HolsterLeft;HolsterRight,
    }
    item AlcoholBandage {
        ItemType = base:normal,
        BandagePower = 4.0,
        AlcoholPower = 2.5,
    }
    item BookCarpentry2 {
        ItemType = base:literature,
        SkillTrained = Carpentry,
        LvlSkillTrained = 3,
        NumLevelsTrained = 2,
    }
    item LegacySkillBook {
        ItemType = base:literature,
        SkillTrained = Aiming,
        LvlSkillTrained = 1,
        MaxLevelTrained = 4,
        TeachedRecipes = MakePipeBomb;MakeNoiseMaker,
    }
    item BlacksmithMag1 {
        ItemType = base:literature,
        LearnedRecipes = Forge_Tongs;Forge_Nails,
    }
    item Pistol9mm {
        ItemType = base:weapon,
        MagazineType = Base.9mmClip,
        AmmoType = base:bullets_9mm,
        MaxAmmo = 15,
        AttachmentType = Holster,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let vest = catalog.get("Base.Vest_BulletPolice").unwrap().typed_stats();
        assert_eq!(vest.bite_defense, 30.0);
        assert_eq!(vest.scratch_defense, 55.0);
        assert_eq!(vest.bullet_defense, 100.0);
        assert_eq!(vest.blood_locations, vec!["ShirtNoSleeves", "Neck"]);
        assert_eq!(
            vest.attachments_provided,
            vec!["HolsterLeft", "HolsterRight"]
        );

        let bandage = catalog.get("Base.AlcoholBandage").unwrap().typed_stats();
        assert_eq!(bandage.bandage_power, 4.0);
        assert_eq!(bandage.alcohol_power, 2.5);

        let book = catalog.get("Base.BookCarpentry2").unwrap().typed_stats();
        assert_eq!(book.skill_trained.as_deref(), Some("Carpentry"));
        assert_eq!(book.lvl_skill_trained, 3);
        assert_eq!(book.max_level_trained, 5);
        assert!(book.teached_recipes.is_empty());

        let legacy = catalog.get("Base.LegacySkillBook").unwrap().typed_stats();
        assert_eq!(legacy.skill_trained.as_deref(), Some("Aiming"));
        assert_eq!(legacy.lvl_skill_trained, 1);
        assert_eq!(legacy.max_level_trained, 4);
        assert_eq!(
            legacy.teached_recipes,
            vec!["MakePipeBomb", "MakeNoiseMaker"]
        );

        let mag = catalog.get("Base.BlacksmithMag1").unwrap().typed_stats();
        assert_eq!(mag.teached_recipes, vec!["Forge_Tongs", "Forge_Nails"]);

        let pistol = catalog.get("Base.Pistol9mm").unwrap().typed_stats();
        assert_eq!(pistol.magazine_type.as_deref(), Some("Base.9mmClip"));
        assert_eq!(pistol.ammo_type.as_deref(), Some("base:bullets_9mm"));
        assert_eq!(pistol.max_ammo, 15);
        assert_eq!(pistol.attachment_type.as_deref(), Some("Holster"));
    }
}
