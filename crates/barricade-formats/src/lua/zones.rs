//! Clean-room bounded parsers for map `objects.lua` zones and `VehicleZoneDefinition.lua`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::FormatError;
use crate::loot::{Token, TokenKind, tokenize};

/// Maximum accepted size for a map `objects.lua` file (`16 MiB`).
const MAX_ZONES_LUA_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of map zones accepted from one `objects.lua` file.
const MAX_MAP_ZONES: usize = 200_000;

const MAX_ZONE_NESTING_DEPTH: usize = 16;
const MAX_POLYGON_COORDS: usize = 4_096;
const MAX_VEHICLE_ZONE_TABLES: usize = 2_048;
const MAX_VEHICLES_PER_ZONE: usize = 512;

/// One world zone parsed from `media/maps/<region>/objects.lua`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapZone {
    pub name: String,
    pub zone_type: String,
    pub x: i32,
    pub y: i32,
    pub z: i8,
    pub width: i32,
    pub height: i32,
    pub dir: Option<String>,
}

/// Indexed collection of map zones parsed from `objects.lua`.
#[derive(Debug, Clone, Default)]
pub struct MapZoneCatalog {
    zones: Vec<MapZone>,
    by_type: BTreeMap<String, Vec<usize>>,
}

impl MapZoneCatalog {
    /// Parses `objects = { ... }` map zone declarations from a Lua string.
    ///
    /// Polygon and polyline zones that omit explicit `x`/`y`/`width`/`height` derive their
    /// axis-aligned bounding box from `points = { x0, y0, ... }`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_ZONES_LUA_BYTES`], exceeds
    /// [`MAX_MAP_ZONES`], or has malformed Lua table syntax.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 map zone parser awaiting server hookup
    pub fn parse_objects_lua(input: &str) -> Result<Self, FormatError> {
        if input.len() > MAX_ZONES_LUA_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "objects.lua bytes",
                len: input.len(),
                max: MAX_ZONES_LUA_BYTES,
            });
        }
        let mut cursor = ZoneLuaCursor::new(input);
        cursor.parse_objects_file()
    }

    /// Loads `<game_dir>/media/maps/<map_folder>/objects.lua` (with fallback to
    /// `<game_dir>/maps/<map_folder>/objects.lua`).
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if the file cannot be read, exceeds [`MAX_ZONES_LUA_BYTES`], or
    /// contains invalid UTF-8 or Lua syntax.
    // korsai-ignore[unwired-code]: public Sprint-11 map zone loader awaiting server hookup
    pub fn load_map_objects(game_dir: &Path, map_folder: &str) -> Result<Self, FormatError> {
        let primary = game_dir
            .join("media")
            .join("maps")
            .join(map_folder)
            .join("objects.lua");
        let path: PathBuf = if fs::metadata(&primary).is_ok_and(|m| m.is_file()) {
            primary
        } else {
            game_dir.join("maps").join(map_folder).join("objects.lua")
        };

        let meta = fs::metadata(&path)?;
        if meta.len() > MAX_ZONES_LUA_BYTES as u64 {
            return Err(FormatError::LimitExceeded {
                kind: "objects.lua bytes",
                len: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                max: MAX_ZONES_LUA_BYTES,
            });
        }
        let bytes = fs::read(&path)?;
        let content = std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
            context: "objects.lua",
        })?;
        Self::parse_objects_lua(content)
    }

    /// Returns the total number of zones loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 map zone diagnostics accessor
    pub fn len(&self) -> usize {
        self.zones.len()
    }

    /// Returns `true` when no zones are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 map zone diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    /// Returns all zones in file order.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 map zone slice accessor awaiting server hookup
    pub fn all(&self) -> &[MapZone] {
        &self.zones
    }

    /// Iterates over every zone matching `zone_type` (e.g. `"ParkingStall"`, `"Nav"`, `"Forest"`).
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 map zone query API awaiting server hookup
    pub fn zones_of_type<'a>(&'a self, zone_type: &str) -> impl Iterator<Item = &'a MapZone> + 'a {
        let indices = self
            .by_type
            .get(zone_type)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        indices.iter().filter_map(|&idx| self.zones.get(idx))
    }

    /// Iterates over all `"ParkingStall"` vehicle zones.
    // korsai-ignore[unwired-code]: public Sprint-11 vehicle parking zone query awaiting server hookup
    pub fn parking_stalls(&self) -> impl Iterator<Item = &MapZone> {
        self.zones_of_type("ParkingStall")
    }

    /// Returns zone counts grouped by `zone_type`.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 map zone diagnostics accessor
    pub fn type_counts(&self) -> BTreeMap<&str, usize> {
        self.by_type
            .iter()
            .map(|(k, v)| (k.as_str(), v.len()))
            .collect()
    }
}

/// One vehicle entry in a `VehicleZoneDistribution` table.
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleZoneSpawnEntry {
    pub vehicle_type: String,
    pub skin_index: i32,
    pub spawn_chance: f32,
}

/// One named zone entry parsed from `VehicleZoneDefinition.lua` with vanilla Build 42.23 defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleZoneTable {
    pub name: String,
    pub vehicles: Vec<VehicleZoneSpawnEntry>,
    pub spawn_rate: f32,
    pub chance_to_spawn_normal: f32,
    pub chance_to_spawn_special: f32,
    pub chance_to_spawn_burnt: f32,
    pub chance_to_spawn_key: f32,
    pub chance_to_part_damage: f32,
    pub chance_of_over_car: f32,
    pub base_vehicle_quality: f32,
    pub random_angle: bool,
    pub is_special_car: bool,
    pub is_burnt_car: bool,
    pub force_spawn: bool,
}

impl VehicleZoneTable {
    fn new_with_vanilla_defaults(name: String) -> Self {
        Self {
            name,
            vehicles: Vec::new(),
            spawn_rate: 16.0,
            chance_to_spawn_normal: 80.0,
            chance_to_spawn_special: 5.0,
            chance_to_spawn_burnt: 0.0,
            chance_to_spawn_key: 70.0,
            chance_to_part_damage: 0.0,
            chance_of_over_car: 0.0,
            base_vehicle_quality: 1.0,
            random_angle: false,
            is_special_car: false,
            is_burnt_car: false,
            force_spawn: false,
        }
    }
}

/// Lookup table of `VehicleZoneDistribution` spawn tables keyed by ASCII-lowercase zone name.
#[derive(Debug, Clone, Default)]
pub struct VehicleZoneDistributions {
    tables: BTreeMap<String, VehicleZoneTable>,
}

impl VehicleZoneDistributions {
    /// Parses `VehicleZoneDistribution` tables from `VehicleZoneDefinition.lua` source text.
    ///
    /// Supports local vehicle map variables (e.g. `trafficjamVehicles`) and zone table aliases
    /// (e.g. `VehicleZoneDistribution.business2 = VehicleZoneDistribution.business`).
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds Lua size/table bounds or contains malformed Lua.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-11 vehicle zone distribution parser awaiting server hookup
    pub fn parse_lua(input: &str) -> Result<Self, FormatError> {
        let tokens = tokenize(input)?;
        let mut parser = VehicleZoneParser::new(&tokens);
        parser.parse_all()?;
        Ok(Self {
            tables: parser.tables,
        })
    }

    /// Loads `<game_dir>/media/lua/shared/VehicleZoneDefinition.lua`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if the file cannot be read or contains malformed Lua.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let path = game_dir
            .join("media")
            .join("lua")
            .join("shared")
            .join("VehicleZoneDefinition.lua");
        let meta = fs::metadata(&path)?;
        if meta.len() > crate::loot::MAX_LOOT_LUA_BYTES as u64 {
            return Err(FormatError::LimitExceeded {
                kind: "VehicleZoneDefinition.lua bytes",
                len: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                max: crate::loot::MAX_LOOT_LUA_BYTES,
            });
        }
        let bytes = fs::read(&path)?;
        let content = std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
            context: "VehicleZoneDefinition.lua",
        })?;
        Self::parse_lua(content)
    }

    /// Looks up a zone distribution by name (ASCII case-insensitive).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 vehicle zone lookup awaiting server hookup
    pub fn get(&self, zone_name: &str) -> Option<&VehicleZoneTable> {
        self.tables.get(&zone_name.to_ascii_lowercase())
    }

    /// Returns the number of zone distribution tables loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 vehicle zone diagnostics accessor
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// Returns `true` when no distribution tables are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-11 vehicle zone diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// Iterates over all `(lowercase_zone_name, VehicleZoneTable)` entries in sorted order.
    // korsai-ignore[unwired-code]: public Sprint-11 vehicle zone iterator awaiting server hookup
    pub fn iter(&self) -> impl Iterator<Item = (&str, &VehicleZoneTable)> {
        self.tables.iter().map(|(k, v)| (k.as_str(), v))
    }
}

struct ZoneLuaCursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> ZoneLuaCursor<'a> {
    fn new(input: &'a str) -> Self {
        let src = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.pos
            .checked_add(offset)
            .and_then(|idx| self.bytes.get(idx).copied())
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), FormatError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r') => self.pos += 1,
                Some(b'\n') => {
                    self.pos += 1;
                    self.line += 1;
                }
                Some(b'-') if self.peek_at(1) == Some(b'-') => {
                    if self.peek_at(2) == Some(b'[') && self.peek_at(3) == Some(b'[') {
                        let start_line = self.line;
                        self.pos += 4;
                        let mut closed = false;
                        while let Some(cb) = self.peek() {
                            if cb == b'\n' {
                                self.line += 1;
                            }
                            if cb == b']' && self.peek_at(1) == Some(b']') {
                                self.pos += 2;
                                closed = true;
                                break;
                            }
                            self.pos += 1;
                        }
                        if !closed {
                            return Err(FormatError::LuaSyntax {
                                line: start_line,
                                message: "unterminated block comment in objects.lua".to_owned(),
                            });
                        }
                    } else {
                        self.pos += 2;
                        while self.peek().is_some_and(|b| b != b'\n') {
                            self.pos += 1;
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn read_ident(&mut self) -> Option<&'a str> {
        let start = self.pos;
        let first = self.peek()?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        self.pos += 1;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            self.pos += 1;
        }
        self.src.get(start..self.pos)
    }

    fn read_string(&mut self) -> Result<String, FormatError> {
        let start_line = self.line;
        let Some(quote) = self.peek().filter(|&b| b == b'"' || b == b'\'') else {
            return Err(FormatError::LuaSyntax {
                line: start_line,
                message: "expected string literal".to_owned(),
            });
        };
        self.pos += 1;
        let mut out = String::new();
        while let Some(ch) = self.src.get(self.pos..).and_then(|s| s.chars().next()) {
            self.pos += ch.len_utf8();
            if ch == '\n' {
                self.line += 1;
            }
            if ch == '\\' {
                let Some(esc) = self.src.get(self.pos..).and_then(|s| s.chars().next()) else {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unterminated escape in string literal".to_owned(),
                    });
                };
                self.pos += esc.len_utf8();
                if esc == '\n' {
                    self.line += 1;
                }
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else if ch == char::from(quote) {
                return Ok(out);
            } else {
                out.push(ch);
            }
        }
        Err(FormatError::LuaSyntax {
            line: start_line,
            message: "unterminated string literal".to_owned(),
        })
    }

    fn read_number(&mut self) -> Result<f64, FormatError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut has_digit = false;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            has_digit = true;
            self.pos += 1;
        }
        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                has_digit = true;
                self.pos += 1;
            }
        }
        if has_digit && matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let slice = self.src.get(start..self.pos).unwrap_or("");
        if !has_digit {
            return Err(FormatError::LuaSyntax {
                line: self.line,
                message: format!("invalid numeric literal `{slice}`"),
            });
        }
        slice.parse::<f64>().map_err(|_| FormatError::LuaSyntax {
            line: self.line,
            message: format!("invalid numeric literal `{slice}`"),
        })
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), FormatError> {
        if depth > MAX_ZONE_NESTING_DEPTH {
            return Err(FormatError::LimitExceeded {
                kind: "objects.lua nesting depth",
                len: depth,
                max: MAX_ZONE_NESTING_DEPTH,
            });
        }
        self.skip_ws_and_comments()?;
        match self.peek() {
            Some(b'{') => self.skip_table(depth + 1),
            Some(b'"' | b'\'') => {
                let _ = self.read_string()?;
                Ok(())
            }
            Some(b'-' | b'.') | Some(b'0'..=b'9') => {
                let _ = self.read_number()?;
                Ok(())
            }
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                let _ = self.read_ident();
                Ok(())
            }
            _ => Err(FormatError::LuaSyntax {
                line: self.line,
                message: "unexpected token in objects.lua value".to_owned(),
            }),
        }
    }

    fn expect_byte(&mut self, expected: u8, message: &str) -> Result<(), FormatError> {
        self.skip_ws_and_comments()?;
        if self.peek() != Some(expected) {
            return Err(FormatError::LuaSyntax {
                line: self.line,
                message: message.to_owned(),
            });
        }
        self.pos += 1;
        self.skip_ws_and_comments()
    }

    fn skip_table(&mut self, depth: usize) -> Result<(), FormatError> {
        if depth > MAX_ZONE_NESTING_DEPTH {
            return Err(FormatError::LimitExceeded {
                kind: "objects.lua nesting depth",
                len: depth,
                max: MAX_ZONE_NESTING_DEPTH,
            });
        }
        let start_line = self.line;
        if self.peek() != Some(b'{') {
            return Err(FormatError::LuaSyntax {
                line: start_line,
                message: "expected '{'".to_owned(),
            });
        }
        self.pos += 1;
        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(b',' | b';') => {
                    self.pos += 1;
                }
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unclosed '{' in objects.lua".to_owned(),
                    });
                }
                Some(b'[') => {
                    self.pos += 1;
                    self.skip_value(depth + 1)?;
                    self.expect_byte(b']', "missing ']' in table key")?;
                    if self.peek() == Some(b'=') {
                        self.pos += 1;
                        self.skip_value(depth + 1)?;
                    }
                }
                Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                    let _ = self.read_ident();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some(b'=') {
                        self.pos += 1;
                        self.skip_value(depth + 1)?;
                    }
                }
                Some(_) => {
                    self.skip_value(depth + 1)?;
                }
            }
        }
    }

    fn parse_objects_file(&mut self) -> Result<MapZoneCatalog, FormatError> {
        let mut catalog = MapZoneCatalog::default();
        loop {
            self.skip_ws_and_comments()?;
            let Some(_) = self.peek() else {
                break;
            };
            let Some(ident) = self.read_ident() else {
                return Err(FormatError::LuaSyntax {
                    line: self.line,
                    message: "expected top-level identifier in objects.lua".to_owned(),
                });
            };
            if ident == "local" {
                continue;
            }
            self.expect_byte(
                b'=',
                &format!("expected '=' after `{ident}` in objects.lua"),
            )?;
            if ident == "objects" {
                self.parse_objects_array(&mut catalog)?;
            } else {
                self.skip_value(1)?;
            }
            self.skip_ws_and_comments()?;
            if self.peek() == Some(b';') {
                self.pos += 1;
            }
        }
        Ok(catalog)
    }

    fn parse_objects_array(&mut self, catalog: &mut MapZoneCatalog) -> Result<(), FormatError> {
        let start_line = self.line;
        if self.peek() != Some(b'{') {
            return Err(FormatError::LuaSyntax {
                line: start_line,
                message: "expected '{' for objects table".to_owned(),
            });
        }
        self.pos += 1;

        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(b',' | b';') => {
                    self.pos += 1;
                }
                Some(b'{') => {
                    if catalog.zones.len() >= MAX_MAP_ZONES {
                        return Err(FormatError::LimitExceeded {
                            kind: "map zones",
                            len: catalog.zones.len() + 1,
                            max: MAX_MAP_ZONES,
                        });
                    }
                    let zone = self.parse_zone_entry()?;
                    let idx = catalog.zones.len();
                    catalog
                        .by_type
                        .entry(zone.zone_type.clone())
                        .or_default()
                        .push(idx);
                    catalog.zones.push(zone);
                }
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unclosed objects = { ... } table".to_owned(),
                    });
                }
                Some(_) => {
                    return Err(FormatError::LuaSyntax {
                        line: self.line,
                        message: "expected zone table '{' inside objects".to_owned(),
                    });
                }
            }
        }
    }

    fn parse_zone_entry(&mut self) -> Result<MapZone, FormatError> {
        let start_line = self.line;
        self.pos += 1; // consume '{'

        let mut name = String::new();
        let mut zone_type = String::new();
        let mut x: Option<i32> = None;
        let mut y: Option<i32> = None;
        let mut z: i8 = 0;
        let mut width: Option<i32> = None;
        let mut height: Option<i32> = None;
        let mut dir: Option<String> = None;
        let mut points_bbox: Option<(i32, i32, i32, i32)> = None;

        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                Some(b',' | b';') => {
                    self.pos += 1;
                }
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unclosed zone entry '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let Some(key) = self.read_ident() else {
                        return Err(FormatError::LuaSyntax {
                            line: self.line,
                            message: "expected field name inside zone entry".to_owned(),
                        });
                    };
                    self.expect_byte(b'=', &format!("expected '=' after zone field `{key}`"))?;

                    match key {
                        "name" => name = self.read_string()?,
                        "type" => zone_type = self.read_string()?,
                        "x" => x = Some(self.read_number()? as i32),
                        "y" => y = Some(self.read_number()? as i32),
                        "z" => {
                            let zv = self.read_number()? as i32;
                            z = zv.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8;
                        }
                        "width" => width = Some(self.read_number()? as i32),
                        "height" => height = Some(self.read_number()? as i32),
                        "properties" => {
                            if let Some(d) = self.parse_properties_direction()? {
                                dir = Some(d);
                            }
                        }
                        "points" => {
                            points_bbox = self.parse_points_bbox()?;
                        }
                        _ => {
                            self.skip_value(2)?;
                        }
                    }
                }
            }
        }

        let (bx, by, bw, bh) = points_bbox.unwrap_or((0, 0, 0, 0));
        Ok(MapZone {
            name,
            zone_type,
            x: x.unwrap_or(bx),
            y: y.unwrap_or(by),
            z,
            width: width.unwrap_or(bw),
            height: height.unwrap_or(bh),
            dir,
        })
    }

    fn parse_properties_direction(&mut self) -> Result<Option<String>, FormatError> {
        let start_line = self.line;
        if self.peek() != Some(b'{') {
            return Err(FormatError::LuaSyntax {
                line: start_line,
                message: "expected '{' for zone properties".to_owned(),
            });
        }
        self.pos += 1;
        let mut direction = None;

        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(direction);
                }
                Some(b',' | b';') => {
                    self.pos += 1;
                }
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unclosed properties table".to_owned(),
                    });
                }
                Some(_) => {
                    let Some(key) = self.read_ident() else {
                        self.skip_value(3)?;
                        continue;
                    };
                    self.skip_ws_and_comments()?;
                    if self.peek() != Some(b'=') {
                        continue;
                    }
                    self.pos += 1;
                    self.skip_ws_and_comments()?;
                    if key.eq_ignore_ascii_case("Direction")
                        && matches!(self.peek(), Some(b'"' | b'\''))
                    {
                        let val = self.read_string()?;
                        if !val.trim().is_empty() {
                            direction = Some(val.trim().to_owned());
                        }
                    } else {
                        self.skip_value(3)?;
                    }
                }
            }
        }
    }

    fn parse_points_bbox(&mut self) -> Result<Option<(i32, i32, i32, i32)>, FormatError> {
        let start_line = self.line;
        if self.peek() != Some(b'{') {
            return Err(FormatError::LuaSyntax {
                line: start_line,
                message: "expected '{' for points array".to_owned(),
            });
        }
        self.pos += 1;

        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        let mut coord_count = 0usize;
        let mut pending_x: Option<i32> = None;

        loop {
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                Some(b',' | b';') => {
                    self.pos += 1;
                }
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unclosed points array".to_owned(),
                    });
                }
                Some(_) => {
                    if coord_count >= MAX_POLYGON_COORDS {
                        return Err(FormatError::LimitExceeded {
                            kind: "zone polygon coordinates",
                            len: coord_count + 1,
                            max: MAX_POLYGON_COORDS,
                        });
                    }
                    let val = self.read_number()? as i32;
                    coord_count += 1;
                    if let Some(px) = pending_x.take() {
                        min_x = min_x.min(px);
                        max_x = max_x.max(px);
                        min_y = min_y.min(val);
                        max_y = max_y.max(val);
                    } else {
                        pending_x = Some(val);
                    }
                }
            }
        }

        if min_x <= max_x && min_y <= max_y {
            Ok(Some((
                min_x,
                min_y,
                max_x.saturating_sub(min_x),
                max_y.saturating_sub(min_y),
            )))
        } else {
            Ok(None)
        }
    }
}

struct VehicleZoneParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    locals: BTreeMap<String, Vec<VehicleZoneSpawnEntry>>,
    tables: BTreeMap<String, VehicleZoneTable>,
}

impl<'a> VehicleZoneParser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            locals: BTreeMap::new(),
            tables: BTreeMap::new(),
        }
    }

    fn peek(&self) -> Option<&'a TokenKind> {
        self.tokens.get(self.pos).map(|t| &t.kind)
    }

    fn next(&mut self) -> Option<&'a TokenKind> {
        let tok = self.tokens.get(self.pos).map(|t| &t.kind)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_all(&mut self) -> Result<(), FormatError> {
        while let Some(kind) = self.peek() {
            if matches!(kind, TokenKind::Semicolon) {
                self.pos += 1;
                continue;
            }
            let is_local = matches!(kind, TokenKind::Ident(s) if s == "local");
            if is_local {
                self.pos += 1;
            }

            let Some(TokenKind::Ident(lhs_ident)) = self.next() else {
                return Err(FormatError::LuaSyntax {
                    line: self.pos + 1,
                    message: "expected assignment target in VehicleZoneDefinition.lua".to_owned(),
                });
            };

            let index_key = if matches!(self.peek(), Some(TokenKind::LBracket)) {
                self.pos += 1;
                let key = match self.next() {
                    Some(TokenKind::Str(s)) => s.clone(),
                    _ => {
                        return Err(FormatError::LuaSyntax {
                            line: self.pos + 1,
                            message: "expected string key inside [...]".to_owned(),
                        });
                    }
                };
                if !matches!(self.next(), Some(TokenKind::RBracket)) {
                    return Err(FormatError::LuaSyntax {
                        line: self.pos + 1,
                        message: "expected ']' after string key".to_owned(),
                    });
                }
                Some(key)
            } else {
                None
            };

            if !matches!(self.next(), Some(TokenKind::Eq)) {
                return Err(FormatError::LuaSyntax {
                    line: self.pos + 1,
                    message: format!("expected '=' after `{lhs_ident}`"),
                });
            }

            if is_local {
                self.skip_empty_or_expr()?;
                self.locals.insert(lhs_ident.clone(), Vec::new());
                continue;
            }

            if lhs_ident == "VehicleZoneDistribution" {
                // `VehicleZoneDistribution = VehicleZoneDistribution or {};`
                self.skip_header_or_expr()?;
                continue;
            }

            if let Some(rest) = lhs_ident.strip_prefix("VehicleZoneDistribution.") {
                self.handle_vzd_assignment(rest, index_key)?;
            } else if let Some(vehicle_type) = index_key {
                let entry = self.parse_vehicle_entry(vehicle_type)?;
                let list = self.locals.entry(lhs_ident.clone()).or_default();
                upsert_vehicle_entry(list, entry)?;
            } else {
                self.skip_header_or_expr()?;
            }
        }

        Ok(())
    }

    fn handle_vzd_assignment(
        &mut self,
        rest: &str,
        index_key: Option<String>,
    ) -> Result<(), FormatError> {
        let mut parts = rest.split('.');
        let Some(raw_zone) = parts.next().filter(|s| !s.is_empty()) else {
            return Err(FormatError::LuaSyntax {
                line: self.pos + 1,
                message: "empty zone name in VehicleZoneDistribution".to_owned(),
            });
        };
        let zone_key = raw_zone.to_ascii_lowercase();
        let field = parts.next();

        match (field, index_key) {
            (None, None) => {
                // Either `VehicleZoneDistribution.foo = {}` or alias `= VehicleZoneDistribution.bar`
                match self.peek() {
                    Some(TokenKind::LBrace) => {
                        self.skip_braced_table()?;
                        self.ensure_zone(&zone_key)?;
                    }
                    Some(TokenKind::Ident(rhs)) => {
                        let rhs_ident = rhs.as_str();
                        self.pos += 1;
                        if let Some(src_name) = rhs_ident.strip_prefix("VehicleZoneDistribution.") {
                            let src_key = src_name.to_ascii_lowercase();
                            if let Some(cloned) = self.tables.get(&src_key).cloned() {
                                if !self.tables.contains_key(&zone_key)
                                    && self.tables.len() >= MAX_VEHICLE_ZONE_TABLES
                                {
                                    return Err(FormatError::LimitExceeded {
                                        kind: "vehicle zone tables",
                                        len: self.tables.len() + 1,
                                        max: MAX_VEHICLE_ZONE_TABLES,
                                    });
                                }
                                let mut alias = cloned;
                                alias.name = zone_key.clone();
                                self.tables.insert(zone_key, alias);
                            }
                        }
                    }
                    _ => {
                        return Err(FormatError::LuaSyntax {
                            line: self.pos + 1,
                            message: format!("unexpected RHS for VehicleZoneDistribution.{rest}"),
                        });
                    }
                }
            }
            (Some("vehicles"), None) => match self.peek() {
                Some(TokenKind::LBrace) => {
                    self.skip_braced_table()?;
                    let zone = self.ensure_zone(&zone_key)?;
                    zone.vehicles.clear();
                }
                Some(TokenKind::Ident(var_name)) => {
                    let copied = self.locals.get(var_name).cloned().unwrap_or_default();
                    self.pos += 1;
                    let zone = self.ensure_zone(&zone_key)?;
                    zone.vehicles = copied;
                }
                _ => {
                    return Err(FormatError::LuaSyntax {
                        line: self.pos + 1,
                        message: format!("expected table or local variable for `{rest}`"),
                    });
                }
            },
            (Some("vehicles"), Some(vehicle_type)) => {
                let entry = self.parse_vehicle_entry(vehicle_type)?;
                let zone = self.ensure_zone(&zone_key)?;
                upsert_vehicle_entry(&mut zone.vehicles, entry)?;
            }
            (Some(prop), None) => {
                self.apply_zone_property(&zone_key, prop)?;
            }
            _ => {
                self.skip_header_or_expr()?;
            }
        }
        Ok(())
    }

    fn ensure_zone(&mut self, zone_key: &str) -> Result<&mut VehicleZoneTable, FormatError> {
        if !self.tables.contains_key(zone_key) {
            if self.tables.len() >= MAX_VEHICLE_ZONE_TABLES {
                return Err(FormatError::LimitExceeded {
                    kind: "vehicle zone tables",
                    len: self.tables.len() + 1,
                    max: MAX_VEHICLE_ZONE_TABLES,
                });
            }
            self.tables.insert(
                zone_key.to_owned(),
                VehicleZoneTable::new_with_vanilla_defaults(zone_key.to_owned()),
            );
        }
        self.tables
            .get_mut(zone_key)
            .ok_or_else(|| FormatError::InvalidLayout {
                context: "VehicleZoneDefinition.lua",
                message: format!("failed to retain vehicle zone `{zone_key}`"),
            })
    }

    fn apply_zone_property(&mut self, zone_key: &str, prop: &str) -> Result<(), FormatError> {
        let Some(tok) = self.next() else {
            return Err(FormatError::LuaSyntax {
                line: self.pos + 1,
                message: format!("missing value for `{zone_key}.{prop}`"),
            });
        };
        let num_val = match tok {
            TokenKind::Num(v, _) if v.is_finite() => Some(*v as f32),
            _ => None,
        };
        let bool_val = match tok {
            TokenKind::Ident(s) if s == "true" => Some(true),
            TokenKind::Ident(s) if s == "false" => Some(false),
            _ => None,
        };

        let zone = self.ensure_zone(zone_key)?;
        match prop {
            "spawnRate" => {
                if let Some(v) = num_val {
                    zone.spawn_rate = v;
                }
            }
            "chanceToSpawnNormal" => {
                if let Some(v) = num_val {
                    zone.chance_to_spawn_normal = v;
                }
            }
            "chanceToSpawnSpecial" => {
                if let Some(v) = num_val {
                    zone.chance_to_spawn_special = v;
                }
            }
            "chanceToSpawnBurnt" => {
                if let Some(v) = num_val {
                    zone.chance_to_spawn_burnt = v;
                }
            }
            "chanceToSpawnKey" => {
                if let Some(v) = num_val {
                    zone.chance_to_spawn_key = v;
                }
            }
            "chanceToPartDamage" => {
                if let Some(v) = num_val {
                    zone.chance_to_part_damage = v;
                }
            }
            "chanceOfOverCar" => {
                if let Some(v) = num_val {
                    zone.chance_of_over_car = v;
                }
            }
            "baseVehicleQuality" => {
                if let Some(v) = num_val {
                    zone.base_vehicle_quality = v;
                }
            }
            "randomAngle" => {
                if let Some(b) = bool_val {
                    zone.random_angle = b;
                }
            }
            "specialCar" | "isSpecialCar" => {
                if let Some(b) = bool_val {
                    zone.is_special_car = b;
                }
            }
            "isBurntCar" | "burntCar" => {
                if let Some(b) = bool_val {
                    zone.is_burnt_car = b;
                }
            }
            "forceSpawn" => {
                if let Some(b) = bool_val {
                    zone.force_spawn = b;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn parse_vehicle_entry(
        &mut self,
        vehicle_type: String,
    ) -> Result<VehicleZoneSpawnEntry, FormatError> {
        if !matches!(self.next(), Some(TokenKind::LBrace)) {
            return Err(FormatError::LuaSyntax {
                line: self.pos + 1,
                message: format!("expected '{{' for vehicle entry `{vehicle_type}`"),
            });
        }

        let mut skin_index = -1_i32;
        let mut spawn_chance = 0.0_f32;

        loop {
            match self.peek() {
                Some(TokenKind::RBrace) => {
                    self.pos += 1;
                    break;
                }
                Some(TokenKind::Comma | TokenKind::Semicolon) => {
                    self.pos += 1;
                }
                Some(TokenKind::Ident(key)) => {
                    let key_name = key.as_str();
                    self.pos += 1;
                    if !matches!(self.next(), Some(TokenKind::Eq)) {
                        return Err(FormatError::LuaSyntax {
                            line: self.pos + 1,
                            message: format!("expected '=' after `{key_name}`"),
                        });
                    }
                    match self.next() {
                        Some(TokenKind::Num(v, _)) if v.is_finite() => {
                            if key_name == "index" {
                                skin_index = *v as i32;
                            } else if key_name == "spawnChance" {
                                spawn_chance = *v as f32;
                            }
                        }
                        _ => {
                            return Err(FormatError::LuaSyntax {
                                line: self.pos + 1,
                                message: format!("expected numeric value for `{key_name}`"),
                            });
                        }
                    }
                }
                _ => {
                    return Err(FormatError::LuaSyntax {
                        line: self.pos + 1,
                        message: format!("unexpected token inside `{vehicle_type}` table"),
                    });
                }
            }
        }

        Ok(VehicleZoneSpawnEntry {
            vehicle_type,
            skin_index,
            spawn_chance,
        })
    }

    fn skip_braced_table(&mut self) -> Result<(), FormatError> {
        if !matches!(self.next(), Some(TokenKind::LBrace)) {
            return Err(FormatError::LuaSyntax {
                line: self.pos + 1,
                message: "expected '{'".to_owned(),
            });
        }
        let mut depth = 1usize;
        while depth > 0 {
            match self.next() {
                Some(TokenKind::LBrace) => {
                    depth += 1;
                    if depth > MAX_ZONE_NESTING_DEPTH {
                        return Err(FormatError::LimitExceeded {
                            kind: "VehicleZoneDefinition table depth",
                            len: depth,
                            max: MAX_ZONE_NESTING_DEPTH,
                        });
                    }
                }
                Some(TokenKind::RBrace) => depth -= 1,
                Some(_) => {}
                None => {
                    return Err(FormatError::LuaSyntax {
                        line: self.pos + 1,
                        message: "unclosed '{' in VehicleZoneDefinition.lua".to_owned(),
                    });
                }
            }
        }
        Ok(())
    }

    fn skip_empty_or_expr(&mut self) -> Result<(), FormatError> {
        if matches!(self.peek(), Some(TokenKind::LBrace)) {
            self.skip_braced_table()
        } else {
            self.skip_header_or_expr()
        }
    }

    fn skip_header_or_expr(&mut self) -> Result<(), FormatError> {
        while let Some(tok) = self.peek() {
            match tok {
                TokenKind::Semicolon => {
                    self.pos += 1;
                    return Ok(());
                }
                TokenKind::LBrace => {
                    self.skip_braced_table()?;
                    if matches!(self.peek(), Some(TokenKind::Semicolon)) {
                        self.pos += 1;
                    }
                    return Ok(());
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        Ok(())
    }
}

fn upsert_vehicle_entry(
    list: &mut Vec<VehicleZoneSpawnEntry>,
    entry: VehicleZoneSpawnEntry,
) -> Result<(), FormatError> {
    if let Some(existing) = list
        .iter_mut()
        .find(|e| e.vehicle_type == entry.vehicle_type)
    {
        *existing = entry;
        return Ok(());
    }
    if list.len() >= MAX_VEHICLES_PER_ZONE {
        return Err(FormatError::LimitExceeded {
            kind: "vehicles per zone table",
            len: list.len() + 1,
            max: MAX_VEHICLES_PER_ZONE,
        });
    }
    list.push(entry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn parses_objects_lua_rectangles_directions_and_polygons() {
        let lua = r#"
-- Muldraugh subset
objects = {
  { name = "", type = "Nav", x = 12592, y = 966, z = 0, width = 8, height = 234 },
  { name = "MassGenFac", type = "ParkingStall", x = 12069, y = 1306, z = 0, width = 5, height = 45, properties = { Direction = "W" } },
  { name = "police", type = "ParkingStall", x = 10600, y = 9400, z = 0, width = 3, height = 5 },
  { name = "Factory", type = "ZombiesType", z = 0, geometry = "polygon", points = { 12100, 1290, 12150, 1290, 12150, 1230, 12100, 1230 } },
  { name = "", type = "DeepForest", x = 10000, y = 9000, z = 0, width = 100, height = 100 },
  { name = "", type = "WaterFlow", x = 1913, y = 9990, z = 0, width = 1, height = 1, properties = { WaterDirection = 90, WaterSpeed = .5 } },
}
"#;
        let catalog = MapZoneCatalog::parse_objects_lua(lua).unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.len(), 6);
        assert_eq!(catalog.all().len(), 6);

        let stalls: Vec<&MapZone> = catalog.parking_stalls().collect();
        assert_eq!(stalls.len(), 2);
        assert_eq!(stalls[0].name, "MassGenFac");
        assert_eq!(stalls[0].dir.as_deref(), Some("W"));
        assert_eq!(stalls[0].width, 5);
        assert_eq!(stalls[0].height, 45);
        assert_eq!(stalls[1].name, "police");
        assert_eq!(stalls[1].dir, None);

        let zombies: Vec<&MapZone> = catalog.zones_of_type("ZombiesType").collect();
        assert_eq!(zombies.len(), 1);
        assert_eq!(zombies[0].x, 12100);
        assert_eq!(zombies[0].y, 1230);
        assert_eq!(zombies[0].width, 50);
        assert_eq!(zombies[0].height, 60);

        let counts = catalog.type_counts();
        assert_eq!(counts.get("ParkingStall"), Some(&2));
        assert_eq!(counts.get("Nav"), Some(&1));
        assert_eq!(counts.get("DeepForest"), Some(&1));
    }

    #[test]
    fn parses_vehicle_zone_distributions_locals_aliases_and_flags() {
        let lua = r#"
VehicleZoneDistribution = VehicleZoneDistribution or {};

local trafficjamVehicles = {};
trafficjamVehicles["Base.CarNormal"] = {index = -1, spawnChance = 20};
trafficjamVehicles["Base.SmallCar"] = {index = -1, spawnChance = 15};

VehicleZoneDistribution.parkingstall = {};
VehicleZoneDistribution.parkingstall.vehicles = {};
VehicleZoneDistribution.parkingstall.vehicles["Base.CarNormal"] = {index = -1, spawnChance = 20};
VehicleZoneDistribution.parkingstall.vehicles["Base.CarNormal"] = {index = 1, spawnChance = 25};
VehicleZoneDistribution.parkingstall.baseVehicleQuality = 0.7;

VehicleZoneDistribution.trafficjamw = {};
VehicleZoneDistribution.trafficjamw.vehicles = trafficjamVehicles;
VehicleZoneDistribution.trafficjamw.chanceToSpawnBurnt = 80;
VehicleZoneDistribution.trafficjamw.chanceToSpawnKey = 20;

VehicleZoneDistribution.police = {};
VehicleZoneDistribution.police.vehicles = {};
VehicleZoneDistribution.police.vehicles["Base.CarLightsPolice"] = {index = 0, spawnChance = 60};
VehicleZoneDistribution.police.specialCar = true;
VehicleZoneDistribution.police.spawnRate = 24;

VehicleZoneDistribution.police2 = VehicleZoneDistribution.police

VehicleZoneDistribution.burntlot = {};
VehicleZoneDistribution.burntlot.vehicles = {};
VehicleZoneDistribution.burntlot.vehicles["Base.CarNormalBurnt"] = {index = -1, spawnChance = 100};
VehicleZoneDistribution.burntlot.isBurntCar = true;
"#;
        let dist = VehicleZoneDistributions::parse_lua(lua).unwrap();
        assert!(!dist.is_empty());
        assert_eq!(dist.len(), 5);

        let ps = dist.get("ParkingStall").unwrap();
        assert_eq!(ps.spawn_rate, 16.0);
        assert_eq!(ps.chance_to_spawn_key, 70.0);
        assert_eq!(ps.base_vehicle_quality, 0.7);
        assert!(!ps.is_special_car);
        assert!(!ps.is_burnt_car);
        assert_eq!(ps.vehicles.len(), 1);
        assert_eq!(ps.vehicles[0].skin_index, 1);
        assert_eq!(ps.vehicles[0].spawn_chance, 25.0);

        let jam = dist.get("trafficjamw").unwrap();
        assert_eq!(jam.vehicles.len(), 2);
        assert_eq!(jam.chance_to_spawn_burnt, 80.0);
        assert_eq!(jam.chance_to_spawn_key, 20.0);

        let police = dist.get("police").unwrap();
        assert!(police.is_special_car);
        assert_eq!(police.spawn_rate, 24.0);
        let police2 = dist.get("police2").unwrap();
        assert_eq!(police2.name, "police2");
        assert!(police2.is_special_car);
        assert_eq!(police2.vehicles, police.vehicles);

        let burnt = dist.get("burntlot").unwrap();
        assert!(burnt.is_burnt_car);
    }

    #[test]
    fn rejects_malformed_zone_lua_and_loads_from_disk() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

        assert!(matches!(
            MapZoneCatalog::parse_objects_lua("objects = { { name = \"unterminated"),
            Err(FormatError::LuaSyntax { .. })
        ));
        assert!(matches!(
            VehicleZoneDistributions::parse_lua("VehicleZoneDistribution.bad = {"),
            Err(FormatError::LuaSyntax { .. })
        ));

        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_zones_test_{}_{}",
            std::process::id(),
            unique
        ));
        let map_dir = root.join("media").join("maps").join("TestMap");
        let lua_dir = root.join("media").join("lua").join("shared");
        fs::create_dir_all(&map_dir).unwrap();
        fs::create_dir_all(&lua_dir).unwrap();

        fs::write(
            map_dir.join("objects.lua"),
            "objects = { { name = \"good\", type = \"ParkingStall\", x = 10, y = 20, z = 0, width = 3, height = 5, properties = { Direction = \"N\" } } }\n",
        )
        .unwrap();
        fs::write(
            lua_dir.join("VehicleZoneDefinition.lua"),
            "VehicleZoneDistribution = {};\nVehicleZoneDistribution.good = {};\nVehicleZoneDistribution.good.vehicles = {};\nVehicleZoneDistribution.good.vehicles[\"Base.SportsCar\"] = {index = -1, spawnChance = 100};\nVehicleZoneDistribution.good.spawnRate = 8;\n",
        )
        .unwrap();

        let zones = MapZoneCatalog::load_map_objects(&root, "TestMap").unwrap();
        assert_eq!(zones.len(), 1);
        assert_eq!(
            zones.parking_stalls().next().unwrap().dir.as_deref(),
            Some("N")
        );

        let vz = VehicleZoneDistributions::load_from_game_dir(&root).unwrap();
        assert_eq!(vz.len(), 1);
        assert_eq!(vz.get("good").unwrap().spawn_rate, 8.0);

        let _ = fs::remove_dir_all(&root);
    }
}
