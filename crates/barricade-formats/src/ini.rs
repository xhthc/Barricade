//! Parser for Project Zomboid dedicated server `.ini` configuration files.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::FormatError;

/// Maximum allowed `.ini` file size in bytes (4 MiB).
pub const MAX_INI_BYTES: usize = 4 * 1024 * 1024;

/// Parsed flat `Key=Value` Project Zomboid server `.ini` configuration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PzServerIni {
    entries: BTreeMap<String, String>,
}

impl PzServerIni {
    /// Parses a PZ server `.ini` text payload (`#` full-line comments, `Key=Value` entries).
    pub fn parse(input: &str) -> Result<Self, FormatError> {
        if input.len() > MAX_INI_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "INI input bytes",
                len: input.len(),
                max: MAX_INI_BYTES,
            });
        }

        let trimmed_bom = input.strip_prefix('\u{feff}').unwrap_or(input);
        let mut entries = BTreeMap::new();

        for (idx, raw_line) in trimmed_bom.lines().enumerate() {
            let line = idx + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            let Some((raw_key, raw_value)) = trimmed.split_once('=') else {
                return Err(FormatError::IniSyntax {
                    line,
                    message: "expected 'Key=Value' entry".to_owned(),
                });
            };

            let key = raw_key.trim();
            if key.is_empty() {
                return Err(FormatError::IniSyntax {
                    line,
                    message: "empty key before '='".to_owned(),
                });
            }

            entries.insert(key.to_owned(), raw_value.trim().to_owned());
        }

        Ok(Self { entries })
    }

    /// Loads and parses a PZ server `.ini` file from disk after verifying size bounds.
    pub fn load(path: &Path) -> Result<Self, FormatError> {
        let meta = fs::metadata(path)?;
        if meta.len() > MAX_INI_BYTES as u64 {
            return Err(FormatError::LimitExceeded {
                kind: "INI input bytes",
                len: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                max: MAX_INI_BYTES,
            });
        }
        let raw = fs::read_to_string(path)?;
        Self::parse(&raw)
    }

    /// Returns the raw trimmed string value for `key`, if present.
    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Parses a case-insensitive boolean (`true` / `false`) for `key`.
    #[must_use]
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        let raw = self.get_str(key)?;
        if raw.eq_ignore_ascii_case("true") {
            Some(true)
        } else if raw.eq_ignore_ascii_case("false") {
            Some(false)
        } else {
            None
        }
    }

    /// Parses an unsigned 16-bit integer (e.g. `DefaultPort`, `UDPPort`) for `key`.
    #[must_use]
    pub fn get_u16(&self, key: &str) -> Option<u16> {
        self.get_str(key)?.parse::<u16>().ok()
    }

    /// Parses an unsigned 32-bit integer (e.g. `MaxPlayers`, `SaveWorldEveryMinutes`) for `key`.
    #[must_use]
    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.get_str(key)?.parse::<u32>().ok()
    }

    /// Splits a semicolon-delimited list field (`Mods`, `WorkshopItems`, `Map`), trimming items
    /// and dropping empty entries.
    #[must_use]
    pub fn get_list(&self, key: &str) -> Vec<String> {
        self.get_str(key)
            .map(crate::item_schema::split_semicolon_list)
            .unwrap_or_default()
    }

    /// Returns the number of parsed keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no keys were parsed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns all parsed key/value pairs.
    #[must_use]
    pub const fn entries(&self) -> &BTreeMap<String, String> {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn parses_comments_booleans_ports_lists_and_empty_values() {
        let src = r#"
# Dedicated server config
Open=true
Public = FALSE
DefaultPort=16261
UDPPort=16262
MaxPlayers=32
Mods= ModA ; ; ModB ;ModC;
WorkshopItems=123456;789012
Map=Muldraugh, KY;West Point, KY
Password=
Welcome=Hello # survivors = welcome
"#;

        let ini = PzServerIni::parse(src).unwrap();
        assert_eq!(ini.get_bool("Open"), Some(true));
        assert_eq!(ini.get_bool("Public"), Some(false));
        assert_eq!(ini.get_bool("Missing"), None);
        assert_eq!(ini.get_u16("DefaultPort"), Some(16261));
        assert_eq!(ini.get_u16("UDPPort"), Some(16262));
        assert_eq!(ini.get_u32("MaxPlayers"), Some(32));
        assert_eq!(ini.get_list("Mods"), vec!["ModA", "ModB", "ModC"]);
        assert_eq!(ini.get_list("WorkshopItems"), vec!["123456", "789012"]);
        assert_eq!(ini.get_list("Map"), vec!["Muldraugh, KY", "West Point, KY"]);
        assert_eq!(ini.get_str("Password"), Some(""));
        assert!(ini.get_list("Password").is_empty());
        assert!(ini.get_list("Absent").is_empty());
        assert_eq!(ini.get_str("Welcome"), Some("Hello # survivors = welcome"));
    }

    #[test]
    fn reports_ini_syntax_error_with_line_number() {
        let src = "Open=true\n# comment\nNOT_A_PAIR\n";
        let err = PzServerIni::parse(src).unwrap_err();
        assert!(matches!(err, FormatError::IniSyntax { line: 3, .. }));

        let empty_key = "Open=true\n=value\n";
        let err = PzServerIni::parse(empty_key).unwrap_err();
        assert!(matches!(err, FormatError::IniSyntax { line: 2, .. }));
    }

    #[test]
    fn loads_ini_from_disk() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "barricade_formats_ini_test_{}_{}.ini",
            std::process::id(),
            unique
        ));
        fs::write(&path, "DefaultPort=16261\nMods=Alpha;Beta\n").unwrap();

        let ini = PzServerIni::load(&path).unwrap();
        assert_eq!(ini.get_u16("DefaultPort"), Some(16261));
        assert_eq!(ini.get_list("Mods"), vec!["Alpha", "Beta"]);

        let _ = fs::remove_file(&path);
    }
}
