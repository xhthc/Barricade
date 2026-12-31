//! Native Build 42.23 recipes and headless multiplayer construction transactions.
use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, BUILD_ACTION, BuildActionPacket, BuildActionState,
    BuildRequest, ContainerId, MoveableActionRequest, MoveableMode, NetTimedActionPacket,
    PacketDecode, PacketEncode, RemoveInventoryItemFromContainerPacket, RemoveItemFromSquarePacket,
    ThumpHit, Thumpable, TimedAction, ZombieHitThumpablePacket, ZombieListPacket,
};
use barricade_protocol::{GamePacketFrame, PacketWriter, WireEnvelope};
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ItemId, MapObjectSpec, ObjectKey};

use super::{next_matching, send};
use crate::udp::{Client, DEADLINE, SPAWN};
use crate::wave;

const WALL: SquareCoord = SquareCoord {
    x: SPAWN.x - 1,
    y: SPAWN.y - 1,
    ..SPAWN
};
const WALL2: SquareCoord = SPAWN;
const FURNITURE: SquareCoord = SquareCoord {
    x: SPAWN.x - 1,
    ..SPAWN
};
const DESTINATION: SquareCoord = SquareCoord {
    y: SPAWN.y - 1,
    ..SPAWN
};
const WALL_SPRITE: &str = "carpentry_02_81";
const CHAIR: &str = "furniture_seating_indoor_01_0";

struct BuildFixture {
    zombies: bool,
}

impl ChunkProvider for BuildFixture {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let mut chunk = FlatWorldChunkProvider.load_chunk(coord)?;
        for (square, count) in [(WALL, 2), (WALL2, 2), (DESTINATION, 2), (FURNITURE, 3)] {
            if coord == square.chunk_coord() {
                chunk.square_object_counts.insert(square, count);
            }
        }
        Some(chunk)
    }

    fn house_sprite(&self, name: &str) -> Option<i32> {
        match name {
            WALL_SPRITE => Some(4100),
            CHAIR => Some(4101),
            _ => None,
        }
    }

    fn house_tile_property(&self, sprite: &str, key: &str) -> Option<&str> {
        match (sprite, key) {
            (WALL_SPRITE, "WallN") | (CHAIR, "IsMoveAble") => Some(""),
            _ => None,
        }
    }

    fn map_object_at(&self, key: ObjectKey) -> Option<MapObjectSpec> {
        (key.square == FURNITURE && key.object_index == 2).then(|| MapObjectSpec {
            class: 0,
            sprite_id: 4101,
            sprite_name: CHAIR.into(),
            tree: None,
        })
    }

    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if !self.zombies || coord != WALL.chunk_coord() {
            return Vec::new();
        }
        (0..28)
            .map(|id| {
                (
                    WorldPos {
                        x: WALL.x as f32 + 0.5,
                        y: WALL.y as f32 + 0.5,
                        z: 0,
                    },
                    17 + id,
                )
            })
            .collect()
    }
}

fn config(zombies: bool) -> ServerConfig {
    ServerConfig {
        game_dir: Some(wave::game()),
        zombies_enabled: zombies,
        max_active_zombies: 28,
        sandbox: [
            ("ZombieLore.Strength".into(), "1".into()),
            ("ZombieLore.ThumpOnConstruction".into(), "true".into()),
            ("ZombieConfig.PopulationMultiplier".into(), "1.0".into()),
            (
                "ZombieConfig.PopulationStartMultiplier".into(),
                "1.0".into(),
            ),
        ]
        .into(),
        ..Default::default()
    }
}

fn build_request(actor: i16, square: SquareCoord, transaction_id: u8) -> GamePacketFrame {
    BuildActionPacket {
        transaction_id,
        player_ref: 0,
        action: BuildActionState::Request(BuildRequest {
            square,
            north: true,
            sprite: WALL_SPRITE.into(),
            object_type: "ISBuildIsoEntity".into(),
            entity: Some("LogWall".into()),
            character_id: Some(actor),
        }),
    }
    .encode()
    .unwrap()
}

fn added(frame: &GamePacketFrame, class: u8, square: SquareCoord, index: i32) -> bool {
    let bytes = frame.payload.as_ref();
    if frame.id != ADD_ITEM_TO_MAP || bytes.len() < 20 || bytes[..2] != [1, class] {
        return false;
    }
    let tail = &bytes[bytes.len() - 18..];
    let word = |i: usize| i32::from_be_bytes(tail[i..i + 4].try_into().unwrap());
    (word(0), word(4), word(8), word(12)) == (square.x, square.y, i32::from(square.z), index)
}

async fn build(client: &mut Client, actor: i16, square: SquareCoord, tx: u8, expected: &[i32]) {
    send(client, build_request(actor, square, tx)).await;
    next_matching(client, BUILD_ACTION, |frame| {
        BuildActionPacket::decode(&frame.payload).is_ok_and(|p| {
            p.transaction_id == tx && p.action == BuildActionState::Accept { duration_ms: 4000 }
        })
    })
    .await;
    let frames = tokio::time::timeout(DEADLINE, async {
        let mut frames = Vec::new();
        loop {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                continue;
            };
            if frame.id == BUILD_ACTION {
                let p = BuildActionPacket::decode(&frame.payload).unwrap();
                assert_eq!(p.transaction_id, tx);
                assert_eq!(p.action, BuildActionState::Done);
                break frames;
            }
            frames.push(frame);
        }
    })
    .await
    .unwrap();
    assert!(frames.iter().any(|frame| added(frame, 18, square, 2)));
    let remove = frames
        .iter()
        .find_map(|frame| {
            if frame.id == REMOVE_INVENTORY_ITEM_FROM_CONTAINER {
                RemoveInventoryItemFromContainerPacket::decode(&frame.payload).ok()
            } else {
                None
            }
        })
        .unwrap();
    let mut ids = remove.item_ids;
    ids.sort_unstable();
    assert_eq!(ids, expected);
}

// Build the stock client constructor table in the UDP fixture; the server's
// production API only decodes this client-only request.
fn moveable_frame(request: &MoveableActionRequest) -> GamePacketFrame {
    let mut w = PacketWriter::new();
    w.write_u8(request.transaction_id);
    w.write_u8(1);
    w.write_i16_be(request.player_ref);
    w.write_pz_string_i16("ISMoveablesAction").unwrap();
    w.write_pz_string_i16("").unwrap();
    w.write_u32_be(5);
    let key = |w: &mut PacketWriter, name: &str, tag: u8| {
        w.write_u8(1);
        w.write_pz_string_i16(name).unwrap();
        w.write_u8(tag);
    };
    let tile = |w: &mut PacketWriter| {
        w.write_i32_be(request.square.x);
        w.write_i32_be(request.square.y);
        w.write_i8(request.square.z);
    };
    key(&mut w, "character", 8);
    w.write_i16_be(request.character_id);
    w.write_u8(request.player_ref as u8);
    key(&mut w, "square", 13);
    tile(&mut w);
    key(&mut w, "origSpriteName", 1);
    w.write_pz_string_i16(&request.sprite).unwrap();
    key(&mut w, "mode", 1);
    match request.mode {
        MoveableMode::Pickup => {
            w.write_pz_string_i16("pickup").unwrap();
            key(&mut w, "object", 7);
            w.write_bool(true);
            w.write_i16_be(request.object_index.unwrap());
            tile(&mut w);
        }
        MoveableMode::Place => {
            w.write_pz_string_i16("place").unwrap();
            key(&mut w, "item", 6);
            let (ContainerId::PlayerInventory(slot), id) = request.item.as_ref().unwrap() else {
                panic!("fixture places only an owned inventory item")
            };
            w.write_u8(7);
            w.write_i16_be(*slot);
            w.write_i32_be(*id);
        }
    }
    GamePacketFrame {
        id: NET_TIMED_ACTION,
        payload: w.finish(),
    }
}

async fn moveable(client: &mut Client, request: MoveableActionRequest) -> Vec<GamePacketFrame> {
    let tx = request.transaction_id;
    send(client, moveable_frame(&request)).await;
    next_matching(client, NET_TIMED_ACTION, |frame| {
        NetTimedActionPacket::decode(&frame.payload)
            .is_ok_and(|p| p.transaction_id == tx && matches!(p.action, TimedAction::Accept { .. }))
    })
    .await;
    wave::finish(client, tx, std::time::Duration::from_secs(2)).await
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn build_log_walls_consume_materials_and_zombies_destroy_one_moveables_survive_restart() {
    // The installed no-skill LogWall recipe needs 4 logs and 4 ripped sheets.
    let recipe = &[
        "Base.Log",
        "Base.Log",
        "Base.Log",
        "Base.Log",
        "Base.RippedSheets",
        "Base.RippedSheets",
        "Base.RippedSheets",
        "Base.RippedSheets",
    ];
    let all: Vec<_> = recipe.iter().chain(recipe.iter()).copied().collect();
    let (dir, ids) = wave::seed(&all);
    let server = wave::start(config(true), dir, BuildFixture { zombies: true }).await;
    let (mut owner, actor) = wave::join(&server, true, wave::NAME).await;
    let list = next_matching(&mut owner, ZOMBIE_LIST, |f| {
        ZombieListPacket::decode(&f.payload).is_ok_and(|p| p.ids.len() == 28)
    })
    .await;
    let zombie_ids = ZombieListPacket::decode(&list.payload).unwrap().ids;
    build(&mut owner, actor, WALL, 21, &ids[..8]).await;
    build(&mut owner, actor, WALL2, 22, &ids[8..]).await;
    send(
        &mut owner,
        ZombieHitThumpablePacket {
            hits: zombie_ids
                .into_iter()
                .map(|zombie_id| ThumpHit {
                    zombie_id,
                    target: Thumpable {
                        position: [WALL.x as f32, WALL.y as f32, 0.],
                        object_index: 2,
                    },
                })
                .collect(),
        }
        .encode()
        .unwrap(),
    )
    .await;
    next_matching(&mut owner, REMOVE_ITEM_FROM_SQUARE, |frame| {
        RemoveItemFromSquarePacket::decode(&frame.payload)
            .is_ok_and(|p| p.square == WALL && p.object_index == 2)
    })
    .await;
    // A repeat build after consuming all materials is rejected, not a free wall.
    send(&mut owner, build_request(actor, WALL, 23)).await;
    next_matching(&mut owner, BUILD_ACTION, |f| {
        BuildActionPacket::decode(&f.payload)
            .is_ok_and(|p| p.transaction_id == 23 && p.action == BuildActionState::Reject)
    })
    .await;
    let pickup = moveable(
        &mut owner,
        MoveableActionRequest {
            transaction_id: 24,
            player_ref: 0,
            character_id: actor,
            square: FURNITURE,
            mode: MoveableMode::Pickup,
            sprite: CHAIR.into(),
            object_index: Some(2),
            item: None,
        },
    )
    .await;
    assert!(pickup.iter().any(|f| {
        f.id == REMOVE_ITEM_FROM_SQUARE
            && RemoveItemFromSquarePacket::decode(&f.payload)
                .is_ok_and(|p| p.square == FURNITURE && p.object_index == 2)
    }));
    let items = pickup
        .iter()
        .find_map(|f| {
            if f.id == ADD_INVENTORY_ITEM_TO_CONTAINER {
                AddInventoryItemToContainerPacket::decode(&f.payload).ok()
            } else {
                None
            }
        })
        .unwrap()
        .items;
    assert_eq!(items.len(), 1);
    let carried = items[0].item_id;
    let placed = moveable(
        &mut owner,
        MoveableActionRequest {
            transaction_id: 25,
            player_ref: 0,
            character_id: actor,
            square: DESTINATION,
            mode: MoveableMode::Place,
            sprite: CHAIR.into(),
            object_index: None,
            item: Some((ContainerId::PlayerInventory(0), carried)),
        },
    )
    .await;
    assert!(placed.iter().any(|f| added(f, 0, DESTINATION, 2)));
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    for id in ids.iter().copied().chain([carried]) {
        assert!(saved.get_item(ItemId(id as u64)).is_none());
    }
    let bytes = std::fs::read(dir.0.join("world.barricadedb")).unwrap();
    assert!(bytes.windows(4).any(|tag| tag == b"BLD1"));

    let restart = wave::start(config(false), dir, BuildFixture { zombies: false }).await;
    let (mut observer, _) = wave::join(&restart, true, "observer").await;
    // Fresh terrain replay includes native removal and the surviving wall/furniture.
    let mut native_removed = false;
    let mut wall2 = false;
    let mut furniture = false;
    tokio::time::timeout(DEADLINE, async {
        while !(native_removed && wall2 && furniture) {
            if let WireEnvelope::Game(frame) = observer.receive_app().await {
                if frame.id == REMOVE_ITEM_FROM_SQUARE {
                    native_removed |= RemoveItemFromSquarePacket::decode(&frame.payload)
                        .is_ok_and(|p| p.square == FURNITURE && p.object_index == 2);
                }
                if frame.id == ADD_ITEM_TO_MAP {
                    assert!(!added(&frame, 18, WALL, 2));
                    wall2 |= added(&frame, 18, WALL2, 2);
                    furniture |= added(&frame, 0, DESTINATION, 2);
                }
            }
        }
    })
    .await
    .unwrap();
    restart.stop().await;
}
