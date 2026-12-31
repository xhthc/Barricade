use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use barricade_core::{ChunkCoord, PeerId, SquareCoord};
use barricade_protocol::packets::{
    AddCorpseToMapPacket, CorpseInventory, DeathRecord, PacketEncode,
};
use barricade_protocol::{GamePacketFrame, ProtocolError};

use crate::world::ChunkInterest;

type PeerViews = HashMap<PeerId, HashMap<ChunkCoord, HashSet<i16>>>;

/// A body append on the client is not an upsert. Keep the IDs for a peer only
/// while that chunk belongs to its current subscription; a new peer starts empty.
#[derive(Default)]
pub(in crate::handler) struct CorpseViews {
    peers: Cell<PeerViews>,
}

impl CorpseViews {
    pub(in crate::handler) fn disconnect(&mut self, peer: PeerId) {
        self.peers.get_mut().remove(&peer);
    }

    fn with_peers<T>(&self, update: impl FnOnce(&mut PeerViews) -> T) -> T {
        let mut peers = self.peers.take();
        let result = update(&mut peers);
        self.peers.set(peers);
        result
    }

    pub(in crate::handler) fn retain(&self, peer: PeerId, loaded: &ChunkInterest) {
        self.with_peers(|peers| {
            if let Some(chunks) = peers.get_mut(&peer) {
                chunks.retain(|coord, _| loaded.contains(coord));
            }
        });
    }

    pub(super) fn contains(&self, peer: PeerId, chunk: ChunkCoord, id: i16) -> bool {
        self.with_peers(|peers| {
            peers
                .get(&peer)
                .and_then(|chunks| chunks.get(&chunk))
                .is_some_and(|ids| ids.contains(&id))
        })
    }

    pub(super) fn mark(&self, peer: PeerId, chunk: ChunkCoord, id: i16) {
        self.with_peers(|peers| {
            peers
                .entry(peer)
                .or_default()
                .entry(chunk)
                .or_default()
                .insert(id);
        });
    }
}

#[test]
fn bodies_are_remembered_per_peer_until_unsubscribe_or_disconnect() {
    let mut views = CorpseViews::default();
    let (a, b) = (PeerId(1), PeerId(2));
    let left = ChunkCoord { x: 1, y: 1 };
    let right = ChunkCoord { x: 2, y: 1 };
    for id in 0..3 {
        views.mark(a, left, id);
        assert!(views.contains(a, left, id));
        assert!(!views.contains(b, left, id));
    }
    views.mark(a, right, 3);
    views.mark(b, left, 1);
    views.retain(a, &ChunkInterest::from([right]));
    assert!(!views.contains(a, left, 1));
    assert!(views.contains(a, right, 3));
    views.disconnect(a);
    assert!(!views.contains(a, right, 3));
    assert!(views.contains(b, left, 1));
}

pub(super) fn saved_body_frame(
    death: &DeathRecord,
    inventory: CorpseInventory,
    square: SquareCoord,
    outfit: i32,
) -> Result<GamePacketFrame, ProtocolError> {
    let mut packet = AddCorpseToMapPacket::from_death(death, square)?;
    if packet.was_zombie {
        packet.outfit_id = outfit;
        packet.female = outfit < 0;
        // IsoDirections.safeFromAngle maps radians to N,NW,W,SW,S,SE,E,NE.
        let angle = (death.angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
        packet.direction = (6 - (8.5 + angle / std::f32::consts::FRAC_PI_4) as i32) & 7;
    }
    packet.container = Some((i32::from(death.body_id), inventory));
    packet.encode()
}
