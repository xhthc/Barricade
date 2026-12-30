use std::net::SocketAddr;
use std::time::Duration;

use barricade_raknet::{RakNetConfig, RakNetServer};
use tokio::sync::{mpsc, watch};
use tracing::warn;

use crate::ServerError;
use crate::chunks::ChunkProvider;
use crate::config::ServerConfig;
use crate::engine::{EngineSummary, ServerEngine};

pub fn build_raknet_config(config: &ServerConfig) -> RakNetConfig {
    // Leave room for the engine to count rejections and enforce per-frame strikes.
    RakNetConfig {
        bind_addr: config.bind_addr,
        max_connections: config.max_players.saturating_add(4),
        max_packets_per_sec_per_peer: config
            .max_packets_per_sec
            .saturating_mul(2)
            .max(config.max_packets_per_sec),
        ..RakNetConfig::default()
    }
}

pub struct BoundServer {
    account_lock: std::fs::File,
    transport: RakNetServer,
    engine: ServerEngine,
    /// Clone before `run` to submit trusted combat outcomes. Absent when zombies are disabled.
    pub zombie_events: Option<mpsc::Sender<crate::ZombieEvent>>,
}

impl BoundServer {
    pub async fn bind(config: ServerConfig) -> Result<Self, ServerError> {
        // Preflight without opening files. The engine initializes the same verified local provider.
        drop(crate::engine::stock_transport_auth(&config)?);
        let transport_config = build_raknet_config(&config);
        let (account_lock, mut engine) = tokio::task::spawn_blocking(move || {
            let lock = crate::auth::AccountStore::lock_server(&config.save_dir)
                .map_err(crate::storage::StorageError::from)?;
            let engine = ServerEngine::new(config)?;
            Ok::<_, ServerError>((lock, engine))
        })
        .await??;
        let transport = RakNetServer::bind(transport_config).await?;
        let zombie_events = engine.attach_combat();
        Ok(Self {
            account_lock,
            transport,
            engine,
            zombie_events,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.transport.local_addr()
    }

    pub fn set_chunk_provider(&mut self, provider: impl ChunkProvider + 'static) {
        self.engine.set_chunk_provider(provider);
    }

    pub fn set_loot_tables(&mut self, tables: Option<barricade_formats::LootTables>) {
        self.engine.set_loot_tables(tables);
    }

    pub async fn run(self, shutdown: watch::Receiver<bool>) -> EngineSummary {
        let _account_lock = self.account_lock;
        let (handle, events) = self.transport.spawn();
        let summary = self.engine.run(events, handle.clone(), shutdown).await;
        if !handle.shutdown_and_wait(Duration::from_secs(1)).await {
            warn!("timed out waiting for RakNet shutdown");
        }
        summary
    }
}
