use std::collections::HashSet;

use barricade_core::{ChunkCoord, OnlineId, PeerId, SquareCoord};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketWriter, ProtocolError, packet_id};
use tracing::{debug, warn};

use super::{
    CHUNK_GRID_WIDTH, DispatchError, MAX_CHUNK_GRID_WIDTH, ProtocolHandler, ServerCommand,
    door_sync, game,
};
use crate::session::{LoadingStage, SessionManager, SessionState};
use crate::world::{
    ChunkInterest, ChunkRoomInfo, ContainerKey, DEFAULT_MAX_LOOT_PER_CONTAINER, LootSeedContext,
    WorldState,
};

const MAX_GRID_CHUNKS: usize = (MAX_CHUNK_GRID_WIDTH as usize).pow(2);
const CHUNKS_PER_TICK: usize = 64;
const CHUNKS_PER_PEER: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TerrainSync {
    Fresh,
    StatePoll,
}

impl ProtocolHandler {
    pub(super) fn flush_chunks(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        if self.pending_chunks.is_empty() {
            return;
        }
        let mut peers: Vec<_> = self.pending_chunks.keys().copied().collect();
        peers.sort_unstable();
        let first = world.tick().0 as usize % peers.len();
        let mut budget = CHUNKS_PER_TICK;
        for &peer in peers.iter().cycle().skip(first).take(peers.len()) {
            if budget == 0 || out.len() >= 512 {
                break;
            }
            let Some(session) = sessions
                .get_mut(peer)
                .filter(|s| s.state != SessionState::Disconnecting)
            else {
                self.pending_chunks.remove(&peer);
                continue;
            };
            let Some(queue) = self.pending_chunks.get_mut(&peer) else {
                continue;
            };
            let count = queue.len().min(CHUNKS_PER_PEER).min(budget);
            let batch: Vec<_> = queue.drain(..count).collect();
            if queue.is_empty() {
                self.pending_chunks.remove(&peer);
            }
            budget -= count;
            match self.stream_chunks(world, peer, session.online_id, &batch) {
                Ok(replies) => out.extend(replies),
                Err(err) => {
                    let reason = match err {
                        DispatchError::Denied(reason) => reason,
                        _ => "invalid terrain response",
                    };
                    warn!(peer_id = peer.0, reason, "terrain transfer failed");
                    session.state = SessionState::Disconnecting;
                    if let Ok(frame) = (KickedPacket {
                        description: "UI_Policy_Kick".into(),
                        reason: reason.into(),
                    })
                    .encode()
                    {
                        out.push(game(peer, frame));
                    }
                    out.push(ServerCommand::Disconnect {
                        peer,
                        reason: barricade_raknet::DisconnectReason::Kicked,
                    });
                    self.pending_chunks.remove(&peer);
                }
            }
        }
    }

    fn send_regions(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        coords: impl IntoIterator<Item = ChunkCoord>,
    ) -> Result<(), ProtocolError> {
        let mut region = IsoRegionServerPacket {
            timestamp: self.server_ns()?,
            chunks: Vec::new(),
        };
        let mut size = 16;
        for coord in coords {
            let Some(flags) = self.chunks.region_flags(coord) else {
                continue;
            };
            // JobChunkUpdate.canAddChunk reserves room for a full 32-level record.
            if size + 2076 >= 65536 {
                out.push(game(peer, region.encode()?));
                region.chunks.clear();
                size = 16;
            }
            size += 28 + flags.len();
            region.chunks.push((coord, flags));
        }
        if !region.chunks.is_empty() {
            out.push(game(peer, region.encode()?));
        }
        Ok(())
    }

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
                let center = square.chunk_coord();
                let radius = i32::from(CHUNK_GRID_WIDTH / 2);
                let grid = (center.x - radius..=center.x + radius).flat_map(|x| {
                    (center.y - radius..=center.y + radius).map(move |y| ChunkCoord { x, y })
                });
                let mut out = Vec::new();
                self.send_regions(&mut out, peer, grid)?;
                if out.is_empty() {
                    out.push(game(
                        peer,
                        IsoRegionServerPacket::minimal(self.server_ns()?, center).encode()?,
                    ));
                }
                out.push(game(
                    peer,
                    GlobalObjectsPacket::initial("farming", square).encode()?,
                ));
                Ok(out)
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
                if session.state != SessionState::InWorld
                    && session.loading != LoadingStage::PreSpawn
                {
                    return Err(invalid().into());
                }
                let requests = RequestZipList::decode(body)?.entries;
                let queue = self.pending_chunks.entry(peer).or_default();
                if queue.len() + requests.len() > 2 * MAX_GRID_CHUNKS {
                    return Err(DispatchError::Denied("too many pending terrain requests"));
                }
                queue.extend(requests);
                Ok(Vec::new())
            }
            CANCEL_ZIP_LIST => {
                let mut reader = frame.reader();
                let count = reader.read_u32_be()? as usize;
                if !(1..=MAX_GRID_CHUNKS).contains(&count) || reader.remaining() != count * 4 {
                    return Err(ProtocolError::InvalidField("cancel zip request count").into());
                }
                let cancelled = (0..count)
                    .map(|_| reader.read_i32_be())
                    .collect::<Result<HashSet<_>, _>>()?;
                if let Some(queue) = self.pending_chunks.get_mut(&peer) {
                    queue.retain(|entry| !cancelled.contains(&entry.req_id));
                    if queue.is_empty() {
                        self.pending_chunks.remove(&peer);
                    }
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
                    TerrainSync::StatePoll,
                )?;
                Ok(out)
            }
            _ => Err(invalid().into()),
        }
    }

    fn stream_chunks(
        &mut self,
        world: &mut WorldState,
        peer: PeerId,
        online_id: OnlineId,
        requests: &[ZipRequest],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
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
        let requested: ChunkInterest = requests.iter().map(|entry| entry.coord).collect();
        let destroyed: ChunkInterest = world
            .doors()
            .filter(|(_, door)| door.destroyed())
            .map(|(key, _)| key.square.chunk_coord())
            .chain(world.felled_trees().map(|key| key.square.chunk_coord()))
            .chain(
                world
                    .appended_objects()
                    .map(|(square, _)| square.chunk_coord()),
            )
            .chain(world.curtain_anchors().map(|key| key.square.chunk_coord()))
            .chain(
                world
                    .native_curtains()
                    .map(|(key, _)| key.square.chunk_coord()),
            )
            .filter(|coord| requested.contains(coord))
            .collect();
        for entry in requests {
            let Some(loaded) = self.chunks.load_chunk(entry.coord) else {
                return Err(DispatchError::Denied("missing terrain"));
            };
            for (key, _) in world
                .native_curtains()
                .filter(|(k, _)| k.square.chunk_coord() == entry.coord)
            {
                if crate::chunks::native_curtains::native_curtain(self.chunks.as_ref(), key)
                    .is_none()
                {
                    return Err(DispatchError::Denied(
                        "saved native curtain no longer matches terrain",
                    ));
                }
            }
            let locks = self.initial_house_locks(world, &loaded);
            // The client checksums the complete inflated record, including its v253 header.
            if entry.client_crc != 0
                && !destroyed.contains(&entry.coord)
                && barricade_formats::decode_zlib_stored(&loaded.wire_bytes).is_ok_and(|raw| {
                    i64::from(barricade_formats::crc32_ieee(&raw)) == entry.client_crc
                })
            {
                let mut reply = PacketWriter::with_capacity(9);
                reply.write_u32_be(1);
                reply.write_i32_be(entry.req_id);
                reply.write_u8(1); // NotRequiredInZip.Result.SameOnServer
                out.push(game(
                    peer,
                    GamePacketFrame {
                        id: packet_id::CANCEL_ZIP_LIST,
                        payload: reply.finish(),
                    },
                ));
            } else {
                let parts = SentChunk::split(entry.req_id, loaded.wire_bytes)?;
                if out.len() + parts.len() > 4096 {
                    return Err(DispatchError::Denied("terrain transfer too large"));
                }
                for part in parts {
                    out.push(game(peer, part.encode()?));
                }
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
            for key in locks {
                world.seed_locked_house_entry(key);
            }
            if let Some(zombies) = &mut self.zombies {
                zombies.load_chunk(entry.coord, self.chunks.as_ref(), world);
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
            self.send_regions(
                &mut out,
                peer,
                requested.intersection(&player.loaded_chunks).copied(),
            )?;
            self.sync_chunks(
                &mut out,
                peer,
                world,
                &player.loaded_chunks,
                Some(&requested),
                TerrainSync::Fresh,
            )?;
        }
        Ok(out)
    }

    fn initial_house_locks(
        &self,
        world: &WorldState,
        loaded: &crate::chunks::LoadedChunk,
    ) -> Vec<crate::world::ObjectKey> {
        let chance = world.locked_house_chance();
        if chance == 0 {
            return Vec::new();
        }
        let spawn = SquareCoord {
            x: self.spawn.x.floor() as i32,
            y: self.spawn.y.floor() as i32,
            z: self.spawn.z,
        };
        let start = self.chunks.building_at(spawn);
        let outside_building = |square, north| {
            let opposite = crate::world::curtains::opposite(square, north)?;
            let inside = match (
                self.chunks.building_at(square),
                self.chunks.building_at(opposite),
            ) {
                (Some(b), None) | (None, Some(b)) => Some(b),
                _ => None,
            }?;
            (Some(inside) != start
                && barricade_formats::loot::mix64(world.world_seed() ^ inside) % 100
                    < u64::from(chance))
            .then_some(inside)
        };
        let doors = loaded
            .doors
            .iter()
            .map(|d| (d.square, d.north, d.obj_index));
        let windows = loaded
            .windows
            .iter()
            .filter(|w| w.square.z == 0)
            .map(|w| (w.square, w.north, w.obj_index));
        doors
            .chain(windows)
            .filter_map(|(square, north, index)| {
                outside_building(square, north)?;
                Some(crate::world::ObjectKey {
                    square,
                    object_index: u8::try_from(index).ok().filter(|i| *i <= 127)?,
                })
            })
            .collect()
    }

    pub(super) fn sync_chunks(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        subscribed: &ChunkInterest,
        requested: Option<&ChunkInterest>,
        terrain: TerrainSync,
    ) -> Result<(), DispatchError> {
        let visible = |coord: ChunkCoord| {
            subscribed.contains(&coord) && requested.is_none_or(|chunks| chunks.contains(&coord))
        };
        // A state poll doesn't reload terrain. Repeating 0x84 would remove the next object.
        if terrain == TerrainSync::Fresh {
            replay_native_removals(out, peer, world, visible)?;
            self.replay_house_terrain(out, peer, world, visible)?;
            self.replay_vehicles(out, peer, world, visible)?;
        }
        for (&key, door) in world.doors() {
            if !door.destroyed()
                && (door.is_open || door.revision > 0 || (requested.is_some() && door.is_locked))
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
                out.push(game(
                    peer,
                    door_sync(world, key, door, Vec::new()).encode()?,
                ));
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
                        object_index: world.wire_object_index(key.square, key.object_index),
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
                        object_index: world.wire_object_index(key.square, key.object_index),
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
                        object_index: world.wire_object_index(key.square, key.object_index),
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
        for (key, open) in world.native_curtains() {
            if let Some(open) = open
                && visible(key.square.chunk_coord())
            {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::Curtain {
                        square: key.square,
                        object_index: world.wire_object_index(key.square, key.object_index),
                        open,
                    }
                    .encode()?,
                ));
            }
        }
        self.corpse_views.retain(peer, subscribed);
        self.sync_corpses(out, peer, world, visible)?;
        let actor = world.online_for_peer(peer).unwrap_or(OnlineId(-1));
        for key in world.occupied_containers() {
            if !world.safehouse_can_access(actor, key) {
                continue;
            }
            match key {
                ContainerKey::WorldContainer { square, index } if visible(square.chunk_coord()) => {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    let [object, slot] = index.to_le_bytes();
                    let target = ContainerId::ObjectContainer {
                        square,
                        object_index: world.wire_object_index(square, object),
                        container_index: slot.into(),
                    };
                    self.send_items(out, peer, target, world, key)?;
                }
                ContainerKey::GroundSquare(square)
                    if visible(square.chunk_coord()) && !world.has_house_objects_at(square) =>
                {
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

fn replay_native_removals(
    out: &mut Vec<ServerCommand>,
    peer: PeerId,
    world: &WorldState,
    visible: impl Fn(ChunkCoord) -> bool,
) -> Result<(), DispatchError> {
    let mut removed = Vec::new();
    for (key, door) in world.doors() {
        if door.destroyed() && visible(key.square.chunk_coord()) {
            if out.len() + removed.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            removed.push((key.square, door.object_index));
        }
    }
    for key in world.felled_trees() {
        if visible(key.square.chunk_coord()) {
            if out.len() + removed.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            removed.push((key.square, key.object_index));
        }
    }
    for (key, open) in world.native_curtains() {
        if open.is_none() && visible(key.square.chunk_coord()) {
            if out.len() + removed.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            removed.push((key.square, key.object_index));
        }
    }
    for key in world.construction_native_removals() {
        if visible(key.square.chunk_coord()) {
            if out.len() + removed.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            removed.push((key.square, key.object_index));
        }
    }
    // Remove higher indices first: vanilla's RemoveTileObject compacts square.objects.
    removed.sort_unstable_by_key(|(_, index)| std::cmp::Reverse(*index));
    for (square, index) in removed {
        let frame = RemoveItemFromSquarePacket {
            square,
            object_index: index.into(),
        }
        .encode()?;
        out.push(game(peer, frame));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::{ChunkProvider, FlatWorldChunkProvider};
    use crate::config::ServerConfig;
    use barricade_core::WorldPos;
    use barricade_protocol::PacketWriter;

    #[test]
    #[ignore = "requires local Project Zomboid 42.23.0"]
    fn muldraugh_western_grid_edge_streams_both_sides_of_the_cone_road() {
        use crate::chunks::NativeMapChunkProvider;
        let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
        let native = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
        let spawn = native.spawn(&game).unwrap();
        let mut world = WorldState::default();
        let peer = PeerId(1);
        let id = OnlineId(0);
        let mut handler = ProtocolHandler::new(
            &ServerConfig {
                game_dir: Some(game),
                ..Default::default()
            },
            Box::new(native),
            spawn,
            &mut world,
        )
        .unwrap();
        assert!(world.spawn_player(id, peer, "walker".into(), spawn));
        world.refresh_chunk_interest(id);
        let west = ChunkCoord { x: 1329, y: 1176 };
        let east = ChunkCoord { x: 1330, y: 1176 };
        assert!(!world.player(id).unwrap().loaded_chunks.contains(&west));
        assert!(world.player(id).unwrap().loaded_chunks.contains(&east));
        assert!(world.update_player_pos(
            id,
            WorldPos {
                x: spawn.x - 8.0,
                ..spawn
            }
        ));
        world.refresh_chunk_interest(id);
        let requests = [west, east].map(|coord| ZipRequest {
            req_id: coord.x,
            coord,
            client_crc: 0,
        });
        let replies = handler
            .stream_chunks(&mut world, peer, id, &requests)
            .ok()
            .unwrap();
        let mut chunks = std::collections::BTreeMap::<i32, Vec<u8>>::new();
        let mut region = HashSet::new();
        for reply in replies {
            let ServerCommand::Send(packet) = reply else {
                panic!("disconnect")
            };
            let frame = GamePacketFrame::decode(packet.payload).unwrap();
            match frame.id {
                packet_id::SENT_CHUNK => {
                    let part = SentChunk::decode(&frame.payload).unwrap();
                    let data = chunks.entry(part.req_id).or_default();
                    assert_eq!(data.len(), part.offset);
                    data.extend_from_slice(&part.data);
                }
                packet_id::ISO_REGION_SERVER => {
                    for (coord, flags) in IsoRegionServerPacket::decode(&frame.payload)
                        .unwrap()
                        .chunks
                    {
                        let x = if coord == west { 7 } else { 2 };
                        assert_ne!(flags[8 + x] & 0x10, 0, "missing solid floor at {coord:?}");
                        region.insert(coord);
                    }
                }
                _ => (),
            }
        }
        assert_eq!(region, HashSet::from([west, east]));
        for coord in [west, east] {
            let bytes = &chunks[&coord.x];
            assert_eq!(bytes, &handler.chunks.get_chunk_wire_bytes(coord).unwrap());
            barricade_formats::verify_iso_chunk_42_23(
                &barricade_formats::decode_zlib_stored(bytes).unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn in_world_chunks_echo_signed_serials_and_compare_the_uncompressed_crc() {
        let mut world = WorldState::default();
        let peer = PeerId(1);
        let mut sessions = SessionManager::new(1).unwrap();
        let pos = WorldPos {
            x: 24.5,
            y: 1.5,
            z: 0,
        };
        let mut handler = ProtocolHandler::new(
            &ServerConfig::default(),
            Box::new(FlatWorldChunkProvider),
            pos,
            &mut world,
        )
        .unwrap();
        let online_id = sessions
            .admit_peer(
                peer,
                "127.0.0.1:42".parse().unwrap(),
                1,
                1400,
                world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        let session = sessions.get_mut(peer).unwrap();
        session.state = SessionState::InWorld;
        session.loading = LoadingStage::PreSpawn;
        assert!(world.spawn_player(online_id, peer, "test".into(), pos));
        world.refresh_chunk_interest(online_id);
        let coord = ChunkCoord { x: 9, y: 0 };
        let wire = FlatWorldChunkProvider.get_chunk_wire_bytes(coord).unwrap();
        let raw = barricade_formats::decode_zlib_stored(&wire).unwrap();
        let crc = i64::from(barricade_formats::crc32_ieee(&raw));
        let request = RequestZipList {
            entries: vec![
                ZipRequest {
                    req_id: i32::MAX,
                    coord,
                    client_crc: crc,
                },
                ZipRequest {
                    req_id: -1,
                    coord,
                    client_crc: 0,
                },
                ZipRequest {
                    req_id: i32::MIN,
                    coord,
                    client_crc: crc + 1,
                },
            ],
        }
        .encode()
        .unwrap();
        assert!(
            handler
                .handle_chunks(&mut sessions, &mut world, peer, request)
                .ok()
                .unwrap()
                .is_empty()
        );
        let mut cancel = PacketWriter::new();
        cancel.write_u32_be(1);
        cancel.write_i32_be(-1);
        handler
            .handle_chunks(
                &mut sessions,
                &mut world,
                peer,
                GamePacketFrame {
                    id: packet_id::CANCEL_ZIP_LIST,
                    payload: cancel.finish(),
                },
            )
            .ok()
            .unwrap();
        let replies = handler.poll_pending(handler.started, &mut sessions, &mut world);
        let mut same = PacketWriter::new();
        same.write_u32_be(1);
        same.write_i32_be(i32::MAX);
        same.write_u8(1);
        let mut data = Vec::new();
        let mut unchanged = false;
        for reply in replies {
            let ServerCommand::Send(packet) = reply else {
                panic!("expected reply")
            };
            let frame = GamePacketFrame::decode(packet.payload).unwrap();
            if matches!(frame.id, packet_id::SYNC_CLOCK | packet_id::CLIMATE_MANAGER) {
                continue;
            }
            if frame.id == packet_id::CANCEL_ZIP_LIST {
                assert_eq!(&frame.payload[..], same.as_slice());
                unchanged = true;
            } else {
                assert_eq!(frame.id, packet_id::SENT_CHUNK);
                let part = SentChunk::decode(&frame.payload).unwrap();
                assert_eq!(part.req_id, i32::MIN);
                assert_eq!(part.offset, data.len());
                data.extend_from_slice(&part.data);
            }
        }
        assert!(unchanged);
        assert_eq!(data, wire);
    }
}
