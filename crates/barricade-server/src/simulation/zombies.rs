//! Build 42.23 zombie identities, simulation authority and snapshot requests.

use std::collections::{BTreeMap, BTreeSet};

use crate::world::valid_pos;
use barricade_core::{OnlineId, PeerId, WorldPos};

const AUTH_CHANGE_MS: u64 = 2_000;
// Matches Build 42.23's 1.618034f threshold bit for bit.
const AUTH_DISTANCE_RATIO: f32 = std::f32::consts::GOLDEN_RATIO;
// Server policy: quarantine recycled IDs across delayed simulation datagrams.
const TOMBSTONE_MS: u64 = 5_000;
// One 4096-byte ZombieRequest body, including its signed short count.
const MAX_PENDING_IDS: usize = (4_096 - 2) / 2;
const MAX_SNAPSHOTS: usize = 300;

/// A runtime zombie ID, distinct from a player's online ID and a population ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ZombieId(pub i16);

/// Combat outcomes supplied by the server, never by client simulation packets.
#[derive(Debug, Clone, Copy)]
pub enum ZombieEvent {
    Died(ZombieId),
    /// Trusted cleanup. Network peers do not have the vanilla admin capabilities.
    RemoveCorpse(i16),
    Slow {
        source: ZombieId,
        target: OnlineId,
        timer: f32,
        factor: f32,
    },
}

#[derive(Debug)]
struct Corpse {
    owner: PeerId,
    pos: WorldPos,
    retired_at: u64,
    front: Option<bool>,
}

/// Allocates 0..=32766 using caller-supplied monotonic milliseconds.
#[derive(Debug, Default)]
struct ZombieIdAllocator {
    next: i16,
    // Slots grow in ID order until the first wrap. None means still live.
    retired_at: Vec<Option<u64>>,
}

impl ZombieIdAllocator {
    /// Returns `None` when every ID is live or quarantined.
    pub fn allocate(&mut self, now_ms: u64) -> Option<ZombieId> {
        for _ in 0..i16::MAX {
            let id = self.next;
            self.next = (id + 1) % i16::MAX;
            match self.retired_at.get_mut(usize::try_from(id).ok()?) {
                None => self.retired_at.push(None),
                Some(slot) if slot.is_some_and(|t| now_ms.saturating_sub(t) >= TOMBSTONE_MS) => {
                    *slot = None;
                }
                Some(_) => continue,
            }
            return Some(ZombieId(id));
        }
        None
    }

    /// Starts quarantine only on the first release of a live ID.
    pub fn release(&mut self, id: ZombieId, now_ms: u64) -> bool {
        let Ok(index) = usize::try_from(id.0) else {
            return false;
        };
        let Some(slot @ None) = self.retired_at.get_mut(index) else {
            return false;
        };
        *slot = Some(now_ms);
        true
    }
}

/// One connected, living player eligible to simulate nearby zombies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ZombiePeer {
    pub peer_id: PeerId,
    pub online_id: OnlineId,
    pub pos: WorldPos,
    pub relevant_range: u8,
}

impl ZombiePeer {
    /// Build 42.23 uses ten tiles per range unit for zombie interest.
    #[must_use]
    pub fn relevant(&self, pos: WorldPos) -> bool {
        let range = (f32::from(self.relevant_range) - 2.0) * 10.0;
        (self.pos.x - pos.x).abs() <= range && (self.pos.y - pos.y).abs() <= range
    }

    fn distance(&self, pos: WorldPos) -> f32 {
        (self.pos.x - pos.x).hypot(self.pos.y - pos.y)
    }
}

/// Server snapshot. Health is in thousandths, facing in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ZombieEntity {
    pub id: ZombieId,
    pub player_body: Option<i16>,
    pub pos: WorldPos,
    pub facing: f32,
    pub outfit_id: i32,
    pub health: i16,
    pub walk_type: u8,
    pub state: u8,
    pub target: Option<OnlineId>,
    pub owner_peer: Option<PeerId>,
    pub last_auth_change_ms: u64,
    pub last_motion_ms: u64,
    pub motion_credit: f32,
}

/// Owner-supplied motion and animation. Use real coordinates when present.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ZombieSimulation {
    pub id: ZombieId,
    pub pos: WorldPos,
    pub facing: f32,
    pub walk_type: u8,
    pub state: u8,
    pub target: Option<OnlineId>,
}

fn target_peer(
    peers: &BTreeMap<PeerId, ZombiePeer>,
    target: OnlineId,
    pos: WorldPos,
) -> Option<PeerId> {
    peers
        .values()
        .find(|p| p.online_id == target && p.relevant(pos))
        .map(|p| p.peer_id)
}

impl ZombieEntity {
    fn update_owner(&mut self, now_ms: u64, peers: &BTreeMap<PeerId, ZombiePeer>) {
        let target = self.target.and_then(|id| target_peer(peers, id, self.pos));
        if target.is_none() {
            self.target = None;
        }
        let owner = self.owner_peer.and_then(|id| peers.get(&id));
        if owner.is_some() && now_ms.saturating_sub(self.last_auth_change_ms) < AUTH_CHANGE_MS {
            return;
        }
        let selected = target.or_else(|| {
            // BTreeMap iteration breaks equal-distance ties by PeerId.
            let (nearest, distance) = peers
                .values()
                .filter(|p| p.relevant(self.pos))
                .map(|p| (p.peer_id, p.distance(self.pos)))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            if let Some(current) = owner
                && current.relevant(self.pos)
                && current.distance(self.pos) <= AUTH_DISTANCE_RATIO * distance
            {
                return Some(current.peer_id);
            }
            Some(nearest)
        });
        if self.owner_peer != selected {
            self.owner_peer = selected;
            self.last_auth_change_ms = now_ms;
            self.last_motion_ms = now_ms;
            self.motion_credit = 4.0;
        }
    }
}

/// Single-writer authority state, advanced by the server's monotonic clock.
#[derive(Debug, Default)]
pub(crate) struct ZombieAuthorityManager {
    now_ms: u64,
    ids: ZombieIdAllocator,
    entities: BTreeMap<ZombieId, ZombieEntity>,
    lore_limits: BTreeMap<ZombieId, (f32, f32)>,
    corpses: BTreeMap<ZombieId, Corpse>,
    peers: BTreeMap<PeerId, ZombiePeer>,
    requests: BTreeMap<PeerId, BTreeSet<ZombieId>>,
}

impl ZombieAuthorityManager {
    pub(crate) fn active_count(&self) -> usize {
        self.entities.len()
    }

    pub(crate) fn snapshots(&self) -> impl Iterator<Item = ZombieEntity> + '_ {
        self.entities.values().copied()
    }

    pub(crate) fn set_lore_limits(&mut self, id: ZombieId, speed: f32, sight: f32) {
        if self.entities.contains_key(&id) && speed.is_finite() && sight.is_finite() {
            self.lore_limits.insert(id, (speed, sight));
        }
    }

    pub(crate) fn relevant_ids(&self, peer_id: PeerId) -> impl Iterator<Item = ZombieId> {
        let peer = self.peers.get(&peer_id);
        self.entities
            .values()
            .filter(move |z| peer.is_some_and(|p| p.relevant(z.pos)))
            .map(|z| z.id)
    }

    pub(crate) fn relevant(&self, peer_id: PeerId, pos: WorldPos) -> bool {
        self.peers
            .get(&peer_id)
            .is_some_and(|peer| peer.relevant(pos))
    }

    /// Replaces the eligible peer set. Older ticks cannot restore stale authority.
    pub fn update_authority(&mut self, now_ms: u64, peers: impl IntoIterator<Item = ZombiePeer>) {
        if now_ms < self.now_ms {
            return;
        }
        self.now_ms = now_ms;
        self.corpses
            .retain(|_, corpse| now_ms.saturating_sub(corpse.retired_at) < TOMBSTONE_MS);
        self.peers.clear();
        self.peers.extend(
            peers
                .into_iter()
                .filter(|p| valid_pos(p.pos))
                .map(|p| (p.peer_id, p)),
        );
        self.requests.retain(|id, _| self.peers.contains_key(id));
        for zombie in self.entities.values_mut() {
            zombie.update_owner(now_ms, &self.peers);
        }
    }

    /// Revokes departed authority and targets immediately, using the last peer positions.
    pub fn clear_peer(&mut self, peer_id: PeerId) {
        self.requests.remove(&peer_id);
        self.corpses.retain(|_, corpse| corpse.owner != peer_id);
        let Some(peer) = self.peers.remove(&peer_id) else {
            return;
        };
        for zombie in self.entities.values_mut() {
            if zombie.owner_peer == Some(peer_id) || zombie.target == Some(peer.online_id) {
                zombie.update_owner(self.now_ms, &self.peers);
            }
        }
    }

    /// Creates a server zombie unless its position is invalid or IDs are exhausted.
    pub fn spawn_zombie(&mut self, pos: WorldPos, outfit_id: i32) -> Option<ZombieId> {
        if !valid_pos(pos) {
            return None;
        }
        let id = self.ids.allocate(self.now_ms)?;
        let mut zombie = ZombieEntity {
            id,
            player_body: None,
            pos,
            facing: 0.0,
            outfit_id,
            health: 1_000,
            walk_type: 0,
            state: 0,
            target: None,
            owner_peer: None,
            last_auth_change_ms: self.now_ms,
            last_motion_ms: self.now_ms,
            motion_credit: 4.0,
        };
        zombie.update_owner(self.now_ms, &self.peers);
        self.entities.insert(id, zombie);
        Some(id)
    }

    pub(crate) fn reanimate(&mut self, body: i16, pos: WorldPos, outfit: i32) -> Option<()> {
        let id = self.spawn_zombie(pos, outfit)?;
        self.entities.get_mut(&id)?.player_body = Some(body);
        Some(())
    }

    /// Retire the runtime ID; the former owner can still report the corpse's final pose.
    pub(crate) fn died(&mut self, id: ZombieId) {
        if let Some(zombie) = self.despawn_zombie(id)
            && let Some(owner) = zombie.owner_peer
        {
            self.corpses.insert(
                id,
                Corpse {
                    owner,
                    pos: zombie.pos,
                    retired_at: self.now_ms,
                    front: None,
                },
            );
        }
    }

    pub(crate) fn apply_fall(
        &mut self,
        peer: PeerId,
        id: ZombieId,
        front: bool,
    ) -> Option<WorldPos> {
        let corpse = self.corpses.get_mut(&id)?;
        if corpse.owner != peer || corpse.front == Some(front) {
            return None;
        }
        corpse.front = Some(front);
        Some(corpse.pos)
    }

    /// Cancels pending snapshots before the ID can be reused.
    pub fn despawn_zombie(&mut self, id: ZombieId) -> Option<ZombieEntity> {
        let zombie = self.entities.remove(&id)?;
        self.lore_limits.remove(&id);
        self.ids.release(id, self.now_ms);
        for ids in self.requests.values_mut() {
            ids.remove(&id);
        }
        Some(zombie)
    }

    /// Full ordered `ZombieList`, including an empty list after revocation.
    pub fn owner_ids(&self, peer_id: PeerId) -> impl Iterator<Item = ZombieId> {
        self.entities
            .values()
            .filter(move |z| z.owner_peer == Some(peer_id))
            .map(|z| z.id)
    }

    /// Returns a copy of the authoritative state of a live zombie.
    #[must_use]
    pub fn snapshot(&self, id: ZombieId) -> Option<ZombieEntity> {
        self.entities.get(&id).copied()
    }

    pub(crate) fn set_health(&mut self, id: ZombieId, health: i16) {
        if health == 0 {
            self.died(id);
        } else if let Some(zombie) = self.entities.get_mut(&id) {
            zombie.health = health;
            for peer in self.peers.values().filter(|peer| peer.relevant(zombie.pos)) {
                let pending = self.requests.entry(peer.peer_id).or_default();
                if pending.len() < MAX_PENDING_IDS {
                    pending.insert(id);
                }
            }
        }
    }

    /// Applies a current owner's hint, returning only server-approved state for relay.
    pub fn apply_simulation(
        &mut self,
        peer_id: PeerId,
        update: ZombieSimulation,
    ) -> Option<ZombieEntity> {
        let zombie = self.entities.get_mut(&update.id)?;
        let peer = self.peers.get(&peer_id)?;
        // Preserve the wire anti-cheat ceiling while tighter native speed classes bound motion.
        let (speed, sight) = self
            .lore_limits
            .get(&update.id)
            .copied()
            .unwrap_or((20.0, f32::INFINITY));
        let elapsed_ms = self.now_ms.saturating_sub(zombie.last_motion_ms);
        let budget = (zombie.motion_credit + elapsed_ms as f32 * speed / 1000.0).min(speed);
        let new_target_out_of_sight = update.target != zombie.target
            && update.target.is_some_and(|id| {
                target_peer(&self.peers, id, update.pos)
                    .and_then(|peer| self.peers.get(&peer))
                    .is_some_and(|p| p.distance(update.pos) > sight)
            });
        let distance = (update.pos.x - zombie.pos.x)
            .hypot(update.pos.y - zombie.pos.y)
            .hypot(f32::from(update.pos.z.abs_diff(zombie.pos.z)));
        if zombie.owner_peer != Some(peer_id)
            || !valid_pos(update.pos)
            || distance > budget
            || new_target_out_of_sight
            || !peer.relevant(zombie.pos)
            || !peer.relevant(update.pos)
            || !update.facing.is_finite()
            || update.walk_type > 12
            || update.state > 40
            || update
                .target
                .is_some_and(|id| target_peer(&self.peers, id, update.pos).is_none())
        {
            return None;
        }
        zombie.motion_credit = budget - distance;
        zombie.last_motion_ms = self.now_ms;
        zombie.pos = update.pos;
        zombie.facing = update.facing;
        zombie.walk_type = update.walk_type;
        zombie.state = update.state;
        zombie.target = update.target;
        Some(*zombie)
    }

    /// Coalesces known, relevant IDs across requests up to one peer's budget.
    pub fn queue_requests(&mut self, peer_id: PeerId, ids: impl IntoIterator<Item = ZombieId>) {
        let Some(peer) = self.peers.get(&peer_id) else {
            return;
        };
        let pending = self.requests.entry(peer_id).or_default();
        for id in ids.into_iter().take(MAX_PENDING_IDS) {
            if pending.len() == MAX_PENDING_IDS {
                break;
            }
            if self.entities.get(&id).is_some_and(|z| peer.relevant(z.pos)) {
                pending.insert(id);
            }
        }
    }

    /// Resolves at most 300 current snapshots, retaining excess requests for the next batch.
    pub fn drain_requests(&mut self, peer_id: PeerId) -> Vec<ZombieEntity> {
        let (Some(peer), Some(ids)) = (self.peers.get(&peer_id), self.requests.get_mut(&peer_id))
        else {
            return Vec::new();
        };
        std::iter::from_fn(|| ids.pop_first())
            .filter_map(|id| self.entities.get(&id))
            .filter(|z| peer.relevant(z.pos))
            .take(MAX_SNAPSHOTS)
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: WorldPos = WorldPos {
        x: 0.0,
        y: 0.0,
        z: 0,
    };
    const A: PeerId = PeerId(81);
    const B: PeerId = PeerId(92);

    fn peer(peer_id: PeerId, x: f32) -> ZombiePeer {
        ZombiePeer {
            peer_id,
            online_id: if peer_id == A {
                OnlineId(4)
            } else {
                OnlineId(8)
            },
            pos: WorldPos { x, ..ORIGIN },
            relevant_range: 7,
        }
    }

    #[test]
    fn allocator_wraps_skipping_live_ids_and_recently_released_ids() {
        let mut ids = ZombieIdAllocator::default();
        for id in 0..i16::MAX {
            assert_eq!(ids.allocate(0), Some(ZombieId(id)));
        }
        assert_eq!(ids.allocate(1), None);
        assert!(!ids.release(ZombieId(-1), 0));
        assert!(!ids.release(ZombieId(i16::MAX), 0));
        assert!(ids.release(ZombieId(8), 20));
        assert!(ids.release(ZombieId(12), 10));
        assert!(!ids.release(ZombieId(12), 30));
        assert_eq!(ids.allocate(9 + TOMBSTONE_MS), None);
        assert_eq!(ids.allocate(10 + TOMBSTONE_MS), Some(ZombieId(12)));
        assert_eq!(ids.allocate(20 + TOMBSTONE_MS), Some(ZombieId(8)));
        assert_eq!(ids.allocate(u64::MAX), None);
    }

    #[test]
    fn authority_uses_elapsed_time_since_change_and_strict_distance_ratio() {
        let mut manager = ZombieAuthorityManager::default();
        let id = manager.spawn_zombie(ORIGIN, 13).unwrap();
        manager.update_authority(100, [peer(B, 20.0), peer(A, 10.0)]);
        assert_eq!(manager.owner_ids(A).collect::<Vec<_>>(), [id]);
        manager.update_authority(2_099, [peer(A, 10.0), peer(B, 1.0)]);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(A));
        manager.update_authority(2_100, [peer(A, AUTH_DISTANCE_RATIO), peer(B, 1.0)]);
        assert_eq!(manager.snapshot(id).unwrap().last_auth_change_ms, 100);
        manager.update_authority(2_101, [peer(A, 1.618_035), peer(B, 1.0)]);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(B));
        assert_eq!(manager.snapshot(id).unwrap().last_auth_change_ms, 2_101);
        assert_eq!(manager.owner_ids(A).count(), 0);
        manager.update_authority(2_000, [peer(A, 0.0)]);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(B));
    }

    #[test]
    fn disconnect_reassigns_immediately_and_revokes_the_last_owner() {
        let mut manager = ZombieAuthorityManager::default();
        manager.update_authority(700, [peer(A, 0.0), peer(B, 20.0)]);
        let id = manager.spawn_zombie(ORIGIN, 17).unwrap();
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(A));
        manager.queue_requests(A, [id]);
        manager.clear_peer(A);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(B));
        manager.clear_peer(A);
        manager.clear_peer(B);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, None);
        manager.update_authority(701, [peer(A, 1.0)]);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(A));
        assert_eq!(manager.drain_requests(A), []);
    }

    #[test]
    fn simulation_requires_a_live_owned_id_and_a_valid_relevant_record() {
        let mut manager = ZombieAuthorityManager::default();
        let id = manager.spawn_zombie(ORIGIN, 17).unwrap();
        let update = ZombieSimulation {
            id,
            pos: WorldPos { x: 2.0, ..ORIGIN },
            facing: 1.0,
            walk_type: 3,
            state: 9,
            target: Some(OnlineId(8)),
        };
        assert!(manager.apply_simulation(A, update).is_none());
        manager.update_authority(0, [peer(A, 0.0), peer(B, 12.0)]);
        let initial = manager.snapshot(id);
        assert!(manager.apply_simulation(B, update).is_none());
        for invalid in [
            ZombieSimulation {
                id: ZombieId(-1),
                ..update
            },
            ZombieSimulation {
                id: ZombieId(12),
                ..update
            },
            ZombieSimulation {
                facing: f32::NAN,
                ..update
            },
            ZombieSimulation {
                walk_type: 13,
                ..update
            },
            ZombieSimulation {
                state: 41,
                ..update
            },
            ZombieSimulation {
                target: Some(OnlineId(99)),
                ..update
            },
            ZombieSimulation {
                pos: WorldPos { x: 51.0, ..ORIGIN },
                ..update
            },
            ZombieSimulation {
                pos: WorldPos { x: 25.0, ..ORIGIN },
                ..update
            },
            ZombieSimulation {
                pos: WorldPos { z: 32, ..ORIGIN },
                ..update
            },
        ] {
            assert!(
                manager.apply_simulation(A, invalid).is_none(),
                "{invalid:?}"
            );
        }
        assert_eq!(manager.snapshot(id), initial);
        let applied = manager.apply_simulation(A, update).unwrap();
        assert_eq!(applied.pos, update.pos);
        assert_eq!(applied.target, update.target);
        assert_eq!((applied.outfit_id, applied.health), (17, 1_000));
        manager.update_authority(2_000, [peer(A, 0.0), peer(B, 12.0)]);
        assert_eq!(manager.snapshot(id).unwrap().owner_peer, Some(B));
        assert!(manager.apply_simulation(A, update).is_none());
        manager.clear_peer(B);
        assert_eq!(manager.snapshot(id).unwrap().target, None);
        assert!(manager.apply_simulation(B, update).is_none());
        assert!(manager.despawn_zombie(id).is_some());
        assert!(
            manager
                .apply_simulation(
                    A,
                    ZombieSimulation {
                        target: None,
                        ..update
                    }
                )
                .is_none()
        );
        assert_eq!(manager.snapshot(id), None);
    }

    #[test]
    fn requests_are_bounded_deduplicated_and_checked_again_at_drain() {
        let mut manager = ZombieAuthorityManager::default();
        assert_eq!(
            manager.spawn_zombie(
                WorldPos {
                    y: f32::NAN,
                    ..ORIGIN
                },
                0
            ),
            None
        );
        let ids: Vec<_> = (0..301)
            .map(|_| manager.spawn_zombie(ORIGIN, 4).unwrap())
            .collect();
        let removed = manager.spawn_zombie(ORIGIN, 2).unwrap();
        let distant = manager
            .spawn_zombie(WorldPos { x: 51.0, ..ORIGIN }, 1)
            .unwrap();
        manager.update_authority(10, [peer(A, 0.0), peer(B, 0.0)]);
        assert_eq!(manager.snapshot(distant).unwrap().owner_peer, None);
        manager.queue_requests(A, [ZombieId(-1), ZombieId(999), distant, removed, ids[0]]);
        manager.queue_requests(A, ids.iter().copied());
        manager.queue_requests(B, ids.iter().copied());
        manager.despawn_zombie(removed);
        let first = manager.drain_requests(A);
        assert_eq!(first.len(), 300);
        assert!(first.iter().map(|z| z.id).eq(ids[..300].iter().copied()));
        let last = manager.drain_requests(A);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].id, ids[300]);
        assert_eq!(manager.drain_requests(A), []);
        manager.update_authority(11, [peer(A, 0.0), peer(B, 51.0)]);
        assert_eq!(manager.drain_requests(B), []);
    }

    #[test]
    fn an_owner_leaving_interest_cannot_move_a_zombie_to_its_new_position() {
        let mut manager = ZombieAuthorityManager::default();
        manager.update_authority(0, [peer(A, 0.0)]);
        let id = manager.spawn_zombie(ORIGIN, 13).unwrap();
        let far = peer(A, 1_000.0);
        manager.update_authority(1, [far]);
        let update = ZombieSimulation {
            id,
            pos: far.pos,
            facing: 0.0,
            walk_type: 0,
            state: 0,
            target: None,
        };
        assert_eq!(manager.apply_simulation(A, update), None);
        assert_eq!(manager.snapshot(id).unwrap().pos, ORIGIN);
    }

    #[test]
    fn request_budget_covers_multiple_packets_from_the_same_peer() {
        let mut manager = ZombieAuthorityManager::default();
        manager.update_authority(0, [peer(A, 0.0)]);
        let ids: Vec<_> = (0..2_048)
            .map(|_| manager.spawn_zombie(ORIGIN, 0).unwrap())
            .collect();
        for batch in ids.chunks(1_024) {
            manager.queue_requests(A, batch.iter().copied());
        }
        let received: usize = (0..8).map(|_| manager.drain_requests(A).len()).sum();
        assert_eq!(received, 2_047);
    }
}
