use barricade_core::{ChunkCoord, PeerId, SquareCoord};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, packet_id};
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, door_sync, game};
use crate::session::{LoadingStage, SessionManager};
use crate::world::{
    ChunkInterest, ChunkRoomInfo, ContainerKey, DEFAULT_MAX_LOOT_PER_CONTAINER, LootSeedContext,
    WorldState,
};

impl ProtocolHandler {
    pub(super) fn handle_chunks(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use packet_id::*;
        let invalid = || ProtocolError::InvalidField("chunks");
        let session = sessions.get_mut(peer).ok_or_else(invalid)?;
        let body = &frame.payload;
        let online_id = session.online_id;
        match frame.id {
            ISO_REGION_CLIENT_REQUEST_FULL_UPDATE => {
                IsoRegionClientRequestFullUpdate::decode(body)?;
                let pos = session.spawn_pos(world, self.spawn);
                let square = SquareCoord {
                    x: pos.x.floor() as i32,
                    y: pos.y.floor() as i32,
                    z: pos.z,
                };
                let timestamp = self.server_ns()?;
                Ok(vec![
                    game(
                        peer,
                        IsoRegionServerPacket::minimal(timestamp, square.chunk_coord()).encode()?,
                    ),
                    game(
                        peer,
                        GlobalObjectsPacket::initial("farming", square).encode()?,
                    ),
                ])
            }
            GLOBAL_OBJECTS => {
                if !matches!(
                    GlobalObjectsPacket::decode(body)?,
                    GlobalObjectsPacket::Command { slot: Some(0), .. }
                ) {
                    return Err(ProtocolError::InvalidField("global object command").into());
                }
                Ok(Vec::new())
            }
            REQUEST_ZIP_LIST => {
                if session.loading != LoadingStage::PreSpawn {
                    return Err(invalid().into());
                }
                let requests = RequestZipList::decode(body)?.entries;
                let mut out = Vec::new();
                let mint_condition = |name: &str| {
                    self.items
                        .is_mintable(name)
                        .then(|| self.items.default_condition(name))
                };
                let loot_ctx = self
                    .loot_tables_override
                    .as_ref()
                    .or_else(|| self.chunks.loot_tables())
                    .map(|tables| LootSeedContext {
                        tables,
                        catalog: self.items.catalog(),
                        mint_condition: &mint_condition,
                        max_items_per_container: DEFAULT_MAX_LOOT_PER_CONTAINER,
                    });
                let (mut doors, mut containers, mut minted) = (0, 0, 0);
                for entry in &requests {
                    let Some(loaded) = self.chunks.load_chunk(entry.coord) else {
                        return Err(DispatchError::Denied("missing terrain"));
                    };
                    let parts = SentChunk::split(entry.req_id, loaded.wire_bytes)?;
                    if out.len() + parts.len() > 4096 {
                        return Err(DispatchError::Denied("terrain transfer too large"));
                    }
                    for part in parts {
                        out.push(game(peer, part.encode()?));
                    }
                    doors += loaded.doors.len();
                    containers += loaded.containers.len();
                    world.register_chunk_interactables(
                        loaded.windows,
                        loaded.stoves,
                        loaded.light_switches,
                        loaded.square_object_counts,
                    );
                    minted += world
                        .register_chunk_with_square_rooms(
                            entry.coord,
                            loaded.doors,
                            loaded.containers,
                            ChunkRoomInfo {
                                rooms: &loaded.rooms,
                                square_rooms: &loaded.square_rooms,
                            },
                            self.spawn,
                            loot_ctx.as_ref(),
                        )
                        .map_err(|_| DispatchError::Denied("invalid map features"))?;
                    if let Some(zombies) = &mut self.zombies {
                        zombies.load_chunk(entry.coord, self.chunks.as_ref());
                    }
                }
                debug!(
                    peer_id = peer.0,
                    chunks = requests.len(),
                    doors,
                    containers,
                    minted,
                    parts = out.len(),
                    "SentChunk"
                );
                if let Some(player) = world.player(online_id) {
                    let requested = requests.iter().map(|entry| entry.coord).collect();
                    self.sync_chunks(
                        &mut out,
                        peer,
                        world,
                        &player.loaded_chunks,
                        Some(&requested),
                    )?;
                }
                Ok(out)
            }
            CANCEL_ZIP_LIST => {
                let mut reader = frame.reader();
                let count = reader.read_u32_be()? as usize;
                if !(1..=169).contains(&count) || reader.remaining() != count * 4 {
                    return Err(ProtocolError::InvalidField("cancel zip request count").into());
                }
                Ok(Vec::new())
            }
            CHUNK_OBJECT_STATE_REQUEST => {
                let query = ChunkObjectStateRequest::decode(body)?;
                let Some(player) = world.player(online_id) else {
                    return Ok(Vec::new());
                };
                let mut out = Vec::new();
                let requested = query.chunks.into_iter().collect();
                if std::mem::take(&mut session.awaiting_initial_grid)
                    && requested == player.loaded_chunks
                {
                    return Ok(out);
                }
                self.sync_chunks(
                    &mut out,
                    peer,
                    world,
                    &player.loaded_chunks,
                    Some(&requested),
                )?;
                Ok(out)
            }
            _ => Err(invalid().into()),
        }
    }

    pub(super) fn sync_chunks(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        subscribed: &ChunkInterest,
        requested: Option<&ChunkInterest>,
    ) -> Result<(), DispatchError> {
        let visible = |coord: ChunkCoord| {
            subscribed.contains(&coord) && requested.is_none_or(|chunks| chunks.contains(&coord))
        };
        for (&key, door) in world.doors() {
            if (door.is_open || door.revision > 0 || (requested.is_some() && door.is_locked))
                && visible(key.square.chunk_coord())
            {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                debug!(
                    peer_id = peer.0,
                    ?key,
                    open = door.is_open,
                    "resync SyncIsoObject"
                );
                out.push(game(peer, door_sync(key, door, Vec::new()).encode()?));
            }
        }
        for (&key, stove) in world.stoves() {
            if (stove.activated || stove.revision > 0) && visible(key.square.chunk_coord()) {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::Stove {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        activated: stove.activated,
                        seconds_timer: stove.seconds_timer,
                        max_temperature: stove.max_temperature,
                    }
                    .encode()?,
                ));
            }
        }
        for (&key, ls) in world.light_switches() {
            if (ls.activated || ls.revision > 0) && visible(key.square.chunk_coord()) {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::LightSwitch {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        activated: ls.activated,
                    }
                    .encode()?,
                ));
            }
        }
        for (&key, win) in world.windows() {
            if (win.is_open || win.destroyed || win.revision > 0)
                && visible(key.square.chunk_coord())
            {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::Window {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        open: win.is_open,
                        destroyed: win.destroyed,
                        locked: win.is_locked,
                        perma_locked: win.perma_locked,
                        glass_removed: win.glass_removed,
                        health: win.health,
                    }
                    .encode()?,
                ));
            }
        }
        for key in world.occupied_containers() {
            match key {
                ContainerKey::WorldContainer { square, index } if visible(square.chunk_coord()) => {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    let [object, slot] = index.to_le_bytes();
                    let target = ContainerId::ObjectContainer {
                        square,
                        object_index: object.into(),
                        container_index: slot.into(),
                    };
                    self.send_items(out, peer, target, world, key)?;
                }
                ContainerKey::GroundSquare(square) if visible(square.chunk_coord()) => {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    self.send_ground_items(out, peer, world, key)?;
                }
                _ => continue,
            }
        }
        Ok(())
    }
}
