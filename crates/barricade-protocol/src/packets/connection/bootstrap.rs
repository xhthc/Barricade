use std::collections::BTreeMap;

use bytes::Bytes;

use super::{TRANSFER_LIMIT, frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

pub const MAX_REGION_BYTES: usize = 64 * 1024;
const MAP: &str = "Muldraugh, KY";
const AXES: [&str; 3] = ["posX", "posY", "posZ"];

/// ConnectedPlayer displays a welcome message through the server chat channel.
pub fn initial_chat() -> Result<Vec<GamePacketFrame>, ProtocolError> {
    let mut tabs = PacketWriter::new();
    tabs.write_i16_be(2);
    for (id, key) in [
        (1, "UI_chat_admin_tab_title_id"),
        (0, "UI_chat_main_tab_title_id"),
    ] {
        tabs.write_i16_be(id);
        tabs.write_pz_string_i16(key)?;
    }
    let mut packets = vec![frame(packet_id::INIT_PLAYER_CHAT, tabs)];
    // General, say, radio, shout, server. Use the client's channel defaults.
    for (kind, id) in [(0, 0), (2, 1), (6, 3), (3, 2), (8, 5)] {
        let mut join = PacketWriter::new();
        join.write_i32_be(kind);
        join.write_i16_be(0);
        join.write_i32_be(id);
        join.write_bool(false);
        packets.push(frame(packet_id::PLAYER_JOIN_CHAT, join));
        let mut tab = PacketWriter::new();
        tab.write_i16_be(0);
        packets.push(frame(packet_id::ADD_CHAT_TAB, tab));
    }
    packets.push(frame(
        packet_id::PLAYER_CONNECTED_TO_CHAT,
        PacketWriter::new(),
    ));
    Ok(packets)
}

/// SpawnRegion is an index and a Kahlua table, one packet per region.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerBootstrapChunk {
    pub index: i32,
    pub name: String,
    pub file: String,
    pub points: Vec<(String, Vec<[f64; 3]>)>,
}

fn tagged_string(w: &mut PacketWriter, s: &str) -> Result<(), ProtocolError> {
    w.write_u8(0);
    w.write_pz_string_i16(s)
}

fn string(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    require(r.read_u8()? == 0, "table string tag")?;
    r.read_pz_string_i16()
}

fn table_len(r: &mut PacketReader<'_>) -> Result<u32, ProtocolError> {
    require(r.read_u8()? == 2, "table tag")?;
    let n = r.read_u32_be()?;
    require((1..=128).contains(&n), "spawn table length")?;
    Ok(n)
}

fn write_table(w: &mut PacketWriter, n: usize) -> Result<(), ProtocolError> {
    require((1..=128).contains(&n), "spawn table length")?;
    w.write_u8(2);
    w.write_u32_be(n as u32);
    Ok(())
}

impl ServerBootstrapChunk {
    /// One fallback point per region for a new character, in stock region order.
    pub fn vanilla() -> impl Iterator<Item = Self> {
        [
            (MAP, 10770, 10271),
            ("West Point, KY", 11308, 6671),
            ("Rosewood, KY", 7976, 11402),
            ("Riverside, KY", 5739, 5258),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, x, y))| Self {
            index: i as i32 + 1,
            name: name.into(),
            file: format!("media/maps/{name}/spawnpoints.lua"),
            points: vec![("unemployed".into(), vec![[f64::from(x), f64::from(y), 0.0]])],
        })
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("SpawnRegion", payload.len(), MAX_REGION_BYTES)?;
        let mut r = PacketReader::new(payload);
        let index = r.read_i32_be()?;
        require(index > 0 && r.read_i32_be()? == 3, "SpawnRegion header")?;
        require(string(&mut r)? == "name", "region name key")?;
        let name = string(&mut r)?;
        require(string(&mut r)? == "file", "region file key")?;
        let file = string(&mut r)?;
        require(string(&mut r)? == "points", "region points key")?;
        let mut points = Vec::new();
        for _ in 0..table_len(&mut r)? {
            let profession = string(&mut r)?;
            let mut list = Vec::new();
            for idx in 1..=table_len(&mut r)? {
                require(
                    r.read_u8()? == 1
                        && r.read_f64_be()? == f64::from(idx)
                        && table_len(&mut r)? == 3,
                    "point index or size",
                )?;
                let mut coords = [0.0; 3];
                for (key, value) in AXES.into_iter().zip(&mut coords) {
                    require(
                        string(&mut r)? == key && r.read_u8()? == 1,
                        "spawn coordinate key",
                    )?;
                    *value = r.read_f64_be()?;
                    require(value.is_finite(), "spawn coordinate")?;
                }
                list.push(coords);
            }
            points.push((profession, list));
        }
        r.ensure_eof()?;
        Ok(Self {
            index,
            name,
            file,
            points,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.index > 0, "region index")?;
        let mut w = PacketWriter::new();
        w.write_i32_be(self.index);
        w.write_i32_be(3);
        for s in ["name", &self.name, "file", &self.file, "points"] {
            tagged_string(&mut w, s)?;
        }
        write_table(&mut w, self.points.len())?;
        for (profession, list) in &self.points {
            tagged_string(&mut w, profession)?;
            write_table(&mut w, list.len())?;
            for (index, coords) in list.iter().enumerate() {
                w.write_u8(1);
                w.write_f64_be((index + 1) as f64);
                write_table(&mut w, 3)?;
                for (key, &value) in AXES.into_iter().zip(coords) {
                    require(value.is_finite(), "spawn coordinate")?;
                    tagged_string(&mut w, key)?;
                    w.write_u8(1);
                    w.write_f64_be(value);
                }
                check_limit("SpawnRegion", w.len(), MAX_REGION_BYTES)?;
            }
        }
        Ok(frame(packet_id::SPAWN_REGION, w))
    }
}

fn options(w: &mut PacketWriter, entries: &[(&str, &str)]) -> Result<(), ProtocolError> {
    w.write_i32_be(entries.len() as i32);
    for (key, value) in entries {
        w.write_pz_string_i16(key)?;
        w.write_pz_string_i16(value)?;
    }
    Ok(())
}

/// One `WorldDictionary` item record serialized into `0x002B/0` (`ConnectionDetails`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldDictWireEntry<'a> {
    pub id: i16,
    pub short_name: &'a str,
    pub flags: u8,
}

/// RequestData section 0. Only the non-Steam, no-mod path is present in M1.
pub fn connection_details<'a>(
    max_players: usize,
    base_items: impl IntoIterator<Item = &'a str>,
) -> Result<Bytes, ProtocolError> {
    let mut entries = Vec::new();
    let mut next_id = 0i16;
    for short_name in base_items {
        entries.push(WorldDictWireEntry {
            id: next_id,
            short_name,
            flags: 0x02,
        });
        next_id = next_id
            .checked_add(1)
            .ok_or(ProtocolError::InvalidField("item count"))?;
    }
    connection_details_with_dictionary(max_players, next_id, entries)
}

/// RequestData section 0 using an explicit persisted `WorldDictionary` table (`id`, `short_name`,
/// `flags`) and `next_info_id` counter.
pub fn connection_details_with_dictionary<'a>(
    max_players: usize,
    next_info_id: i16,
    entries: impl IntoIterator<Item = WorldDictWireEntry<'a>>,
) -> Result<Bytes, ProtocolError> {
    connection_details_for_server("Barricade", max_players, next_info_id, entries)
}

/// Advertise a dedicated server through the public options, leaving Steam host fields absent.
// korsai-ignore[pub-without-workspace-user]: retain the pre-existing public offline encoder for protocol consumers.
pub fn connection_details_for_server<'a>(
    server_name: &str,
    max_players: usize,
    next_info_id: i16,
    entries: impl IntoIterator<Item = WorldDictWireEntry<'a>>,
) -> Result<Bytes, ProtocolError> {
    connection_details_with_options(
        server_name,
        max_players,
        next_info_id,
        entries,
        ConnectionOptions {
            preset: "Apocalypse",
            sandbox: OFFLINE_SANDBOX,
            pvp: true,
            do_lua_checksum: false,
            role: &super::WireRole::user(),
            safety_system: true,
            safety_disconnect_delay: 60,
            server_options: &[],
        },
    )
}

/// Minimal section for offline callers without an installation.
pub const OFFLINE_SANDBOX: &[(&str, &str)] = &[
    ("Zombies", "4"),
    ("Distribution", "1"),
    ("DayLength", "4"),
    ("StartYear", "1"),
    ("StartMonth", "7"),
    ("StartDay", "9"),
    ("StartTime", "2"),
    ("WaterShut", "2"),
    ("ElecShut", "2"),
    ("WaterShutModifier", "14"),
    ("ElecShutModifier", "14"),
    ("Temperature", "3"),
    ("Rain", "3"),
    ("ErosionSpeed", "3"),
    ("StatsDecrease", "3"),
    ("MuscleStrainFactor", "1.0"),
    ("DiscomfortFactor", "1.0"),
];

#[derive(Debug, Clone, Copy)]
pub struct ConnectionOptions<'a> {
    pub preset: &'a str,
    pub sandbox: &'a [(&'a str, &'a str)],
    pub pvp: bool,
    pub do_lua_checksum: bool,
    pub role: &'a super::WireRole,
    pub safety_system: bool,
    pub safety_disconnect_delay: u8,
    pub server_options: &'a [(&'a str, &'a str)],
}

pub fn connection_details_with_options<'a>(
    server_name: &str,
    max_players: usize,
    next_info_id: i16,
    entries: impl IntoIterator<Item = WorldDictWireEntry<'a>>,
    settings: ConnectionOptions<'_>,
) -> Result<Bytes, ProtocolError> {
    require((1..=1024).contains(&max_players), "player limit")?;
    require(
        (1..=4096).contains(&settings.sandbox.len()) && !settings.preset.is_empty(),
        "sandbox options",
    )?;
    let mut w = PacketWriter::new();
    w.write_bool(false);
    w.write_i32_be(max_players as i32);
    w.write_u8(0);
    w.write_u8(0);
    settings.role.write(&mut w)?;
    w.write_pz_string_i16(MAP)?;
    w.write_i32_be(0); // mods
    for coord in [10745, 9412, 0] {
        w.write_i32_be(coord);
    }
    options(
        &mut w,
        &[
            ("AllowCoop", "true"),
            ("AllowDestructionBySledgehammer", "true"),
            ("AllowNonAsciiUsername", "false"),
            ("ChatStreams", "s,r,a,w,y,sh,f,all"),
            ("DisplayUserName", "true"),
            (
                "DoLuaChecksum",
                if settings.do_lua_checksum {
                    "true"
                } else {
                    "false"
                },
            ),
            ("FastForwardMultiplier", "40.0"),
            ("GlobalChat", "true"),
            ("LoginQueueEnabled", "false"),
            ("Map", MAP),
            ("MaxPlayers", &max_players.to_string()),
            ("Mods", ""),
            ("Open", "true"),
            ("PVP", &settings.pvp.to_string()),
            ("PauseEmpty", "false"),
            ("PlayerBumpPlayer", "false"),
            ("Public", "false"),
            ("PublicName", server_name),
            ("SafetyCooldownTimer", "3"),
            (
                "SafetyDisconnectDelay",
                &settings.safety_disconnect_delay.to_string(),
            ),
            ("SafetySystem", &settings.safety_system.to_string()),
            ("SafetyToggleTimer", "2"),
            ("ServerPlayerID", "1000000001"),
            ("ShowFirstAndLastName", "false"),
            ("ShowSafety", "true"),
            ("SleepAllowed", "false"),
            ("SleepNeeded", "false"),
            ("SpawnItems", ""),
            ("SpawnPoint", "0,0,0"),
            ("SpeedLimit", "70.0"),
            ("Voice3D", "true"),
            ("VoiceEnable", "true"),
            ("VoiceMaxDistance", "100.0"),
            ("VoiceMinDistance", "10.0"),
            ("WorkshopItems", ""),
        ]
        .into_iter()
        .chain(settings.server_options.iter().copied())
        .collect::<Vec<_>>(),
    )?;
    w.write_bytes(b"SAND");
    w.write_i32_be(253);
    w.write_i32_be(6);
    options(&mut w, settings.sandbox)?;
    w.write_pz_string_i16(settings.preset)?;
    write_world_settings(&mut w)?;
    w.write_i32_be(1); // new world ResetID
    w.write_pz_string_i16("Base.BerryGeneric1")?;
    w.write_pz_string_i16("Base.MushroomGeneric5")?;
    let dictionary = vanilla_dictionary_entries(next_info_id, entries)?;
    check_limit(
        "ConnectionDetails",
        w.len() + 4 + dictionary.len(),
        TRANSFER_LIMIT,
    )?;
    w.write_u32_be(dictionary.len() as u32);
    w.write_bytes(&dictionary);
    Ok(w.finish())
}

fn write_world_settings(w: &mut PacketWriter) -> Result<(), ProtocolError> {
    // GameTime, with the same initial time as SyncClock and an empty mod table.
    w.write_f32_be(1.0);
    w.write_i32_be(0);
    w.write_i32_be(750);
    w.write_f32_be(9.0);
    w.write_f32_be(9.0);
    for n in [8, 6, 1993, 0, 0, 0] {
        w.write_i32_be(n);
    }
    w.write_bool(true);
    w.write_i32_be(0);

    // Fixed-width erosion and season settings between GameTime and global objects.
    for n in [
        16, 32, 64, 96, 128, 144, 196, 255, 0, 200, 125, 50, 288, 3, 0, 0, 38, 25, 0, 7, 31,
    ] {
        w.write_i32_be(n);
    }
    w.write_f32_be(12.5);
    for n in [64, 128, 255] {
        w.write_i32_be(n);
    }
    for rain in [
        0.39, 0.35, 0.39, 0.4, 0.35, 0.37, 0.29, 0.26, 0.23, 0.23, 0.3, 0.32,
    ] {
        w.write_f32_be(rain);
    }
    let systems = ["campfire", "farming", "feedingTrough", "trap", "rainbarrel"];
    w.write_u8(systems.len() as u8);
    for system in systems {
        w.write_pz_string_i16(system)?;
        w.write_bool(true);
        let farm = system == "farming";
        w.write_i32_be(if farm { 2 } else { 1 });
        if farm {
            tagged_string(w, "hoursElapsed")?;
            w.write_u8(1);
            w.write_f64_be(0.0);
        }
        tagged_string(w, "_objects")?;
        w.write_u8(2);
        w.write_i32_be(0);
    }
    Ok(())
}

fn normalize_base_short_name(raw: &str) -> Result<&str, ProtocolError> {
    let short = raw.strip_prefix("Base.").unwrap_or(raw);
    require(!short.is_empty() && !short.contains('.'), "item name")?;
    check_limit("item name", short.len(), i16::MAX as usize)?;
    Ok(short)
}

/// Builds the deterministic `WorldDictionary` `full_type -> registry_id` mapping (`0`-based)
/// shared between `0x002B/0` (`ConnectionDetails`) and `0x007D` item serialization.
///
/// Accepts either `"Base.<name>"` or `"<name>"` entries, deduplicates and sorts by short name,
/// and keys the returned map by canonical `"Base.<name>"`.
pub fn world_dict_item_registry_ids(
    full_types: &[String],
) -> Result<BTreeMap<String, i16>, ProtocolError> {
    let mut shorts: Vec<&str> = Vec::with_capacity(full_types.len());
    for raw in full_types {
        shorts.push(normalize_base_short_name(raw)?);
    }
    shorts.sort_unstable();
    shorts.dedup();
    let mut map = BTreeMap::new();
    for (idx, short) in shorts.into_iter().enumerate() {
        let id = i16::try_from(idx).map_err(|_| ProtocolError::InvalidField("item count"))?;
        map.insert(format!("Base.{short}"), id);
    }
    Ok(map)
}

/// Returns the ordered short names matching [`world_dict_item_registry_ids`] for passing straight
/// into [`connection_details`], guaranteeing 1:1 `WorldDictionary` ID parity with `0x007D`.
pub fn world_dict_ordered_short_names(
    registry_ids: &BTreeMap<String, i16>,
) -> Result<Vec<&str>, ProtocolError> {
    let mut ordered = vec![""; registry_ids.len()];
    for (full_type, &id) in registry_ids {
        let idx =
            usize::try_from(id).map_err(|_| ProtocolError::InvalidField("item registry ID"))?;
        let slot = ordered
            .get_mut(idx)
            .ok_or(ProtocolError::InvalidField("item registry ID"))?;
        require(slot.is_empty(), "duplicate item registry ID")?;
        *slot = normalize_base_short_name(full_type)?;
    }
    Ok(ordered)
}

fn vanilla_dictionary_entries<'a>(
    next_info_id: i16,
    items: impl IntoIterator<Item = WorldDictWireEntry<'a>>,
) -> Result<Bytes, ProtocolError> {
    require(next_info_id >= 0, "dictionary next info ID")?;
    let mut entries = PacketWriter::new();
    let mut count = 0i32;
    for entry in items {
        let name = entry.short_name;
        require(!name.is_empty(), "item name")?;
        require(entry.id >= 0 && entry.id < next_info_id, "item registry ID")?;
        // Base vanilla dictionary only emits non-modded info records (vanilla=0x02, obsolete=0x04, removed=0x08).
        require(
            entry.flags & !(0x02 | 0x04 | 0x08) == 0,
            "item dictionary flags",
        )?;
        check_limit("item name", name.len(), i16::MAX as usize)?;
        check_limit(
            "dictionary entries",
            entries.len() + 6 + name.len(),
            TRANSFER_LIMIT,
        )?;
        entries.write_i16_be(entry.id);
        entries.write_u8(0); // Base module index
        entries.write_pz_string_i16(name)?;
        entries.write_u8(entry.flags);
        count = count
            .checked_add(1)
            .ok_or(ProtocolError::InvalidField("item count"))?;
    }
    let mut w = PacketWriter::new();
    w.write_i32_be(1);
    w.write_i16_be(next_info_id);
    w.write_u8(0); // next object id
    w.write_i32_be(0); // next sprite id
    for name in ["pz-vanilla", "Base"] {
        w.write_i32_be(1);
        w.write_pz_string_i16(name)?;
    }
    w.write_i32_be(count);
    w.write_bytes(entries.as_slice());
    // Empty buildable, object and sprite lists.
    for _ in 0..3 {
        w.write_i32_be(0);
    }
    for names in [
        &["Generic"][..],
        &[
            "SpriteConfigs",
            "SpriteOverlayConfigs",
            "ContextMenuConfigs",
        ],
    ] {
        w.write_i32_be(names.len() as i32);
        for name in names {
            w.write_pz_string_i16(name)?;
            w.write_i32_be(6); // byte size of an empty registry
            w.write_i16_be(0);
            w.write_i32_be(0);
        }
    }
    w.write_pz_string_i16("DICTIONARY_PACKET_END")?;
    Ok(w.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_dict_registry_ids_match_connection_details_wire_table_one_to_one() {
        let input = vec![
            "Base.Zebra".to_owned(),
            "Base.Axe".to_owned(),
            "Bandage".to_owned(),
            "Base.Axe".to_owned(),
            "Base.Apple".to_owned(),
        ];
        let ids = world_dict_item_registry_ids(&input).unwrap();
        assert_eq!(ids.len(), 4);
        assert_eq!(ids.get("Base.Apple"), Some(&0));
        assert_eq!(ids.get("Base.Axe"), Some(&1));
        assert_eq!(ids.get("Base.Bandage"), Some(&2));
        assert_eq!(ids.get("Base.Zebra"), Some(&3));

        let ordered = world_dict_ordered_short_names(&ids).unwrap();
        assert_eq!(ordered, vec!["Apple", "Axe", "Bandage", "Zebra"]);

        let details = connection_details(8, ordered).unwrap();
        let start = details
            .windows(12)
            .position(|w| w == b"\0\npz-vanilla")
            .unwrap()
            - 19;
        let mut r = PacketReader::new(&details[start..]);
        let dict_len = r.read_u32_be().unwrap() as usize;
        assert_eq!(dict_len, r.remaining());
        assert_eq!(r.read_i32_be().unwrap(), 1);
        assert_eq!(r.read_i16_be().unwrap(), 4);
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_i32_be().unwrap(), 0);
        assert_eq!(r.read_i32_be().unwrap(), 1);
        assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
        assert_eq!(r.read_i32_be().unwrap(), 1);
        assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
        let item_count = r.read_i32_be().unwrap() as usize;
        assert_eq!(item_count, ids.len());

        let mut decoded = BTreeMap::new();
        for _ in 0..item_count {
            let wire_id = r.read_i16_be().unwrap();
            assert_eq!(r.read_u8().unwrap(), 0);
            let short = r.read_pz_string_i16().unwrap();
            assert_eq!(r.read_u8().unwrap(), 2);
            decoded.insert(format!("Base.{short}"), wire_id);
        }
        assert_eq!(decoded, ids);
    }

    #[test]
    fn connection_details_emits_explicit_muscle_strain_factor_and_persisted_dict_flags() {
        let entries = [
            WorldDictWireEntry {
                id: 4360,
                short_name: "Axe",
                flags: 0x02,
            },
            WorldDictWireEntry {
                id: 4361,
                short_name: "OldModItem",
                flags: 0x02 | 0x08,
            },
        ];
        let details = connection_details_with_dictionary(16, 4362, entries).unwrap();

        let sand_pos = details.windows(4).position(|w| w == b"SAND").unwrap();
        let mut r = PacketReader::new(&details[sand_pos + 4..]);
        assert_eq!(r.read_i32_be().unwrap(), 253);
        assert_eq!(r.read_i32_be().unwrap(), 6);
        let sandbox_count = r.read_i32_be().unwrap() as usize;
        let mut sandbox = BTreeMap::new();
        for _ in 0..sandbox_count {
            let k = r.read_pz_string_i16().unwrap();
            let v = r.read_pz_string_i16().unwrap();
            sandbox.insert(k, v);
        }
        assert_eq!(
            sandbox.get("MuscleStrainFactor").map(String::as_str),
            Some("1.0")
        );
        assert_eq!(
            sandbox.get("WaterShutModifier").map(String::as_str),
            Some("14")
        );
        assert_eq!(
            sandbox.get("ElecShutModifier").map(String::as_str),
            Some("14")
        );
        assert_eq!(sandbox.get("DayLength").map(String::as_str), Some("4"));

        let wd_start = details
            .windows(12)
            .position(|w| w == b"\0\npz-vanilla")
            .unwrap()
            - 19;
        let mut wd = PacketReader::new(&details[wd_start..]);
        let dict_len = wd.read_u32_be().unwrap() as usize;
        assert_eq!(dict_len, wd.remaining());
        assert_eq!(wd.read_i32_be().unwrap(), 1);
        assert_eq!(wd.read_i16_be().unwrap(), 4362);
        assert_eq!(wd.read_u8().unwrap(), 0);
        assert_eq!(wd.read_i32_be().unwrap(), 0);
        assert_eq!(wd.read_i32_be().unwrap(), 1);
        assert_eq!(wd.read_pz_string_i16().unwrap(), "pz-vanilla");
        assert_eq!(wd.read_i32_be().unwrap(), 1);
        assert_eq!(wd.read_pz_string_i16().unwrap(), "Base");
        assert_eq!(wd.read_i32_be().unwrap(), 2);
        assert_eq!(wd.read_i16_be().unwrap(), 4360);
        assert_eq!(wd.read_u8().unwrap(), 0);
        assert_eq!(wd.read_pz_string_i16().unwrap(), "Axe");
        assert_eq!(wd.read_u8().unwrap(), 0x02);
        assert_eq!(wd.read_i16_be().unwrap(), 4361);
        assert_eq!(wd.read_u8().unwrap(), 0);
        assert_eq!(wd.read_pz_string_i16().unwrap(), "OldModItem");
        assert_eq!(wd.read_u8().unwrap(), 0x0A);
    }
}
