//! Clean-room Build 42.23.0 parsers for occupations, traits, skill books, and the 35-perk XP table.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::FormatError;
use crate::item_schema::{get_prop_ci, split_semicolon_list};
use crate::script::{MAX_SCRIPT_BYTES, parse_script};

const MAX_SKILLBOOK_LUA_BYTES: usize = 1024 * 1024;
const MAX_SKILLBOOK_SERIES: usize = 512;

/// Standard Build 42.23.0 per-level XP deltas (`0->1` through `9->10`; cumulative `32,775`).
const STANDARD_PERK_XP_DELTAS: [u32; 10] =
    [75, 150, 300, 750, 1_500, 3_000, 4_500, 6_000, 7_500, 9_000];

/// Passive Build 42.23.0 per-level XP deltas for `Fitness` and `Strength` (cumulative `487,500`).
const PASSIVE_PERK_XP_DELTAS: [u32; 10] = [
    1_500, 3_000, 6_000, 9_000, 18_000, 30_000, 60_000, 90_000, 120_000, 150_000,
];

/// Parent category for a trainable Build 42.23.0 perk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PerkCategory {
    Combat,
    Firearm,
    Crafting,
    Survivalist,
    Physical,
    Farming,
}

/// Static Build 42.23.0 perk metadata and `Level 0..=10` XP curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerkDef {
    pub id: &'static str,
    pub category: PerkCategory,
    pub is_passive: bool,
    pub xp_deltas: [u32; 10],
}

impl PerkDef {
    const fn standard(id: &'static str, category: PerkCategory) -> Self {
        Self {
            id,
            category,
            is_passive: false,
            xp_deltas: STANDARD_PERK_XP_DELTAS,
        }
    }

    const fn passive(id: &'static str, category: PerkCategory) -> Self {
        Self {
            id,
            category,
            is_passive: true,
            xp_deltas: PASSIVE_PERK_XP_DELTAS,
        }
    }

    /// Returns cumulative XP required to reach `level` (clamped to `0..=10`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 perk XP helper awaiting server XP hookup
    pub fn total_xp_for_level(&self, level: u8) -> u32 {
        self.xp_deltas
            .iter()
            .take(usize::from(level))
            .copied()
            .sum()
    }
}

/// Canonical Build 42.23.0 table of all 35 trainable perks across 6 active categories.
const CANONICAL_PERKS_42_23: [PerkDef; 35] = [
    // Combat (7)
    PerkDef::standard("Axe", PerkCategory::Combat),
    PerkDef::standard("Blunt", PerkCategory::Combat),
    PerkDef::standard("SmallBlunt", PerkCategory::Combat),
    PerkDef::standard("LongBlade", PerkCategory::Combat),
    PerkDef::standard("SmallBlade", PerkCategory::Combat),
    PerkDef::standard("Spear", PerkCategory::Combat),
    PerkDef::standard("Maintenance", PerkCategory::Combat),
    // Firearm (2)
    PerkDef::standard("Aiming", PerkCategory::Firearm),
    PerkDef::standard("Reloading", PerkCategory::Firearm),
    // Crafting (12)
    PerkDef::standard("Woodwork", PerkCategory::Crafting),
    PerkDef::standard("Carving", PerkCategory::Crafting),
    PerkDef::standard("Cooking", PerkCategory::Crafting),
    PerkDef::standard("Electricity", PerkCategory::Crafting),
    PerkDef::standard("Glassmaking", PerkCategory::Crafting),
    PerkDef::standard("FlintKnapping", PerkCategory::Crafting),
    PerkDef::standard("Masonry", PerkCategory::Crafting),
    PerkDef::standard("Blacksmith", PerkCategory::Crafting),
    PerkDef::standard("Mechanics", PerkCategory::Crafting),
    PerkDef::standard("Pottery", PerkCategory::Crafting),
    PerkDef::standard("Tailoring", PerkCategory::Crafting),
    PerkDef::standard("MetalWelding", PerkCategory::Crafting),
    // Survivalist (5)
    PerkDef::standard("Doctor", PerkCategory::Survivalist),
    PerkDef::standard("Fishing", PerkCategory::Survivalist),
    PerkDef::standard("PlantScavenging", PerkCategory::Survivalist),
    PerkDef::standard("Tracking", PerkCategory::Survivalist),
    PerkDef::standard("Trapping", PerkCategory::Survivalist),
    // Physical (6)
    PerkDef::passive("Fitness", PerkCategory::Physical),
    PerkDef::passive("Strength", PerkCategory::Physical),
    PerkDef::standard("Lightfoot", PerkCategory::Physical),
    PerkDef::standard("Nimble", PerkCategory::Physical),
    PerkDef::standard("Sprinting", PerkCategory::Physical),
    PerkDef::standard("Sneak", PerkCategory::Physical),
    // Farming (3)
    PerkDef::standard("Farming", PerkCategory::Farming),
    PerkDef::standard("Husbandry", PerkCategory::Farming),
    PerkDef::standard("Butchering", PerkCategory::Farming),
];

/// One Build 42.23.0 occupation parsed from `character_professions.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccupationDef {
    pub id: String,
    pub cost: i32,
    pub ui_name: Option<String>,
    pub ui_description: Option<String>,
    pub icon_path: Option<String>,
    pub granted_traits: Vec<String>,
    pub xp_boosts: Vec<(String, i32)>,
    pub free_recipes: Vec<String>,
}

/// One Build 42.23.0 trait parsed from `character_traits.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitDef {
    pub id: String,
    pub cost: i32,
    pub is_profession_trait: bool,
    pub disabled_in_multiplayer: bool,
    pub ui_name: Option<String>,
    pub ui_description: Option<String>,
    pub xp_boosts: Vec<(String, i32)>,
    pub exclusions: Vec<String>,
    pub granted_traits: Vec<String>,
    pub free_recipes: Vec<String>,
}

/// One 5-volume skill book series parsed from `XPSystem_SkillBook.lua`.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillBookDef {
    pub name: String,
    pub perk: String,
    pub multipliers: [f32; 5],
}

/// Lookup catalog of Build 42.23.0 occupations, traits, skill books, and trainable perks.
#[derive(Debug, Clone, Default)]
pub struct CharacterCatalog {
    occupations: BTreeMap<String, OccupationDef>,
    traits: BTreeMap<String, TraitDef>,
    skill_books: BTreeMap<String, SkillBookDef>,
}

impl CharacterCatalog {
    /// Parses all `character_profession_definition` blocks from a script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`], has invalid script
    /// syntax, or contains non-integer `Cost` or `XPBoosts` values.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 occupation parser awaiting server hookup
    pub fn parse_professions_str(
        input: &str,
    ) -> Result<BTreeMap<String, OccupationDef>, FormatError> {
        let parsed = parse_script(input)?;
        let mut occupations = BTreeMap::new();

        for module in parsed.modules {
            for block in module.blocks {
                if !block
                    .kind
                    .eq_ignore_ascii_case("character_profession_definition")
                {
                    continue;
                }
                let id = get_prop_ci(&block.properties, "CharacterProfession")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(block.name.trim())
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let cost = parse_required_i32(
                    get_prop_ci(&block.properties, "Cost"),
                    "character_profession_definition Cost",
                    &id,
                )?;
                let xp_boosts = match get_prop_ci(&block.properties, "XPBoosts") {
                    Some(raw) => parse_xp_boosts(raw, &id)?,
                    None => Vec::new(),
                };

                let def = OccupationDef {
                    id: id.clone(),
                    cost,
                    ui_name: non_empty_owned(get_prop_ci(&block.properties, "UIName")),
                    ui_description: non_empty_owned(get_prop_ci(
                        &block.properties,
                        "UIDescription",
                    )),
                    icon_path: non_empty_owned(get_prop_ci(&block.properties, "IconPathName")),
                    granted_traits: get_prop_ci(&block.properties, "GrantedTraits")
                        .map(split_semicolon_list)
                        .unwrap_or_default(),
                    xp_boosts,
                    free_recipes: get_prop_ci(&block.properties, "GrantedRecipes")
                        .map(split_semicolon_list)
                        .unwrap_or_default(),
                };
                occupations.insert(id, def);
            }
        }

        Ok(occupations)
    }

    /// Parses all `character_trait_definition` blocks from a script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`], has invalid script
    /// syntax, or contains non-integer `Cost` or `XPBoosts` values.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 trait parser awaiting server hookup
    pub fn parse_traits_str(input: &str) -> Result<BTreeMap<String, TraitDef>, FormatError> {
        let parsed = parse_script(input)?;
        let mut traits = BTreeMap::new();

        for module in parsed.modules {
            for block in module.blocks {
                if !block
                    .kind
                    .eq_ignore_ascii_case("character_trait_definition")
                {
                    continue;
                }
                let id = get_prop_ci(&block.properties, "CharacterTrait")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(block.name.trim())
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let cost = parse_required_i32(
                    get_prop_ci(&block.properties, "Cost"),
                    "character_trait_definition Cost",
                    &id,
                )?;
                let xp_boosts = match get_prop_ci(&block.properties, "XPBoosts") {
                    Some(raw) => parse_xp_boosts(raw, &id)?,
                    None => Vec::new(),
                };

                let def = TraitDef {
                    id: id.clone(),
                    cost,
                    is_profession_trait: parse_bool_prop(&block.properties, "IsProfessionTrait"),
                    disabled_in_multiplayer: parse_bool_prop(
                        &block.properties,
                        "DisabledInMultiplayer",
                    ),
                    ui_name: non_empty_owned(get_prop_ci(&block.properties, "UIName")),
                    ui_description: non_empty_owned(get_prop_ci(
                        &block.properties,
                        "UIDescription",
                    )),
                    xp_boosts,
                    exclusions: get_prop_ci(&block.properties, "MutuallyExclusiveTraits")
                        .map(split_semicolon_list)
                        .unwrap_or_default(),
                    granted_traits: get_prop_ci(&block.properties, "GrantedTraits")
                        .map(split_semicolon_list)
                        .unwrap_or_default(),
                    free_recipes: get_prop_ci(&block.properties, "GrantedRecipes")
                        .map(split_semicolon_list)
                        .unwrap_or_default(),
                };
                traits.insert(id, def);
            }
        }

        Ok(traits)
    }

    /// Parses Build 42.23.0 skill book series from `XPSystem_SkillBook.lua`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds size or table limits, contains malformed Lua
    /// comments/strings, or specifies non-finite multiplier values.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 skillbook parser awaiting server hookup
    pub fn parse_skill_books_lua(
        input: &str,
    ) -> Result<BTreeMap<String, SkillBookDef>, FormatError> {
        if input.len() > MAX_SKILLBOOK_LUA_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "skillbook Lua bytes",
                len: input.len(),
                max: MAX_SKILLBOOK_LUA_BYTES,
            });
        }

        let cleaned = strip_lua_comments(input)?;
        let mut books: BTreeMap<String, SkillBookDef> = BTreeMap::new();

        for (idx, raw_line) in cleaned.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw_line.trim().trim_end_matches(';').trim();
            if line.is_empty() {
                continue;
            }
            let Some(after_prefix) = line.strip_prefix("SkillBook") else {
                continue;
            };
            let after_prefix = after_prefix.trim_start();
            if !after_prefix.starts_with('[') {
                continue;
            }
            let Some((series_name, rest)) = parse_bracket_string(after_prefix, line_no)? else {
                continue;
            };
            let rest = rest.trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                if after_eq.trim() == "{}" {
                    ensure_skillbook_entry(&mut books, series_name)?;
                }
                continue;
            }
            let Some(after_dot) = rest.strip_prefix('.') else {
                return Err(FormatError::LuaSyntax {
                    line: line_no,
                    message: format!("expected '=' or '.' after SkillBook[\"{series_name}\"]"),
                });
            };
            let Some((field, raw_val)) = after_dot.split_once('=') else {
                return Err(FormatError::LuaSyntax {
                    line: line_no,
                    message: format!("missing '=' in SkillBook[\"{series_name}\"] assignment"),
                });
            };
            let field = field.trim();
            let raw_val = raw_val.trim();
            let entry = ensure_skillbook_entry(&mut books, series_name)?;

            match field {
                "perk" => {
                    let perk = raw_val
                        .strip_prefix("Perks.")
                        .unwrap_or(raw_val)
                        .trim_matches(|c| c == '"' || c == '\'')
                        .trim();
                    if perk.is_empty() {
                        return Err(FormatError::LuaSyntax {
                            line: line_no,
                            message: "empty perk identifier in SkillBook".to_owned(),
                        });
                    }
                    entry.perk = perk.to_owned();
                }
                "maxMultiplier1" => {
                    entry.multipliers[0] = parse_multiplier(raw_val, line_no)?;
                }
                "maxMultiplier2" => {
                    entry.multipliers[1] = parse_multiplier(raw_val, line_no)?;
                }
                "maxMultiplier3" => {
                    entry.multipliers[2] = parse_multiplier(raw_val, line_no)?;
                }
                "maxMultiplier4" => {
                    entry.multipliers[3] = parse_multiplier(raw_val, line_no)?;
                }
                "maxMultiplier5" => {
                    entry.multipliers[4] = parse_multiplier(raw_val, line_no)?;
                }
                _ => {}
            }
        }

        Ok(books)
    }

    /// Loads occupations, traits, and skill books from a Project Zomboid Build 42.23.0 directory.
    ///
    /// Reads:
    /// - `<game_dir>/media/scripts/generated/characters/character_professions.txt`
    /// - `<game_dir>/media/scripts/generated/characters/character_traits.txt`
    /// - `<game_dir>/media/lua/server/XpSystem/XPSystem_SkillBook.lua`
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if any required file cannot be read, exceeds size bounds, or
    /// contains malformed script or Lua syntax.
    // korsai-ignore[unwired-code]: public Sprint-11 character catalog loader awaiting server hookup
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let chars_dir = game_dir
            .join("media")
            .join("scripts")
            .join("generated")
            .join("characters");

        let prof_text = read_bounded_utf8(
            &chars_dir.join("character_professions.txt"),
            MAX_SCRIPT_BYTES,
            "character_professions.txt",
        )?;
        let traits_text = read_bounded_utf8(
            &chars_dir.join("character_traits.txt"),
            MAX_SCRIPT_BYTES,
            "character_traits.txt",
        )?;
        let skillbook_path = game_dir
            .join("media")
            .join("lua")
            .join("server")
            .join("XpSystem")
            .join("XPSystem_SkillBook.lua");
        let skillbook_text = read_bounded_utf8(
            &skillbook_path,
            MAX_SKILLBOOK_LUA_BYTES,
            "XPSystem_SkillBook.lua",
        )?;

        Ok(Self {
            occupations: Self::parse_professions_str(&prof_text)?,
            traits: Self::parse_traits_str(&traits_text)?,
            skill_books: Self::parse_skill_books_lua(&skillbook_text)?,
        })
    }

    /// Looks up an occupation definition by resource ID (e.g. `"base:carpenter"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 occupation lookup awaiting server hookup
    pub fn occupation(&self, id: &str) -> Option<&OccupationDef> {
        self.occupations.get(id)
    }

    /// Returns all parsed occupations keyed by resource ID.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 occupation table accessor awaiting server hookup
    pub fn occupations(&self) -> &BTreeMap<String, OccupationDef> {
        &self.occupations
    }

    /// Looks up a trait definition by resource ID (e.g. `"base:strong"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 trait lookup awaiting server hookup
    pub fn trait_def(&self, id: &str) -> Option<&TraitDef> {
        self.traits.get(id)
    }

    /// Returns all parsed traits keyed by resource ID.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 trait table accessor awaiting server hookup
    pub fn traits(&self) -> &BTreeMap<String, TraitDef> {
        &self.traits
    }

    /// Looks up a skill book series by series key (e.g. `"Carpentry"`, `"Aiming"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 skillbook lookup awaiting server hookup
    pub fn skill_book(&self, name: &str) -> Option<&SkillBookDef> {
        self.skill_books.get(name)
    }

    /// Finds the skill book series matching a canonical perk wire ID (e.g. `"Woodwork"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 skillbook perk lookup awaiting server hookup
    pub fn skill_book_for_perk(&self, perk_id: &str) -> Option<&SkillBookDef> {
        self.skill_books
            .values()
            .find(|book| book.perk.eq_ignore_ascii_case(perk_id))
    }

    /// Returns all parsed skill book series keyed by series name.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 skillbook table accessor awaiting server hookup
    pub fn skill_books(&self) -> &BTreeMap<String, SkillBookDef> {
        &self.skill_books
    }

    /// Returns the canonical Build 42.23.0 table of all 35 trainable perks.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 perk table accessor awaiting server hookup
    pub const fn perks() -> &'static [PerkDef] {
        &CANONICAL_PERKS_42_23
    }

    /// Looks up a canonical Build 42.23.0 perk by wire ID (ASCII case-insensitive).
    #[must_use]
    pub fn perk(id: &str) -> Option<&'static PerkDef> {
        CANONICAL_PERKS_42_23
            .iter()
            .find(|perk| perk.id.eq_ignore_ascii_case(id))
    }
}

fn read_bounded_utf8(
    path: &Path,
    max_bytes: usize,
    kind: &'static str,
) -> Result<String, FormatError> {
    let meta = fs::metadata(path)?;
    if meta.len() > max_bytes as u64 {
        return Err(FormatError::LimitExceeded {
            kind,
            len: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: max_bytes,
        });
    }
    let bytes = fs::read(path)?;
    String::from_utf8(bytes).map_err(|_| FormatError::InvalidUtf8 { context: kind })
}

fn non_empty_owned(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_bool_prop(props: &BTreeMap<String, String>, key: &str) -> bool {
    get_prop_ci(props, key)
        .map(str::trim)
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn parse_required_i32(
    raw: Option<&str>,
    context: &'static str,
    owner: &str,
) -> Result<i32, FormatError> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    text.parse::<i32>().map_err(|_| FormatError::InvalidLayout {
        context,
        message: format!("`{owner}` has non-integer value `{text}`"),
    })
}

fn parse_xp_boosts(raw: &str, owner: &str) -> Result<Vec<(String, i32)>, FormatError> {
    let mut boosts = Vec::new();
    for entry in raw.split(';') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((perk, delta_str)) = trimmed.split_once('=') else {
            return Err(FormatError::InvalidLayout {
                context: "XPBoosts",
                message: format!("`{owner}` has malformed XPBoosts entry `{trimmed}`"),
            });
        };
        let perk = perk.trim();
        if perk.is_empty() {
            return Err(FormatError::InvalidLayout {
                context: "XPBoosts",
                message: format!("`{owner}` has empty perk name in XPBoosts"),
            });
        }
        let delta = delta_str
            .trim()
            .parse::<i32>()
            .map_err(|_| FormatError::InvalidLayout {
                context: "XPBoosts",
                message: format!("`{owner}` has non-integer XPBoost `{delta_str}` for `{perk}`"),
            })?;
        boosts.push((perk.to_owned(), delta));
    }
    Ok(boosts)
}

fn ensure_skillbook_entry(
    books: &mut BTreeMap<String, SkillBookDef>,
    name: String,
) -> Result<&mut SkillBookDef, FormatError> {
    if !books.contains_key(&name) {
        if books.len() >= MAX_SKILLBOOK_SERIES {
            return Err(FormatError::LimitExceeded {
                kind: "skillbook series",
                len: books.len() + 1,
                max: MAX_SKILLBOOK_SERIES,
            });
        }
        books.insert(
            name.clone(),
            SkillBookDef {
                name: name.clone(),
                perk: String::new(),
                multipliers: [0.0; 5],
            },
        );
    }
    books
        .get_mut(&name)
        .ok_or_else(|| FormatError::InvalidLayout {
            context: "XPSystem_SkillBook.lua",
            message: format!("failed to retain skillbook entry `{name}`"),
        })
}

fn parse_multiplier(raw: &str, line: usize) -> Result<f32, FormatError> {
    let val = raw.parse::<f32>().map_err(|_| FormatError::LuaSyntax {
        line,
        message: format!("invalid SkillBook multiplier `{raw}`"),
    })?;
    if !val.is_finite() || val < 0.0 {
        return Err(FormatError::LuaSyntax {
            line,
            message: format!("non-finite or negative SkillBook multiplier `{raw}`"),
        });
    }
    Ok(val)
}

fn parse_bracket_string(input: &str, line: usize) -> Result<Option<(String, &str)>, FormatError> {
    let Some(after_open) = input.strip_prefix('[') else {
        return Ok(None);
    };
    let after_open = after_open.trim_start();
    let quote = match after_open.as_bytes().first().copied() {
        Some(b'"') => '"',
        Some(b'\'') => '\'',
        _ => {
            return Err(FormatError::LuaSyntax {
                line,
                message: "expected quoted string inside SkillBook[...]".to_owned(),
            });
        }
    };
    let body = after_open.get(1..).unwrap_or("");
    let mut name = String::new();
    let mut chars = body.char_indices();
    let mut end_idx = None;
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let Some((_, escaped)) = chars.next() else {
                return Err(FormatError::LuaSyntax {
                    line,
                    message: "unterminated escape in SkillBook key".to_owned(),
                });
            };
            name.push(escaped);
        } else if ch == quote {
            end_idx = Some(idx + ch.len_utf8());
            break;
        } else {
            name.push(ch);
        }
    }
    let Some(after_quote_idx) = end_idx else {
        return Err(FormatError::LuaSyntax {
            line,
            message: "unterminated string in SkillBook[...]".to_owned(),
        });
    };
    let tail = body.get(after_quote_idx..).unwrap_or("").trim_start();
    let Some(after_close) = tail.strip_prefix(']') else {
        return Err(FormatError::LuaSyntax {
            line,
            message: "missing ']' after SkillBook key".to_owned(),
        });
    };
    Ok(Some((name, after_close)))
}

fn strip_lua_comments(input: &str) -> Result<String, FormatError> {
    let src = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut pos = 0usize;
    let mut line = 1usize;
    let mut in_quote: Option<u8> = None;

    while let Some(&b) = bytes.get(pos) {
        if let Some(q) = in_quote {
            if b == b'\\' {
                out.push('\\');
                pos += 1;
                if let Some(ch) = src.get(pos..).and_then(|s| s.chars().next()) {
                    if ch == '\n' {
                        line += 1;
                    }
                    out.push(ch);
                    pos += ch.len_utf8();
                } else {
                    return Err(FormatError::LuaSyntax {
                        line,
                        message: "unterminated escape sequence".to_owned(),
                    });
                }
                continue;
            }
            if b == q {
                in_quote = None;
            }
            if let Some(ch) = src.get(pos..).and_then(|s| s.chars().next()) {
                if ch == '\n' {
                    line += 1;
                }
                out.push(ch);
                pos += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }

        if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            out.push(char::from(b));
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
                        out.push('\n');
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
                        message: "unterminated Lua block comment".to_owned(),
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

        if let Some(ch) = src.get(pos..).and_then(|s| s.chars().next()) {
            if ch == '\n' {
                line += 1;
            }
            out.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    if in_quote.is_some() {
        return Err(FormatError::LuaSyntax {
            line,
            message: "unterminated Lua string literal".to_owned(),
        });
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn parses_professions_traits_skillbooks_and_verifies_35_perk_table() {
        let prof_script = r#"
module Base {
    character_profession_definition base:unemployed {
        CharacterProfession = base:unemployed,
        Cost = 8,
        UIName = UI_prof_unemployed,
        UIDescription = UI_profdesc_unemployed,
    }
    character_profession_definition base:veteran {
        CharacterProfession = base:veteran,
        Cost = -8,
        UIName = UI_prof_Veteran,
        IconPathName = profession_veteran2,
        GrantedTraits = base:desensitized,
        XPBoosts = Aiming=2;Reloading=2,
        GrantedRecipes = MakeTarpChestRig,
    }
}
"#;
        let profs = CharacterCatalog::parse_professions_str(prof_script).unwrap();
        assert_eq!(profs.len(), 2);
        let unemp = profs.get("base:unemployed").unwrap();
        assert_eq!(unemp.cost, 8);
        assert!(unemp.xp_boosts.is_empty());
        let vet = profs.get("base:veteran").unwrap();
        assert_eq!(vet.cost, -8);
        assert_eq!(vet.granted_traits, vec!["base:desensitized"]);
        assert_eq!(
            vet.xp_boosts,
            vec![("Aiming".to_owned(), 2), ("Reloading".to_owned(), 2)]
        );
        assert_eq!(vet.free_recipes, vec!["MakeTarpChestRig"]);

        let trait_script = r#"
module Base {
    character_trait_definition base:strong {
        IsProfessionTrait = false,
        DisabledInMultiplayer = false,
        CharacterTrait = base:strong,
        Cost = 10,
        UIName = UI_trait_strong,
        MutuallyExclusiveTraits = base:feeble;base:stout;base:weak,
        XPBoosts = Strength=4,
    }
    character_trait_definition base:very underweight {
        IsProfessionTrait = true,
        DisabledInMultiplayer = false,
        CharacterTrait = base:very underweight,
        Cost = 0,
        XPBoosts = Fitness=-2,
        MutuallyExclusiveTraits = base:athletic;base:obese,
    }
    character_trait_definition base:artisan {
        IsProfessionTrait = false,
        CharacterTrait = base:artisan,
        Cost = 2,
        XPBoosts = Glassmaking=1;Pottery=1,
        GrantedRecipes = MakeGlassJar;MakeGlassBottle,
    }
}
"#;
        let traits = CharacterCatalog::parse_traits_str(trait_script).unwrap();
        assert_eq!(traits.len(), 3);
        let strong = traits.get("base:strong").unwrap();
        assert_eq!(strong.cost, 10);
        assert!(!strong.is_profession_trait);
        assert_eq!(strong.xp_boosts, vec![("Strength".to_owned(), 4)]);
        assert_eq!(
            strong.exclusions,
            vec!["base:feeble", "base:stout", "base:weak"]
        );

        let vuw = traits.get("base:very underweight").unwrap();
        assert!(vuw.is_profession_trait);
        assert_eq!(vuw.cost, 0);
        assert_eq!(vuw.xp_boosts, vec![("Fitness".to_owned(), -2)]);

        let artisan = traits.get("base:artisan").unwrap();
        assert_eq!(
            artisan.free_recipes,
            vec!["MakeGlassJar", "MakeGlassBottle"]
        );

        let lua = r#"
SkillBook = {};
-- Standard book
SkillBook["Carpentry"] = {};
SkillBook["Carpentry"].perk = Perks.Woodwork;
SkillBook["Carpentry"].maxMultiplier1 = 3;
SkillBook["Carpentry"].maxMultiplier2 = 5;
SkillBook["Carpentry"].maxMultiplier3 = 8;
SkillBook["Carpentry"].maxMultiplier4 = 12;
SkillBook["Carpentry"].maxMultiplier5 = 16;

--[[ Half-rate combat series ]]
SkillBook["Aiming"] = {};
SkillBook["Aiming"].perk = Perks.Aiming;
SkillBook["Aiming"].maxMultiplier1 = 1.5;
SkillBook["Aiming"].maxMultiplier2 = 2.5;
SkillBook["Aiming"].maxMultiplier3 = 4;
SkillBook["Aiming"].maxMultiplier4 = 6;
SkillBook["Aiming"].maxMultiplier5 = 8;
"#;
        let books = CharacterCatalog::parse_skill_books_lua(lua).unwrap();
        assert_eq!(books.len(), 2);
        let carp = books.get("Carpentry").unwrap();
        assert_eq!(carp.perk, "Woodwork");
        assert_eq!(carp.multipliers, [3.0, 5.0, 8.0, 12.0, 16.0]);
        let aim = books.get("Aiming").unwrap();
        assert_eq!(aim.perk, "Aiming");
        assert_eq!(aim.multipliers, [1.5, 2.5, 4.0, 6.0, 8.0]);

        let perks = CharacterCatalog::perks();
        assert_eq!(perks.len(), 35);
        let woodwork = CharacterCatalog::perk("Woodwork").unwrap();
        assert_eq!(woodwork.category, PerkCategory::Crafting);
        assert!(!woodwork.is_passive);
        assert_eq!(woodwork.xp_deltas[0], 75);
        assert_eq!(woodwork.total_xp_for_level(0), 0);
        assert_eq!(woodwork.total_xp_for_level(1), 75);
        assert_eq!(woodwork.total_xp_for_level(10), 32_775);

        let fitness = CharacterCatalog::perk("fitness").unwrap();
        assert_eq!(fitness.category, PerkCategory::Physical);
        assert!(fitness.is_passive);
        assert_eq!(fitness.xp_deltas[9], 150_000);
        assert_eq!(fitness.total_xp_for_level(10), 487_500);

        let doctor = CharacterCatalog::perk("Doctor").unwrap();
        assert_eq!(doctor.category, PerkCategory::Survivalist);
    }

    #[test]
    fn rejects_malformed_character_and_skillbook_inputs_and_loads_from_dir() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

        let bad_boost = r#"
module Base {
    character_trait_definition base:broken {
        Cost = 1,
        XPBoosts = Strength=notanint,
    }
}
"#;
        assert!(matches!(
            CharacterCatalog::parse_traits_str(bad_boost),
            Err(FormatError::InvalidLayout {
                context: "XPBoosts",
                ..
            })
        ));

        let bad_lua = "SkillBook[\"Aiming\"].maxMultiplier1 = nope;";
        assert!(matches!(
            CharacterCatalog::parse_skill_books_lua(bad_lua),
            Err(FormatError::LuaSyntax { .. })
        ));

        let unterminated_comment = "--[[ oops";
        assert!(matches!(
            CharacterCatalog::parse_skill_books_lua(unterminated_comment),
            Err(FormatError::LuaSyntax { .. })
        ));

        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_characters_test_{}_{}",
            std::process::id(),
            unique
        ));
        let chars_dir = root
            .join("media")
            .join("scripts")
            .join("generated")
            .join("characters");
        let xp_dir = root
            .join("media")
            .join("lua")
            .join("server")
            .join("XpSystem");
        fs::create_dir_all(&chars_dir).unwrap();
        fs::create_dir_all(&xp_dir).unwrap();

        fs::write(
            chars_dir.join("character_professions.txt"),
            "module Base { character_profession_definition base:doctor { CharacterProfession = base:doctor, Cost = 0, XPBoosts = Doctor=6, } }\n",
        )
        .unwrap();
        fs::write(
            chars_dir.join("character_traits.txt"),
            "module Base { character_trait_definition base:brave { CharacterTrait = base:brave, Cost = 4, IsProfessionTrait = false, } }\n",
        )
        .unwrap();
        fs::write(
            xp_dir.join("XPSystem_SkillBook.lua"),
            "SkillBook = {};\nSkillBook[\"FirstAid\"] = {};\nSkillBook[\"FirstAid\"].perk = Perks.Doctor;\nSkillBook[\"FirstAid\"].maxMultiplier1 = 3;\n",
        )
        .unwrap();

        let catalog = CharacterCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(catalog.occupations().len(), 1);
        assert_eq!(catalog.occupation("base:doctor").unwrap().cost, 0);
        assert_eq!(catalog.traits().len(), 1);
        assert_eq!(catalog.trait_def("base:brave").unwrap().cost, 4);
        assert_eq!(catalog.skill_books().len(), 1);
        assert_eq!(catalog.skill_book("FirstAid").unwrap().perk, "Doctor");
        assert_eq!(
            catalog.skill_book_for_perk("Doctor").unwrap().name,
            "FirstAid"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
