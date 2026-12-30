//! Clean-room parser for Project Zomboid Build 42.23 `craftRecipe` definitions.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::catalog::is_txt_file;
use crate::error::FormatError;
use crate::item_schema::{get_prop_ci, parse_f32_prop, split_semicolon_list};
use crate::script::{MAX_SCRIPT_BYTES, ScriptBlock, parse_script};

const MAX_DIR_WALK_DEPTH: usize = 32;
const MAX_SCANNED_RECIPE_FILES: usize = 65_536;

/// One parsed line from a Build 42 `craftRecipe` `inputs { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct CraftRecipeInput {
    pub count: f32,
    pub items: Vec<String>,
    pub tags: Vec<String>,
    pub mode_keep: bool,
    pub mode_destroy: bool,
    pub flags: Vec<String>,
}

/// One parsed line from a Build 42 `craftRecipe` `outputs { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct CraftRecipeOutput {
    pub count: f32,
    pub item: String,
}

/// A parsed Build 42 `craftRecipe <name> { ... }` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct CraftRecipeDef {
    pub name: String,
    pub category: Option<String>,
    pub time: f32,
    pub tags: Vec<String>,
    pub inputs: Vec<CraftRecipeInput>,
    pub outputs: Vec<CraftRecipeOutput>,
    pub skill_required: Vec<(String, i32)>,
}

/// In-memory lookup table of Build 42 `craftRecipe` definitions keyed by recipe name.
#[derive(Debug, Clone, Default)]
pub struct CraftRecipeCatalog {
    recipes: BTreeMap<String, CraftRecipeDef>,
}

impl CraftRecipeCatalog {
    /// Parses every `craftRecipe` block in a Project Zomboid script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`] or has invalid script
    /// syntax.
    // korsai-ignore[unwired-code]: public Sprint-10 craft recipe parser consumed by Wave 3/4 crafting
    pub fn parse_recipes_str(input: &str) -> Result<Self, FormatError> {
        let mut catalog = Self::default();
        catalog.ingest_recipes_str(input)?;
        Ok(catalog)
    }

    /// Recursively loads all Build 42 `craftRecipe` definitions from `<game_dir>/media/scripts`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `<game_dir>/media/scripts` cannot be read or file limits are
    /// exceeded.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let scripts_root = scripts_root_dir(game_dir)?;

        let mut catalog = Self::default();
        let mut stack: Vec<(PathBuf, usize)> = vec![(scripts_root, 0)];
        let mut files_scanned = 0usize;

        while let Some((dir, depth)) = stack.pop() {
            if depth > MAX_DIR_WALK_DEPTH {
                continue;
            }
            let mut entries = Vec::new();
            for entry_res in fs::read_dir(&dir)? {
                entries.push(entry_res?.path());
            }
            entries.sort();

            let mut subdirs = Vec::new();
            for path in entries {
                let entry_meta = fs::metadata(&path)?;
                if entry_meta.is_dir() {
                    subdirs.push((path, depth + 1));
                    continue;
                }
                if !entry_meta.is_file() || !is_txt_file(&path) {
                    continue;
                }
                if files_scanned >= MAX_SCANNED_RECIPE_FILES {
                    return Err(FormatError::LimitExceeded {
                        kind: "recipe script files",
                        len: files_scanned + 1,
                        max: MAX_SCANNED_RECIPE_FILES,
                    });
                }
                files_scanned += 1;

                if entry_meta.len() > MAX_SCRIPT_BYTES as u64 {
                    continue;
                }
                let bytes = fs::read(&path)?;
                if !contains_ascii_ci(&bytes, b"craftrecipe") {
                    continue;
                }
                let content =
                    std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
                        context: "craftRecipe script",
                    })?;
                catalog.ingest_recipes_str(content)?;
            }

            for subdir in subdirs.into_iter().rev() {
                stack.push(subdir);
            }
        }

        Ok(catalog)
    }

    /// Looks up a recipe definition by exact name (e.g. `"MakeMeatPatty"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 craft recipe lookup API consumed by Wave 3/4 crafting
    pub fn get(&self, name: &str) -> Option<&CraftRecipeDef> {
        self.recipes.get(name)
    }

    /// Returns the number of unique `craftRecipe` definitions loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 craft recipe diagnostics accessor
    pub fn len(&self) -> usize {
        self.recipes.len()
    }

    /// Returns `true` when no recipes are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-10 craft recipe diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    fn ingest_recipes_str(&mut self, input: &str) -> Result<(), FormatError> {
        let parsed = parse_script(input)?;
        for module in parsed.modules {
            for block in module.blocks {
                self.collect_from_block(&block)?;
            }
        }
        Ok(())
    }

    fn collect_from_block(&mut self, block: &ScriptBlock) -> Result<(), FormatError> {
        if block.kind.eq_ignore_ascii_case("craftRecipe") && !block.name.is_empty() {
            let recipe = parse_craft_recipe_block(block)?;
            self.recipes.insert(recipe.name.clone(), recipe);
            return Ok(());
        }
        for child in &block.children {
            self.collect_from_block(child)?;
        }
        Ok(())
    }
}

fn parse_craft_recipe_block(block: &ScriptBlock) -> Result<CraftRecipeDef, FormatError> {
    let category = get_prop_ci(&block.properties, "category")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let time = parse_f32_prop(&block.properties, "time", 0.0);
    let tags = get_prop_ci(&block.properties, "Tags")
        .map(split_semicolon_list)
        .unwrap_or_default();
    let skill_required = match get_prop_ci(&block.properties, "SkillRequired") {
        Some(raw) => parse_skill_required(raw, &block.name)?,
        None => Vec::new(),
    };

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();

    for child in &block.children {
        if child.kind.eq_ignore_ascii_case("inputs") {
            for line in &child.flags {
                if let Some(parsed_in) = parse_recipe_input(line) {
                    inputs.push(parsed_in);
                }
            }
        } else if child.kind.eq_ignore_ascii_case("outputs") {
            for line in &child.flags {
                if let Some(parsed_out) = parse_recipe_output(line) {
                    outputs.push(parsed_out);
                }
            }
        }
    }

    Ok(CraftRecipeDef {
        name: block.name.clone(),
        category,
        time,
        tags,
        inputs,
        outputs,
        skill_required,
    })
}

fn parse_recipe_input(line: &str) -> Option<CraftRecipeInput> {
    let mut tokens = line.split_whitespace();
    let _kind = tokens.next()?;

    let mut count = 1.0_f32;
    let mut items = Vec::new();
    let mut tags = Vec::new();
    let mut mode_keep = false;
    let mut mode_destroy = false;
    let mut flags = Vec::new();

    let mut first_arg = true;
    for tok in tokens {
        if first_arg {
            first_arg = false;
            if let Some(parsed_count) = parse_recipe_count(tok) {
                count = parsed_count;
                continue;
            }
        }

        if tok.starts_with('[') && tok.ends_with(']') {
            let inner = tok.get(1..tok.len().saturating_sub(1)).unwrap_or("");
            items.extend(split_semicolon_list(inner));
        } else if let Some(inner) = strip_named_bracket_ci(tok, "tags") {
            tags.extend(split_semicolon_list(inner));
        } else if let Some(inner) = strip_named_bracket_ci(tok, "flags") {
            flags.extend(split_semicolon_list(inner));
        } else if tok.eq_ignore_ascii_case("mode:keep") {
            mode_keep = true;
        } else if tok.eq_ignore_ascii_case("mode:destroy") {
            mode_destroy = true;
        }
    }

    Some(CraftRecipeInput {
        count,
        items,
        tags,
        mode_keep,
        mode_destroy,
        flags,
    })
}

fn parse_recipe_output(line: &str) -> Option<CraftRecipeOutput> {
    let mut tokens = line.split_whitespace();
    let _kind = tokens.next()?;
    let second = tokens.next()?;

    let (count, raw_item) = match parse_recipe_count(second) {
        Some(parsed_count) => (parsed_count, tokens.next()?),
        None => (1.0_f32, second),
    };

    let item = raw_item
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_item)
        .trim();
    if item.is_empty() {
        return None;
    }

    Some(CraftRecipeOutput {
        count,
        item: item.to_owned(),
    })
}

fn parse_recipe_count(tok: &str) -> Option<f32> {
    if let Ok(val) = tok.parse::<f32>()
        && val.is_finite()
    {
        return Some(val);
    }
    let inner = strip_named_bracket_ci(tok, "variable")?;
    let min_part = inner.split(':').next().unwrap_or(inner).trim();
    min_part.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn strip_named_bracket_ci<'a>(tok: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix_len = prefix.len();
    let head = tok.get(..prefix_len)?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = tok.get(prefix_len..)?;
    rest.strip_prefix('[')?.strip_suffix(']')
}

fn parse_skill_required(raw: &str, recipe_name: &str) -> Result<Vec<(String, i32)>, FormatError> {
    let mut out = Vec::new();
    for part in raw.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((skill, level_str)) = trimmed.split_once(':') else {
            continue;
        };
        let skill = skill.trim();
        if skill.is_empty() {
            continue;
        }
        let level = level_str
            .trim()
            .parse::<i32>()
            .map_err(|_| FormatError::InvalidLayout {
                context: "craftRecipe SkillRequired",
                message: format!(
                    "recipe `{recipe_name}` has non-integer skill level `{level_str}` for `{skill}`"
                ),
            })?;
        out.push((skill.to_owned(), level));
    }
    Ok(out)
}

pub(crate) fn scripts_root_dir(game_dir: &Path) -> Result<PathBuf, FormatError> {
    let scripts_root = game_dir.join("media").join("scripts");
    let meta = fs::metadata(&scripts_root)?;
    if !meta.is_dir() {
        return Err(FormatError::Io(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!(
                "scripts root is not a directory: {}",
                scripts_root.display()
            ),
        )));
    }
    Ok(scripts_root)
}

pub(crate) fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut rest = haystack;
    while let Some(prefix) = rest.get(..needle.len()) {
        if prefix.eq_ignore_ascii_case(needle) {
            return true;
        }
        let Some((_, tail)) = rest.split_first() else {
            break;
        };
        rest = tail;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_build_42_craft_recipes_with_items_tags_modes_flags_and_skills() {
        let script = r#"
module Base
{
    craftRecipe MakeMeatPatty
    {
        timedAction = SliceMeat_Surface,
        time = 30,
        Tags = AnySurfaceCraft;Cooking,
        category = Cooking,
        inputs
        {
            item 40 [Base.MincedMeat] flags[InheritFoodAge;InheritCooked],
        }
        outputs
        {
            item 1 Base.MeatPatty,
        }
    }

    craftRecipe DisinfectRag
    {
        time = 40,
        Tags = InHandCraft;Health,
        category = Medical,
        SkillRequired = Doctor:2;Tailoring:1,
        inputs
        {
            item 1 [Base.RippedSheets;Base.Bandage] mode:destroy flags[AllowFavorite;InheritFavorite] mappers[ragType],
            item 1 [*],
            -fluid 0.1 [RubbingAlcohol;Vodka;Whiskey],
        }
        outputs
        {
            item 1 mapper:ragType,
        }
        itemMapper ragType
        {
            Base.AlcoholRippedSheets = Base.RippedSheets,
            Base.AlcoholBandage = Base.Bandage,
        }
    }

    craftRecipe OpenCannedFood
    {
        time = 100,
        Tags = InHandCraft;CanBeDoneInDark,
        category = Cooking,
        inputs
        {
            item 1 tags[base:canopener] mode:keep flags[MayDegradeLight],
            item variable[1:20] [Base.TinnedBeans;Base.TunaTin] mappers[canSorts],
        }
        outputs
        {
            item variable[1:20] mapper:canSorts,
        }
    }
}
"#;

        let catalog = CraftRecipeCatalog::parse_recipes_str(script).unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.len(), 3);

        let patty = catalog.get("MakeMeatPatty").unwrap();
        assert_eq!(patty.category.as_deref(), Some("Cooking"));
        assert_eq!(patty.time, 30.0);
        assert_eq!(patty.tags, vec!["AnySurfaceCraft", "Cooking"]);
        assert!(patty.skill_required.is_empty());
        assert_eq!(patty.inputs.len(), 1);
        assert_eq!(patty.inputs[0].count, 40.0);
        assert_eq!(patty.inputs[0].items, vec!["Base.MincedMeat"]);
        assert_eq!(
            patty.inputs[0].flags,
            vec!["InheritFoodAge", "InheritCooked"]
        );
        assert_eq!(patty.outputs.len(), 1);
        assert_eq!(patty.outputs[0].count, 1.0);
        assert_eq!(patty.outputs[0].item, "Base.MeatPatty");

        let rag = catalog.get("DisinfectRag").unwrap();
        assert_eq!(rag.category.as_deref(), Some("Medical"));
        assert_eq!(
            rag.skill_required,
            vec![("Doctor".to_owned(), 2), ("Tailoring".to_owned(), 1)]
        );
        assert_eq!(rag.inputs.len(), 3);
        assert!(rag.inputs[0].mode_destroy);
        assert!(!rag.inputs[0].mode_keep);
        assert_eq!(
            rag.inputs[0].items,
            vec!["Base.RippedSheets", "Base.Bandage"]
        );
        assert_eq!(rag.inputs[1].items, vec!["*"]);
        assert_eq!(rag.inputs[2].count, 0.1);
        assert_eq!(
            rag.inputs[2].items,
            vec!["RubbingAlcohol", "Vodka", "Whiskey"]
        );
        assert_eq!(rag.outputs[0].item, "mapper:ragType");

        let canned = catalog.get("OpenCannedFood").unwrap();
        assert_eq!(canned.inputs[0].tags, vec!["base:canopener"]);
        assert!(canned.inputs[0].mode_keep);
        assert_eq!(canned.inputs[0].flags, vec!["MayDegradeLight"]);
        assert_eq!(canned.inputs[1].count, 1.0);
        assert_eq!(
            canned.inputs[1].items,
            vec!["Base.TinnedBeans", "Base.TunaTin"]
        );
        assert_eq!(canned.outputs[0].count, 1.0);
    }

    #[test]
    fn handles_empty_script_and_loads_from_game_dir() {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

        let empty = CraftRecipeCatalog::parse_recipes_str("module Base {}").unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(empty.get("Missing").is_none());

        let missing =
            CraftRecipeCatalog::load_from_game_dir(Path::new("nonexistent_pz_game_dir_tz26b"));
        assert!(matches!(missing, Err(FormatError::Io(_))));

        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_recipes_test_{}_{}",
            std::process::id(),
            unique
        ));
        let recipes_dir = root.join("media").join("scripts").join("recipes");
        fs::create_dir_all(&recipes_dir).unwrap();
        fs::write(
            recipes_dir.join("items_only.txt"),
            "module Base { item Apple { Weight = 0.2, } }\n",
        )
        .unwrap();
        fs::write(
            recipes_dir.join("cooking.txt"),
            r#"module Base {
    craftRecipe BoilWater {
        time = 25,
        category = Cooking,
        inputs { item 1 [Base.WaterPot], }
        outputs { item 1 Base.WaterPot, }
    }
}"#,
        )
        .unwrap();

        let loaded = CraftRecipeCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("BoilWater").unwrap().time, 25.0);

        let _ = fs::remove_dir_all(&root);
    }
}
