//! Ordered Build 42.23 sandbox settings. Read data literals only; never execute Lua.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use crate::loot::{TokenKind as T, tokenize};
use crate::{FormatError, parse_script};

const MAX_BYTES: usize = 512 * 1024;
const PRESETS: &str = "media/lua/shared/Sandbox";

#[derive(Debug, Clone, PartialEq)]
enum Rule {
    Boolean,
    Integer(i32, i32),
    Double(f64, f64),
    Text,
}

/// Registered options in SAND order. The optional schema supplies additional type and range checks.
#[derive(Debug, Clone, PartialEq)]
pub struct SandboxConfig {
    pub preset: String,
    pub version: i32,
    pub options: Vec<(String, String)>,
    rules: BTreeMap<String, Rule>,
}

fn invalid(message: impl Into<String>) -> FormatError {
    FormatError::InvalidLayout {
        context: "sandbox",
        message: message.into(),
    }
}

fn read(path: &Path) -> Result<String, FormatError> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_BYTES {
        return Err(invalid("file exceeds 512 KiB"));
    }
    Ok(text)
}

impl Rule {
    fn inferred(key: &str, value: &str) -> Self {
        match key {
            "DayLength" => Self::Integer(1, 30),
            "StatsDecrease" => Self::Integer(1, 5),
            "ZombieLore.Strength" | "ZombieLore.Toughness" | "ZombieLore.Transmission" => {
                Self::Integer(1, 4)
            }
            "WaterShutModifier" | "ElecShutModifier" => Self::Integer(-1, i32::MAX),
            "MuscleStrainFactor" => Self::Double(0.0, 10.0),
            "ZombieConfig.PopulationMultiplier" | "ZombieConfig.PopulationStartMultiplier" => {
                Self::Double(0.0, 4.0)
            }
            "SkillBookLoot" | "RecipeResourceLoot" => Self::Double(0.0, 4.0),
            _ if key.ends_with("LootNew") => Self::Double(0.0, 4.0),
            _ if value.parse::<bool>().is_ok() => Self::Boolean,
            _ if value.parse::<i32>().is_ok() => Self::Integer(i32::MIN, i32::MAX),
            _ if value.parse::<f64>().is_ok() => Self::Double(f64::MIN, f64::MAX),
            _ => Self::Text,
        }
    }

    fn normalize(&self, key: &str, value: String) -> Result<String, FormatError> {
        match *self {
            Self::Boolean => value
                .to_ascii_lowercase()
                .parse::<bool>()
                .ok()
                .map(|n| n.to_string()),
            Self::Integer(min, max) => value
                .parse::<i32>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .map(|n| n.to_string()),
            Self::Double(min, max) => value
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && (min..=max).contains(n))
                .map(|n| format!("{n:?}")),
            Self::Text => {
                (value.len() <= i16::MAX as usize && !value.contains('\0')).then_some(value)
            }
        }
        .ok_or_else(|| invalid(format!("invalid {key}, expected {self:?}")))
    }
}

// The only expressions in stock v5 are tonumber(Table.Member) references to numeric defines.
fn lua(text: &str, defines: &str) -> Result<Vec<(String, String)>, FormatError> {
    if text.len() > MAX_BYTES {
        return Err(invalid("oversized Lua table"));
    }
    let tokens: Vec<_> = tokenize(text.trim_start_matches('\u{feff}'))?
        .into_iter()
        .map(|t| t.kind)
        .collect();
    let mut rest = match tokens.as_slice() {
        [T::Ident(s), T::LBrace, tail @ ..] if s == "return" => tail,
        [T::Ident(s), T::Eq, T::LBrace, tail @ ..] if s == "SandboxVars" => tail,
        _ => return Err(invalid("expected return {...} or SandboxVars = {...}")),
    };
    let mut prefix = None;
    let mut keys = BTreeSet::new();
    let mut entries = Vec::new();
    loop {
        if let [T::RBrace, tail @ ..] = rest {
            if prefix.take().is_none() {
                return if matches!(tail, [] | [T::Semicolon]) {
                    Ok(entries)
                } else {
                    Err(invalid("trailing Lua code"))
                };
            }
            rest = tail;
        } else {
            let [T::Ident(name), T::Eq, value, tail @ ..] = rest else {
                return Err(invalid("expected option assignment"));
            };
            if name.len() > 128 || entries.len() >= 4096 {
                return Err(invalid("option limit exceeded"));
            }
            rest = tail;
            let key = prefix.map_or_else(|| name.clone(), |p| format!("{p}.{name}"));
            if !keys.insert(key.clone()) {
                return Err(invalid(format!("duplicate {key}")));
            }
            let val = match value {
                T::LBrace if prefix.is_none() => {
                    prefix = Some(name);
                    continue;
                }
                T::Str(s) => s.clone(),
                T::Ident(s) if s == "true" || s == "false" => s.clone(),
                T::Num(n, decimal) if n.is_finite() => {
                    if *decimal {
                        format!("{n:?}")
                    } else {
                        n.to_string()
                    }
                }
                T::Ident(s) if s == "tonumber" => {
                    let [T::LParen, T::Ident(symbol), T::RParen, tail @ ..] = rest else {
                        return Err(invalid("expected numeric define"));
                    };
                    rest = tail;
                    defines
                        .lines()
                        .filter_map(|line| line.split_once('='))
                        .find(|(k, _)| k.trim() == symbol)
                        .and_then(|(_, v)| v.trim().trim_matches('"').parse::<f64>().ok())
                        .filter(|n| n.is_finite())
                        .map(|n| format!("{n:?}"))
                        .ok_or_else(|| invalid(format!("unresolved numeric define for {key}")))?
                }
                _ => return Err(invalid(format!("unsupported value for {key}"))),
            };
            entries.push((key, val));
        }
        rest = match rest {
            [T::Comma | T::Semicolon, tail @ ..] => tail,
            [T::RBrace, ..] => rest,
            _ => return Err(invalid("expected separator or closing brace")),
        };
    }
}

impl SandboxConfig {
    /// Build a typed configuration from ordered defaults, including offline fixtures.
    pub fn from_defaults(
        defaults: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, FormatError> {
        let mut config = Self {
            preset: "Apocalypse".into(),
            version: 6,
            options: Vec::new(),
            rules: BTreeMap::new(),
        };
        for (key, value) in defaults {
            let rule = Rule::inferred(&key, &value);
            config.register(key, value, rule)?;
        }
        Ok(config)
    }

    fn register(&mut self, key: String, value: String, rule: Rule) -> Result<(), FormatError> {
        if key.is_empty()
            || key.len() > 128
            || self.options.len() >= 4096
            || self.rules.contains_key(&key)
        {
            return Err(invalid(format!("invalid or duplicate option {key}")));
        }
        let value = rule.normalize(&key, value)?;
        self.rules.insert(key.clone(), rule);
        self.options.push((key, value));
        Ok(())
    }

    fn schema(text: &str) -> Result<Self, FormatError> {
        let source = text
            .trim_start_matches('\u{feff}')
            .lines()
            .filter(|l| !l.trim_start().starts_with("VERSION"))
            .collect::<Vec<_>>()
            .join("\n");
        let file = parse_script(&format!("module Sandbox {{\n{source}\n}}"))?;
        let mut config = Self::from_defaults([])?;
        for block in file.modules.into_iter().flat_map(|m| m.blocks) {
            if block.kind != "option" {
                return Err(invalid("expected option block"));
            }
            let field = |key: &str| {
                block
                    .properties
                    .get(key)
                    .map(String::as_str)
                    .ok_or_else(|| invalid(format!("missing {key} for {}", block.name)))
            };
            let bad = |_| invalid(format!("invalid bound for {}", block.name));
            let rule = match field("type")? {
                "boolean" => Rule::Boolean,
                "string" => Rule::Text,
                "enum" => Rule::Integer(1, field("numValues")?.parse().map_err(bad)?),
                "integer" => Rule::Integer(
                    field("min")?.parse().map_err(bad)?,
                    field("max")?.parse().map_err(bad)?,
                ),
                "double" | "float" => Rule::Double(
                    field("min")?.parse().map_err(|_| invalid("invalid min"))?,
                    field("max")?.parse().map_err(|_| invalid("invalid max"))?,
                ),
                _ => return Err(invalid("unknown option type")),
            };
            let default = field("default")?.trim_matches('"').to_owned();
            config.register(block.name, default, rule)?;
        }
        if config.options.is_empty() {
            return Err(invalid("empty option schema"));
        }
        Ok(config)
    }

    /// Discover table presets, excluding the stock SandboxVars bootstrap script.
    pub fn list_presets(game_dir: &Path) -> Result<Vec<String>, FormatError> {
        let mut names = Vec::new();
        for file in fs::read_dir(game_dir.join(PRESETS))? {
            let file = file?;
            let path = file.path();
            if let Some(name) = path.file_stem().and_then(|s| s.to_str())
                && path.extension().is_some_and(|ext| ext == "lua")
                && !name.eq_ignore_ascii_case("SandboxVars")
                && file.file_type()?.is_file()
            {
                if names.len() >= 256 {
                    return Err(invalid("too many presets"));
                }
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Load a case-insensitive preset, preserving its on-disk spelling and registration order.
    pub fn load_from_game_dir(game_dir: &Path, preset_name: &str) -> Result<Self, FormatError> {
        let names = Self::list_presets(game_dir)?;
        let name = names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(preset_name))
            .ok_or_else(|| {
                invalid(format!(
                    "unknown preset {preset_name:?}; available: {}",
                    names.join(", ")
                ))
            })?;
        let directory = game_dir.join(PRESETS);
        let mut config = match read(&game_dir.join("media/sandbox-options.txt")) {
            Ok(text) => Self::schema(&text)?,
            Err(FormatError::Io(e)) if e.kind() == ErrorKind::NotFound => {
                // Stock 42.23 registers options in Java. Its v6 Apocalypse table omits one empty string.
                let base = lua(&read(&directory.join("Apocalypse.lua"))?, "")?;
                let missing_list = !base.iter().any(|(key, _)| key == "LootItemRemovalList");
                let mut defaults = Vec::with_capacity(269);
                for (key, value) in base {
                    if key == "Version" {
                        continue;
                    }
                    let rolls = key == "RollsMultiplier";
                    defaults.push((key, value));
                    if rolls && missing_list {
                        defaults.push(("LootItemRemovalList".into(), String::new()));
                    }
                }
                if defaults.len() != 269 {
                    return Err(invalid("incomplete 42.23 Apocalypse table"));
                }
                Self::from_defaults(defaults)?
            }
            Err(e) => return Err(e),
        };
        let text = read(&directory.join(format!("{name}.lua")))?;
        let defines = if text.contains("tonumber") {
            read(&game_dir.join("media/lua/shared/defines.lua"))?
        } else {
            String::new()
        };
        for (key, value) in Self::parse_vars(&text, &defines)? {
            config.set(&key, value)?;
        }
        config.preset.clone_from(name);
        Ok(config)
    }

    fn parse_vars(text: &str, defines: &str) -> Result<BTreeMap<String, String>, FormatError> {
        let mut vars: BTreeMap<_, _> = lua(text, defines)?.into_iter().collect();
        let version = vars.remove("Version").or_else(|| vars.remove("VERSION"));
        match version.as_deref() {
            Some("5") => {
                if let Some(xp) = vars.remove("XpMultiplier") {
                    vars.insert("MultiplierConfig.Global".into(), xp);
                }
                if vars.get("LootRespawn").is_some_and(|v| v == "1") {
                    vars.remove("LootRespawn");
                    vars.insert("HoursForLootRespawn".into(), "0".into());
                }
                if let Some(day) = vars.get_mut("DayLength")
                    && let Ok(n @ 4..=29) = day.parse::<i32>()
                {
                    *day = (n + 1).to_string();
                }
            }
            Some("6") | None => (),
            _ => return Err(invalid("unsupported sandbox version")),
        }
        Ok(vars)
    }

    /// Read optional save-local overrides. Missing files leave the preset unchanged.
    pub fn save_overrides(save_dir: &Path) -> Result<BTreeMap<String, String>, FormatError> {
        match read(&save_dir.join("SandboxVars.lua")) {
            Ok(text) => Self::parse_vars(&text, ""),
            Err(FormatError::Io(e)) if e.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e),
        }
    }

    pub fn wire_entries(&self) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.options
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
    pub fn get_i32(&self, key: &str) -> Option<i32> {
        self.get(key)?.parse().ok()
    }
    pub fn get_f32(&self, key: &str) -> Option<f32> {
        self.get(key)?.parse::<f32>().ok().filter(|n| n.is_finite())
    }
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key)?.parse().ok()
    }

    pub fn set(&mut self, key: &str, val: String) -> Result<(), FormatError> {
        let rule = self
            .rules
            .get(key)
            .ok_or_else(|| invalid(format!("unknown option {key}")))?;
        let (_, v) = self
            .options
            .iter_mut()
            .find(|(k, _)| k == key)
            .ok_or_else(|| invalid(format!("missing {key}")))?;
        *v = rule.normalize(key, val)?;
        Ok(())
    }

    /// Ignore unknown keys with a warning and reject malformed values before publishing any changes.
    pub fn apply_overrides(
        &mut self,
        overrides: &BTreeMap<String, String>,
    ) -> Result<(), FormatError> {
        let mut updated = self.clone();
        for (key, value) in overrides {
            if self.rules.contains_key(key) {
                updated.set(key, value.clone())?;
            } else if key.ends_with("Loot") && self.rules.contains_key(&format!("{key}New")) {
                updated.set(&format!("{key}New"), value.clone())?;
            } else {
                eprintln!("warning: unknown sandbox option {key:?}");
            }
        }
        *self = updated;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_overrides_keep_registration_order_and_validate_atomically() {
        let mut cfg = SandboxConfig::schema(
            r#"VERSION = 1,
          option Group.Rate { type = double, min = 0, max = 4, default = 1, }
          option Flag { type = boolean, default = false, }
          option Count { type = integer, min = -1, max = 12, default = 5, }
          option Mode { type = enum, numValues = 3, default = 2, }
          option Names { type = string, default = "", }"#,
        )
        .unwrap();
        let vars = SandboxConfig::parse_vars(
            r#"SandboxVars = { -- test
            Count = -1, Flag = true, Group = { Rate = 2 }, Names = "a,b", Extra = 1 }"#,
            "",
        )
        .unwrap();
        cfg.apply_overrides(&vars).unwrap();
        assert_eq!(cfg.options[0], ("Group.Rate".into(), "2.0".into()));
        assert_eq!(cfg.get_bool("Flag"), Some(true));
        assert_eq!(cfg.get_i32("Count"), Some(-1));
        assert_eq!(cfg.get("Names"), Some("a,b"));
        assert_eq!(cfg.get("Extra"), None);
        for (k, v) in [
            ("Mode", "0"),
            ("Mode", "4"),
            ("Count", "1.5"),
            ("Group.Rate", "NaN"),
            ("Group.Rate", "5"),
            ("Flag", "1"),
        ] {
            assert!(cfg.set(k, v.into()).is_err());
        }
        assert!(
            cfg.apply_overrides(&BTreeMap::from([
                ("Count".into(), "3".into()),
                ("Mode".into(), "-1".into())
            ]))
            .is_err()
        );
        assert_eq!(cfg.get_i32("Count"), Some(-1));
    }

    #[test]
    fn rejects_executable_or_unbounded_lua() {
        for s in [
            "return {a = run()}",
            "return {a = 1, a = 2}",
            "return {a = {b = {}}}",
            "return {} run()",
            "return {b = 1",
            "return {k=tonumber(x)}",
        ] {
            assert!(lua(s, "").is_err(), "{s}");
        }
        assert!(lua(&" ".repeat(MAX_BYTES + 1), "").is_err());
        let vars = SandboxConfig::parse_vars(
            "return {VERSION=5, A={B=tonumber(N.Few)},DayLength=4}",
            "N.Few = \"0.5\"",
        )
        .unwrap();
        assert_eq!(vars["A.B"], "0.5");
        assert_eq!(vars["DayLength"], "5");
    }
}
