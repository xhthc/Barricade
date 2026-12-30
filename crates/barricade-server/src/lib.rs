//! Multiplayer runtime driven by transport events.

pub mod chunks;
mod combat;
pub mod config;
pub mod engine;
mod handler;
pub mod item_factory;
pub mod rate_limit;
pub mod session;
pub mod storage;
pub mod transport;
pub mod world;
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
