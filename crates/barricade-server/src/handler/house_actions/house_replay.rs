//! Fresh terrain gets the exact persisted append order, never duplicate removal on a state poll.
use std::collections::BTreeSet;

use barricade_core::{ChunkCoord, PeerId};
use barricade_protocol::packets::AddItemToMapPacket;

use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::world::{AppendedObject, HouseObjectKey, WorldState};

impl ProtocolHandler {
    pub(super) fn replay_house_terrain(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        visible: impl Fn(ChunkCoord) -> bool,
    ) -> Result<(), DispatchError> {
        for (&key, &generator) in world
            .generators()
            .filter(|(k, _)| visible(k.square.chunk_coord()))
        {
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            out.push(game(
                peer,
                super::utilities::generator_sync(world, key, generator).encode()?,
            ));
        }
        let mut curtain_chunks = BTreeSet::new();
        for key in world.curtain_anchors() {
            let coord = key.square.chunk_coord();
            if visible(coord) && curtain_chunks.insert((coord.x, coord.y)) {
                for frame in self.curtain_replay(world, coord)? {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    out.push(game(peer, frame));
                }
            }
        }
        for (square, object) in world.appended_objects() {
            if !visible(square.chunk_coord()) {
                continue;
            }
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            let frame = match object {
                AppendedObject::Ground(id) => {
                    if !world.has_house_objects_at(square) {
                        continue;
                    }
                    let Some(record) = world.get_item(id) else {
                        continue;
                    };
                    let Some(meta) = world.ground_object(id) else {
                        continue;
                    };
                    let Some(blob) = self.items.encode_wire_item_blob(record, world)? else {
                        continue;
                    };
                    Some(
                        AddItemToMapPacket::ground_item(
                            meta.square,
                            meta.object_index,
                            blob,
                            meta.xoff,
                            meta.yoff,
                            meta.zoff,
                        )
                        .encode()?,
                    )
                }
                AppendedObject::House(
                    key @ (HouseObjectKey::Curtain(_) | HouseObjectKey::Rope(_, _)),
                ) => self.curtain_object_replay(world, square, key)?,
                AppendedObject::House(HouseObjectKey::Construction(id)) => {
                    world.construction_replay(square, id)?
                }
                AppendedObject::House(key) => world.barricade_replay(square, key)?,
            };
            if let Some(frame) = frame {
                out.push(game(peer, frame));
            }
        }
        Ok(())
    }
}
