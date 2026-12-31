use crate::ServerError;
use barricade_formats::{CraftRecipeCatalog, FormatError, ScriptBlock};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// CraftRecipeCatalog intentionally projects away script callbacks, mapping bodies, and resource kinds.
/// Preserve those constraints rather than treating an unimplemented test as unconditional permission.
#[derive(Default)]
pub(super) struct Recipes {
    pub catalog: CraftRecipeCatalog,
    pub rules: BTreeMap<String, Rule>,
}

#[derive(Default)]
pub(super) struct Rule {
    pub mapping: BTreeMap<String, String>,
    pub plain: bool,
    pub handcraft: bool,
}
impl Recipes {
    pub(super) fn load(root: Option<&Path>) -> Result<Self, ServerError> {
        let Some(p) = root else {
            return Ok(Self::default());
        };
        let catalog = CraftRecipeCatalog::load_from_game_dir(p)?;
        let mut out = Self {
            catalog,
            rules: BTreeMap::new(),
        };
        let mut stack = vec![(p.join("media/scripts"), 0_usize)];
        let mut files = 0usize;
        while let Some((dir, d)) = stack.pop() {
            if d > 32 {
                continue;
            }
            let mut paths = Vec::new();
            for entry in std::fs::read_dir(dir).map_err(FormatError::from)? {
                paths.push(entry.map_err(FormatError::from)?.path());
            }
            paths.sort();
            for f in paths {
                let meta = f.symlink_metadata().map_err(FormatError::from)?;
                if meta.is_dir() {
                    stack.push((f, d + 1));
                    continue;
                }
                if !meta.is_file()
                    || meta.len() > barricade_formats::MAX_SCRIPT_BYTES as u64
                    || !f
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                {
                    continue;
                }
                files += 1;
                if files > 65_536 {
                    return Err(FormatError::LimitExceeded {
                        kind: "craft script files",
                        len: files,
                        max: 65_536,
                    }
                    .into());
                }
                let bytes = std::fs::read(f).map_err(FormatError::from)?;
                if !bytes
                    .windows(11)
                    .any(|s| s.eq_ignore_ascii_case(b"craftrecipe"))
                {
                    continue;
                }
                let s = std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
                    context: "craft recipe rules",
                })?;
                for m in barricade_formats::parse_script(s)?.modules {
                    if m.name != "Base" {
                        continue;
                    }
                    for b in m
                        .blocks
                        .into_iter()
                        .filter(|b| b.kind.eq_ignore_ascii_case("craftRecipe"))
                    {
                        let rule = Rule::from_script(&b);
                        if out.rules.insert(b.name.clone(), rule).is_some() {
                            // An override might not match the catalog selection; do not execute either definition.
                            out.rules.insert(b.name, Rule::default());
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}
impl Rule {
    fn from_script(b: &ScriptBlock) -> Self {
        let mut rule = Self::default();
        for child in &b.children {
            if child.kind.eq_ignore_ascii_case("itemMapper") {
                for (out, src) in &child.properties {
                    for ty in src.split(';') {
                        if out.starts_with("Base.") && ty.trim().starts_with("Base.") {
                            rule.mapping.insert(ty.trim().into(), out.clone());
                        }
                    }
                }
            }
        }
        let props = b
            .properties
            .keys()
            .map(|k| k.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let tags = b
            .properties
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("tags"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        rule.handcraft = tags.split(';').any(|t| {
            t.trim().eq_ignore_ascii_case("InHandCraft")
                || t.trim().eq_ignore_ascii_case("AnySurfaceCraft")
        });
        rule.plain = rule.handcraft
            && props.iter().all(|k| {
                matches!(
                    k.as_str(),
                    "time" | "timedaction" | "tags" | "category" | "icon" | "tooltip"
                )
            })
            && !tags.contains("RemoveResultItems")
            && b.children.iter().all(|c| {
                matches!(c.kind.to_ascii_lowercase().as_str(), "inputs" | "outputs")
                    && c.flags.iter().all(|f| {
                        let mut words = f.split_whitespace();
                        words.next() == Some("item")
                            && words
                                .next()
                                .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| n > 0 && n <= 96))
                            && words.all(|v| {
                                v.starts_with('[')
                                    || v.starts_with("tags[")
                                    || v.starts_with("Base.")
                                    || matches!(v, "mode:keep" | "mode:destroy")
                            })
                    })
            });
        rule
    }
}
