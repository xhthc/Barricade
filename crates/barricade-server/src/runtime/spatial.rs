//! Subscribers, not all connected sessions, receive a subject's world updates.
use crate::world::WorldState;
use barricade_core::{ChunkCoord, PeerId};

pub(crate) const DENSE_CHUNK: usize = 32;

pub(crate) fn viewers_at(world: &WorldState, chunk: ChunkCoord) -> impl Iterator<Item = PeerId> {
    world
        .subscribers_for_chunk(chunk)
        .into_iter()
        .flatten()
        .filter_map(|id| world.player(*id).map(|p| p.peer_id))
}
