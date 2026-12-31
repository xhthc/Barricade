use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use barricade_formats::SandboxConfig;
use barricade_protocol::packets::OFFLINE_SANDBOX;
use barricade_raknet::RakNetConfig;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("{0}")]
    Invalid(&'static str),
}

/// Deterministic non-zero default seed for fresh worlds (`<= i64::MAX` for TOML compatibility).
pub const DEFAULT_WORLD_SEED: u64 = 0x4B4E_4F58_4234_3233;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SafehouseSettings {
    pub player_safehouse: bool,
    pub admin_safehouse: bool,
    pub allow_trespass: bool,
    pub allow_loot: bool,
    pub allow_respawn: bool,
    pub allow_non_residential: bool,
    pub removal_time_hours: u32,
    pub hit_points: u16,
}

impl Default for SafehouseSettings {
    fn default() -> Self {
        Self {
            player_safehouse: false,
            admin_safehouse: false,
            allow_trespass: true,
            allow_loot: true,
            allow_respawn: false,
            allow_non_residential: false,
            removal_time_hours: 144,
            hit_points: 3,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
    /// Reject startup unless a verified Steam transport has been wired.
    pub steam_auth_required: bool,
    /// Deliberate process-local opt-in; cannot be enabled by a TOML file.
    #[serde(skip)]
    pub allow_insecure_nosteam_bind: bool,
    pub max_players: usize,
    pub tick_rate_hz: u32,
    pub world_name: String,
    pub world_seed: u64,
    pub save_dir: PathBuf,
    pub auth_mode: crate::auth::AuthMode,
    pub allow_empty_password: bool,
    pub admin_users: Vec<String>,
    pub do_lua_checksum: bool,
    /// Trusted totals for this game build and exact mod loadout, never learned from a client.
    pub lua_checksum: Option<String>,
    pub script_checksum: Option<String>,
    pub animation_checksum: Option<String>,
    /// Optional stock game root containing media/scripts.
    pub game_dir: Option<PathBuf>,
    /// Optional vehicle definitions for an embedded server without installed game data.
    #[serde(skip)]
    pub vehicle_script: Option<String>,
    /// Allow live vehicles when a compatible vehicle catalogue is available.
    pub vehicles_enabled: bool,
    pub sandbox_preset: String,
    #[serde(deserialize_with = "sandbox_values")]
    pub sandbox: BTreeMap<String, String>,
    /// Zero disables periodic saves. Shutdown still flushes dirty state.
    pub autosave_interval_secs: u64,
    pub server_name: String,
    /// Enables zombie placement, simulation and authority exchange.
    pub zombies_enabled: bool,
    pub max_active_zombies: usize,
    /// Real seconds per in-game day for character metabolism.
    pub day_length_seconds: u32,
    pub pvp: bool,
    pub safety_system: bool,
    pub safety_disconnect_delay: u8,
    pub max_packets_per_sec: u32,
    pub strict_unknown_packets: bool,
    pub rate_limit_burst: u32,
    pub rate_limit_disconnect_strikes: u32,
    pub safehouses: SafehouseSettings,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let transport = RakNetConfig::default();
        Self {
            bind_addr: transport.bind_addr,
            steam_auth_required: false,
            allow_insecure_nosteam_bind: false,
            max_players: transport.max_connections,
            tick_rate_hz: 20,
            world_name: "barricade".into(),
            world_seed: DEFAULT_WORLD_SEED,
            save_dir: "data/world".into(),
            auth_mode: crate::auth::AuthMode::Open,
            allow_empty_password: true,
            admin_users: Vec::new(),
            do_lua_checksum: false,
            lua_checksum: None,
            script_checksum: None,
            animation_checksum: None,
            game_dir: None,
            vehicle_script: None,
            vehicles_enabled: true,
            sandbox_preset: "Apocalypse".into(),
            sandbox: BTreeMap::new(),
            autosave_interval_secs: 60,
            server_name: "Barricade".into(),
            zombies_enabled: false,
            max_active_zombies: 512,
            day_length_seconds: 3600,
            pvp: false,
            safety_system: true,
            safety_disconnect_delay: 60,
            max_packets_per_sec: 512,
            strict_unknown_packets: false,
            rate_limit_burst: 512,
            rate_limit_disconnect_strikes: 20,
            safehouses: Default::default(),
        }
    }
}

fn sandbox_values<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    flatten_sandbox(toml::Table::deserialize(d)?).map_err(serde::de::Error::custom)
}

fn flatten_sandbox(table: toml::Table) -> Result<BTreeMap<String, String>, &'static str> {
    let mut values = BTreeMap::new();
    let mut insert = |key: String, value: toml::Value| {
        let text = match value {
            toml::Value::String(s) => s,
            toml::Value::Boolean(_) | toml::Value::Integer(_) | toml::Value::Float(_) => {
                value.to_string()
            }
            _ => return Err("expected a scalar sandbox value"),
        };
        if values.insert(key, text).is_some() {
            return Err("duplicate sandbox option");
        }
        Ok(())
    };
    for (key, value) in table {
        if let toml::Value::Table(group) = value {
            for (name, v) in group {
                insert(format!("{key}.{name}"), v)?;
            }
        } else {
            insert(key, value)?;
        }
    }
    Ok(values)
}

fn read_config(path: &Path) -> Result<String, ConfigError> {
    const LIMIT: u64 = 512 * 1024;
    let error = |source| ConfigError::Read {
        path: path.into(),
        source,
    };
    let mut text = String::new();
    File::open(path)
        .map_err(error)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(error)?;
    if text.len() as u64 > LIMIT {
        return Err(ConfigError::Invalid("TOML file exceeds 512 KiB"));
    }
    Ok(text)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PvpSettings {
    pub enabled: bool,
    pub safety: bool,
    pub disconnect_delay: u8,
}

/// Stock presets and save files may already provide an exact day. Only an
/// explicit mode change without such a day needs to be resolved, before the
/// shared sandbox settings are sent to clients.
fn resolve_utility_days(
    sandbox: &mut SandboxConfig,
    overrides: &BTreeMap<String, String>,
    world_seed: u64,
) -> Result<(), crate::ServerError> {
    for (mode, day_key, short_min, salt) in [
        ("WaterShut", "WaterShutModifier", 0_u64, *b"WaterDay"),
        ("ElecShut", "ElecShutModifier", 14_u64, *b"PowerDay"),
    ] {
        if !overrides.contains_key(mode) {
            continue;
        }
        let day = match sandbox.get_i32(mode) {
            Some(1) => -1,
            Some(9) => i32::MAX,
            Some(n @ 2..=8) => {
                let (min, end) = match n {
                    2 => (short_min, 30),
                    3 => (short_min, 60),
                    4 => (short_min, 180),
                    5 => (short_min, 360),
                    6 => (short_min, 1800),
                    7 => (60, 180),
                    _ => (180, 360),
                };
                let roll = barricade_formats::loot::mix64(world_seed ^ u64::from_be_bytes(salt));
                (min + roll % (end - min)) as i32
            }
            _ => return Err(ConfigError::Invalid("utility shutoff mode must be in 1..=9").into()),
        };
        if !overrides.contains_key(day_key) {
            sandbox.set(day_key, day.to_string())?;
        }
    }
    Ok(())
}

impl ServerConfig {
    pub(crate) fn vehicle_catalog(
        &self,
    ) -> Result<barricade_formats::VehicleCatalog, barricade_formats::FormatError> {
        use barricade_formats::VehicleCatalog;
        if !self.vehicles_enabled {
            return Ok(VehicleCatalog::default());
        }
        match (&self.game_dir, &self.vehicle_script) {
            (Some(root), _) => VehicleCatalog::load_from_game_dir(root),
            (None, Some(script)) => VehicleCatalog::parse_vehicles_str(script),
            (None, None) => Ok(VehicleCatalog::default()),
        }
    }

    pub(crate) fn load_sandbox(
        &self,
        world_seed: u64,
    ) -> Result<(SandboxConfig, PvpSettings), crate::ServerError> {
        let mut overrides = SandboxConfig::save_overrides(&self.save_dir)?;
        let path = self.save_dir.join("sandbox.toml");
        match read_config(&path) {
            Ok(text) => {
                let table =
                    toml::from_str(&text).map_err(|source| ConfigError::Parse { path, source })?;
                overrides.extend(flatten_sandbox(table).map_err(ConfigError::Invalid)?);
            }
            Err(ConfigError::Read { source, .. }) if source.kind() == ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
        overrides.extend(self.sandbox.clone());
        if !self.vehicles_enabled {
            overrides.insert("EnableVehicles".into(), "false".into());
        }
        let mut pvp = PvpSettings {
            enabled: self.pvp,
            safety: self.safety_system,
            disconnect_delay: self.safety_disconnect_delay,
        };
        for (key, dest) in [("PVP", &mut pvp.enabled), ("SafetySystem", &mut pvp.safety)] {
            if let Some(value) = overrides.remove(key) {
                *dest = value
                    .parse()
                    .map_err(|_| ConfigError::Invalid("PVP and SafetySystem must be boolean"))?;
            }
        }
        if let Some(value) = overrides.remove("SafetyDisconnectDelay") {
            pvp.disconnect_delay =
                value
                    .parse()
                    .ok()
                    .filter(|v| *v <= 60)
                    .ok_or(ConfigError::Invalid(
                        "SafetyDisconnectDelay must be in 0..=60",
                    ))?;
        }
        let mut sandbox = if let Some(root) = &self.game_dir {
            SandboxConfig::load_from_game_dir(root, &self.sandbox_preset)?
        } else {
            if !self.sandbox_preset.eq_ignore_ascii_case("Apocalypse") {
                return Err(
                    ConfigError::Invalid("selecting a sandbox preset requires --game-dir").into(),
                );
            }
            let extra = [
                ("ZombieLore.Strength", "2"),
                ("ZombieLore.Toughness", "2"),
                ("ZombieLore.Transmission", "1"),
                ("ZombieLore.Mortality", "5"),
                ("ZombieLore.Reanimate", "3"),
                ("GeneratorFuelConsumption", "1.0"),
                ("GeneratorTileRange", "20"),
                ("GeneratorVerticalPowerRange", "3"),
                ("TimeSinceApo", "1"),
                ("ZombieConfig.PopulationMultiplier", "1.0"),
                ("ZombieConfig.PopulationStartMultiplier", "1.0"),
                ("FoodLootNew", "0.6"),
                ("WeaponLootNew", "0.6"),
                ("MedicalLootNew", "0.6"),
                ("RemoveZombieLoot", "false"),
                ("LockedHouses", "6"),
                ("EnableVehicles", "true"),
                ("CarSpawnRate", "3"),
                ("VehicleEasyUse", "false"),
                ("CarGasConsumption", "1.0"),
            ];
            SandboxConfig::from_defaults(
                OFFLINE_SANDBOX
                    .iter()
                    .chain(extra.iter().filter(|(k, _)| {
                        (self.vehicle_script.is_some()
                            && matches!(
                                *k,
                                "EnableVehicles"
                                    | "CarSpawnRate"
                                    | "VehicleEasyUse"
                                    | "CarGasConsumption"
                            ))
                            || overrides.contains_key(*k)
                            || overrides.contains_key(k.trim_end_matches("New"))
                    }))
                    .map(|&(k, v)| (k.into(), v.into())),
            )?
        };
        sandbox.apply_overrides(&overrides)?;
        resolve_utility_days(&mut sandbox, &overrides, world_seed)?;
        Ok((sandbox, pvp))
    }

    pub fn load(path: Option<&Path>, bind: Option<SocketAddr>) -> Result<Self, ConfigError> {
        let mut config = match path {
            Some(path) => {
                let text = read_config(path)?;
                toml::from_str(&text).map_err(|source| ConfigError::Parse {
                    path: path.into(),
                    source,
                })?
            }
            None => Self::default(),
        };
        if let Some(addr) = bind {
            config.bind_addr = addr;
        }
        config.validate()?;
        Ok(config)
    }

    pub(crate) fn auth_policy(&self) -> Result<crate::auth::AuthPolicy, ConfigError> {
        let pins = self.do_lua_checksum.then_some([
            self.lua_checksum.as_deref(),
            self.script_checksum.as_deref(),
            self.animation_checksum.as_deref(),
        ]);
        crate::auth::AuthPolicy::new(self.auth_mode, self.allow_empty_password, pins)
            .map_err(ConfigError::Invalid)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        self.auth_policy()?;
        if self.admin_users.len() > 1024
            || self.admin_users.iter().any(|name| {
                !(2..=32).contains(&name.len())
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
        {
            return Err(ConfigError::Invalid("invalid administrator account name"));
        }
        validate_max_players(self.max_players)?;
        if self.safehouses.hit_points == 0 {
            return Err(ConfigError::Invalid(
                "safehouse hit_points must be positive",
            ));
        }
        if self.safety_disconnect_delay > 60 {
            return Err(ConfigError::Invalid(
                "safety_disconnect_delay must be in 0..=60",
            ));
        }
        if !(1..=16_384).contains(&self.max_active_zombies) {
            return Err(ConfigError::Invalid(
                "max_active_zombies must be in 1..=16384",
            ));
        }
        if self.day_length_seconds == 0 {
            return Err(ConfigError::Invalid("day_length_seconds must be positive"));
        }
        if !(1..=120).contains(&self.tick_rate_hz) {
            return Err(ConfigError::Invalid("tick_rate_hz must be in 1..=120"));
        }
        if self.max_packets_per_sec == 0 {
            return Err(ConfigError::Invalid("max_packets_per_sec must be positive"));
        }
        if self.rate_limit_burst == 0 || self.rate_limit_disconnect_strikes == 0 {
            return Err(ConfigError::Invalid(
                "rate_limit_burst and rate_limit_disconnect_strikes must be positive",
            ));
        }
        if self.world_name.trim().is_empty() {
            return Err(ConfigError::Invalid("world_name must not be empty"));
        }
        if self.server_name.trim().is_empty() || self.server_name.len() > i16::MAX as usize {
            return Err(ConfigError::Invalid(
                "server_name must contain 1..=32767 bytes",
            ));
        }
        if self.world_name.len() > u16::MAX as usize {
            return Err(ConfigError::Invalid("world_name exceeds 65535 bytes"));
        }
        if self.world_seed == 0 {
            return Err(ConfigError::Invalid("world_seed must be non-zero"));
        }
        Ok(())
    }
}

pub(crate) fn validate_max_players(max_players: usize) -> Result<(), ConfigError> {
    if !(1..=1024).contains(&max_players) {
        return Err(ConfigError::Invalid("max_players must be in 1..=1024"));
    }
    Ok(())
}
