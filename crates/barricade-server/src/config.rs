use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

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

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
    pub max_players: usize,
    pub tick_rate_hz: u32,
    pub world_name: String,
    pub world_seed: u64,
    pub save_dir: PathBuf,
    /// Optional stock game root containing media/scripts.
    pub game_dir: Option<PathBuf>,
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
    pub max_packets_per_sec: u32,
    pub strict_unknown_packets: bool,
    pub rate_limit_burst: u32,
    pub rate_limit_disconnect_strikes: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let transport = RakNetConfig::default();
        Self {
            bind_addr: transport.bind_addr,
            max_players: transport.max_connections,
            tick_rate_hz: 20,
            world_name: "barricade".into(),
            world_seed: DEFAULT_WORLD_SEED,
            save_dir: "data/world".into(),
            game_dir: None,
            autosave_interval_secs: 60,
            server_name: "Barricade".into(),
            zombies_enabled: false,
            max_active_zombies: 512,
            day_length_seconds: 3600,
            pvp: false,
            safety_system: true,
            max_packets_per_sec: 512,
            strict_unknown_packets: false,
            rate_limit_burst: 512,
            rate_limit_disconnect_strikes: 20,
        }
    }
}

impl ServerConfig {
    pub fn load(path: Option<&Path>, bind: Option<SocketAddr>) -> Result<Self, ConfigError> {
        let mut config = match path {
            Some(path) => {
                let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
                    path: path.into(),
                    source,
                })?;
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

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_max_players(self.max_players)?;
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
