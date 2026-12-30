//! Clean-room parser for Project Zomboid `media/scripts/**/*.txt` block syntax.

use std::collections::BTreeMap;

use crate::error::FormatError;

/// Maximum allowed block nesting depth (including the enclosing `module`).
pub const MAX_BLOCK_DEPTH: usize = 16;

/// Maximum allowed input script size in bytes (16 MiB).
pub const MAX_SCRIPT_BYTES: usize = 16 * 1024 * 1024;

/// Parsed top-level script file containing zero or more `module` blocks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptFile {
    pub modules: Vec<ScriptModule>,
}

/// One `module <name> { ... }` declaration inside a script file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptModule {
    pub name: String,
    pub blocks: Vec<ScriptBlock>,
}

/// A named or anonymous block inside a module (e.g. `item Axe { ... }`, `imports { Base }`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptBlock {
    pub kind: String,
    pub name: String,
    pub properties: BTreeMap<String, String>,
    pub flags: Vec<String>,
    pub children: Vec<ScriptBlock>,
}

/// Parses a Project Zomboid script file into a structured AST with bounded depth and size.
pub fn parse_script(input: &str) -> Result<ScriptFile, FormatError> {
    Parser::from_bounded(input)?.parse_file()
}

#[derive(Debug, Clone)]
pub(crate) enum OrderedStmt {
    Property { key: String, value: String },
    Block(OrderedBlock),
}

#[derive(Debug, Clone)]
pub(crate) struct OrderedBlock {
    pub kind: String,
    pub name: String,
    pub stmts: Vec<OrderedStmt>,
}

/// Parses a script while preserving duplicate keys and exact statement order inside each block.
pub(crate) fn parse_ordered_script(input: &str) -> Result<Vec<OrderedBlock>, FormatError> {
    Parser::from_bounded(input)?.parse_ordered_file()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    OpenBrace,
    CloseBrace,
    Comma,
    Newline,
    Eof,
}

struct RawEntry {
    line: usize,
    text: String,
    first_eq: Option<usize>,
    stop: StopReason,
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Parser<'a> {
    fn from_bounded(input: &'a str) -> Result<Self, FormatError> {
        if input.len() > MAX_SCRIPT_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "script input bytes",
                len: input.len(),
                max: MAX_SCRIPT_BYTES,
            });
        }
        let trimmed_bom = input.strip_prefix('\u{feff}').unwrap_or(input);
        Ok(Self::new(trimmed_bom))
    }

    const fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.pos
            .checked_add(offset)
            .and_then(|idx| self.bytes.get(idx).copied())
    }

    fn next_char(&mut self) -> Option<char> {
        let rest = self.src.get(self.pos..)?;
        let ch = rest.chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
        }
        Some(ch)
    }

    fn skip_line_comment(&mut self) {
        self.pos += 2;
        while let Some(b) = self.peek_byte() {
            if b == b'\n' {
                break;
            }
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) -> Result<(), FormatError> {
        let start_line = self.line;
        self.pos += 2;
        while self.pos < self.bytes.len() {
            if self.peek_byte() == Some(b'*') && self.peek_byte_at(1) == Some(b'/') {
                self.pos += 2;
                return Ok(());
            }
            if self.peek_byte() == Some(b'\n') {
                self.line += 1;
            }
            self.pos += 1;
        }
        Err(FormatError::ScriptSyntax {
            line: start_line,
            message: "unterminated block comment".to_owned(),
        })
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), FormatError> {
        loop {
            match self.peek_byte() {
                Some(b' ' | b'\t' | b'\r') => {
                    self.pos += 1;
                }
                Some(b'\n') => {
                    self.pos += 1;
                    self.line += 1;
                }
                Some(b'/') if self.peek_byte_at(1) == Some(b'/') => {
                    self.skip_line_comment();
                }
                Some(b'/') if self.peek_byte_at(1) == Some(b'*') => {
                    self.skip_block_comment()?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn read_entry(&mut self) -> Result<RawEntry, FormatError> {
        let entry_line = self.line;
        let mut text = String::new();
        let mut first_eq = None;
        let mut in_quotes = false;
        let mut quote_line = entry_line;

        loop {
            let Some(b) = self.peek_byte() else {
                if in_quotes {
                    return Err(FormatError::ScriptSyntax {
                        line: quote_line,
                        message: "unterminated string literal".to_owned(),
                    });
                }
                return Ok(RawEntry {
                    line: entry_line,
                    text,
                    first_eq,
                    stop: StopReason::Eof,
                });
            };

            if in_quotes {
                match b {
                    b'\\' => {
                        self.pos += 1;
                        text.push('\\');
                        if let Some(escaped) = self.next_char() {
                            text.push(escaped);
                        } else {
                            return Err(FormatError::ScriptSyntax {
                                line: quote_line,
                                message: "unterminated string literal".to_owned(),
                            });
                        }
                    }
                    b'"' => {
                        self.pos += 1;
                        text.push('"');
                        in_quotes = false;
                    }
                    _ => {
                        if let Some(ch) = self.next_char() {
                            text.push(ch);
                        }
                    }
                }
                continue;
            }

            match b {
                b'"' => {
                    quote_line = self.line;
                    self.pos += 1;
                    text.push('"');
                    in_quotes = true;
                }
                b'/' if self.peek_byte_at(1) == Some(b'/') => {
                    self.skip_line_comment();
                }
                b'/' if self.peek_byte_at(1) == Some(b'*') => {
                    self.skip_block_comment()?;
                    if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                        text.push(' ');
                    }
                }
                b'{' => {
                    self.pos += 1;
                    return Ok(RawEntry {
                        line: entry_line,
                        text,
                        first_eq,
                        stop: StopReason::OpenBrace,
                    });
                }
                b'}' => {
                    self.pos += 1;
                    return Ok(RawEntry {
                        line: entry_line,
                        text,
                        first_eq,
                        stop: StopReason::CloseBrace,
                    });
                }
                b',' => {
                    self.pos += 1;
                    return Ok(RawEntry {
                        line: entry_line,
                        text,
                        first_eq,
                        stop: StopReason::Comma,
                    });
                }
                b'\n' => {
                    self.pos += 1;
                    self.line += 1;
                    return Ok(RawEntry {
                        line: entry_line,
                        text,
                        first_eq,
                        stop: StopReason::Newline,
                    });
                }
                b'\r' => {
                    self.pos += 1;
                }
                b'=' => {
                    if first_eq.is_none() {
                        first_eq = Some(text.len());
                    }
                    self.pos += 1;
                    text.push('=');
                }
                _ => {
                    if let Some(ch) = self.next_char() {
                        text.push(ch);
                    }
                }
            }
        }
    }

    fn expect_header_open_brace(
        &mut self,
        entry: &RawEntry,
        header: &str,
        expected_label: &str,
        eq_label: &str,
    ) -> Result<usize, FormatError> {
        let open_line = match entry.stop {
            StopReason::OpenBrace => self.line,
            StopReason::Newline => {
                self.skip_ws_and_comments()?;
                if self.peek_byte() == Some(b'{') {
                    let line = self.line;
                    self.pos += 1;
                    line
                } else {
                    return Err(FormatError::ScriptSyntax {
                        line: entry.line,
                        message: format!("expected '{{' after {expected_label} '{header}'"),
                    });
                }
            }
            StopReason::CloseBrace | StopReason::Comma | StopReason::Eof => {
                return Err(FormatError::ScriptSyntax {
                    line: entry.line,
                    message: format!("expected '{{' after {expected_label} '{header}'"),
                });
            }
        };

        if entry.first_eq.is_some() {
            return Err(FormatError::ScriptSyntax {
                line: entry.line,
                message: format!("unexpected '=' in {eq_label}"),
            });
        }

        Ok(open_line)
    }

    fn parse_file(&mut self) -> Result<ScriptFile, FormatError> {
        let mut modules = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            match self.peek_byte() {
                None => break,
                Some(b'}') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "unexpected '}' at top level".to_owned(),
                    });
                }
                Some(b',') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "unexpected ',' at top level".to_owned(),
                    });
                }
                Some(b'{') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "missing module header before '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let entry = self.read_entry()?;
                    let header = entry.text.trim();
                    let open_line = self.expect_header_open_brace(
                        &entry,
                        header,
                        "top-level header",
                        "top-level module header",
                    )?;

                    let (kind, name) = split_block_header(header, entry.line)?;
                    if !kind.eq_ignore_ascii_case("module") {
                        return Err(FormatError::ScriptSyntax {
                            line: entry.line,
                            message: format!("expected top-level 'module' block, found '{kind}'"),
                        });
                    }
                    if name.is_empty() {
                        return Err(FormatError::ScriptSyntax {
                            line: entry.line,
                            message: "missing module name".to_owned(),
                        });
                    }

                    let blocks = self.parse_module_body(open_line, 1)?;
                    modules.push(ScriptModule { name, blocks });
                }
            }
        }
        Ok(ScriptFile { modules })
    }

    fn parse_module_body(
        &mut self,
        open_line: usize,
        depth: usize,
    ) -> Result<Vec<ScriptBlock>, FormatError> {
        check_depth(depth)?;
        let mut blocks = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            match self.peek_byte() {
                None => {
                    return Err(FormatError::ScriptSyntax {
                        line: open_line,
                        message: "unclosed module block '{'".to_owned(),
                    });
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(blocks);
                }
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'{') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "missing block header before '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let entry = self.read_entry()?;
                    let header = entry.text.trim();
                    if header.is_empty() {
                        if entry.stop == StopReason::CloseBrace {
                            return Ok(blocks);
                        }
                        if entry.stop == StopReason::OpenBrace {
                            return Err(FormatError::ScriptSyntax {
                                line: entry.line,
                                message: "missing block header before '{'".to_owned(),
                            });
                        }
                        continue;
                    }

                    let child_open_line = self.expect_header_open_brace(
                        &entry,
                        header,
                        "block header",
                        "block header",
                    )?;

                    let (kind, name) = split_block_header(header, entry.line)?;
                    let child = self.parse_block(kind, name, child_open_line, depth + 1)?;
                    blocks.push(child);
                }
            }
        }
    }

    fn parse_block(
        &mut self,
        kind: String,
        name: String,
        open_line: usize,
        depth: usize,
    ) -> Result<ScriptBlock, FormatError> {
        check_depth(depth)?;
        let mut block = ScriptBlock {
            kind,
            name,
            properties: BTreeMap::new(),
            flags: Vec::new(),
            children: Vec::new(),
        };

        loop {
            self.skip_ws_and_comments()?;
            match self.peek_byte() {
                None => {
                    return Err(FormatError::ScriptSyntax {
                        line: open_line,
                        message: "unclosed block '{'".to_owned(),
                    });
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(block);
                }
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'{') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "missing block header before '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let entry = self.read_entry()?;
                    let trimmed = entry.text.trim();

                    if trimmed.is_empty() {
                        match entry.stop {
                            StopReason::CloseBrace => return Ok(block),
                            StopReason::OpenBrace => {
                                return Err(FormatError::ScriptSyntax {
                                    line: entry.line,
                                    message: "missing block header before '{'".to_owned(),
                                });
                            }
                            StopReason::Comma | StopReason::Newline | StopReason::Eof => continue,
                        }
                    }

                    if entry.stop == StopReason::OpenBrace {
                        if entry.first_eq.is_some() {
                            return Err(FormatError::ScriptSyntax {
                                line: entry.line,
                                message: "unexpected '{' in property value".to_owned(),
                            });
                        }
                        let (child_kind, child_name) = split_block_header(trimmed, entry.line)?;
                        let child =
                            self.parse_block(child_kind, child_name, self.line, depth + 1)?;
                        block.children.push(child);
                        continue;
                    }

                    if entry.stop == StopReason::Newline && entry.first_eq.is_none() {
                        self.skip_ws_and_comments()?;
                        if self.peek_byte() == Some(b'{') {
                            let child_open_line = self.line;
                            self.pos += 1;
                            let (child_kind, child_name) = split_block_header(trimmed, entry.line)?;
                            let child = self.parse_block(
                                child_kind,
                                child_name,
                                child_open_line,
                                depth + 1,
                            )?;
                            block.children.push(child);
                            continue;
                        }
                    }

                    if let Some(eq_idx) = entry.first_eq {
                        let raw_key = entry.text.get(..eq_idx).unwrap_or("").trim();
                        if raw_key.is_empty() {
                            return Err(FormatError::ScriptSyntax {
                                line: entry.line,
                                message: "empty property key before '='".to_owned(),
                            });
                        }
                        let raw_val = entry.text.get(eq_idx + 1..).unwrap_or("").trim();
                        let value = unquote_if_wrapped(raw_val);
                        block.properties.insert(raw_key.to_owned(), value);
                    } else {
                        block.flags.push(unquote_if_wrapped(trimmed));
                    }

                    if entry.stop == StopReason::CloseBrace {
                        return Ok(block);
                    }
                }
            }
        }
    }

    fn parse_ordered_file(&mut self) -> Result<Vec<OrderedBlock>, FormatError> {
        let mut modules = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            match self.peek_byte() {
                None => break,
                Some(b'}') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "unexpected '}' at top level".to_owned(),
                    });
                }
                Some(b',') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "unexpected ',' at top level".to_owned(),
                    });
                }
                Some(b'{') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "missing module header before '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let entry = self.read_entry()?;
                    let header = entry.text.trim();
                    let open_line = self.expect_header_open_brace(
                        &entry,
                        header,
                        "top-level header",
                        "top-level module header",
                    )?;
                    let (kind, name) = split_block_header(header, entry.line)?;
                    if !kind.eq_ignore_ascii_case("module") {
                        return Err(FormatError::ScriptSyntax {
                            line: entry.line,
                            message: format!("expected top-level 'module' block, found '{kind}'"),
                        });
                    }
                    if name.is_empty() {
                        return Err(FormatError::ScriptSyntax {
                            line: entry.line,
                            message: "missing module name".to_owned(),
                        });
                    }
                    let module = self.parse_ordered_block(kind, name, open_line, 1)?;
                    modules.push(module);
                }
            }
        }
        Ok(modules)
    }

    fn parse_ordered_block(
        &mut self,
        kind: String,
        name: String,
        open_line: usize,
        depth: usize,
    ) -> Result<OrderedBlock, FormatError> {
        check_depth(depth)?;
        let mut stmts = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            match self.peek_byte() {
                None => {
                    return Err(FormatError::ScriptSyntax {
                        line: open_line,
                        message: "unclosed block '{'".to_owned(),
                    });
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(OrderedBlock { kind, name, stmts });
                }
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'{') => {
                    return Err(FormatError::ScriptSyntax {
                        line: self.line,
                        message: "missing block header before '{'".to_owned(),
                    });
                }
                Some(_) => {
                    let entry = self.read_entry()?;
                    let trimmed = entry.text.trim();
                    if trimmed.is_empty() {
                        match entry.stop {
                            StopReason::CloseBrace => {
                                return Ok(OrderedBlock { kind, name, stmts });
                            }
                            StopReason::OpenBrace => {
                                return Err(FormatError::ScriptSyntax {
                                    line: entry.line,
                                    message: "missing block header before '{'".to_owned(),
                                });
                            }
                            StopReason::Comma | StopReason::Newline | StopReason::Eof => continue,
                        }
                    }

                    if entry.stop == StopReason::OpenBrace {
                        if entry.first_eq.is_some() {
                            return Err(FormatError::ScriptSyntax {
                                line: entry.line,
                                message: "unexpected '{' in property value".to_owned(),
                            });
                        }
                        let (child_kind, child_name) = split_block_header(trimmed, entry.line)?;
                        let child =
                            self.parse_ordered_block(child_kind, child_name, self.line, depth + 1)?;
                        stmts.push(OrderedStmt::Block(child));
                        continue;
                    }

                    if entry.stop == StopReason::Newline && entry.first_eq.is_none() {
                        self.skip_ws_and_comments()?;
                        if self.peek_byte() == Some(b'{') {
                            let child_open_line = self.line;
                            self.pos += 1;
                            let (child_kind, child_name) = split_block_header(trimmed, entry.line)?;
                            let child = self.parse_ordered_block(
                                child_kind,
                                child_name,
                                child_open_line,
                                depth + 1,
                            )?;
                            stmts.push(OrderedStmt::Block(child));
                            continue;
                        }
                    }

                    if let Some(eq_idx) = entry.first_eq {
                        let raw_key = entry.text.get(..eq_idx).unwrap_or("").trim();
                        if raw_key.is_empty() {
                            return Err(FormatError::ScriptSyntax {
                                line: entry.line,
                                message: "empty property key before '='".to_owned(),
                            });
                        }
                        let raw_val = entry.text.get(eq_idx + 1..).unwrap_or("").trim();
                        let value = unquote_if_wrapped(raw_val);
                        stmts.push(OrderedStmt::Property {
                            key: raw_key.to_owned(),
                            value,
                        });
                    }

                    if entry.stop == StopReason::CloseBrace {
                        return Ok(OrderedBlock { kind, name, stmts });
                    }
                }
            }
        }
    }
}

fn check_depth(depth: usize) -> Result<(), FormatError> {
    if depth > MAX_BLOCK_DEPTH {
        return Err(FormatError::LimitExceeded {
            kind: "script block depth",
            len: depth,
            max: MAX_BLOCK_DEPTH,
        });
    }
    Ok(())
}

pub(crate) fn split_block_header(
    header: &str,
    line: usize,
) -> Result<(String, String), FormatError> {
    let trimmed = header.trim();
    if trimmed.is_empty() {
        return Err(FormatError::ScriptSyntax {
            line,
            message: "empty block header".to_owned(),
        });
    }
    if let Some(split_idx) = trimmed.find(char::is_whitespace) {
        let kind = trimmed.get(..split_idx).unwrap_or("").trim();
        let name = trimmed.get(split_idx..).unwrap_or("").trim();
        Ok((kind.to_owned(), unquote_if_wrapped(name)))
    } else {
        Ok((trimmed.to_owned(), String::new()))
    }
}

/// Unquotes a single outer `"..."` literal while leaving composite values intact.
pub(crate) fn unquote_if_wrapped(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes.first() != Some(&b'"') || bytes.last() != Some(&b'"') {
        return raw.to_owned();
    }

    // Verify the opening quote matches the very last quote rather than closing earlier.
    let mut out = String::with_capacity(raw.len().saturating_sub(2));
    let mut chars = raw.get(1..).unwrap_or("").chars();
    let mut escaped = false;
    let mut closed = false;
    while let Some(ch) = chars.next() {
        if escaped {
            match ch {
                '"' | '\\' => out.push(ch),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            closed = chars.as_str().is_empty();
            if !closed {
                return raw.to_owned();
            }
            break;
        } else {
            out.push(ch);
        }
    }

    if closed { out } else { raw.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_nested_blocks_flags_and_imports() {
        let src = r#"
// Leading line comment
/* Multi-line
   header comment */
module Base
{
    imports
    {
        Base
        ExtraMod
    }

    item Axe
    {
        DisplayName = "Fire, Axe",
        Weight = 3.0, /* inline block comment */
        Tags = Heavy;ChopTree,
        AlwaysWelcomeGift
        component SpriteConfig
        {
            face N
            {
                row = wall_01,
            }
        }
    }
}
"#;

        let parsed = parse_script(src).unwrap();
        assert_eq!(parsed.modules.len(), 1);
        let module = &parsed.modules[0];
        assert_eq!(module.name, "Base");
        assert_eq!(module.blocks.len(), 2);

        let imports = &module.blocks[0];
        assert_eq!(imports.kind, "imports");
        assert_eq!(imports.name, "");
        assert_eq!(imports.flags, vec!["Base", "ExtraMod"]);

        let axe = &module.blocks[1];
        assert_eq!(axe.kind, "item");
        assert_eq!(axe.name, "Axe");
        assert_eq!(
            axe.properties.get("DisplayName").map(String::as_str),
            Some("Fire, Axe")
        );
        assert_eq!(
            axe.properties.get("Weight").map(String::as_str),
            Some("3.0")
        );
        assert_eq!(
            axe.properties.get("Tags").map(String::as_str),
            Some("Heavy;ChopTree")
        );
        assert_eq!(axe.flags, vec!["AlwaysWelcomeGift"]);
        assert_eq!(axe.children.len(), 1);
        assert_eq!(axe.children[0].kind, "component");
        assert_eq!(axe.children[0].name, "SpriteConfig");
        assert_eq!(axe.children[0].children.len(), 1);
        assert_eq!(axe.children[0].children[0].kind, "face");
        assert_eq!(axe.children[0].children[0].name, "N");
        assert_eq!(
            axe.children[0].children[0]
                .properties
                .get("row")
                .map(String::as_str),
            Some("wall_01")
        );
    }

    #[test]
    fn parses_inline_comma_separated_and_trailing_comma_entries() {
        let src = "module Base { item Hammer { DisplayName = Hammer, Weight = 1.5, Metal, } }";
        let parsed = parse_script(src).unwrap();
        let hammer = &parsed.modules[0].blocks[0];
        assert_eq!(hammer.name, "Hammer");
        assert_eq!(hammer.properties["DisplayName"], "Hammer");
        assert_eq!(hammer.properties["Weight"], "1.5");
        assert_eq!(hammer.flags, vec!["Metal"]);
    }

    #[test]
    fn rejects_excessive_block_nesting() {
        let mut src = String::from("module Base {\n");
        for i in 0..=MAX_BLOCK_DEPTH {
            src.push_str(&format!("b{i} {{\n"));
        }
        for _ in 0..=MAX_BLOCK_DEPTH {
            src.push_str("}\n");
        }
        src.push_str("}\n");

        let err = parse_script(&src).unwrap_err();
        assert!(matches!(
            err,
            FormatError::LimitExceeded {
                kind: "script block depth",
                max: MAX_BLOCK_DEPTH,
                ..
            }
        ));
    }

    #[test]
    fn reports_accurate_line_number_on_syntax_error() {
        let src =
            "module Base {\n    item Bad {\n        Weight = 1.0,\n        = no_key,\n    }\n}\n";
        let err = parse_script(src).unwrap_err();
        match err {
            FormatError::ScriptSyntax { line, message } => {
                assert_eq!(line, 4);
                assert!(message.contains("empty property key"));
            }
            other => panic!("expected ScriptSyntax, got {other:?}"),
        }
    }

    #[test]
    fn reports_unterminated_block_comment_line() {
        let src = "module Base {\n/* never closed\nitem Axe {}\n}\n";
        let err = parse_script(src).unwrap_err();
        assert!(matches!(err, FormatError::ScriptSyntax { line: 2, .. }));
    }

    #[test]
    fn rejects_oversized_script_input() {
        let huge = " ".repeat(MAX_SCRIPT_BYTES + 1);
        let err = parse_script(&huge).unwrap_err();
        assert!(matches!(
            err,
            FormatError::LimitExceeded {
                kind: "script input bytes",
                max: MAX_SCRIPT_BYTES,
                ..
            }
        ));
    }
}
