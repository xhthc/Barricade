//! Clean-room Build 42.23.0 parser for `fluid` definitions (`media/scripts/generated/fluids*.txt`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::FormatError;
use crate::item_schema::get_prop_ci;
use crate::script::{MAX_SCRIPT_BYTES, ScriptBlock, parse_script};

const MAX_DIR_WALK_DEPTH: usize = 16;
const MAX_SCANNED_FLUID_FILES: usize = 1_024;
const MAX_FLUID_DEFS: usize = 4_096;

/// Toxicity severity declared in a fluid's `Poison { maxEffect = ... }` sub-block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FluidPoisonLevel {
    #[default]
    None,
    Mild,
    Medium,
    Severe,
    Deadly,
}

impl FluidPoisonLevel {
    fn parse(raw: &str, fluid_id: &str) -> Result<Self, FormatError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("none") {
            Ok(Self::None)
        } else if trimmed.eq_ignore_ascii_case("mild") || trimmed.eq_ignore_ascii_case("low") {
            Ok(Self::Mild)
        } else if trimmed.eq_ignore_ascii_case("medium") {
            Ok(Self::Medium)
        } else if trimmed.eq_ignore_ascii_case("severe") || trimmed.eq_ignore_ascii_case("high") {
            Ok(Self::Severe)
        } else if trimmed.eq_ignore_ascii_case("deadly") || trimmed.eq_ignore_ascii_case("extreme")
        {
            Ok(Self::Deadly)
        } else {
            Err(FormatError::InvalidLayout {
                context: "fluid Poison.maxEffect",
                message: format!("fluid `{fluid_id}` has unknown poison level `{trimmed}`"),
            })
        }
    }
}

/// One Build 42.23.0 `fluid <id> { ... }` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct FluidDef {
    pub id: String,
    pub display_name: Option<String>,
    pub categories: Vec<String>,
    pub color_rgb: Option<[u8; 3]>,
    pub poison_level: FluidPoisonLevel,
    pub thirst_change: f32,
    pub hunger_change: f32,
    pub alcohol: f32,
    pub fatigue_change: f32,
    pub stress_change: f32,
    pub unhappiness_change: f32,
    pub calories: f32,
}

/// Lookup catalog of Build 42.23.0 [`FluidDef`] definitions keyed by fluid identifier.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FluidCatalog {
    fluids: BTreeMap<String, FluidDef>,
}

impl FluidCatalog {
    /// Parses all top-level `fluid` blocks from a Project Zomboid script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`], has invalid script
    /// syntax, or contains invalid numeric properties, colors, or poison levels.
    // korsai-ignore[unwired-code]: public Sprint-12 FluidCatalog parser awaiting server hookup
    pub fn parse_fluids_str(input: &str) -> Result<Self, FormatError> {
        let mut catalog = Self::default();
        catalog.ingest_fluids_str(input)?;
        Ok(catalog)
    }

    /// Loads all Build 42.23.0 `fluid` script definitions from `<game_dir>/media/scripts/generated`
    /// (`fluids*.txt` and, when present, `<game_dir>/media/scripts/generated/fluids/**/*.txt`).
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if the scripts directory cannot be read, limits are exceeded, or a
    /// fluid script contains invalid UTF-8 or syntax.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let generated_dir = game_dir.join("media").join("scripts").join("generated");
        let meta = fs::metadata(&generated_dir)?;
        if !meta.is_dir() {
            return Err(FormatError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!(
                    "generated scripts path is not a directory: {}",
                    generated_dir.display()
                ),
            )));
        }

        let mut fluid_files = Vec::new();
        let mut top_entries = Vec::new();
        for entry_res in fs::read_dir(&generated_dir)? {
            top_entries.push(entry_res?.path());
        }
        top_entries.sort();

        for path in top_entries {
            let entry_meta = fs::metadata(&path)?;
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if entry_meta.is_file()
                && super::is_txt_file(&path)
                && name.to_ascii_lowercase().starts_with("fluid")
            {
                fluid_files.push(path);
            } else if entry_meta.is_dir() && name.eq_ignore_ascii_case("fluids") {
                collect_txt_files_bounded(&path, &mut fluid_files)?;
            }
        }
        fluid_files.sort();

        let mut catalog = Self::default();
        for path in fluid_files {
            let file_meta = fs::metadata(&path)?;
            if file_meta.len() > MAX_SCRIPT_BYTES as u64 {
                return Err(FormatError::LimitExceeded {
                    kind: "fluid script bytes",
                    len: usize::try_from(file_meta.len()).unwrap_or(usize::MAX),
                    max: MAX_SCRIPT_BYTES,
                });
            }
            let bytes = fs::read(&path)?;
            let content = std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
                context: "fluid script",
            })?;
            catalog.ingest_fluids_str(content)?;
        }

        Ok(catalog)
    }

    /// Looks up a fluid definition by short ID (e.g. `"Petrol"`) or `"Base.<id>"`.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 FluidCatalog lookup awaiting server hookup
    pub fn get(&self, id: &str) -> Option<&FluidDef> {
        if let Some(def) = self.fluids.get(id) {
            return Some(def);
        }
        let stripped = id
            .strip_prefix("Base.")
            .or_else(|| id.strip_prefix("base."))?;
        self.fluids.get(stripped)
    }

    /// Returns the number of unique fluid definitions loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 FluidCatalog diagnostics accessor
    pub fn len(&self) -> usize {
        self.fluids.len()
    }

    /// Returns `true` when no fluid definitions are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 FluidCatalog diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.fluids.is_empty()
    }

    /// Iterates over all `(id, FluidDef)` entries in deterministic sorted order.
    // korsai-ignore[unwired-code]: public Sprint-12 FluidCatalog iterator awaiting server hookup
    pub fn iter(&self) -> impl Iterator<Item = (&str, &FluidDef)> {
        self.fluids.iter().map(|(k, v)| (k.as_str(), v))
    }

    fn ingest_fluids_str(&mut self, input: &str) -> Result<(), FormatError> {
        let parsed = parse_script(input)?;
        for module in parsed.modules {
            for block in module.blocks {
                if !block.kind.eq_ignore_ascii_case("fluid") || block.name.is_empty() {
                    continue;
                }
                let def = parse_fluid_block(&block)?;
                if !self.fluids.contains_key(&def.id) && self.fluids.len() >= MAX_FLUID_DEFS {
                    return Err(FormatError::LimitExceeded {
                        kind: "fluid definitions",
                        len: self.fluids.len() + 1,
                        max: MAX_FLUID_DEFS,
                    });
                }
                self.fluids.insert(def.id.clone(), def);
            }
        }
        Ok(())
    }
}

fn collect_txt_files_bounded(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), FormatError> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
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
            let meta = fs::metadata(&path)?;
            if meta.is_dir() {
                subdirs.push((path, depth + 1));
            } else if meta.is_file() && super::is_txt_file(&path) {
                if out.len() >= MAX_SCANNED_FLUID_FILES {
                    return Err(FormatError::LimitExceeded {
                        kind: "fluid script files",
                        len: out.len() + 1,
                        max: MAX_SCANNED_FLUID_FILES,
                    });
                }
                out.push(path);
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
    Ok(())
}

fn parse_fluid_block(block: &ScriptBlock) -> Result<FluidDef, FormatError> {
    let id = block.name.trim().to_owned();
    let display_name = get_prop_ci(&block.properties, "DisplayName")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let color_rgb = if let Some(raw_color) = get_prop_ci(&block.properties, "Color") {
        Some(parse_explicit_rgb(raw_color, &id)?)
    } else if let Some(color_ref) = get_prop_ci(&block.properties, "ColorReference") {
        resolve_named_color(color_ref)
    } else {
        None
    };

    let mut categories = Vec::new();
    let mut poison_level = FluidPoisonLevel::None;
    let mut thirst_change = 0.0_f32;
    let mut hunger_change = 0.0_f32;
    let mut alcohol = 0.0_f32;
    let mut fatigue_change = 0.0_f32;
    let mut stress_change = 0.0_f32;
    let mut unhappiness_change = 0.0_f32;
    let mut calories = 0.0_f32;

    for child in &block.children {
        if child.kind.eq_ignore_ascii_case("Categories") {
            for flag in &child.flags {
                let cat = flag.trim();
                if !cat.is_empty() && !categories.iter().any(|c| c == cat) {
                    categories.push(cat.to_owned());
                }
            }
        } else if child.kind.eq_ignore_ascii_case("Poison") {
            if let Some(raw_effect) = get_prop_ci(&child.properties, "maxEffect") {
                poison_level = FluidPoisonLevel::parse(raw_effect, &id)?;
            }
        } else if child.kind.eq_ignore_ascii_case("Properties") {
            thirst_change = parse_fluid_f32(&child.properties, "ThirstChange", &id)?;
            hunger_change = parse_fluid_f32(&child.properties, "HungerChange", &id)?;
            alcohol = parse_fluid_f32(&child.properties, "alcohol", &id)?;
            fatigue_change = parse_fluid_f32(&child.properties, "fatigueChange", &id)?;
            stress_change = parse_fluid_f32(&child.properties, "StressChange", &id)?;
            unhappiness_change = parse_fluid_f32(&child.properties, "UnhappyChange", &id)?;
            calories = parse_fluid_f32(&child.properties, "Calories", &id)?;
        }
    }

    Ok(FluidDef {
        id,
        display_name,
        categories,
        color_rgb,
        poison_level,
        thirst_change,
        hunger_change,
        alcohol,
        fatigue_change,
        stress_change,
        unhappiness_change,
        calories,
    })
}

fn parse_fluid_f32(
    props: &BTreeMap<String, String>,
    key: &str,
    fluid_id: &str,
) -> Result<f32, FormatError> {
    let Some(raw) = get_prop_ci(props, key) else {
        return Ok(0.0);
    };
    let val = raw
        .trim()
        .parse::<f32>()
        .map_err(|_| FormatError::InvalidLayout {
            context: "fluid Properties",
            message: format!("fluid `{fluid_id}` has invalid float `{key}` = `{raw}`"),
        })?;
    if !val.is_finite() {
        return Err(FormatError::InvalidLayout {
            context: "fluid Properties",
            message: format!("fluid `{fluid_id}` has non-finite float `{key}` = `{raw}`"),
        });
    }
    Ok(val)
}

fn parse_explicit_rgb(raw: &str, fluid_id: &str) -> Result<[u8; 3], FormatError> {
    let mut parts: Vec<&str> = raw
        .split([':', ',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts
        .first()
        .is_some_and(|head| head.eq_ignore_ascii_case("rgb"))
    {
        parts.remove(0);
    }
    if parts.len() < 3 {
        return Err(FormatError::InvalidLayout {
            context: "fluid Color",
            message: format!("fluid `{fluid_id}` has malformed RGB color `{raw}`"),
        });
    }
    let mut vals = [0.0_f32; 3];
    for (slot, tok) in vals.iter_mut().zip(parts.iter().take(3)) {
        let parsed = tok.parse::<f32>().map_err(|_| FormatError::InvalidLayout {
            context: "fluid Color",
            message: format!("fluid `{fluid_id}` has invalid RGB channel `{tok}`"),
        })?;
        if !parsed.is_finite() || parsed < 0.0 || parsed > 255.0 {
            return Err(FormatError::InvalidLayout {
                context: "fluid Color",
                message: format!("fluid `{fluid_id}` RGB channel out of range: `{tok}`"),
            });
        }
        *slot = parsed;
    }
    let is_unit_scale =
        vals.iter().all(|&v| v <= 1.0) && parts.iter().take(3).any(|tok| tok.contains('.'));
    let to_byte = |v: f32| -> u8 {
        if is_unit_scale {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        } else {
            v.clamp(0.0, 255.0).round() as u8
        }
    };
    Ok([to_byte(vals[0]), to_byte(vals[1]), to_byte(vals[2])])
}

/// Resolves standard named color references used by Build 42.23.0 fluid definitions.
fn resolve_named_color(raw: &str) -> Option<[u8; 3]> {
    let key = raw.trim().to_ascii_lowercase();
    let rgb = match key.as_str() {
        "aquamarine" => [127, 255, 212],
        "black" => [0, 0, 0],
        "cola" => [60, 28, 12],
        "crimson" => [220, 20, 60],
        "darkred" => [139, 0, 0],
        "deepskyblue" => [0, 191, 255],
        "firebrick" => [178, 34, 34],
        "fruitpunch" => [218, 44, 67],
        "ginger" => [218, 165, 32],
        "gold" => [255, 215, 0],
        "grenadine" => [180, 24, 52],
        "khaki" => [240, 230, 140],
        "lavender" => [230, 230, 250],
        "lightcoral" => [240, 128, 128],
        "lightpink" => [255, 182, 193],
        "lightskyblue" => [135, 206, 250],
        "limegreen" => [50, 205, 50],
        "maroon" => [128, 0, 0],
        "oldlace" => [253, 245, 230],
        "orange" => [255, 165, 0],
        "palegoldenrod" => [238, 232, 170],
        "palegreen" => [152, 251, 152],
        "peru" => [205, 133, 63],
        "powderblue" => [176, 224, 230],
        "purple" => [128, 0, 128],
        "red" => [255, 0, 0],
        "rosybrown" => [188, 143, 143],
        "sandybrown" => [244, 164, 96],
        "sienna" => [160, 82, 45],
        "tan" => [210, 180, 140],
        "tomato" => [255, 99, 71],
        "white" => [255, 255, 255],
        "yellow" => [255, 255, 0],
        _ => return None,
    };
    Some(rgb)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn parses_water_tainted_petrol_coffee_and_explicit_rgb_fluids() {
        let script = r#"
module Base {
    fluid TaintedWater {
        ColorReference = LightSkyBlue,
        DisplayName = Fluid_Name_TaintedWater,
        Categories {
            Beverage,
            Hazardous,
            Water,
        }
        Properties {
            ThirstChange = -50.0,
        }
        Poison {
            maxEffect = Medium,
            minAmount = 1.0,
            diluteRatio = 0.2,
        }
    }

    fluid Petrol {
        ColorReference = Yellow,
        DisplayName = Fluid_Name_Petrol,
        Categories {
            Fuel,
            Hazardous,
            Industrial,
        }
        Poison {
            maxEffect = Deadly,
            minAmount = 1.0,
            diluteRatio = 0.0,
        }
    }

    fluid Coffee {
        Color = 0.5 : 0.25 : 0.0,
        DisplayName = Fluid_Name_Coffee,
        Categories {
            Beverage,
        }
        Properties {
            fatigueChange = -10.0,
            HungerChange = -10.0,
            StressChange = -20.0,
            ThirstChange = -30.0,
            UnhappyChange = -50.0,
            Calories = 10.0,
            alcohol = 0.0,
        }
    }

    fluid Whiskey {
        Color = rgb : 205 : 133 : 63,
        DisplayName = Fluid_Name_Whiskey,
        Categories {
            Beverage,
            Alcoholic,
        }
        Properties {
            HungerChange = -20.0,
            ThirstChange = -20.0,
            UnhappyChange = -10.0,
            Calories = 2500.0,
            alcohol = 0.4,
        }
    }
}
"#;

        let catalog = FluidCatalog::parse_fluids_str(script).unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.len(), 4);

        let tainted = catalog.get("TaintedWater").unwrap();
        assert_eq!(
            tainted.display_name.as_deref(),
            Some("Fluid_Name_TaintedWater")
        );
        assert_eq!(tainted.categories, vec!["Beverage", "Hazardous", "Water"]);
        assert_eq!(tainted.color_rgb, Some([135, 206, 250]));
        assert_eq!(tainted.poison_level, FluidPoisonLevel::Medium);
        assert_eq!(tainted.thirst_change, -50.0);

        let petrol = catalog.get("Base.Petrol").unwrap();
        assert_eq!(petrol.id, "Petrol");
        assert_eq!(petrol.color_rgb, Some([255, 255, 0]));
        assert_eq!(petrol.poison_level, FluidPoisonLevel::Deadly);

        let coffee = catalog.get("Coffee").unwrap();
        assert_eq!(coffee.color_rgb, Some([128, 64, 0]));
        assert_eq!(coffee.fatigue_change, -10.0);
        assert_eq!(coffee.hunger_change, -10.0);
        assert_eq!(coffee.stress_change, -20.0);
        assert_eq!(coffee.thirst_change, -30.0);
        assert_eq!(coffee.unhappiness_change, -50.0);
        assert_eq!(coffee.calories, 10.0);
        assert_eq!(coffee.poison_level, FluidPoisonLevel::None);

        let whiskey = catalog.get("Whiskey").unwrap();
        assert_eq!(whiskey.color_rgb, Some([205, 133, 63]));
        assert_eq!(whiskey.alcohol, 0.4);
        assert_eq!(whiskey.calories, 2500.0);
    }

    #[test]
    fn rejects_malformed_and_truncated_fluid_inputs_without_panicking() {
        let bad_cases = [
            "module Base { fluid Truncated { Properties { ThirstChange = -10.0",
            "module Base { fluid BadFloat { Properties { Calories = NaN, } } }",
            "module Base { fluid BadFloat2 { Properties { alcohol = nope, } } }",
            "module Base { fluid BadPoison { Poison { maxEffect = UnknownTier, } } }",
            "module Base { fluid BadColor { Color = 1.0 : 0.5, } }",
            "module Base { fluid BadColorRange { Color = 300 : 0 : 0, } }",
        ];
        for case in bad_cases {
            assert!(
                FluidCatalog::parse_fluids_str(case).is_err(),
                "expected error for malformed fluid input: {case:?}"
            );
        }
    }

    #[test]
    fn loads_fluids_from_generated_top_level_and_nested_fluids_dir() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_fluids_test_{}_{}",
            std::process::id(),
            unique
        ));
        let gen_dir = root.join("media").join("scripts").join("generated");
        let sub_dir = gen_dir.join("fluids");
        fs::create_dir_all(&sub_dir).unwrap();

        fs::write(
            gen_dir.join("fluids.txt"),
            "module Base { fluid Water { ColorReference = LightSkyBlue, DisplayName = Fluid_Name_Water, Properties { ThirstChange = -50.0, } } }\n",
        )
        .unwrap();
        fs::write(
            sub_dir.join("custom.txt"),
            "module Base { fluid ModFuel { ColorReference = Yellow, Categories { Fuel, } } }\n",
        )
        .unwrap();
        fs::write(
            gen_dir.join("unrelated.txt"),
            "module Base { item NotAFluid { Weight = 1.0, } }\n",
        )
        .unwrap();

        let catalog = FluidCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(catalog.get("Water").is_some());
        assert!(catalog.get("ModFuel").is_some());

        let _ = fs::remove_dir_all(&root);
    }
}
