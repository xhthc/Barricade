//! Data-driven Project Zomboid item, character, and Build 42 entity catalogs.

pub mod characters;
pub mod entities;
pub mod fluids;
pub mod radio;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::FormatError;
pub use crate::item_schema::ItemDef;
use crate::item_schema::{ItemClass, get_prop_ci};
use crate::script::{MAX_SCRIPT_BYTES, parse_script};

pub use characters::{
    CharacterCatalog, OccupationDef, PerkCategory, PerkDef, SkillBookDef, TraitDef,
};
pub use entities::{EntityBuildCatalog, EntityBuildDef, EntityBuildInput};
pub use fluids::{FluidCatalog, FluidDef, FluidPoisonLevel};
pub use radio::{
    AEBS_CHANNEL_UUID, RadioBroadcastDef, RadioCatalog, RadioChannelDef, RadioLineDef,
};

const MAX_DIR_WALK_DEPTH: usize = 32;
const MAX_SCANNED_FILES: usize = 65_536;
const STOCK_42_23_HASHMAP_MASK: usize = 8192 - 1;

/// Non-fatal per-file warning recorded while walking a script directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogLoadWarning {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for CatalogLoadWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

/// Result of recursively loading all `.txt` script files from a directory.
#[derive(Debug, Clone, Default)]
pub struct CatalogLoadReport {
    pub catalog: ItemCatalog,
    pub files_scanned: usize,
    pub items_loaded: usize,
    pub warnings: Vec<CatalogLoadWarning>,
}

/// In-memory lookup table of item definitions keyed by `<module>.<short_name>`.
#[derive(Debug, Clone, Default)]
pub struct ItemCatalog {
    items: BTreeMap<String, ItemDef>,
    load_order: Vec<String>,
}

impl ItemCatalog {
    /// Creates an empty item catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses one script text blob and inserts every `item` block found across its modules.
    ///
    /// Returns the number of item definitions ingested from `input`.
    pub fn ingest_script_str(&mut self, input: &str) -> Result<usize, FormatError> {
        let parsed = parse_script(input)?;
        let mut count = 0usize;

        for module in parsed.modules {
            for block in module.blocks {
                if !block.kind.eq_ignore_ascii_case("item") || block.name.is_empty() {
                    continue;
                }

                let full_type = format!("{}.{}", module.name, block.name);
                let display_name = get_prop_ci(&block.properties, "DisplayName").map(str::to_owned);
                let item_type = get_prop_ci(&block.properties, "ItemType")
                    .or_else(|| get_prop_ci(&block.properties, "Type"))
                    .map(str::to_owned);
                let weight = get_prop_ci(&block.properties, "Weight")
                    .and_then(|raw| raw.parse::<f32>().ok())
                    .filter(|w| w.is_finite());

                let def = ItemDef {
                    full_type: full_type.clone(),
                    module: module.name.clone(),
                    short_name: block.name,
                    display_name,
                    item_type,
                    weight,
                    properties: block.properties,
                };
                if !self.items.contains_key(&full_type) {
                    self.load_order.push(full_type.clone());
                }
                self.items.insert(full_type, def);
                count = count.saturating_add(1);
            }
        }

        Ok(count)
    }

    /// Recursively walks `.txt` files under `root`, ingesting valid items and recording non-fatal
    /// per-file warnings instead of aborting on one unusual or malformed file.
    pub fn load_dir(root: &Path) -> Result<CatalogLoadReport, FormatError> {
        let meta = fs::metadata(root)?;
        if !meta.is_dir() {
            return Err(FormatError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("script root is not a directory: {}", root.display()),
            )));
        }

        let mut report = CatalogLoadReport::default();
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];

        while let Some((dir, depth)) = stack.pop() {
            if depth > MAX_DIR_WALK_DEPTH {
                report.warnings.push(CatalogLoadWarning {
                    path: dir,
                    message: format!("directory depth exceeded limit {MAX_DIR_WALK_DEPTH}"),
                });
                continue;
            }

            let read_dir = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(err) => {
                    if depth == 0 {
                        return Err(FormatError::Io(err));
                    }
                    report.warnings.push(CatalogLoadWarning {
                        path: dir,
                        message: format!("failed to read directory: {err}"),
                    });
                    continue;
                }
            };

            let mut entries = Vec::new();
            for entry_res in read_dir {
                match entry_res {
                    Ok(entry) => entries.push(entry.path()),
                    Err(err) => report.warnings.push(CatalogLoadWarning {
                        path: dir.clone(),
                        message: format!("failed to read directory entry: {err}"),
                    }),
                }
            }
            entries.sort();

            let mut subdirs = Vec::new();
            for path in entries {
                let entry_meta = match fs::metadata(&path) {
                    Ok(m) => m,
                    Err(err) => {
                        report.warnings.push(CatalogLoadWarning {
                            path,
                            message: format!("failed to stat entry: {err}"),
                        });
                        continue;
                    }
                };

                if entry_meta.is_dir() {
                    subdirs.push((path, depth + 1));
                    continue;
                }

                if !entry_meta.is_file() || !is_txt_file(&path) {
                    continue;
                }

                if report.files_scanned >= MAX_SCANNED_FILES {
                    return Err(FormatError::LimitExceeded {
                        kind: "script catalog files",
                        len: report.files_scanned + 1,
                        max: MAX_SCANNED_FILES,
                    });
                }
                report.files_scanned += 1;

                if entry_meta.len() > MAX_SCRIPT_BYTES as u64 {
                    report.warnings.push(CatalogLoadWarning {
                        path,
                        message: format!(
                            "script file size {} exceeds limit {}",
                            entry_meta.len(),
                            MAX_SCRIPT_BYTES
                        ),
                    });
                    continue;
                }

                match fs::read_to_string(&path) {
                    Ok(content) => {
                        let prev_len = report.catalog.load_order.len();
                        match report.catalog.ingest_script_str(&content) {
                            Ok(loaded) => {
                                report.items_loaded = report.items_loaded.saturating_add(loaded);
                                for full_type in report.catalog.load_order.iter().skip(prev_len) {
                                    if let Some(def) = report.catalog.items.get(full_type)
                                        && def.item_type.as_deref().is_some_and(|raw| {
                                            ItemClass::from_item_type(raw) == ItemClass::KeyRing
                                        })
                                    {
                                        report.warnings.push(CatalogLoadWarning {
                                            path: path.clone(),
                                            message: format!(
                                                "item `{full_type}` declares unsupported `ItemType = base:keyring` (Build 42.23.0 vanilla keyrings use `base:container`)"
                                            ),
                                        });
                                    }
                                }
                            }
                            Err(err) => {
                                report.warnings.push(CatalogLoadWarning {
                                    path,
                                    message: err.to_string(),
                                });
                            }
                        }
                    }
                    Err(err) => {
                        report.warnings.push(CatalogLoadWarning {
                            path,
                            message: format!("failed to read UTF-8 script: {err}"),
                        });
                    }
                }
            }

            // Push in reverse so lexicographically earlier subdirs are visited first.
            for subdir in subdirs.into_iter().rev() {
                stack.push(subdir);
            }
        }

        Ok(report)
    }

    /// Looks up an item definition by its full qualified type (e.g. `"Base.Axe"`).
    #[must_use]
    pub fn get(&self, full_type: &str) -> Option<&ItemDef> {
        self.items.get(full_type)
    }

    /// Returns the number of unique items in the catalog.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when the catalog contains no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterates over all `(full_type, ItemDef)` entries in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ItemDef)> {
        self.items.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Returns a histogram of canonical `ItemClass` names (unknown types wrapped as `Other(...)`).
    #[must_use]
    pub fn class_histogram(&self) -> BTreeMap<String, usize> {
        let mut histogram = BTreeMap::new();
        for def in self.items.values() {
            let key = def.typed_stats().class.histogram_key();
            *histogram.entry(key).or_insert(0) += 1;
        }
        histogram
    }

    /// Returns every loaded `full_type` in deterministic lexicographical order.
    #[must_use]
    pub fn sorted_full_types(&self) -> Vec<&str> {
        self.items.keys().map(String::as_str).collect()
    }

    /// Reproduces Build `42.23.0` fresh `WorldDictionary` Java `HashMap` bucket order
    /// (`cap = 8192`, `(h ^ (h >>> 16)) & 8191`, UTF-16 `String.hashCode`, wrapping 32-bit math),
    /// preserving first-seen declaration order within bucket collisions.
    #[must_use]
    pub fn stock_42_23_order(&self) -> Vec<&str> {
        let mut ordered: Vec<&str> = self.load_order.iter().map(String::as_str).collect();
        ordered.sort_by_key(|ft| java_hashmap_bucket(ft, STOCK_42_23_HASHMAP_MASK));
        ordered
    }
}

fn java_string_hash_code(s: &str) -> u32 {
    let mut h = 0u32;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    h
}

fn java_hashmap_bucket(s: &str, cap_mask: usize) -> usize {
    let h = java_string_hash_code(s);
    ((h ^ (h >> 16)) as usize) & cap_mask
}

pub(crate) fn is_txt_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn ingests_multi_module_items_with_weight_and_type() {
        let script = r#"
module Base {
    item Axe {
        DisplayName = Fire Axe,
        ItemType = base:weapon,
        Weight = 3.0,
    }
    craftRecipe IgnoredRecipe {
        time = 50,
    }
}
module Farming {
    item Trowel {
        DisplayName = Hand Trowel,
        Type = Normal,
        Weight = 0.75,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        assert!(catalog.is_empty());

        let count = catalog.ingest_script_str(script).unwrap();
        assert_eq!(count, 2);
        assert_eq!(catalog.len(), 2);

        let axe = catalog.get("Base.Axe").unwrap();
        assert_eq!(axe.module, "Base");
        assert_eq!(axe.short_name, "Axe");
        assert_eq!(axe.display_name.as_deref(), Some("Fire Axe"));
        assert_eq!(axe.item_type.as_deref(), Some("base:weapon"));
        assert_eq!(axe.weight, Some(3.0));

        let trowel = catalog.get("Farming.Trowel").unwrap();
        assert_eq!(trowel.item_type.as_deref(), Some("Normal"));
        assert_eq!(trowel.weight, Some(0.75));
    }

    #[test]
    fn load_dir_is_resilient_to_one_malformed_script() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "barricade_formats_catalog_test_{}_{}",
            std::process::id(),
            unique
        ));
        let nested = dir.join("sub");
        fs::create_dir_all(&nested).unwrap();

        fs::write(
            dir.join("valid.txt"),
            "module Base { item Lantern { DisplayName = Lantern, Weight = 1.25, } }\n",
        )
        .unwrap();
        fs::write(
            nested.join("broken.txt"),
            "module Base {\n  item Broken {\n    = invalid\n  }\n}\n",
        )
        .unwrap();
        fs::write(dir.join("ignored.md"), "not a script").unwrap();

        let report = ItemCatalog::load_dir(&dir).unwrap();
        assert_eq!(report.files_scanned, 2);
        assert_eq!(report.items_loaded, 1);
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].path.ends_with("broken.txt"));
        assert!(report.catalog.get("Base.Lantern").is_some());
        assert_eq!(report.catalog.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stock_42_23_order_reproduces_java_hashmap_buckets_and_preserves_ties() {
        assert_eq!(java_string_hash_code("Base.Axe"), 0x9D2C_8671);
        assert_eq!(
            java_hashmap_bucket("Base.Axe", STOCK_42_23_HASHMAP_MASK),
            7005
        );
        assert_eq!(
            java_hashmap_bucket("Base.Fertilizer", STOCK_42_23_HASHMAP_MASK),
            7005
        );
        assert_eq!(
            java_hashmap_bucket("Base.Bandage", STOCK_42_23_HASHMAP_MASK),
            4235
        );

        let script = r#"
module Base {
    item Fertilizer { ItemType = base:drainable }
    item Axe { ItemType = base:weapon }
    item Bandage { ItemType = base:normal }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();
        // Bandage (bucket 4235) precedes Fertilizer and Axe (both bucket 7005),
        // and Fertilizer precedes Axe because declaration order is preserved within ties.
        assert_eq!(
            catalog.stock_42_23_order(),
            vec!["Base.Bandage", "Base.Fertilizer", "Base.Axe"]
        );
        // Existing lexicographical helper remains untouched.
        assert_eq!(
            catalog.sorted_full_types(),
            vec!["Base.Axe", "Base.Bandage", "Base.Fertilizer"]
        );
    }

    #[test]
    fn load_dir_warns_on_modded_base_keyring_item_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "barricade_formats_keyring_warn_{}_{}",
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("mod_keyring.txt"),
            "module Base { item ModRing { ItemType = base:keyring, Weight = 0.1, } }\n",
        )
        .unwrap();

        let report = ItemCatalog::load_dir(&dir).unwrap();
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].message.contains("base:keyring"));

        let _ = fs::remove_dir_all(&dir);
    }
}
