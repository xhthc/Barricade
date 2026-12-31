//! Clean-room parser for Build 42.23.0 `BuildRecipe` / `GameEntity` definitions.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::FormatError;
use crate::item_schema::{get_prop_ci, parse_f32_prop, split_semicolon_list};
use crate::script::{MAX_SCRIPT_BYTES, ScriptBlock, parse_script};

const MAX_DIR_WALK_DEPTH: usize = 32;
const MAX_SCANNED_ENTITY_FILES: usize = 16_384;
const MAX_SPRITES_PER_ENTITY: usize = 256;

/// One parsed input requirement inside an entity `component CraftRecipe { inputs { ... } }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityBuildInput {
    pub count: f32,
    pub items: Vec<String>,
    pub tags: Vec<String>,
    pub mode_keep: bool,
    pub mode_destroy: bool,
    pub flags: Vec<String>,
}

/// One Build 42.23.0 constructible or world `entity <name> { ... }` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityBuildDef {
    pub name: String,
    pub module: String,
    pub category: Option<String>,
    pub time: f32,
    pub timed_action: Option<String>,
    pub tags: Vec<String>,
    pub skill_required: Vec<(String, i32)>,
    pub xp_award: Vec<(String, i32)>,
    pub fluid_capacity: Option<f32>,
    pub rain_factor: Option<f32>,
    pub sprites: Vec<String>,
    pub inputs: Vec<EntityBuildInput>,
}

/// In-memory lookup table of Build 42.23.0 `entity` build definitions keyed by entity name.
#[derive(Debug, Clone, Default)]
pub struct EntityBuildCatalog {
    entities: BTreeMap<String, EntityBuildDef>,
}

impl EntityBuildCatalog {
    /// Parses every top-level `entity` block inside a Project Zomboid script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`], has invalid script
    /// syntax, or contains non-integer `SkillRequired` or `xpAward` levels.
    // korsai-ignore[unwired-code]: public Sprint-11 BuildRecipe entity parser awaiting server hookup
    pub fn parse_entities_str(input: &str) -> Result<Self, FormatError> {
        let mut catalog = Self::default();
        catalog.ingest_entities_str(input)?;
        Ok(catalog)
    }

    /// Recursively loads all Build 42.23.0 `entity` definitions from
    /// `<game_dir>/media/scripts/generated/entities` (falling back to
    /// `<game_dir>/media/scripts/entities` only if the `generated/entities` tree is absent).
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if the entities directory cannot be read, file limits are
    /// exceeded, or an entity script has invalid UTF-8 or syntax.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let scripts_root = game_dir.join("media").join("scripts");
        let generated_dir = scripts_root.join("generated").join("entities");
        let root = if fs::metadata(&generated_dir).is_ok_and(|m| m.is_dir()) {
            generated_dir
        } else {
            scripts_root.join("entities")
        };

        let meta = fs::metadata(&root)?;
        if !meta.is_dir() {
            return Err(FormatError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("entities root is not a directory: {}", root.display()),
            )));
        }

        let mut catalog = Self::default();
        let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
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
                let is_txt = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"));
                if !entry_meta.is_file() || !is_txt {
                    continue;
                }
                if files_scanned >= MAX_SCANNED_ENTITY_FILES {
                    return Err(FormatError::LimitExceeded {
                        kind: "entity script files",
                        len: files_scanned + 1,
                        max: MAX_SCANNED_ENTITY_FILES,
                    });
                }
                files_scanned += 1;

                if entry_meta.len() > MAX_SCRIPT_BYTES as u64 {
                    continue;
                }
                let bytes = fs::read(&path)?;
                if !bytes.windows(6).any(|w| w.eq_ignore_ascii_case(b"entity")) {
                    continue;
                }
                let content =
                    std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
                        context: "entity script",
                    })?;
                catalog.ingest_entities_str(content)?;
            }

            for subdir in subdirs.into_iter().rev() {
                stack.push(subdir);
            }
        }

        Ok(catalog)
    }

    /// Looks up an entity definition by exact name (e.g. `"RainCollector"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 BuildRecipe entity lookup awaiting server hookup
    pub fn get(&self, name: &str) -> Option<&EntityBuildDef> {
        self.entities.get(name)
    }

    /// Returns the number of unique entity definitions loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 BuildRecipe entity diagnostics accessor
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Returns `true` when no entity definitions are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 BuildRecipe entity diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Iterates over all `(name, EntityBuildDef)` entries in sorted order.
    // korsai-ignore[unwired-code]: public Sprint-11 BuildRecipe entity iterator awaiting server hookup
    pub fn iter(&self) -> impl Iterator<Item = (&str, &EntityBuildDef)> {
        self.entities.iter().map(|(k, v)| (k.as_str(), v))
    }

    fn ingest_entities_str(&mut self, input: &str) -> Result<(), FormatError> {
        let parsed = parse_script(input)?;
        let mut sprites_by_entity = extract_sprite_rows_by_entity(input);

        for module in parsed.modules {
            for block in module.blocks {
                if !block.kind.eq_ignore_ascii_case("entity") || block.name.is_empty() {
                    continue;
                }
                let sprites = sprites_by_entity
                    .remove(&block.name)
                    .unwrap_or_else(|| collect_fallback_sprites(&block));
                let def = parse_entity_block(&module.name, &block, sprites)?;
                self.entities.insert(def.name.clone(), def);
            }
        }

        Ok(())
    }
}

fn parse_entity_block(
    module: &str,
    block: &ScriptBlock,
    sprites: Vec<String>,
) -> Result<EntityBuildDef, FormatError> {
    let mut category = None;
    let mut time = 0.0_f32;
    let mut timed_action = None;
    let mut tags = Vec::new();
    let mut skill_required = Vec::new();
    let mut xp_award = Vec::new();
    let mut fluid_capacity = None;
    let mut rain_factor = None;
    let mut inputs = Vec::new();

    for child in &block.children {
        if !child.kind.eq_ignore_ascii_case("component") {
            continue;
        }
        if child.name.eq_ignore_ascii_case("FluidContainer") {
            if let Some(cap) = parse_optional_f32(&child.properties, "Capacity") {
                fluid_capacity = Some(cap);
            }
            if let Some(rain) = parse_optional_f32(&child.properties, "RainFactor") {
                rain_factor = Some(rain);
            }
        } else if child.name.eq_ignore_ascii_case("CraftRecipe") {
            category = get_prop_ci(&child.properties, "category")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            time = parse_f32_prop(&child.properties, "time", 0.0);
            timed_action = get_prop_ci(&child.properties, "timedAction")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            tags = get_prop_ci(&child.properties, "Tags")
                .map(split_semicolon_list)
                .unwrap_or_default();
            if let Some(raw) = get_prop_ci(&child.properties, "SkillRequired") {
                skill_required = parse_skill_pairs(raw, &block.name, "entity SkillRequired")?;
            }
            if let Some(raw) = get_prop_ci(&child.properties, "xpAward") {
                xp_award = parse_skill_pairs(raw, &block.name, "entity xpAward")?;
            }
            for sub in &child.children {
                if sub.kind.eq_ignore_ascii_case("inputs") {
                    for line in &sub.flags {
                        if let Some(parsed_in) = parse_entity_input_line(line) {
                            inputs.push(parsed_in);
                        }
                    }
                }
            }
        }
    }

    Ok(EntityBuildDef {
        name: block.name.clone(),
        module: module.to_owned(),
        category,
        time,
        timed_action,
        tags,
        skill_required,
        xp_award,
        fluid_capacity,
        rain_factor,
        sprites,
        inputs,
    })
}

/// Extracts all ordered `row = ...` and `corner = ...` sprites inside each `entity` block's
/// `component SpriteConfig`, preserving duplicate `row` lines that `ScriptBlock::properties`
/// collapses into one map entry.
fn extract_sprite_rows_by_entity(input: &str) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut depth = 0usize;
    let mut active_entity: Option<(String, usize)> = None;
    let mut sprite_cfg_depth: Option<usize> = None;
    let mut pending_entity: Option<String> = None;
    let mut pending_sprite_cfg = false;

    for raw_line in input.lines() {
        let line = raw_line
            .split_once("//")
            .map_or(raw_line, |(head, _)| head)
            .trim();
        if line.is_empty() {
            continue;
        }

        let header = line.trim_end_matches('{').trim();
        if active_entity.is_none() && depth == 1 {
            let mut parts = header.split_whitespace();
            if parts
                .next()
                .is_some_and(|kw| kw.eq_ignore_ascii_case("entity"))
                && let Some(name) = parts.next()
            {
                pending_entity = Some(name.to_owned());
            }
        } else if active_entity.is_some() && sprite_cfg_depth.is_none() {
            let mut parts = header.split_whitespace();
            if parts
                .next()
                .is_some_and(|kw| kw.eq_ignore_ascii_case("component"))
                && parts
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("SpriteConfig"))
            {
                pending_sprite_cfg = true;
            }
        }

        if let Some((entity_name, _)) = &active_entity
            && sprite_cfg_depth.is_some()
            && let Some((key, val)) = line.split_once('=')
        {
            let key = key.trim();
            if key.eq_ignore_ascii_case("row") || key.eq_ignore_ascii_case("corner") {
                let cleaned = val.trim().trim_end_matches(',').trim();
                let list = map.entry(entity_name.clone()).or_default();
                push_unique_sprites(cleaned, list);
            }
        }

        for b in line.bytes() {
            match b {
                b'{' => {
                    depth += 1;
                    if let Some(name) = pending_entity.take() {
                        active_entity = Some((name, depth));
                    } else if pending_sprite_cfg {
                        pending_sprite_cfg = false;
                        sprite_cfg_depth = Some(depth);
                    }
                }
                b'}' => {
                    if sprite_cfg_depth == Some(depth) {
                        sprite_cfg_depth = None;
                    }
                    if active_entity.as_ref().is_some_and(|(_, d)| *d == depth) {
                        active_entity = None;
                        sprite_cfg_depth = None;
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }

    map
}

fn collect_fallback_sprites(entity_block: &ScriptBlock) -> Vec<String> {
    let mut out = Vec::new();
    for child in &entity_block.children {
        if child.kind.eq_ignore_ascii_case("component")
            && child.name.eq_ignore_ascii_case("SpriteConfig")
        {
            collect_block_sprites(child, &mut out);
        }
    }
    out
}

fn collect_block_sprites(block: &ScriptBlock, out: &mut Vec<String>) {
    for (key, value) in &block.properties {
        if key.eq_ignore_ascii_case("row") || key.eq_ignore_ascii_case("corner") {
            push_unique_sprites(value, out);
        }
    }
    for child in &block.children {
        collect_block_sprites(child, out);
    }
}

fn push_unique_sprites(raw_value: &str, out: &mut Vec<String>) {
    for token in raw_value.split_whitespace() {
        let spr = token.trim();
        if spr.is_empty() || spr.eq_ignore_ascii_case("false") || spr.eq_ignore_ascii_case("none") {
            continue;
        }
        if out.len() < MAX_SPRITES_PER_ENTITY && !out.iter().any(|s| s == spr) {
            out.push(spr.to_owned());
        }
    }
}

fn parse_optional_f32(props: &BTreeMap<String, String>, key: &str) -> Option<f32> {
    get_prop_ci(props, key)?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn parse_skill_pairs(
    raw: &str,
    entity_name: &str,
    context: &'static str,
) -> Result<Vec<(String, i32)>, FormatError> {
    raw.split(';')
        .filter_map(|segment| {
            let (skill, level) = segment.trim().split_once(':')?;
            let skill = skill.trim();
            (!skill.is_empty()).then_some((skill, level.trim()))
        })
        .map(|(skill, level_str)| {
            let level = level_str
                .parse::<i32>()
                .map_err(|_| FormatError::InvalidLayout {
                    context,
                    message: format!(
                        "entity `{entity_name}` has non-integer level `{level_str}` for `{skill}`"
                    ),
                })?;
            Ok((skill.to_owned(), level))
        })
        .collect()
}

fn parse_entity_input_line(line: &str) -> Option<EntityBuildInput> {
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
            if let Ok(val) = tok.parse::<f32>()
                && val.is_finite()
            {
                count = val;
                continue;
            }
            if let Some(inner) = strip_bracket_prefix_ci(tok, "variable") {
                let min_part = inner.split(':').next().unwrap_or(inner).trim();
                if let Ok(val) = min_part.parse::<f32>()
                    && val.is_finite()
                {
                    count = val;
                    continue;
                }
            }
        }

        if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            items.extend(split_semicolon_list(inner));
        } else if let Some(inner) = strip_bracket_prefix_ci(tok, "tags") {
            tags.extend(split_semicolon_list(inner));
        } else if let Some(inner) = strip_bracket_prefix_ci(tok, "flags") {
            flags.extend(split_semicolon_list(inner));
        } else if tok.eq_ignore_ascii_case("mode:keep") {
            mode_keep = true;
        } else if tok.eq_ignore_ascii_case("mode:destroy") {
            mode_destroy = true;
        }
    }

    Some(EntityBuildInput {
        count,
        items,
        tags,
        mode_keep,
        mode_destroy,
        flags,
    })
}

fn strip_bracket_prefix_ci<'a>(tok: &'a str, prefix: &str) -> Option<&'a str> {
    let head = tok.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    tok.get(prefix.len()..)?
        .strip_prefix('[')?
        .strip_suffix(']')
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn parses_rain_collector_and_multi_row_sprite_entities() {
        let script = r#"
module Base {
    entity RainCollector {
        component FluidContainer {
            ContainerName = Collector,
            Capacity = 400.0,
            RainFactor = 0.4,
        }
        component SpriteConfig {
            face S {
                layer {
                    row = carpentry_02_54,
                }
            }
        }
        component CraftRecipe {
            timedAction = BuildWoodenStructureMedium,
            time = 50,
            category = Outdoors,
            Tags = Carpentry,
            SkillRequired = Woodwork:3,
            xpAward = Woodwork:30,
            inputs {
                item 1 tags[base:hammer] mode:keep flags[Prop1;MayDegradeVeryLight],
                item 4 [Base.Plank],
                item 4 [Base.Nails],
                item 4 tags[base:garbagebag],
            }
        }
    }

    entity Piano {
        component SpriteConfig {
            face E {
                layer {
                    row = recreational_01_13,
                    row = recreational_01_12,
                }
            }
            face S {
                layer {
                    row = recreational_01_8 recreational_01_9,
                }
            }
            corner = recreational_01_99,
        }
        component CraftRecipe {
            time = 10,
            category = Debug,
            inputs {
                item 2 [Base.Plank],
            }
        }
    }
}
"#;
        let catalog = EntityBuildCatalog::parse_entities_str(script).unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.len(), 2);

        let rain = catalog.get("RainCollector").unwrap();
        assert_eq!(rain.module, "Base");
        assert_eq!(rain.category.as_deref(), Some("Outdoors"));
        assert_eq!(rain.time, 50.0);
        assert_eq!(
            rain.timed_action.as_deref(),
            Some("BuildWoodenStructureMedium")
        );
        assert_eq!(rain.tags, vec!["Carpentry"]);
        assert_eq!(rain.skill_required, vec![("Woodwork".to_owned(), 3)]);
        assert_eq!(rain.xp_award, vec![("Woodwork".to_owned(), 30)]);
        assert_eq!(rain.fluid_capacity, Some(400.0));
        assert_eq!(rain.rain_factor, Some(0.4));
        assert_eq!(rain.sprites, vec!["carpentry_02_54"]);
        assert_eq!(rain.inputs.len(), 4);
        assert!(rain.inputs[0].mode_keep);
        assert_eq!(rain.inputs[0].tags, vec!["base:hammer"]);
        assert_eq!(rain.inputs[1].count, 4.0);
        assert_eq!(rain.inputs[1].items, vec!["Base.Plank"]);

        let piano = catalog.get("Piano").unwrap();
        assert_eq!(piano.fluid_capacity, None);
        assert_eq!(piano.rain_factor, None);
        assert_eq!(
            piano.sprites,
            vec![
                "recreational_01_13",
                "recreational_01_12",
                "recreational_01_8",
                "recreational_01_9",
                "recreational_01_99",
            ]
        );
    }

    #[test]
    fn loads_generated_entities_dir_and_rejects_bad_skill_levels() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

        let bad = r#"
module Base {
    entity BadWall {
        component CraftRecipe {
            SkillRequired = Woodwork:abc,
        }
    }
}
"#;
        assert!(matches!(
            EntityBuildCatalog::parse_entities_str(bad),
            Err(FormatError::InvalidLayout {
                context: "entity SkillRequired",
                ..
            })
        ));

        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_entities_test_{}_{}",
            std::process::id(),
            unique
        ));
        let gen_dir = root
            .join("media")
            .join("scripts")
            .join("generated")
            .join("entities")
            .join("outdoors");
        let ui_dir = root.join("media").join("scripts").join("entities");
        fs::create_dir_all(&gen_dir).unwrap();
        fs::create_dir_all(&ui_dir).unwrap();

        fs::write(
            gen_dir.join("entity_barrel.txt"),
            r#"module Base {
    entity TestBarrel {
        component FluidContainer { Capacity = 600.0, RainFactor = 0.25, }
        component SpriteConfig { face S { layer { row = carpentry_02_122, } } }
    }
}"#,
        )
        .unwrap();
        // UI skin entities in media/scripts/entities must be ignored when generated/entities exists.
        fs::write(
            ui_dir.join("ui_skin.txt"),
            "module Base { entity ES_IgnoredSkin {} }\n",
        )
        .unwrap();

        let catalog = EntityBuildCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(catalog.len(), 1);
        assert!(catalog.get("TestBarrel").is_some());
        assert!(catalog.get("ES_IgnoredSkin").is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
