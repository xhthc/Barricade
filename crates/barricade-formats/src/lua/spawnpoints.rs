//! Clean-room bounded parser for Project Zomboid `media/maps/*/spawnpoints.lua` tables.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use barricade_core::{CELL_SIZE_SQUARES, SquareCoord, WorldPos};

use crate::error::FormatError;

/// Maximum accepted byte length of a `spawnpoints.lua` file (1 MiB).
pub const MAX_SPAWNPOINTS_BYTES: usize = 1024 * 1024;

/// Maximum accepted profession/occupation keys in one `spawnpoints.lua` file.
pub const MAX_SPAWNPOINT_PROFESSIONS: usize = 256;

/// Maximum accepted spawnpoints per profession key.
pub const MAX_SPAWNPOINTS_PER_PROFESSION: usize = 4_096;

/// Canonical Build `42.23.0` vanilla spawn regions in stock `0x0075 SpawnRegion` order.
///
/// All four towns share the 4,065 `.lotheader`/`.lotpack` world cells located under
/// `media/maps/Muldraugh, KY/` (`West Point, KY`, `Rosewood, KY`, and `Riverside, KY`
/// reference `lots=Muldraugh, KY` in `map.info` and provide per-town `spawnpoints.lua` tables).
pub const VANILLA_MAP_REGIONS: [&str; 4] = [
    "Muldraugh, KY",
    "West Point, KY",
    "Rosewood, KY",
    "Riverside, KY",
];

const MAX_LOCAL_TABLES: usize = 256;

/// Metadata and parsed profession spawnpoint tables for one vanilla Project Zomboid map region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VanillaRegionInfo {
    pub name: String,
    pub folder: String,
    pub spawnpoints: BTreeMap<String, Vec<SpawnPoint>>,
}

/// Loads the canonical Build `42.23.0` vanilla spawn regions (`Muldraugh, KY`, `West Point, KY`,
/// `Rosewood, KY`, `Riverside, KY`) from `<game_dir>/media/maps/` (or `<game_dir>/maps/` when
/// `media/` is passed directly).
pub fn load_vanilla_regions(game_dir: &Path) -> Result<Vec<VanillaRegionInfo>, FormatError> {
    let candidate_media = game_dir.join("media").join("maps");
    let candidate_direct = game_dir.join("maps");
    let maps_dir = if candidate_media.is_dir() {
        candidate_media
    } else if candidate_direct.is_dir() {
        candidate_direct
    } else {
        return Err(FormatError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("maps directory not found under {}", game_dir.display()),
        )));
    };

    let mut regions = Vec::with_capacity(VANILLA_MAP_REGIONS.len());
    for region in VANILLA_MAP_REGIONS {
        let sp_path = maps_dir.join(region).join("spawnpoints.lua");
        if !sp_path.is_file() {
            continue;
        }
        let spawnpoints = load_spawnpoints_file(&sp_path)?;
        regions.push(VanillaRegionInfo {
            name: region.to_owned(),
            folder: region.to_owned(),
            spawnpoints,
        });
    }

    if regions.is_empty() {
        return Err(FormatError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "no vanilla spawnpoints.lua files found under {}",
                maps_dir.display()
            ),
        )));
    }

    Ok(regions)
}

/// One spawn location entry from a Project Zomboid `spawnpoints.lua` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnPoint {
    pub world_x: i32,
    pub world_y: i32,
    pub pos_x: i32,
    pub pos_y: i32,
    pub pos_z: i8,
}

impl SpawnPoint {
    /// Converts this spawnpoint into a centered world-space `WorldPos`.
    ///
    /// Build `42.23.0` vanilla `spawnpoints.lua` stores absolute tile coordinates directly in
    /// `pos_x`/`pos_y` with `world_x = 0, world_y = 0`; legacy cell-relative entries use
    /// `world_x * CELL_SIZE_SQUARES + pos_x`.
    #[must_use]
    pub fn to_world_pos(&self) -> WorldPos {
        let tile_x = self
            .world_x
            .saturating_mul(CELL_SIZE_SQUARES)
            .saturating_add(self.pos_x);
        let tile_y = self
            .world_y
            .saturating_mul(CELL_SIZE_SQUARES)
            .saturating_add(self.pos_y);
        WorldPos {
            x: tile_x as f32 + 0.5,
            y: tile_y as f32 + 0.5,
            z: self.pos_z,
        }
    }
}

/// Loads and parses a `spawnpoints.lua` file from disk with strict size bounds.
pub fn load_spawnpoints_file(
    path: &Path,
) -> Result<BTreeMap<String, Vec<SpawnPoint>>, FormatError> {
    let file = File::open(path)?;
    let meta_len = file.metadata()?.len();
    if meta_len > MAX_SPAWNPOINTS_BYTES as u64 {
        return Err(FormatError::LimitExceeded {
            kind: "spawnpoints.lua bytes",
            len: usize::try_from(meta_len).unwrap_or(usize::MAX),
            max: MAX_SPAWNPOINTS_BYTES,
        });
    }
    let mut raw = Vec::with_capacity(usize::try_from(meta_len).unwrap_or(0));
    file.take((MAX_SPAWNPOINTS_BYTES as u64).saturating_add(1))
        .read_to_end(&mut raw)?;
    if raw.len() > MAX_SPAWNPOINTS_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "spawnpoints.lua bytes",
            len: raw.len(),
            max: MAX_SPAWNPOINTS_BYTES,
        });
    }
    let text = std::str::from_utf8(&raw).map_err(|_| FormatError::InvalidUtf8 {
        context: "spawnpoints.lua",
    })?;
    parse_spawnpoints_lua(text)
}

/// Parses Project Zomboid `spawnpoints.lua` Lua source into `profession -> Vec<SpawnPoint>`.
///
/// Supports both Build `42.23.0` (`local group = { ... }`, `mergeTable(a, b, ...)`) and inline
/// profession tables with optional `worldX`/`worldY`/`posX`/`posY`/`posZ` fields.
pub fn parse_spawnpoints_lua(
    input: &str,
) -> Result<BTreeMap<String, Vec<SpawnPoint>>, FormatError> {
    if input.len() > MAX_SPAWNPOINTS_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "spawnpoints.lua bytes",
            len: input.len(),
            max: MAX_SPAWNPOINTS_BYTES,
        });
    }

    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        locals: BTreeMap::new(),
    };
    parser.parse_file()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Str(String),
    Int(i32),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Equals,
    Comma,
    Semicolon,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

fn tokenize(input: &str) -> Result<Vec<Token>, FormatError> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut tokens = Vec::new();

    // Strip UTF-8 BOM if present.
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        i = 3;
    }

    while i < bytes.len() {
        let Some(&b) = bytes.get(i) else {
            break;
        };

        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Lua comments: --[[ ... ]] block comment or -- ... line comment.
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            if bytes.get(i..i + 2) == Some(b"[[") {
                i += 2;
                let mut closed = false;
                while i + 1 < bytes.len() {
                    if bytes.get(i..i + 2) == Some(b"]]") {
                        i += 2;
                        closed = true;
                        break;
                    }
                    if bytes.get(i) == Some(&b'\n') {
                        line += 1;
                    }
                    i += 1;
                }
                if !closed {
                    return Err(FormatError::LuaSyntax {
                        line,
                        message: "unterminated block comment".to_owned(),
                    });
                }
            } else {
                while i < bytes.len() && bytes.get(i) != Some(&b'\n') {
                    i += 1;
                }
            }
            continue;
        }

        match b {
            b'{' => {
                tokens.push(Token {
                    kind: TokenKind::LBrace,
                    line,
                });
                i += 1;
            }
            b'}' => {
                tokens.push(Token {
                    kind: TokenKind::RBrace,
                    line,
                });
                i += 1;
            }
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    line,
                });
                i += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    line,
                });
                i += 1;
            }
            b'[' => {
                tokens.push(Token {
                    kind: TokenKind::LBracket,
                    line,
                });
                i += 1;
            }
            b']' => {
                tokens.push(Token {
                    kind: TokenKind::RBracket,
                    line,
                });
                i += 1;
            }
            b'=' => {
                tokens.push(Token {
                    kind: TokenKind::Equals,
                    line,
                });
                i += 1;
            }
            b',' => {
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    line,
                });
                i += 1;
            }
            b';' => {
                tokens.push(Token {
                    kind: TokenKind::Semicolon,
                    line,
                });
                i += 1;
            }
            b'"' | b'\'' => {
                let quote = b;
                let start_line = line;
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = *bytes.get(i).unwrap_or(&0);
                    i += 1;
                    if ch == quote {
                        closed = true;
                        break;
                    }
                    if ch == b'\\' && i < bytes.len() {
                        let esc = *bytes.get(i).unwrap_or(&0);
                        i += 1;
                        value.push(char::from(esc));
                        continue;
                    }
                    if ch == b'\n' {
                        return Err(FormatError::LuaSyntax {
                            line: start_line,
                            message: "unterminated string literal".to_owned(),
                        });
                    }
                    value.push(char::from(ch));
                }
                if !closed {
                    return Err(FormatError::LuaSyntax {
                        line: start_line,
                        message: "unterminated string literal".to_owned(),
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Str(value),
                    line: start_line,
                });
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if b == b'-' {
                    i += 1;
                }
                let digits_start = i;
                while i < bytes.len() && bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if i == digits_start {
                    return Err(FormatError::LuaSyntax {
                        line,
                        message: "expected integer digits after '-'".to_owned(),
                    });
                }
                let slice = input.get(start..i).ok_or_else(|| FormatError::LuaSyntax {
                    line,
                    message: "invalid integer token slice".to_owned(),
                })?;
                let parsed = slice.parse::<i32>().map_err(|_| FormatError::LuaSyntax {
                    line,
                    message: format!("integer out of i32 range: '{slice}'"),
                })?;
                tokens.push(Token {
                    kind: TokenKind::Int(parsed),
                    line,
                });
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < bytes.len()
                    && bytes
                        .get(i)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
                let slice = input.get(start..i).ok_or_else(|| FormatError::LuaSyntax {
                    line,
                    message: "invalid identifier slice".to_owned(),
                })?;
                tokens.push(Token {
                    kind: TokenKind::Ident(slice.to_owned()),
                    line,
                });
            }
            other => {
                return Err(FormatError::LuaSyntax {
                    line,
                    message: format!("unexpected character '{}'", char::from(other)),
                });
            }
        }
    }

    Ok(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    locals: BTreeMap<String, Vec<SpawnPoint>>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn current_line(&self) -> usize {
        self.peek()
            .map(|t| t.line)
            .or_else(|| self.tokens.last().map(|t| t.line))
            .unwrap_or(1)
    }

    fn expect_ident(&mut self, expected: &str) -> Result<(), FormatError> {
        let line = self.current_line();
        match self.next() {
            Some(Token {
                kind: TokenKind::Ident(s),
                ..
            }) if s == expected => Ok(()),
            Some(other) => Err(FormatError::LuaSyntax {
                line: other.line,
                message: format!("expected '{expected}', got {:?}", other.kind),
            }),
            None => Err(FormatError::LuaSyntax {
                line,
                message: format!("unexpected EOF waiting for '{expected}'"),
            }),
        }
    }

    fn expect_kind(&mut self, expected: &TokenKind) -> Result<(), FormatError> {
        let line = self.current_line();
        match self.next() {
            Some(tok) if &tok.kind == expected => Ok(()),
            Some(other) => Err(FormatError::LuaSyntax {
                line: other.line,
                message: format!("expected {expected:?}, got {:?}", other.kind),
            }),
            None => Err(FormatError::LuaSyntax {
                line,
                message: format!("unexpected EOF waiting for {expected:?}"),
            }),
        }
    }

    fn parse_file(&mut self) -> Result<BTreeMap<String, Vec<SpawnPoint>>, FormatError> {
        let mut inside_function = false;
        if let Some(Token {
            kind: TokenKind::Ident(kw),
            ..
        }) = self.peek()
            && kw == "function"
        {
            inside_function = true;
            let _ = self.next();
            let _func_name = self.next().ok_or_else(|| FormatError::LuaSyntax {
                line: self.current_line(),
                message: "expected function name after 'function'".to_owned(),
            })?;
            self.expect_kind(&TokenKind::LParen)?;
            self.expect_kind(&TokenKind::RParen)?;
        }

        while let Some(tok) = self.peek() {
            match &tok.kind {
                TokenKind::Ident(kw) if kw == "local" => {
                    let _ = self.next();
                    let name = match self.next() {
                        Some(Token {
                            kind: TokenKind::Ident(n),
                            ..
                        }) => n.clone(),
                        other => {
                            return Err(FormatError::LuaSyntax {
                                line: other.map_or(self.current_line(), |t| t.line),
                                message: "expected local variable name".to_owned(),
                            });
                        }
                    };
                    self.expect_kind(&TokenKind::Equals)?;
                    let points = self.parse_point_list_expr()?;
                    if self.locals.len() >= MAX_LOCAL_TABLES && !self.locals.contains_key(&name) {
                        return Err(FormatError::LimitExceeded {
                            kind: "spawnpoints local tables",
                            len: self.locals.len() + 1,
                            max: MAX_LOCAL_TABLES,
                        });
                    }
                    self.locals.insert(name, points);
                    if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Semicolon)) {
                        let _ = self.next();
                    }
                }
                TokenKind::Ident(kw) if kw == "return" => {
                    let _ = self.next();
                    let result = self.parse_profession_table()?;
                    if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Semicolon)) {
                        let _ = self.next();
                    }
                    if inside_function {
                        self.expect_ident("end")?;
                    }
                    return Ok(result);
                }
                TokenKind::LBrace => {
                    return self.parse_profession_table();
                }
                _ => {
                    return Err(FormatError::LuaSyntax {
                        line: tok.line,
                        message: format!("unexpected token {:?} in spawnpoints.lua", tok.kind),
                    });
                }
            }
        }

        Err(FormatError::LuaSyntax {
            line: self.current_line(),
            message: "missing return table in spawnpoints.lua".to_owned(),
        })
    }

    fn parse_profession_table(&mut self) -> Result<BTreeMap<String, Vec<SpawnPoint>>, FormatError> {
        self.expect_kind(&TokenKind::LBrace)?;
        let mut map = BTreeMap::new();

        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBrace {
                let _ = self.next();
                return Ok(map);
            }

            let key = self.parse_table_key()?;
            self.expect_kind(&TokenKind::Equals)?;
            let points = self.parse_point_list_expr()?;

            if !map.contains_key(&key) && map.len() >= MAX_SPAWNPOINT_PROFESSIONS {
                return Err(FormatError::LimitExceeded {
                    kind: "spawnpoints professions",
                    len: map.len() + 1,
                    max: MAX_SPAWNPOINT_PROFESSIONS,
                });
            }
            map.insert(key, points);

            if matches!(
                self.peek().map(|t| &t.kind),
                Some(TokenKind::Comma | TokenKind::Semicolon)
            ) {
                let _ = self.next();
            }
        }

        Err(FormatError::LuaSyntax {
            line: self.current_line(),
            message: "unterminated profession table".to_owned(),
        })
    }

    fn parse_table_key(&mut self) -> Result<String, FormatError> {
        let line = self.current_line();
        match self.next() {
            Some(Token {
                kind: TokenKind::Ident(name),
                ..
            }) => Ok(name.clone()),
            Some(Token {
                kind: TokenKind::LBracket,
                ..
            }) => {
                let key = match self.next() {
                    Some(Token {
                        kind: TokenKind::Str(s),
                        ..
                    }) => s.clone(),
                    other => {
                        return Err(FormatError::LuaSyntax {
                            line: other.map_or(line, |t| t.line),
                            message: "expected string key inside '[...]'".to_owned(),
                        });
                    }
                };
                self.expect_kind(&TokenKind::RBracket)?;
                Ok(key)
            }
            other => Err(FormatError::LuaSyntax {
                line: other.map_or(line, |t| t.line),
                message: "expected profession key".to_owned(),
            }),
        }
    }

    fn parse_point_list_expr(&mut self) -> Result<Vec<SpawnPoint>, FormatError> {
        let line = self.current_line();
        match self.peek() {
            Some(Token {
                kind: TokenKind::LBrace,
                ..
            }) => self.parse_point_array(),
            Some(Token {
                kind: TokenKind::Ident(name),
                line: ident_line,
            }) => {
                let name = name.clone();
                let ident_line = *ident_line;
                let _ = self.next();
                if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::LParen)) {
                    if name != "mergeTable" {
                        return Err(FormatError::LuaSyntax {
                            line: ident_line,
                            message: format!("unsupported helper function '{name}'"),
                        });
                    }
                    let _ = self.next();
                    let mut merged = Vec::new();
                    while let Some(tok) = self.peek() {
                        if tok.kind == TokenKind::RParen {
                            let _ = self.next();
                            return Ok(merged);
                        }
                        let part = self.parse_point_list_expr()?;
                        let next_len = merged.len().saturating_add(part.len());
                        if next_len > MAX_SPAWNPOINTS_PER_PROFESSION {
                            return Err(FormatError::LimitExceeded {
                                kind: "spawnpoints per profession",
                                len: next_len,
                                max: MAX_SPAWNPOINTS_PER_PROFESSION,
                            });
                        }
                        merged.extend(part);
                        if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Comma)) {
                            let _ = self.next();
                        }
                    }
                    Err(FormatError::LuaSyntax {
                        line: ident_line,
                        message: "unterminated mergeTable(...) call".to_owned(),
                    })
                } else {
                    self.locals
                        .get(&name)
                        .cloned()
                        .ok_or_else(|| FormatError::LuaSyntax {
                            line: ident_line,
                            message: format!("unknown local spawnpoint group '{name}'"),
                        })
                }
            }
            other => Err(FormatError::LuaSyntax {
                line: other.map_or(line, |t| t.line),
                message: "expected spawnpoint table, local reference, or mergeTable(...)"
                    .to_owned(),
            }),
        }
    }

    fn parse_point_array(&mut self) -> Result<Vec<SpawnPoint>, FormatError> {
        self.expect_kind(&TokenKind::LBrace)?;
        let mut points = Vec::new();

        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBrace {
                let _ = self.next();
                return Ok(points);
            }
            if points.len() >= MAX_SPAWNPOINTS_PER_PROFESSION {
                return Err(FormatError::LimitExceeded {
                    kind: "spawnpoints per profession",
                    len: points.len() + 1,
                    max: MAX_SPAWNPOINTS_PER_PROFESSION,
                });
            }
            points.push(self.parse_single_point()?);
            if matches!(
                self.peek().map(|t| &t.kind),
                Some(TokenKind::Comma | TokenKind::Semicolon)
            ) {
                let _ = self.next();
            }
        }

        Err(FormatError::LuaSyntax {
            line: self.current_line(),
            message: "unterminated spawnpoint list".to_owned(),
        })
    }

    fn parse_single_point(&mut self) -> Result<SpawnPoint, FormatError> {
        let start_line = self.current_line();
        self.expect_kind(&TokenKind::LBrace)?;
        let mut world_x = 0i32;
        let mut world_y = 0i32;
        let mut pos_x: Option<i32> = None;
        let mut pos_y: Option<i32> = None;
        let mut pos_z: i8 = 0;

        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBrace {
                let _ = self.next();
                let x = pos_x.ok_or_else(|| FormatError::LuaSyntax {
                    line: start_line,
                    message: "spawnpoint entry missing posX".to_owned(),
                })?;
                let y = pos_y.ok_or_else(|| FormatError::LuaSyntax {
                    line: start_line,
                    message: "spawnpoint entry missing posY".to_owned(),
                })?;
                return Ok(SpawnPoint {
                    world_x,
                    world_y,
                    pos_x: x,
                    pos_y: y,
                    pos_z,
                });
            }

            let field = self.parse_table_key()?;
            let field_line = self.current_line();
            self.expect_kind(&TokenKind::Equals)?;
            let value = match self.next() {
                Some(Token {
                    kind: TokenKind::Int(v),
                    ..
                }) => *v,
                other => {
                    return Err(FormatError::LuaSyntax {
                        line: other.map_or(field_line, |t| t.line),
                        message: format!("expected integer value for '{field}'"),
                    });
                }
            };

            match field.as_str() {
                "worldX" => world_x = value,
                "worldY" => world_y = value,
                "posX" => pos_x = Some(value),
                "posY" => pos_y = Some(value),
                "posZ" => {
                    let z = i8::try_from(value)
                        .ok()
                        .filter(|&level| SquareCoord::is_valid_z(level))
                        .ok_or_else(|| FormatError::LuaSyntax {
                            line: field_line,
                            message: format!("posZ value {value} out of valid range -32..=31"),
                        })?;
                    pos_z = z;
                }
                _ => {}
            }

            if matches!(
                self.peek().map(|t| &t.kind),
                Some(TokenKind::Comma | TokenKind::Semicolon)
            ) {
                let _ = self.next();
            }
        }

        Err(FormatError::LuaSyntax {
            line: start_line,
            message: "unterminated spawnpoint entry".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_b42_local_and_merge_table_spawnpoints() {
        let lua = r#"
-- Build 42.23 style spawnpoints
function SpawnPoints()
    local poor = {
        { posX = 10695, posY = 9383, posZ = 0 },
        { posX = 10819, posY = 9437, posZ = 1 },
    }
    local rich = {
        { posX = 10715, posY = 9532, posZ = 0 },
    }
    --[[ multi-line
         block comment ]]
    return {
        unemployed = poor,
        chef = mergeTable(poor, rich),
        repairman = poor,
        repairman = rich, -- duplicate key matches vanilla Muldraugh
        ["all"] = {
            { worldX = 41, worldY = 36, posX = 199, posY = 167, posZ = -1 },
        },
    }
end
"#;
        let parsed = parse_spawnpoints_lua(lua).unwrap();
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed["unemployed"].len(), 2);
        assert_eq!(
            parsed["unemployed"][0].to_world_pos(),
            WorldPos {
                x: 10695.5,
                y: 9383.5,
                z: 0,
            }
        );
        assert_eq!(parsed["chef"].len(), 3);
        assert_eq!(parsed["repairman"].len(), 1);
        assert_eq!(
            parsed["all"][0].to_world_pos(),
            WorldPos {
                x: (41 * CELL_SIZE_SQUARES + 199) as f32 + 0.5,
                y: (36 * CELL_SIZE_SQUARES + 167) as f32 + 0.5,
                z: -1,
            }
        );
    }

    #[test]
    fn rejects_invalid_spawnpoints_lua() {
        assert!(matches!(
            parse_spawnpoints_lua("function SpawnPoints() return { unemployed = missing } end"),
            Err(FormatError::LuaSyntax { .. })
        ));
        assert!(matches!(
            parse_spawnpoints_lua(
                "function SpawnPoints() return { unemployed = { { posX = 1, posY = 2, posZ = 99 } } } end"
            ),
            Err(FormatError::LuaSyntax { .. })
        ));
        assert!(matches!(
            parse_spawnpoints_lua(
                "function SpawnPoints() return { unemployed = { { posX = 1 } } } end"
            ),
            Err(FormatError::LuaSyntax { .. })
        ));
    }

    #[test]
    fn loads_canonical_four_vanilla_regions_from_game_dir() {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_regions_{}_{}",
            std::process::id(),
            unique
        ));
        let maps = root.join("media").join("maps");

        for (idx, town) in VANILLA_MAP_REGIONS.iter().enumerate() {
            let dir = maps.join(town);
            fs::create_dir_all(&dir).unwrap();
            let pos_x = 5000 + (idx as i32) * 1000;
            let lua = format!(
                "function SpawnPoints()\n  return {{\n    unemployed = {{ {{ posX = {pos_x}, posY = 9000, posZ = 0 }} }},\n  }}\nend\n"
            );
            fs::write(dir.join("spawnpoints.lua"), lua).unwrap();
        }

        let loaded = load_vanilla_regions(&root).unwrap();
        assert_eq!(loaded.len(), 4);
        let names: Vec<&str> = loaded.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, VANILLA_MAP_REGIONS.to_vec());
        for region in &loaded {
            assert_eq!(region.name, region.folder);
            assert_eq!(region.spawnpoints["unemployed"].len(), 1);
        }

        // Also works when media/ is passed directly.
        let loaded_direct = load_vanilla_regions(&root.join("media")).unwrap();
        assert_eq!(loaded_direct, loaded);

        // Missing directory fails cleanly.
        assert!(load_vanilla_regions(&root.join("nonexistent")).is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
