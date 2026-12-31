use std::collections::{HashMap, VecDeque, hash_map::Entry};
use std::net::SocketAddr;
use std::time::Instant;

use barricade_core::{OnlineId, PeerId, ServerTick, WorldPos};
use barricade_protocol::packets::{
    BodyPartState, ConnectedAttachment, CreatePlayerResponse, PlayerStatsPacket,
};
use barricade_protocol::{GamePacketFrame, ProtocolError};

use crate::config::{ConfigError, validate_max_players};
use crate::rate_limit::PeerRateLimiter;
use crate::storage::StorageError;
use crate::world::{CharacterSnapshot, HealthChange, WorldError, WorldState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Handshaking,
    Authenticating,
    LoadingWorld,
    InWorld,
    Disconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadingStage {
    Profile(u8),
    Queue,
    Request(u8),
    PreSpawn,
}

#[derive(Debug, Default)]
pub struct PeerMetrics {
    pub rx_packets: u64,
    pub rx_bytes: u64,
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub unknown_packets: u64,
    pub malformed_packets: u64,
    pub rate_limited_drops: u64,
}

#[derive(Debug)]
pub struct PeerSession {
    pub peer_id: PeerId,
    pub online_id: OnlineId,
    /// Strictly monotonic per-session fence guarding against OnlineId reuse races.
    pub session_generation: u64,
    pub addr: SocketAddr,
    pub client_guid: u64,
    pub mtu: u16,
    pub state: SessionState,
    pub(crate) was_in_world: bool,
    pub(crate) loading: LoadingStage,
    pub(crate) account_role: crate::auth::AccountRole,
    pub(crate) account_verified: bool,
    pub(crate) cheats: Vec<u8>,
    pub(crate) checksum_verified: bool,
    pub(crate) chunk_grid_width: u8,
    pub(crate) appearance: Option<CreatePlayerResponse>,
    pub(crate) awaiting_initial_grid: bool,
    pub(crate) last_movement_tx: Option<Instant>,
    pub(crate) last_movement_packet: Option<GamePacketFrame>,
    pub(crate) character: CharacterSnapshot,
    /// Last validated SyncClothing ID order. SyncVisuals rows are anonymous and positional.
    pub(crate) visual_order: Vec<i32>,
    pub(crate) parts: [BodyPartState; 17],
    pub(crate) next_bleed_ms: Option<u64>,
    pub(crate) next_body_ms: u64,
    pub(crate) last_fitness_step: Option<u64>,
    pub(crate) body_stats: Option<PlayerStatsPacket>,
    pub(crate) pending_fall: Option<(bool, WorldPos, u64)>,
    pub(crate) last_landing_ms: Option<u64>,
    pub(crate) last_attack_ms: Option<u64>,
    pub(crate) last_world_shout_ms: Option<u64>,
    pub(crate) safety_enabled: bool,
    pub(crate) safety_cooldown: Option<Instant>,
    pub(crate) logout_until: Option<Instant>,
    pub(crate) last_stats_tick: ServerTick,
    pub(crate) chat_window_start: Option<Instant>,
    pub(crate) chat_window_count: u8,
    pub username: Option<String>,
    pub connected_at_tick: ServerTick,
    pub last_activity_tick: ServerTick,
    pub rate_limiter: PeerRateLimiter,
    pub metrics: PeerMetrics,
}

impl PeerSession {
    /// Keep the live equipment and the persisted inventory in sync on lethal damage.
    pub(crate) fn god_mode(&self) -> bool {
        self.account_verified
            && self.account_role == crate::auth::AccountRole::Admin
            && self.cheats.contains(&0)
    }

    pub(crate) fn take_damage(
        &mut self,
        world: &mut WorldState,
        damage: f32,
    ) -> Result<Option<i16>, WorldError> {
        if (self.state != SessionState::InWorld && self.logout_until.is_none())
            || self.character.dead
            || world
                .player(self.online_id)
                .is_none_or(|p| p.peer_id != self.peer_id)
        {
            return Err(WorldError::InvalidDamage);
        }
        if self.god_mode() {
            return Ok(None);
        }
        let body = world.change_player_health(self.online_id, HealthChange::Damage(damage))?;
        if let Some(body_id) = body {
            if let Some(user) = &self.username {
                world.schedule_reanimation(
                    body_id,
                    user,
                    self.parts.iter().any(|part| part.infected),
                );
            }
            world.remember_worn(&self.character);
            self.character.die();
        }
        Ok(body)
    }

    pub(crate) fn checkpoint(&mut self, world: &mut WorldState) -> Result<(), StorageError> {
        if !self.was_in_world {
            return Ok(());
        }
        let stats = self.player_stats_packet();
        let player = self
            .appearance
            .as_mut()
            .ok_or(StorageError::InvalidData("missing active character"))?;
        let pos = world
            .player(self.online_id)
            .ok_or(StorageError::InvalidData("missing active player"))?
            .pos;
        player.bind_session(self.online_id, pos)?;
        player.set_body_state(&self.parts)?;
        self.character.character_blob = player.encode_saved(&stats)?;
        world.set_character(self.online_id, self.character.clone())?;
        Ok(())
    }

    pub(crate) fn connected_attachments(
        &self,
        world: &WorldState,
    ) -> Result<Vec<ConnectedAttachment>, ProtocolError> {
        self.character
            .hotbar
            .values()
            .filter(|attached| {
                self.character.primary_hand != Some(attached.item)
                    && self.character.secondary_hand != Some(attached.item)
            })
            .map(|attached| {
                let record = world
                    .get_item(attached.item)
                    .ok_or(ProtocolError::InvalidField("missing hotbar item"))?;
                let item_id = i32::try_from(attached.item.0)
                    .map_err(|_| ProtocolError::InvalidField("hotbar item ID"))?;
                Ok(ConnectedAttachment {
                    location: attached.model.clone(),
                    full_type: record.full_type.clone(),
                    item_id,
                })
            })
            .collect()
    }

    pub(crate) fn spawn_pos(&self, world: &WorldState, spawn: WorldPos) -> WorldPos {
        self.username
            .as_deref()
            .and_then(|name| world.profile(name))
            .map_or(spawn, |profile| {
                if profile.health == 0.0 {
                    world
                        .safehouse_respawn_position(&profile.username)
                        .unwrap_or(profile.last_pos)
                } else {
                    profile.last_pos
                }
            })
    }

    pub(crate) fn player_stats_packet(&self) -> PlayerStatsPacket {
        let mut stats = self.character.stats_packet(self.online_id);
        if let Some(player) = &self.appearance {
            player.restore_moodles(&mut stats);
        }
        if let Some(body) = &self.body_stats {
            stats.carry_moodles(body);
        }
        if let Some(level) = self
            .appearance
            .as_ref()
            .and_then(|p| p.perk_level("Fitness").ok())
        {
            stats.stats[5] = f32::from(level) / 5.0 - 1.0;
        }
        self.character.apply_physiology(&mut stats);
        stats
    }
}

#[derive(Debug)]
pub struct SessionManager {
    sessions: HashMap<PeerId, PeerSession>,
    /// FIFO recycling queue so freshly freed `OnlineId`s are not immediately reused.
    free_ids: VecDeque<OnlineId>,
    next_generation: u64,
}

impl SessionManager {
    pub fn new(max_players: usize) -> Result<Self, ConfigError> {
        validate_max_players(max_players)?;
        Ok(Self {
            sessions: HashMap::with_capacity(max_players),
            free_ids: (0..max_players as i16).map(OnlineId).collect(),
            next_generation: 1,
        })
    }

    pub fn admit_peer(
        &mut self,
        peer_id: PeerId,
        addr: SocketAddr,
        client_guid: u64,
        mtu: u16,
        tick: ServerTick,
        rate_limiter: PeerRateLimiter,
    ) -> Option<OnlineId> {
        let Entry::Vacant(slot) = self.sessions.entry(peer_id) else {
            return None;
        };
        let online_id = self.free_ids.pop_front()?;
        let session_generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        slot.insert(PeerSession {
            peer_id,
            online_id,
            session_generation,
            addr,
            client_guid,
            mtu,
            state: SessionState::Handshaking,
            was_in_world: false,
            loading: LoadingStage::Profile(0),
            account_role: crate::auth::AccountRole::User,
            account_verified: false,
            cheats: Vec::new(),
            checksum_verified: false,
            chunk_grid_width: 13,
            appearance: None,
            awaiting_initial_grid: true,
            last_movement_tx: None,
            last_movement_packet: None,
            character: CharacterSnapshot::default(),
            visual_order: Vec::new(),
            parts: std::array::from_fn(|_| BodyPartState::default()),
            next_bleed_ms: None,
            next_body_ms: 0,
            last_fitness_step: None,
            body_stats: None,
            pending_fall: None,
            last_landing_ms: None,
            last_attack_ms: None,
            last_world_shout_ms: None,
            safety_enabled: true,
            safety_cooldown: None,
            logout_until: None,
            last_stats_tick: tick,
            chat_window_start: None,
            chat_window_count: 0,
            username: None,
            connected_at_tick: tick,
            last_activity_tick: tick,
            rate_limiter,
            metrics: PeerMetrics::default(),
        });
        Some(online_id)
    }

    pub fn remove_peer(&mut self, peer: PeerId) -> Option<PeerSession> {
        let session = self.sessions.remove(&peer)?;
        self.free_ids.push_back(session.online_id);
        Some(session)
    }

    pub fn get(&self, peer: PeerId) -> Option<&PeerSession> {
        self.sessions.get(&peer)
    }

    pub fn get_mut(&mut self, peer: PeerId) -> Option<&mut PeerSession> {
        self.sessions.get_mut(&peer)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.free_ids.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PeerSession> {
        self.sessions.values()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut PeerSession> {
        self.sessions.values_mut()
    }

    pub(crate) fn in_world(&self) -> impl Iterator<Item = &PeerSession> {
        self.iter().filter(|s| s.state == SessionState::InWorld)
    }
}
