//! Clean-room Build 42.23.0 parser for `media/radio/RadioData.xml` and dynamic AEBS channels.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::FormatError;

/// Maximum accepted byte size for `RadioData.xml` (16 MiB).
const MAX_RADIO_XML_BYTES: usize = 16 * 1024 * 1024;
/// Maximum accepted byte size for `ISDynamicRadio.lua` (1 MiB).
const MAX_DYNAMIC_RADIO_LUA_BYTES: usize = 1024 * 1024;
/// Maximum XML nesting depth accepted while scanning `RadioData.xml`.
const MAX_XML_DEPTH: usize = 32;
/// Maximum attributes accepted on one XML opening tag.
const MAX_XML_ATTRS: usize = 64;
/// Maximum channels accepted in one catalog.
const MAX_RADIO_CHANNELS: usize = 1_024;
/// Maximum broadcasts accepted per channel or advert script.
const MAX_BROADCASTS_PER_CONTAINER: usize = 8_192;
/// Maximum dialogue lines accepted inside one broadcast.
const MAX_LINES_PER_BROADCAST: usize = 2_048;

/// Canonical Build 42.23.0 Automated Emergency Broadcast System (AEBS) channel UUID.
pub const AEBS_CHANNEL_UUID: &str = "EMRG-711984";

/// Mood and status code prefixes that are not skill XP grants.
const NON_XP_CODE_PREFIXES: &[&str] = &[
    "BOR", "UHP", "STS", "FEA", "PAN", "ANG", "FAT", "END", "HNG", "THR",
];

/// One broadcast line entry inside a [`RadioBroadcastDef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioLineDef {
    pub id: String,
    pub color_rgb: [u8; 3],
    pub codes: Vec<String>,
}

/// One scheduled broadcast or advert segment parsed from `RadioData.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioBroadcastDef {
    pub id: String,
    pub script_name: String,
    pub day: u32,
    pub start_stamp: i64,
    pub end_stamp: i64,
    pub lines: Vec<RadioLineDef>,
    pub xp_codes: Vec<String>,
}

/// One TV, FM radio, amateur, military, or dynamic emergency channel definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioChannelDef {
    pub id: String,
    pub name: String,
    pub frequency: u32,
    pub frequency_max: Option<u32>,
    pub category: String,
    pub uuid: String,
    pub start_script: Option<String>,
    pub broadcasts: Vec<RadioBroadcastDef>,
}

/// Parsed Build 42.23.0 Radio/TV channel, broadcast, advert, and AEBS catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadioCatalog {
    channels: Vec<RadioChannelDef>,
    adverts: BTreeMap<String, Vec<RadioBroadcastDef>>,
}

impl RadioCatalog {
    /// Parses a `RadioData.xml` document into a bounded [`RadioCatalog`].
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds size or count limits, has malformed or
    /// truncated XML, has an unexpected root tag, or contains invalid numeric attributes.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-12 Radio/TV XML parser awaiting server hookup
    pub fn parse_radio_data_xml(input: &str) -> Result<Self, FormatError> {
        if input.len() > MAX_RADIO_XML_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "RadioData.xml bytes",
                len: input.len(),
                max: MAX_RADIO_XML_BYTES,
            });
        }
        let mut scanner = RadioXmlScanner::new(input);
        scanner.parse_document()
    }

    /// Parses dynamic channel definitions (such as AEBS) from `ISDynamicRadio.lua` and merges
    /// them into this catalog without duplicating existing channel UUIDs.
    ///
    /// Returns the number of new channels added.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_DYNAMIC_RADIO_LUA_BYTES`], contains
    /// malformed dynamic channel syntax, or exceeds channel count limits.
    // korsai-ignore[pub-without-workspace-user]: public Sprint-12 AEBS dynamic channel parser awaiting server hookup
    pub fn ingest_dynamic_radio_lua(&mut self, input: &str) -> Result<usize, FormatError> {
        if input.len() > MAX_DYNAMIC_RADIO_LUA_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "ISDynamicRadio.lua bytes",
                len: input.len(),
                max: MAX_DYNAMIC_RADIO_LUA_BYTES,
            });
        }
        let parsed = parse_dynamic_radio_channels(input)?;
        let mut added = 0usize;
        for ch in parsed {
            if self
                .channels
                .iter()
                .any(|existing| existing.uuid.eq_ignore_ascii_case(&ch.uuid))
            {
                continue;
            }
            if self.channels.len() >= MAX_RADIO_CHANNELS {
                return Err(FormatError::LimitExceeded {
                    kind: "radio channels",
                    len: self.channels.len() + 1,
                    max: MAX_RADIO_CHANNELS,
                });
            }
            self.channels.push(ch);
            added = added.saturating_add(1);
        }
        Ok(added)
    }

    /// Loads `<game_dir>/media/radio/RadioData.xml` and, when present, merges dynamic emergency
    /// channels from `<game_dir>/media/lua/server/radio/ISDynamicRadio.lua`.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `RadioData.xml` cannot be read or either source fails parsing.
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV catalog loader awaiting server hookup
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let radio_xml_path = game_dir.join("media").join("radio").join("RadioData.xml");
        let xml_meta = fs::metadata(&radio_xml_path)?;
        if xml_meta.len() > MAX_RADIO_XML_BYTES as u64 {
            return Err(FormatError::LimitExceeded {
                kind: "RadioData.xml bytes",
                len: usize::try_from(xml_meta.len()).unwrap_or(usize::MAX),
                max: MAX_RADIO_XML_BYTES,
            });
        }
        let xml_bytes = fs::read(&radio_xml_path)?;
        let xml_str = std::str::from_utf8(&xml_bytes).map_err(|_| FormatError::InvalidUtf8 {
            context: "RadioData.xml",
        })?;
        let mut catalog = Self::parse_radio_data_xml(xml_str)?;

        let dynamic_lua_path = game_dir
            .join("media")
            .join("lua")
            .join("server")
            .join("radio")
            .join("ISDynamicRadio.lua");
        if let Ok(lua_meta) = fs::metadata(&dynamic_lua_path)
            && lua_meta.is_file()
        {
            if lua_meta.len() > MAX_DYNAMIC_RADIO_LUA_BYTES as u64 {
                return Err(FormatError::LimitExceeded {
                    kind: "ISDynamicRadio.lua bytes",
                    len: usize::try_from(lua_meta.len()).unwrap_or(usize::MAX),
                    max: MAX_DYNAMIC_RADIO_LUA_BYTES,
                });
            }
            let lua_bytes = fs::read(&dynamic_lua_path)?;
            let lua_str =
                std::str::from_utf8(&lua_bytes).map_err(|_| FormatError::InvalidUtf8 {
                    context: "ISDynamicRadio.lua",
                })?;
            catalog.ingest_dynamic_radio_lua(lua_str)?;
        }

        Ok(catalog)
    }

    /// Returns all channels in declaration order.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV channel accessor awaiting server hookup
    pub fn channels(&self) -> &[RadioChannelDef] {
        &self.channels
    }

    /// Looks up a channel by UUID (case-insensitive).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV channel lookup awaiting server hookup
    pub fn channel_by_uuid(&self, uuid: &str) -> Option<&RadioChannelDef> {
        self.channels
            .iter()
            .find(|ch| ch.uuid.eq_ignore_ascii_case(uuid))
    }

    /// Looks up a channel by display name (case-insensitive).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV channel lookup awaiting server hookup
    pub fn channel_by_name(&self, name: &str) -> Option<&RadioChannelDef> {
        self.channels
            .iter()
            .find(|ch| ch.name.eq_ignore_ascii_case(name))
    }

    /// Looks up a channel matching an exact static frequency or covering a dynamic frequency range.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV tuner lookup awaiting server hookup
    pub fn channel_by_frequency(&self, frequency: u32) -> Option<&RadioChannelDef> {
        self.channels.iter().find(|ch| match ch.frequency_max {
            Some(max) => frequency >= ch.frequency && frequency <= max,
            None => ch.frequency == frequency,
        })
    }

    /// Returns the Automated Emergency Broadcast System (AEBS) channel when present.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 AEBS weather channel accessor awaiting server hookup
    pub fn aebs_channel(&self) -> Option<&RadioChannelDef> {
        self.channels.iter().find(|ch| {
            ch.uuid.eq_ignore_ascii_case(AEBS_CHANNEL_UUID)
                || ch.category.eq_ignore_ascii_case("Emergency")
        })
    }

    /// Returns parsed `<Adverts>` broadcast segments keyed by advert script name (`"Tv"`, `"Radio"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV advert accessor awaiting server hookup
    pub fn adverts(&self) -> &BTreeMap<String, Vec<RadioBroadcastDef>> {
        &self.adverts
    }

    /// Returns the number of channels in the catalog.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV catalog diagnostics accessor
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// Returns `true` when the catalog contains no channels.
    #[must_use]
    // korsai-ignore[unwired-code]: public Sprint-12 Radio/TV catalog diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Bounded single-pass streaming XML scanner for RadioData.xml
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContainerMode {
    None,
    Adverts,
    Channels,
}

struct RadioXmlScanner<'a> {
    src: &'a str,
    pos: usize,
    stack: Vec<String>,
    saw_root: bool,
    mode: ContainerMode,
    current_channel: Option<RadioChannelDef>,
    current_script_name: Option<String>,
    current_broadcast: Option<RadioBroadcastDef>,
    channels: Vec<RadioChannelDef>,
    adverts: BTreeMap<String, Vec<RadioBroadcastDef>>,
}

impl<'a> RadioXmlScanner<'a> {
    fn new(input: &'a str) -> Self {
        let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            src: stripped,
            pos: 0,
            stack: Vec::new(),
            saw_root: false,
            mode: ContainerMode::None,
            current_channel: None,
            current_script_name: None,
            current_broadcast: None,
            channels: Vec::new(),
            adverts: BTreeMap::new(),
        }
    }

    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    fn err(&self, message: impl Into<String>) -> FormatError {
        FormatError::InvalidLayout {
            context: "RadioData.xml",
            message: message.into(),
        }
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        let trimmed_len = rest.trim_start().len();
        self.pos += rest.len().saturating_sub(trimmed_len);
    }

    fn parse_document(&mut self) -> Result<RadioCatalog, FormatError> {
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                break;
            }
            if rest.starts_with("<?") {
                let Some(end) = rest.find("?>") else {
                    return Err(self.err("unterminated XML processing instruction"));
                };
                self.pos += end + 2;
                continue;
            }
            if rest.starts_with("<!--") {
                let Some(end) = rest.find("-->") else {
                    return Err(self.err("unterminated XML comment"));
                };
                self.pos += end + 3;
                continue;
            }
            if rest.starts_with("</") {
                self.parse_closing_tag()?;
                continue;
            }
            if rest.starts_with('<') {
                self.parse_opening_tag()?;
                continue;
            }
            let next_lt = rest.find('<').unwrap_or(rest.len());
            let chunk = rest.get(..next_lt).unwrap_or("");
            if !self.saw_root && !chunk.trim().is_empty() {
                return Err(self.err("unexpected text before <RadioData> root"));
            }
            self.pos += next_lt;
        }

        if !self.saw_root {
            return Err(self.err("missing <RadioData> root element"));
        }
        if let Some(unclosed) = self.stack.last() {
            return Err(self.err(format!("unclosed XML element <{unclosed}>")));
        }

        Ok(RadioCatalog {
            channels: std::mem::take(&mut self.channels),
            adverts: std::mem::take(&mut self.adverts),
        })
    }

    fn parse_opening_tag(&mut self) -> Result<(), FormatError> {
        self.pos += 1; // skip '<'
        let tag = self.read_xml_name()?;
        if tag.is_empty() {
            return Err(self.err("empty XML tag name"));
        }
        if !self.saw_root {
            if tag != "RadioData" {
                return Err(self.err(format!("expected root <RadioData>, found <{tag}>")));
            }
            self.saw_root = true;
        } else if self.stack.is_empty() {
            return Err(self.err(format!("unexpected second root element <{tag}>")));
        }

        let mut attrs = Vec::new();
        let self_closing = loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.is_empty() {
                return Err(self.err(format!("unterminated opening tag <{tag}>")));
            }
            if rest.starts_with("/>") {
                self.pos += 2;
                break true;
            }
            if rest.starts_with('>') {
                self.pos += 1;
                break false;
            }
            if attrs.len() >= MAX_XML_ATTRS {
                return Err(FormatError::LimitExceeded {
                    kind: "XML tag attributes",
                    len: attrs.len() + 1,
                    max: MAX_XML_ATTRS,
                });
            }
            let attr_name = self.read_xml_name()?;
            if attr_name.is_empty() {
                return Err(self.err(format!("invalid attribute in <{tag}>")));
            }
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(self.err(format!(
                    "missing '=' after attribute `{attr_name}` in <{tag}>"
                )));
            }
            self.pos += 1;
            self.skip_ws();
            let attr_val = self.read_quoted_attr(&tag, &attr_name)?;
            attrs.push((attr_name, attr_val));
        };

        if self.stack.len() >= MAX_XML_DEPTH {
            return Err(FormatError::LimitExceeded {
                kind: "XML element depth",
                len: self.stack.len() + 1,
                max: MAX_XML_DEPTH,
            });
        }

        self.on_start_element(&tag, &attrs)?;
        if self_closing {
            self.on_end_element(&tag)?;
        } else {
            self.stack.push(tag);
        }
        Ok(())
    }

    fn parse_closing_tag(&mut self) -> Result<(), FormatError> {
        self.pos += 2; // skip "</"
        let close_tag = self.read_xml_name()?;
        self.skip_ws();
        if !self.rest().starts_with('>') {
            return Err(self.err(format!("unterminated closing tag </{close_tag}>")));
        }
        self.pos += 1;

        let Some(open_tag) = self.stack.pop() else {
            return Err(self.err(format!("unexpected closing tag </{close_tag}>")));
        };
        if open_tag != close_tag {
            return Err(self.err(format!(
                "mismatched closing tag </{close_tag}> for <{open_tag}>"
            )));
        }
        self.on_end_element(&close_tag)
    }

    fn read_xml_name(&mut self) -> Result<String, FormatError> {
        let rest = self.rest();
        let len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b':' | b'.'))
            .count();
        let name = rest.get(..len).unwrap_or("").to_owned();
        self.pos += len;
        Ok(name)
    }

    fn read_quoted_attr(&mut self, tag: &str, attr_name: &str) -> Result<String, FormatError> {
        let rest = self.rest();
        let Some(quote) = rest.as_bytes().first().copied() else {
            return Err(self.err(format!("truncated attribute `{attr_name}` in <{tag}>")));
        };
        if quote != b'"' && quote != b'\'' {
            return Err(self.err(format!(
                "expected quoted value for `{attr_name}` in <{tag}>"
            )));
        }
        self.pos += 1;
        let after_open = self.rest();
        let Some(end_offset) = after_open.find(char::from(quote)) else {
            return Err(self.err(format!(
                "unterminated quoted value for `{attr_name}` in <{tag}>"
            )));
        };
        let raw = after_open.get(..end_offset).unwrap_or("");
        self.pos += end_offset + 1;
        Ok(unescape_xml_entities(raw))
    }

    fn on_start_element(
        &mut self,
        tag: &str,
        attrs: &[(String, String)],
    ) -> Result<(), FormatError> {
        match tag {
            "Channels" => self.mode = ContainerMode::Channels,
            "Adverts" => self.mode = ContainerMode::Adverts,
            "ChannelEntry" if self.mode == ContainerMode::Channels => {
                if self.channels.len() >= MAX_RADIO_CHANNELS {
                    return Err(FormatError::LimitExceeded {
                        kind: "radio channels",
                        len: self.channels.len() + 1,
                        max: MAX_RADIO_CHANNELS,
                    });
                }
                let id = required_attr(attrs, "ID", "ChannelEntry")?;
                let name = required_attr(attrs, "name", "ChannelEntry")?;
                let category = find_attr(attrs, "cat").unwrap_or("Other").to_owned();
                let freq_raw = required_attr(attrs, "freq", "ChannelEntry")?;
                let frequency = freq_raw.trim().parse::<u32>().map_err(|_| {
                    self.err(format!(
                        "invalid channel frequency `{freq_raw}` on `{name}`"
                    ))
                })?;
                let start_script = find_attr(attrs, "startscript")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                self.current_channel = Some(RadioChannelDef {
                    uuid: id.clone(),
                    id,
                    name,
                    frequency,
                    frequency_max: None,
                    category,
                    start_script,
                    broadcasts: Vec::new(),
                });
            }
            "ScriptEntry" if self.mode != ContainerMode::None => {
                let script_name = find_attr(attrs, "name")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("main")
                    .to_owned();
                self.current_script_name = Some(script_name);
            }
            "BroadcastEntry" if self.mode != ContainerMode::None => {
                let id = required_attr(attrs, "ID", "BroadcastEntry")?;
                let start_stamp: i64 =
                    parse_int_attr(attrs, "timestamp", 0, "BroadcastEntry", "integer attribute")?;
                let end_stamp: i64 = parse_int_attr(
                    attrs,
                    "endstamp",
                    start_stamp,
                    "BroadcastEntry",
                    "integer attribute",
                )?;
                let day: u32 =
                    parse_int_attr(attrs, "day", 0, "BroadcastEntry", "unsigned attribute")?;
                let script_name = self
                    .current_script_name
                    .clone()
                    .unwrap_or_else(|| "main".to_owned());
                self.current_broadcast = Some(RadioBroadcastDef {
                    id,
                    script_name,
                    day,
                    start_stamp,
                    end_stamp,
                    lines: Vec::new(),
                    xp_codes: Vec::new(),
                });
            }
            "LineEntry" => {
                let Some(bc) = self.current_broadcast.as_mut() else {
                    return Ok(());
                };
                if bc.lines.len() >= MAX_LINES_PER_BROADCAST {
                    return Err(FormatError::LimitExceeded {
                        kind: "radio broadcast lines",
                        len: bc.lines.len() + 1,
                        max: MAX_LINES_PER_BROADCAST,
                    });
                }
                let id = required_attr(attrs, "ID", "LineEntry")?;
                let r: u8 = parse_int_attr(attrs, "r", 255, "LineEntry", "color byte")?;
                let g: u8 = parse_int_attr(attrs, "g", 255, "LineEntry", "color byte")?;
                let b: u8 = parse_int_attr(attrs, "b", 255, "LineEntry", "color byte")?;
                let codes = parse_line_codes(find_attr(attrs, "codes"));
                for code in &codes {
                    if is_xp_or_recipe_code(code) && !bc.xp_codes.iter().any(|c| c == code) {
                        bc.xp_codes.push(code.clone());
                    }
                }
                bc.lines.push(RadioLineDef {
                    id,
                    color_rgb: [r, g, b],
                    codes,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn on_end_element(&mut self, tag: &str) -> Result<(), FormatError> {
        match tag {
            "BroadcastEntry" => {
                let Some(bc) = self.current_broadcast.take() else {
                    return Ok(());
                };
                match self.mode {
                    ContainerMode::Channels => {
                        if let Some(ch) = self.current_channel.as_mut() {
                            if ch.broadcasts.len() >= MAX_BROADCASTS_PER_CONTAINER {
                                return Err(FormatError::LimitExceeded {
                                    kind: "channel broadcasts",
                                    len: ch.broadcasts.len() + 1,
                                    max: MAX_BROADCASTS_PER_CONTAINER,
                                });
                            }
                            ch.broadcasts.push(bc);
                        }
                    }
                    ContainerMode::Adverts => {
                        let key = self
                            .current_script_name
                            .clone()
                            .unwrap_or_else(|| "default".to_owned());
                        let list = self.adverts.entry(key).or_default();
                        if list.len() >= MAX_BROADCASTS_PER_CONTAINER {
                            return Err(FormatError::LimitExceeded {
                                kind: "advert broadcasts",
                                len: list.len() + 1,
                                max: MAX_BROADCASTS_PER_CONTAINER,
                            });
                        }
                        list.push(bc);
                    }
                    ContainerMode::None => {}
                }
            }
            "ScriptEntry" => {
                self.current_script_name = None;
            }
            "ChannelEntry" => {
                if let Some(ch) = self.current_channel.take() {
                    self.channels.push(ch);
                }
            }
            "Channels" | "Adverts" => {
                self.mode = ContainerMode::None;
            }
            _ => {}
        }
        Ok(())
    }
}

fn find_attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn required_attr(attrs: &[(String, String)], name: &str, tag: &str) -> Result<String, FormatError> {
    find_attr(attrs, name)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| FormatError::InvalidLayout {
            context: "RadioData.xml",
            message: format!("<{tag}> missing required attribute `{name}`"),
        })
}

fn parse_int_attr<T: std::str::FromStr>(
    attrs: &[(String, String)],
    name: &str,
    default: T,
    tag: &str,
    kind_label: &str,
) -> Result<T, FormatError> {
    let Some(raw) = find_attr(attrs, name) else {
        return Ok(default);
    };
    raw.trim()
        .parse::<T>()
        .map_err(|_| FormatError::InvalidLayout {
            context: "RadioData.xml",
            message: format!("<{tag}> invalid {kind_label} `{name}` = `{raw}`"),
        })
}

fn parse_line_codes(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|tok| !tok.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Returns `true` when `code` grants perk XP (e.g. `"COO+1"`, `"CRP+1"`, `"FIS+1"`) or unlocks a
/// recipe (e.g. `"RCP=Make Fishing Rod"`), filtering out mood modifiers (`BOR-1`, `UHP-1`, etc.).
fn is_xp_or_recipe_code(code: &str) -> bool {
    let trimmed = code.trim();
    if trimmed.len() >= 4
        && trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("RCP="))
    {
        return true;
    }
    let Some((prefix, amount)) = trimmed.split_once('+') else {
        return false;
    };
    let prefix = prefix.trim();
    if prefix.is_empty()
        || NON_XP_CODE_PREFIXES
            .iter()
            .any(|mood| prefix.eq_ignore_ascii_case(mood))
    {
        return false;
    }
    amount.trim().parse::<u32>().is_ok_and(|n| n > 0)
}

fn unescape_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after = rest.get(amp + 1..).unwrap_or("");
        if let Some(semi) = after.find(';') {
            let entity = after.get(..semi).unwrap_or("");
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = after.get(semi + 1..).unwrap_or("");
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Bounded Lua extractor for DynamicRadio.channels (AEBS emergency channel)
// ---------------------------------------------------------------------------

fn parse_dynamic_radio_channels(input: &str) -> Result<Vec<RadioChannelDef>, FormatError> {
    let stripped = strip_lua_comments_preserving_strings(input)?;
    let Some(anchor) = stripped.find("DynamicRadio.channels") else {
        return Ok(Vec::new());
    };
    let after_anchor = stripped.get(anchor..).unwrap_or("");
    let Some(open_rel) = after_anchor.find('{') else {
        return Err(FormatError::InvalidLayout {
            context: "ISDynamicRadio.lua",
            message: "expected '{' after DynamicRadio.channels".to_owned(),
        });
    };
    let body =
        extract_balanced_braces(after_anchor.get(open_rel..).unwrap_or("")).ok_or_else(|| {
            FormatError::InvalidLayout {
                context: "ISDynamicRadio.lua",
                message: "unclosed DynamicRadio.channels table".to_owned(),
            }
        })?;

    let mut channels = Vec::new();
    let mut idx = 0usize;
    let bytes = body.as_bytes();
    while idx < bytes.len() {
        let b = bytes.get(idx).copied().unwrap_or(0);
        if b == b'"' || b == b'\'' {
            idx = skip_lua_quoted(body, idx);
            continue;
        }
        if b == b'{' {
            let entry_slice = body.get(idx..).unwrap_or("");
            let entry_body =
                extract_balanced_braces(entry_slice).ok_or_else(|| FormatError::InvalidLayout {
                    context: "ISDynamicRadio.lua",
                    message: "unclosed dynamic radio channel entry".to_owned(),
                })?;
            if let Some(ch) = parse_dynamic_channel_entry(entry_body)? {
                channels.push(ch);
            }
            idx += entry_body.len() + 2;
            continue;
        }
        idx += 1;
    }

    Ok(channels)
}

fn parse_dynamic_channel_entry(entry: &str) -> Result<Option<RadioChannelDef>, FormatError> {
    let name = extract_lua_string_field(entry, "name");
    let uuid = extract_lua_string_field(entry, "uuid");
    let category =
        extract_lua_string_field(entry, "category").unwrap_or_else(|| "Other".to_owned());
    let (Some(name), Some(uuid)) = (name, uuid) else {
        return Ok(None);
    };
    let (frequency, frequency_max) = extract_lua_freq_field(entry)?;
    Ok(Some(RadioChannelDef {
        id: uuid.clone(),
        name,
        frequency,
        frequency_max,
        category,
        uuid,
        start_script: None,
        broadcasts: Vec::new(),
    }))
}

fn extract_lua_string_field(entry: &str, field: &str) -> Option<String> {
    for raw_line in entry.split(['\n', ';', ',']) {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        if !lhs.trim().eq_ignore_ascii_case(field) {
            continue;
        }
        let val = rhs.trim();
        if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            return Some(inner.to_owned());
        }
        if let Some(inner) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            return Some(inner.to_owned());
        }
    }
    None
}

fn extract_lua_freq_field(entry: &str) -> Result<(u32, Option<u32>), FormatError> {
    let Some(pos) = find_lua_field_eq(entry, "freq") else {
        return Ok((0, None));
    };
    let rhs = entry.get(pos..).unwrap_or("").trim_start();
    if rhs.starts_with('{') {
        let inner = extract_balanced_braces(rhs).ok_or_else(|| FormatError::InvalidLayout {
            context: "ISDynamicRadio.lua",
            message: "unclosed freq table".to_owned(),
        })?;
        let mut nums = inner
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|tok| {
                tok.parse::<u32>().map_err(|_| FormatError::InvalidLayout {
                    context: "ISDynamicRadio.lua",
                    message: format!("invalid frequency bound `{tok}`"),
                })
            });
        let first = nums.next().transpose()?.unwrap_or(0);
        let second = nums.next().transpose()?;
        let max = second.filter(|&hi| hi > first);
        return Ok((first, max));
    }
    let digits: String = rhs.chars().take_while(char::is_ascii_digit).collect();
    let freq = digits
        .parse::<u32>()
        .map_err(|_| FormatError::InvalidLayout {
            context: "ISDynamicRadio.lua",
            message: format!("invalid static frequency `{digits}`"),
        })?;
    Ok((freq, None))
}

fn find_lua_field_eq(entry: &str, field: &str) -> Option<usize> {
    let bytes = entry.as_bytes();
    let f_bytes = field.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'"' || b == b'\'' {
            i = skip_lua_quoted(entry, i);
            continue;
        }
        let prev_is_ident = i
            .checked_sub(1)
            .and_then(|p| bytes.get(p))
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
        if !prev_is_ident
            && bytes
                .get(i..i + f_bytes.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(f_bytes))
        {
            let mut j = i + f_bytes.len();
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                j += 1;
            }
            if bytes.get(j) == Some(&b'=') && bytes.get(j + 1) != Some(&b'=') {
                return Some(j + 1);
            }
        }
        i += 1;
    }
    None
}

fn extract_balanced_braces(src: &str) -> Option<&str> {
    if !src.starts_with('{') {
        return None;
    }
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'"' || b == b'\'' {
            i = skip_lua_quoted(src, i);
            continue;
        }
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return src.get(1..i);
            }
        }
        i += 1;
    }
    None
}

fn skip_lua_quoted(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let quote = bytes.get(start).copied().unwrap_or(b'"');
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'\\' {
            i += 2;
            continue;
        }
        if b == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn strip_lua_comments_preserving_strings(src: &str) -> Result<String, FormatError> {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'"' || b == b'\'' {
            let end = skip_lua_quoted(src, i);
            out.push_str(src.get(i..end).unwrap_or(""));
            i = end;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            if bytes.get(i + 2) == Some(&b'[') && bytes.get(i + 3) == Some(&b'[') {
                let rest = src.get(i + 4..).unwrap_or("");
                let Some(close) = rest.find("]]") else {
                    return Err(FormatError::LuaSyntax {
                        line: 1,
                        message: "unterminated Lua block comment in ISDynamicRadio.lua".to_owned(),
                    });
                };
                i += 4 + close + 2;
            } else {
                while i < bytes.len() && bytes.get(i) != Some(&b'\n') {
                    i += 1;
                }
            }
            continue;
        }
        let ch = src.get(i..).and_then(|s| s.chars().next()).unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn parses_channels_broadcasts_xp_codes_adverts_and_aebs_lua() {
        let xml = r#"<?xml version='1.0' encoding='UTF-8'?>
<!-- Synthetic Build 42.23 RadioData fixture -->
<RadioData>
  <RootInfo><Version>1</Version></RootInfo>
  <Adverts>
    <ScriptEntry ID="adv-tv" name="Tv">
      <ExitOptions/>
      <BroadcastEntry ID="ad-1" timestamp="0" endstamp="0" day="0">
        <LineEntry ID="ad-line-1" r="128" g="128" b="255" />
      </BroadcastEntry>
    </ScriptEntry>
  </Adverts>
  <Channels>
    <ChannelEntry ID="9f7e57f1-461c-4600-a8a1-0f5d2ee27889" name="Life &amp; Living TV" cat="Television" freq="203" startscript="main">
      <ScriptEntry ID="sc-1" name="main">
        <ExitOptions/>
        <BroadcastEntry ID="bc-cook" timestamp="360" endstamp="720" day="0">
          <LineEntry ID="l-1" r="255" g="192" b="0" codes="BOR-1" />
          <LineEntry ID="l-2" r="255" g="192" b="0" codes="COO+1, BOR-1" />
          <LineEntry ID="l-3" r="255" g="192" b="0" codes="COO+1, RCP=Make Cake Batter" />
        </BroadcastEntry>
        <BroadcastEntry ID="bc-carp" timestamp="720" endstamp="1080" day="0">
          <LineEntry ID="l-4" r="0" g="176" b="80" codes="CRP+1, UHP-1, STS-1" />
        </BroadcastEntry>
      </ScriptEntry>
    </ChannelEntry>
    <ChannelEntry ID="68775c28-19e1-4737-9ba5-ce681d15f52d" name="LBMW" cat="Radio" freq="93200" startscript="main">
      <ScriptEntry ID="sc-2" name="main">
        <BroadcastEntry ID="bc-news" timestamp="0" endstamp="360" day="0">
          <LineEntry ID="l-5" r="240" g="240" b="240" codes="PAN+1, FEA+1" />
        </BroadcastEntry>
      </ScriptEntry>
    </ChannelEntry>
  </Channels>
</RadioData>"#;

        let mut catalog = RadioCatalog::parse_radio_data_xml(xml).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(!catalog.is_empty());
        assert_eq!(catalog.adverts().get("Tv").map(Vec::len), Some(1));

        let tv = catalog.channel_by_name("Life & Living TV").unwrap();
        assert_eq!(tv.frequency, 203);
        assert_eq!(tv.category, "Television");
        assert_eq!(tv.start_script.as_deref(), Some("main"));
        assert_eq!(tv.broadcasts.len(), 2);
        assert_eq!(tv.broadcasts[0].start_stamp, 360);
        assert_eq!(tv.broadcasts[0].end_stamp, 720);
        assert_eq!(tv.broadcasts[0].lines.len(), 3);
        assert_eq!(
            tv.broadcasts[0].xp_codes,
            vec!["COO+1", "RCP=Make Cake Batter"]
        );
        assert_eq!(tv.broadcasts[1].xp_codes, vec!["CRP+1"]);

        let radio = catalog.channel_by_frequency(93200).unwrap();
        assert_eq!(radio.name, "LBMW");
        assert!(radio.broadcasts[0].xp_codes.is_empty());
        assert!(catalog.aebs_channel().is_none());

        let lua = r#"
--[[ block comment mentioning DynamicRadio.channels = {} ]]
DynamicRadio = {};
DynamicRadio.channels = {
    { -- AEBS channel
        name = "Automated Emergency Broadcast System",
        freq = {88000,108000},
        category = "Emergency",
        uuid = "EMRG-711984",
        register = true,
    }
};
"#;
        assert_eq!(catalog.ingest_dynamic_radio_lua(lua).unwrap(), 1);
        assert_eq!(catalog.ingest_dynamic_radio_lua(lua).unwrap(), 0);
        assert_eq!(catalog.len(), 3);

        let aebs = catalog.aebs_channel().unwrap();
        assert_eq!(aebs.uuid, AEBS_CHANNEL_UUID);
        assert_eq!(aebs.name, "Automated Emergency Broadcast System");
        assert_eq!(aebs.frequency, 88_000);
        assert_eq!(aebs.frequency_max, Some(108_000));
        assert_eq!(aebs.category, "Emergency");
        assert_eq!(
            catalog
                .channel_by_frequency(95_000)
                .map(|c| c.uuid.as_str()),
            Some(AEBS_CHANNEL_UUID)
        );
        assert_eq!(
            catalog
                .channel_by_uuid(AEBS_CHANNEL_UUID)
                .map(|c| c.name.as_str()),
            Some("Automated Emergency Broadcast System")
        );
    }

    #[test]
    fn rejects_malformed_truncated_and_invalid_radio_inputs_without_panicking() {
        let bad_xml_cases = [
            "",
            "<WrongRoot/>",
            "<?xml version='1.0'",
            "<!-- unterminated comment",
            "<RadioData><Channels><ChannelEntry ID=\"1\" name=\"X\" freq=\"90000\">",
            "<RadioData><Channels></WrongClose></RadioData>",
            "<RadioData><Channels><ChannelEntry ID=\"1\" name=\"X\" freq=\"notanumber\"/></Channels></RadioData>",
            "<RadioData><Channels><ChannelEntry ID=\"1\" name=\"unterminated /></Channels></RadioData>",
            "<RadioData><Channels><ChannelEntry ID=\"1\" name=\"X\" freq=\"1\"><ScriptEntry><BroadcastEntry ID=\"b\" timestamp=\"bad\"/></ScriptEntry></ChannelEntry></Channels></RadioData>",
            "<RadioData><Channels><ChannelEntry ID=\"1\" name=\"X\" freq=\"1\"><ScriptEntry><BroadcastEntry ID=\"b\"><LineEntry ID=\"l\" r=\"999\"/></BroadcastEntry></ScriptEntry></ChannelEntry></Channels></RadioData>",
        ];
        for case in bad_xml_cases {
            assert!(
                RadioCatalog::parse_radio_data_xml(case).is_err(),
                "expected error for malformed XML: {case:?}"
            );
        }

        let mut catalog = RadioCatalog::default();
        assert!(
            catalog
                .ingest_dynamic_radio_lua("--[[ unterminated")
                .is_err()
        );
        assert!(
            catalog
                .ingest_dynamic_radio_lua(
                    "DynamicRadio.channels = { { name=\"A\", uuid=\"U\", freq={bad,10} } }"
                )
                .is_err()
        );
        assert!(
            catalog
                .ingest_dynamic_radio_lua("DynamicRadio.channels = { { name=\"A\"")
                .is_err()
        );
    }

    #[test]
    fn loads_radio_xml_and_dynamic_lua_from_game_dir() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);
        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_radio_test_{}_{}",
            std::process::id(),
            unique
        ));
        let radio_dir = root.join("media").join("radio");
        let lua_dir = root.join("media").join("lua").join("server").join("radio");
        fs::create_dir_all(&radio_dir).unwrap();
        fs::create_dir_all(&lua_dir).unwrap();

        fs::write(
            radio_dir.join("RadioData.xml"),
            r#"<RadioData><Channels><ChannelEntry ID="ch-1" name="Test TV" cat="Television" freq="203" startscript="main"/></Channels></RadioData>"#,
        )
        .unwrap();
        fs::write(
            lua_dir.join("ISDynamicRadio.lua"),
            r#"DynamicRadio.channels = { { name = "AEBS", freq = {88000,108000}, category = "Emergency", uuid = "EMRG-711984" } };"#,
        )
        .unwrap();

        let catalog = RadioCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(catalog.channel_by_name("Test TV").is_some());
        assert!(catalog.aebs_channel().is_some());

        let _ = fs::remove_dir_all(&root);
    }
}
