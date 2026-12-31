use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

#[path = "zombie_hearing.rs"]
mod hearing;
#[path = "zombie_population.rs"]
mod population;

use barricade_core::{ChunkCoord, OnlineId, PeerId, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, ProtocolError};
use tokio::sync::mpsc;

use super::{ServerCommand, game};
use crate::chunks::ChunkProvider;
use crate::session::SessionManager;
use crate::world::{
    WorldState,
    population::{PopulationKey, PopulationSettings},
};
use crate::zombies::{
    ZombieAuthorityManager, ZombieEntity, ZombieEvent, ZombieId, ZombiePeer, ZombieSimulation,
};

#[derive(Default)]
struct View {
    visible: BTreeSet<ZombieId>,
    owned: Vec<i16>,
    refreshed: Duration,
    last_snapshot: HashMap<ZombieId, Duration>,
}

pub(super) struct Replication {
    authority: ZombieAuthorityManager,
    last_hit: HashMap<ZombieId, u64>,
    heard: HashMap<ZombieId, (barricade_core::SquareCoord, Duration)>,
    capacity: usize,
    settings: PopulationSettings,
    tracked: HashMap<ZombieId, population::Tracked>,
    live: HashMap<PopulationKey, u16>,
    requested: HashSet<ChunkCoord>,
    loaded: HashSet<ChunkCoord>,
    centers: HashMap<OnlineId, (ChunkCoord, i8)>,
    scan: Vec<ChunkCoord>,
    scan_cursor: usize,
    checked_rooms: HashSet<ChunkCoord>,
    attempts: HashMap<ChunkCoord, Duration>,
    positions: HashMap<ChunkCoord, Vec<(WorldPos, i32)>>,
    actor_scratch: Vec<(ZombieId, population::Tracked)>,
    player_scratch: Vec<WorldPos>,
    sounds: VecDeque<(WorldSoundPacket, Duration)>,
    last_rally: Duration,
    last_sound: Duration,
    legacy_density: f32,
    now: Duration,
    spawn_origins: HashMap<OnlineId, (WorldPos, Duration)>,
    combat: Option<mpsc::Receiver<ZombieEvent>>,
    views: HashMap<PeerId, View>,
}

fn record(entity: ZombieEntity, goal: Option<barricade_core::SquareCoord>) -> ZombiePacketRecord {
    ZombiePacketRecord {
        zombie_id: entity.id.0,
        x: entity.pos.x,
        y: entity.pos.y,
        z: (entity.pos.z != 0).then_some(entity.pos.z),
        outfit: entity.outfit_id,
        variables: entity.player_body.map(|_| 1 << 5),
        body_id: entity.player_body,
        health: entity.health,
        goal: goal.map(|p| ZombieGoal::Sound([p.x as f32, p.y as f32, f32::from(p.z)])),
        walk: entity.walk_type,
        facing: entity.facing,
        state: (entity.state != 0).then_some(entity.state),
        target: entity.target.map(|id| ZombieTarget {
            player_id: id.0,
            time_since_seen_flesh: 0,
            target_angle: 0,
        }),
        ..Default::default()
    }
}

#[test]
fn zombie_attack_interval_is_per_entity() {
    let mut z = Replication::new(
        4,
        &barricade_formats::SandboxConfig::from_defaults([]).unwrap(),
    );
    let pos = WorldPos {
        x: 1.0,
        y: 1.0,
        z: 0,
    };
    let first = z.authority.spawn_zombie(pos, 1).unwrap();
    let second = z.authority.spawn_zombie(pos, 2).unwrap();
    assert!(z.try_contact::<()>(first, 9, None, |_, _| None).is_none());
    assert!(z.try_contact(first, 10, None, |_, _| Some(())).is_some());
    for now in [10, 410, 1009] {
        assert!(z.attacker(first, now).is_none(), "{now}");
        assert!(z.attacker(second, now).is_some());
    }
    assert!(z.attacker(first, 1210).is_some());
}

fn sync(
    peer: PeerId,
    entities: &[ZombieEntity],
    id: PacketId,
    heard: &HashMap<ZombieId, (barricade_core::SquareCoord, Duration)>,
) -> Result<ServerCommand, ProtocolError> {
    let packet = ZombieSynchronizationPacket {
        neighbor: entities
            .iter()
            .any(|e| e.owner_peer.is_some_and(|owner| owner != peer)),
        records: entities
            .iter()
            .map(|e| record(*e, heard.get(&e.id).map(|(p, _)| *p)))
            .collect(),
    };
    Ok(game(peer, packet.encode(id)?))
}

impl Replication {
    pub(super) fn overlaps_safehouse(&self, bounds: crate::world::SafehouseBounds) -> bool {
        self.authority
            .snapshots()
            .any(|z| bounds.contains_pos(z.pos))
    }

    pub(super) fn reanimate(&mut self, body: i16, pos: WorldPos, outfit: i32) -> bool {
        self.remaining_capacity() > 0 && self.authority.reanimate(body, pos, outfit).is_some()
    }

    fn remaining_capacity(&self) -> usize {
        self.capacity.saturating_sub(self.authority.active_count())
    }

    pub(super) fn new(capacity: usize, sandbox: &barricade_formats::SandboxConfig) -> Self {
        let factor = |key| sandbox.get_f32(key).unwrap_or(1.0);
        Self {
            authority: ZombieAuthorityManager::default(),
            last_hit: HashMap::new(),
            heard: HashMap::new(),
            capacity,
            settings: PopulationSettings::new(sandbox),
            legacy_density: factor("ZombieConfig.PopulationMultiplier")
                * factor("ZombieConfig.PopulationStartMultiplier"),
            tracked: HashMap::new(),
            live: HashMap::new(),
            requested: HashSet::new(),
            loaded: HashSet::new(),
            centers: HashMap::new(),
            scan: Vec::new(),
            scan_cursor: 0,
            checked_rooms: HashSet::new(),
            attempts: HashMap::new(),
            positions: HashMap::new(),
            actor_scratch: Vec::new(),
            player_scratch: Vec::new(),
            sounds: VecDeque::new(),
            last_rally: Duration::ZERO,
            last_sound: Duration::ZERO,
            now: Duration::ZERO,
            spawn_origins: HashMap::new(),
            combat: None,
            views: HashMap::new(),
        }
    }

    pub(super) fn combat_channel(&mut self) -> mpsc::Sender<ZombieEvent> {
        let (tx, rx) = mpsc::channel(300);
        self.combat = Some(rx);
        tx
    }

    fn attacker(&self, id: ZombieId, now: u64) -> Option<ZombieEntity> {
        if self
            .last_hit
            .get(&id)
            .is_some_and(|last| now.saturating_sub(*last) < 1_100)
        {
            return None;
        }
        self.authority.snapshot(id)
    }

    fn surrounding_thumpers(&self, owner: PeerId, pos: WorldPos) -> i32 {
        // IsoMovingObject.getSurroundingThumpers counts horizontal distance, including self.
        self.authority
            .relevant_ids(owner)
            .filter_map(|id| self.authority.snapshot(id))
            .filter(|z| z.health > 0 && (z.pos.x - pos.x).hypot(z.pos.y - pos.y) < 1.5)
            .count() as i32
    }

    /// Commit the per-zombie contact cooldown only when the authoritative contact succeeds.
    /// A thump also needs the nearby crowd count; bites do not scan that crowd.
    pub(super) fn try_contact<T>(
        &mut self,
        id: ZombieId,
        now: u64,
        thumper_owner: Option<PeerId>,
        apply: impl FnOnce(ZombieEntity, i32) -> Option<T>,
    ) -> Option<T> {
        let zombie = self.attacker(id, now)?;
        let surrounding =
            thumper_owner.map_or(0, |peer| self.surrounding_thumpers(peer, zombie.pos));
        let effect = apply(zombie, surrounding)?;
        self.last_hit.insert(id, now);
        Some(effect)
    }

    pub(super) fn target(&self, peer: PeerId, id: ZombieId) -> Option<ZombieEntity> {
        self.authority
            .snapshot(id)
            .filter(|z| self.authority.relevant(peer, z.pos))
    }

    pub(super) fn damage(
        &mut self,
        world: &mut WorldState,
        id: ZombieId,
        amount: f32,
    ) -> Option<ZombieEntity> {
        let mut zombie = self.authority.snapshot(id)?;
        if crate::combat::damage_zombie(&mut zombie, amount)? {
            self.last_hit.remove(&id);
            self.heard.remove(&id);
            self.population_death(world, id);
        }
        self.authority.set_health(id, zombie.health);
        Some(zombie)
    }

    pub(super) fn retire_from_view(&mut self, peer: PeerId, id: ZombieId) -> bool {
        // A later delete would interrupt DeadZombiePacket's postponed death animation.
        self.views
            .get_mut(&peer)
            .is_some_and(|v| v.visible.remove(&id))
    }

    pub(super) fn load_chunk(
        &mut self,
        coord: ChunkCoord,
        provider: &dyn ChunkProvider,
        world: &mut WorldState,
    ) {
        self.population_load_chunk(coord, provider, world);
    }

    pub(super) fn disconnect(&mut self, peer: PeerId) {
        self.views.remove(&peer);
        self.authority.clear_peer(peer);
    }

    pub(super) fn tick(
        &mut self,
        elapsed: Duration,
        sessions: &SessionManager,
        world: &mut WorldState,
        provider: &dyn ChunkProvider,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        self.heard.retain(|_, (_, until)| elapsed < *until);
        let peers = Self::participants(sessions, world);
        self.authority
            .update_authority(elapsed.as_millis() as u64, peers);
        self.apply_events(sessions, world, out)?;
        self.population_tick(elapsed, sessions, world, provider);
        for session in sessions.in_world() {
            self.sync_view(session.peer_id, elapsed, out)?;
        }
        Ok(())
    }

    fn participants<'a>(
        sessions: &'a SessionManager,
        world: &'a WorldState,
    ) -> impl Iterator<Item = ZombiePeer> + 'a {
        sessions
            .in_world()
            .filter(|s| !s.character.dead)
            .filter_map(|s| {
                Some(ZombiePeer {
                    peer_id: s.peer_id,
                    online_id: s.online_id,
                    pos: world.player(s.online_id)?.pos,
                    relevant_range: super::CHUNK_GRID_WIDTH / 2 + 2,
                })
            })
    }

    fn apply_events(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        if let Some(events) = &mut self.combat {
            for _ in 0..events.len() {
                let Ok(event) = events.try_recv() else { break };
                match event {
                    ZombieEvent::RemoveCorpse(body_id) => {
                        let Some(body) = world.corpse(body_id) else {
                            continue;
                        };
                        let pos = body.pos;
                        let character = if body.was_zombie {
                            CharacterId::Zombie(body.former_online_id)
                        } else {
                            CharacterId::Player(body.former_online_id)
                        };
                        let packet = RemoveCorpseFromMapPacket { body_id, character }.encode()?;
                        if world.remove_empty_corpse(body_id) {
                            for viewer in sessions
                                .in_world()
                                .filter(|s| self.authority.relevant(s.peer_id, pos))
                            {
                                out.push(game(viewer.peer_id, packet.clone()));
                            }
                        }
                    }
                    ZombieEvent::Died(id) => {
                        self.authority.died(id);
                        self.heard.remove(&id);
                        self.last_hit.remove(&id);
                    }
                    ZombieEvent::Slow {
                        source,
                        target,
                        timer,
                        factor,
                    } => {
                        if let Some(player) = world.player(target)
                            && self
                                .authority
                                .snapshot(source)
                                .is_some_and(|z| z.target == Some(target))
                            && timer.is_finite()
                            && timer >= 0.0
                            && (0.0..=1.0).contains(&factor)
                        {
                            let packet = SlowFactorPacket {
                                player_id: target.0,
                                slow_timer: timer,
                                slow_factor: factor,
                            };
                            out.push(game(player.peer_id, packet.encode()?));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn sync_view(
        &mut self,
        peer: PeerId,
        elapsed: Duration,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let view = self.views.entry(peer).or_default();
        let visible: BTreeSet<_> = self.authority.relevant_ids(peer).collect();
        let removed: Vec<_> = view.visible.difference(&visible).map(|id| id.0).collect();
        if !removed.is_empty() {
            out.push(game(
                peer,
                ZombieDeleteOnClientPacket { ids: removed }.encode()?,
            ));
        }
        let owned: Vec<_> = self.authority.owner_ids(peer).map(|id| id.0).collect();
        if view.owned != owned
            || (!owned.is_empty()
                && elapsed.saturating_sub(view.refreshed) >= Duration::from_secs(3))
        {
            // A former observer needs fresh state before it can simulate its new authority.
            for &id in &owned {
                if view.owned.binary_search(&id).is_err() {
                    view.last_snapshot.remove(&ZombieId(id));
                }
            }
            let packet = ZombieListPacket { ids: owned };
            out.push(game(peer, packet.encode()?));
            view.owned = packet.ids;
            view.refreshed = elapsed;
        }
        view.last_snapshot.retain(|id, _| visible.contains(id));
        // Include observers, not just owners. A 3s refresh leaves 500ms for scheduler jitter.
        // Client requests are still budgeted; they cannot starve the periodic snapshot.
        let mut snapshots = self.authority.drain_requests(peer);
        for z in &snapshots {
            view.last_snapshot.insert(z.id, elapsed);
        }
        for &id in &visible {
            if heartbeat_due(view.last_snapshot.get(&id).copied(), elapsed)
                && let Some(z) = self.authority.snapshot(id)
            {
                snapshots.push(z);
                view.last_snapshot.insert(id, elapsed);
            }
        }
        view.visible = visible;
        for batch in snapshots.chunks(300) {
            out.push(sync(
                peer,
                batch,
                ZOMBIE_SYNCHRONIZATION_RELIABLE,
                &self.heard,
            )?);
        }
        Ok(())
    }

    pub(super) fn receive(
        &mut self,
        sessions: &SessionManager,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let body = &frame.payload;
        let (pos, relay) = match frame.id {
            ZOMBIE_REQUEST => {
                let request = ZombieRequestPacket::decode(body)?;
                self.authority
                    .queue_requests(peer, request.ids.into_iter().map(ZombieId));
                return Ok(Vec::new());
            }
            ZOMBIE_SIMULATION_RELIABLE | ZOMBIE_SIMULATION_UNRELIABLE => {
                let packet = ZombieSimulationPacket::decode(body)?;
                let opcode = if frame.id == ZOMBIE_SIMULATION_RELIABLE {
                    ZOMBIE_SYNCHRONIZATION_RELIABLE
                } else {
                    ZOMBIE_SYNCHRONIZATION_UNRELIABLE
                };
                return self.simulate(sessions, peer, packet, opcode);
            }
            ZOMBIE_STAGGER => {
                let packet = ZombieStaggerPacket::decode(body)?;
                let id = ZombieId(packet.zombie_id);
                let Some(z) = self.authority.snapshot(id) else {
                    return Ok(Vec::new());
                };
                let distance_sq = (z.pos.x - packet.x).powi(2) + (z.pos.y - packet.y).powi(2);
                if distance_sq > 15.0 || packet.z != f32::from(z.pos.z) {
                    return Ok(Vec::new());
                }
                let update = ZombieSimulation {
                    id,
                    pos: WorldPos {
                        x: packet.x,
                        y: packet.y,
                        z: z.pos.z,
                    },
                    facing: packet.direction,
                    walk_type: z.walk_type,
                    state: z.state,
                    target: z.target,
                };
                if self.authority.apply_simulation(peer, update).is_none() {
                    return Ok(Vec::new());
                }
                (update.pos, packet.encode()?)
            }
            THUMP => {
                let packet = ThumpPacket::decode(body)?;
                let Some(z) = self
                    .authority
                    .snapshot(ZombieId(packet.zombie_id))
                    .filter(|z| z.owner_peer == Some(peer) && self.authority.relevant(peer, z.pos))
                else {
                    return Ok(Vec::new());
                };
                (z.pos, packet.encode()?)
            }
            ZOMBIE_FALL => {
                let packet = ZombieFallPacket::decode(body)?;
                let Some(pos) =
                    self.authority
                        .apply_fall(peer, ZombieId(packet.zombie_id), packet.front)
                else {
                    return Ok(Vec::new());
                };
                (pos, packet.encode()?)
            }
            _ => return Err(ProtocolError::InvalidField("zombie opcode")),
        };
        Ok(sessions
            .in_world()
            .filter(|s| s.peer_id != peer && self.authority.relevant(s.peer_id, pos))
            .map(|s| game(s.peer_id, relay.clone()))
            .collect())
    }

    fn simulate(
        &mut self,
        sessions: &SessionManager,
        peer: PeerId,
        packet: ZombieSimulationPacket,
        opcode: PacketId,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let mut accepted = Vec::new();
        let mut targets = Vec::new();
        let mut seen = HashSet::new();
        for r in packet.records {
            let id = ZombieId(r.zombie_id);
            let Some(previous) = self.authority.snapshot(id) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let pos = r.movement.map_or(
                WorldPos {
                    x: r.x,
                    y: r.y,
                    z: r.z.unwrap_or(0),
                },
                |m| WorldPos {
                    x: m.real_x,
                    y: m.real_y,
                    z: m.real_z,
                },
            );
            let update = ZombieSimulation {
                id,
                pos,
                facing: r.facing,
                walk_type: r.walk,
                state: r.state.unwrap_or(0),
                target: r
                    .target
                    .filter(|t| {
                        t.player_id >= 0
                            && !sessions
                                .in_world()
                                .any(|s| s.online_id.0 == t.player_id && s.cheats.contains(&1))
                    })
                    .map(|t| OnlineId(t.player_id)),
            };
            if let Some(z) = self.authority.apply_simulation(peer, update) {
                if previous.target != z.target {
                    targets.push((
                        z.pos,
                        ZombieControlPacket {
                            zombie_id: id.0,
                            player_id: z.target.map_or(-1, |t| t.0),
                        }
                        .encode()?,
                    ));
                }
                if z.target.is_some()
                    || self.heard.get(&id).is_some_and(|(p, _)| {
                        (p.x as f32 - z.pos.x).hypot(p.y as f32 - z.pos.y) < 1.0
                    })
                {
                    self.heard.remove(&id);
                }
                accepted.push(z);
            }
        }
        let mut out = Vec::new();
        for recipient in sessions.in_world().filter(|s| s.peer_id != peer) {
            let other = recipient.peer_id;
            let updates: Vec<_> = accepted
                .iter()
                .copied()
                .filter(|z| self.authority.relevant(other, z.pos))
                .collect();
            for batch in updates.chunks(300) {
                out.push(sync(other, batch, opcode, &self.heard)?);
            }
            for (pos, control) in &targets {
                if self.authority.relevant(other, *pos) {
                    out.push(game(other, control.clone()));
                }
            }
        }
        Ok(out)
    }
}

fn heartbeat_due(last: Option<Duration>, now: Duration) -> bool {
    last.is_none_or(|last| now.saturating_sub(last) >= Duration::from_secs(3))
}

#[test]
fn stationary_zombie_deadline_uses_monotonic_time_not_visible_movement() {
    let last = Duration::from_secs(8);
    assert!(heartbeat_due(None, Duration::ZERO));
    assert!(!heartbeat_due(Some(last), Duration::from_secs(3)));
    assert!(!heartbeat_due(
        Some(last),
        last + Duration::from_millis(2999)
    ));
    assert!(heartbeat_due(Some(last), last + Duration::from_secs(3)));
}
