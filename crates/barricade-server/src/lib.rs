//! Multiplayer runtime driven by transport events.

pub mod auth;
pub mod chunks;
#[path = "simulation/combat.rs"]
mod combat;
#[path = "runtime/config.rs"]
pub mod config;
#[path = "runtime/engine.rs"]
pub mod engine;
mod handler;
pub mod item_factory;
#[path = "runtime/rate_limit.rs"]
pub mod rate_limit;
#[path = "runtime/session.rs"]
pub mod session;
#[path = "runtime/spatial.rs"]
mod spatial;
pub mod storage;
#[path = "runtime/transport.rs"]
pub mod transport;
pub mod world;
#[path = "simulation/zombies.rs"]
mod zombies;

pub use transport::BoundServer;
pub use zombies::{ZombieEvent, ZombieId};

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Storage(#[from] storage::StorageError),
    #[error(transparent)]
    Transport(#[from] barricade_raknet::RakNetError),
    #[error("loading vanilla game data: {0}")]
    Catalog(#[from] barricade_formats::FormatError),
    #[error("building login data: {0}")]
    Bootstrap(#[from] barricade_protocol::ProtocolError),
    #[error("initializing server: {0}")]
    Startup(#[from] tokio::task::JoinError),
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
