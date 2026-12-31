use crate::{
    common::TestDir,
    udp::{Client, DEADLINE, SPAWN},
    wave,
};
use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_protocol::WireEnvelope;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ItemId};
use std::collections::{BTreeMap, BTreeSet};

const TILE: SquareCoord = SquareCoord { x: 10694, ..SPAWN };
const OUTFITS: [i32; 3] = [0x0040_0001, 0x8041_0001u32 as i32, 0x0042_0003];

struct Neighbors;
impl ChunkProvider for Neighbors {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }
    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if coord != TILE.chunk_coord() {
            return vec![];
        }
        OUTFITS
            .iter()
            .enumerate()
            .map(|(i, outfit)| {
                (
                    WorldPos {
                        x: TILE.x as f32 + 0.2 + i as f32 * 0.1,
                        y: TILE.y as f32 + 0.5,
                        z: 0,
                    },
                    *outfit,
                )
            })
            .collect()
    }
}

fn swing(actor: i16, weapon: i32, victims: impl Iterator<Item = i16>) -> PlayerHitPacket {
    PlayerHitPacket {
        player_ref: 0,
        weapon_id: weapon,
        entries: victims
            .map(|victim| PlayerHitEntry {
                wielder: HitPlayer {
                    character: HitCharacter {
                        id: actor,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                hits: vec![Hit {
                    damage: 2.0,
                    ..Default::default()
                }],
                tracers: vec![],
                target: HitTarget::Zombie {
                    zombie: HitZombie {
                        character: HitCharacter {
                            id: victim,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    fall: Fall::default(),
                },
            })
            .collect(),
    }
}

fn expanded(inv: &[InventoryItem]) -> Vec<i32> {
    inv.iter()
        .flat_map(|i| std::iter::once(i.item_id).chain(i.stack_ids.iter().copied()))
        .collect()
}

fn config() -> ServerConfig {
    ServerConfig {
        game_dir: Some(wave::game()),
        zombies_enabled: true,
        max_active_zombies: 3,
        sandbox: [
            ("ZombieLore.Toughness".into(), "3".into()),
            ("ZombieConfig.PopulationMultiplier".into(), "1.0".into()),
        ]
        .into(),
        ..Default::default()
    }
}

async fn poll_loaded_square(client: &mut Client) {
    let query = ChunkObjectStateRequest {
        chunks: vec![TILE.chunk_coord()],
    };
    client.send(&query.encode().unwrap().encode()).await;
    client
        .send(&ScoreboardUpdate::Request.encode().unwrap().encode())
        .await;
    tokio::time::timeout(DEADLINE, async {
        loop {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                continue;
            };
            assert_ne!(frame.id, ADD_CORPSE_TO_MAP, "duplicate body on state poll");
            if frame.id == SCOREBOARD_UPDATE {
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn three_same_square_zombies_keep_distinct_clothes_bodies_and_loot_after_restart() {
    let (dir, items) = wave::seed(&["Base.Axe"]);
    let server = wave::start(config(), dir, Neighbors).await;
    let (mut owner, actor) = wave::join(&server, true, wave::NAME).await;
    let packet = wave::frame(&mut owner, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    let ids: BTreeMap<_, _> = ZombieSynchronizationPacket::decode(&packet.payload)
        .unwrap()
        .records
        .into_iter()
        .map(|z| (z.zombie_id, z.outfit))
        .collect();
    assert_eq!(
        ids.values().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from(OUTFITS)
    );
    owner
        .send(
            &EquipRequest {
                player_id: actor,
                primary_id: items[0],
                secondary_id: -1,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    let attack = swing(actor, items[0], ids.keys().copied());
    owner.send(&attack.encode().unwrap().encode()).await;
    let mut bodies = Vec::new();
    let mut all_items = BTreeSet::new();
    for (victim, outfit) in ids {
        let death = ZombieDeathPacket::decode(&wave::frame(&mut owner, ZOMBIE_DEATH).await.payload)
            .unwrap();
        assert_eq!(death.death.victim, CharacterId::Zombie(victim));
        assert_eq!(
            (
                death.death.position[0].floor() as i32,
                death.death.position[1].floor() as i32
            ),
            (TILE.x, TILE.y)
        );
        assert_eq!(death.death.index as usize, bodies.len());
        assert!(!death.inventory.worn.is_empty(), "naked victim {victim}");
        assert!(
            expanded(&death.inventory.items)
                .into_iter()
                .all(|id| all_items.insert(id))
        );
        bodies.push((death, outfit));
    }
    poll_loaded_square(&mut owner).await;
    let mut claimed = BTreeSet::new();
    for (death, _) in &bodies {
        let body = ContainerId::DeadBody {
            square: TILE,
            index: death.death.index,
        };
        let worn = &death.inventory.worn;
        let objects = expanded(&death.inventory.items);
        let object = objects[usize::try_from(worn[0].1).unwrap()];
        assert!(claimed.insert(object));
        owner.request_items(body.clone()).await;
        let got = AddInventoryItemToContainerPacket::decode(
            &wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER)
                .await
                .payload,
        )
        .unwrap();
        assert_eq!(got.container, Some(body));
        assert_eq!(got.items, death.inventory.items);
        let take = |index| {
            ItemTransactionPacket::Request(ItemTransfer {
                transaction_id: 1,
                player_id: 0,
                item_id: object,
                source: ContainerId::DeadBody {
                    square: TILE,
                    index,
                },
                destination: ContainerId::PlayerInventory(actor),
            })
            .encode()
            .unwrap()
            .encode()
        };
        owner.send(&take((death.death.index + 1) % 3)).await;
        assert_eq!(
            &wave::frame(&mut owner, ITEM_TRANSACTION).await.payload[..],
            &[1, 0]
        );
        owner.send(&take(death.death.index)).await;
        assert_eq!(
            &wave::frame(&mut owner, ITEM_TRANSACTION).await.payload[..2],
            &[1, 2]
        );
        assert_eq!(
            &wave::frame(&mut owner, ITEM_TRANSACTION).await.payload[..2],
            &[1, 3]
        );
    }
    let (_, dir) = server.shutdown_and_save().await;
    let stored = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let owned = &stored.profile(wave::NAME).unwrap().inventory_items;
    for object in &claimed {
        assert_eq!(
            owned
                .iter()
                .filter(|id| **id == ItemId(*object as u64))
                .count(),
            1
        );
    }
    let restarted = wave::start(config(), dir, Neighbors).await;
    let (mut viewer, _) = wave::join(&restarted, true, "viewer").await;
    let mut seen = BTreeSet::new();
    for (death, outfit) in bodies {
        let replay = AddCorpseToMapPacket::decode(
            &wave::frame(&mut viewer, ADD_CORPSE_TO_MAP).await.payload,
        )
        .unwrap();
        assert_eq!(replay.square, TILE);
        assert!(seen.insert(replay.body_id));
        assert_eq!(replay.body_id, death.death.body_id);
        assert_eq!(CharacterId::Zombie(replay.online_id), death.death.victim);
        assert_eq!(replay.outfit_id, outfit);
        assert_eq!(replay.female, outfit < 0);
        let inventory = replay.container.unwrap().1;
        let mut expected = death.inventory;
        let (_, removed) = expected.worn.remove(0);
        expected.items.remove(removed as usize);
        for (_, link) in &mut expected.worn {
            if *link > removed {
                *link -= 1;
            }
        }
        assert_eq!(inventory, expected);
    }
    poll_loaded_square(&mut viewer).await;
    restarted.stop().await;
}

// Seed a specific saved drop instead of hoping it appears in an outfit roll.
#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn looted_classic_watch_wears_on_each_wrist_and_keeps_final_slot_on_rejoin() {
    const LEFT: &str = "Base.WristWatch_Left_ClassicBrown";
    const RIGHT: &str = "Base.WristWatch_Right_ClassicBrown";
    let dir = TestDir::new();
    let mut initial = barricade_server::world::WorldState::default();
    let id = initial
        .mint_item(LEFT, 9, ContainerKey::GroundSquare(SPAWN))
        .unwrap();
    WorldStore::new(&dir.0).save(&initial, "barricade").unwrap();
    let server = wave::start(
        ServerConfig {
            game_dir: Some(wave::game()),
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (mut c, player) = wave::join(&server, true, wave::NAME).await;
    let take = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 7,
        player_id: 0,
        item_id: id.0 as i32,
        source: ContainerId::floor(SPAWN),
        destination: ContainerId::PlayerInventory(player),
    });
    c.send(&take.encode().unwrap().encode()).await;
    assert_eq!(
        &wave::frame(&mut c, ITEM_TRANSACTION).await.payload[..2],
        &[7, 2]
    );
    assert_eq!(
        &wave::frame(&mut c, ITEM_TRANSACTION).await.payload[..2],
        &[7, 3]
    );
    let mut previous = id.0 as i32;
    wave::send_action(
        &mut c,
        8,
        TimedAction::ClothingExtra {
            character_id: player,
            item_container: ContainerId::PlayerInventory(player),
            item_id: previous,
            extra: "Base.WristWatch_Right_ClassicGold".into(),
        },
    )
    .await;
    assert_eq!(wave::action_reply(&mut c, 8).await, TimedAction::Reject);
    for (tx, side, slot, duration) in [
        (1, LEFT, "base:leftwrist", 1000),
        (2, RIGHT, "base:rightwrist", 20),
    ] {
        let (ms, updates) = wave::run_action(
            &mut c,
            tx,
            TimedAction::ClothingExtra {
                character_id: player,
                item_container: ContainerId::PlayerInventory(player),
                item_id: previous,
                extra: side.into(),
            },
        )
        .await;
        assert_eq!(ms, duration);
        let mut changes = updates.iter().filter(|f| {
            matches!(
                f.id,
                REMOVE_INVENTORY_ITEM_FROM_CONTAINER
                    | ADD_INVENTORY_ITEM_TO_CONTAINER
                    | SYNC_CLOTHING
            )
        });
        let remove = changes.next().unwrap();
        assert_eq!(remove.id, REMOVE_INVENTORY_ITEM_FROM_CONTAINER);
        let remove = RemoveInventoryItemFromContainerPacket::decode(&remove.payload).unwrap();
        assert_eq!(remove.container, ContainerId::PlayerInventory(player));
        assert_eq!(remove.item_ids, [previous]);
        let add = changes.next().unwrap();
        assert_eq!(add.id, ADD_INVENTORY_ITEM_TO_CONTAINER);
        let add = AddInventoryItemToContainerPacket::decode(&add.payload).unwrap();
        assert_eq!(add.container, Some(ContainerId::PlayerInventory(player)));
        assert_eq!(add.items.len(), 1);
        assert_ne!(add.items[0].item_id, previous);
        assert_eq!(add.items[0].condition, Some(9));
        let raw = add.items[0].to_raw_blob().unwrap();
        let mut saved = barricade_protocol::PacketReader::new(&raw[7..]);
        // Current server includes the durable ItemVisual rather than letting each pickup
        // choose a new random skin. Parse the exact prefix, then retain the original
        // strict assertion over the complete clothing/17-byte AlarmClock trailer.
        assert_eq!(saved.read_u8().unwrap(), 0x4c); // condition, ItemVisual, extended fields
        assert_eq!(saved.read_u8().unwrap(), 9);
        let flags = saved.read_u8().unwrap();
        assert_ne!(flags & 1, 0);
        assert_eq!(flags & !0x0f, 0);
        assert_eq!(saved.read_pz_string_i16().unwrap(), side);
        assert!(saved.read_pz_string_i16().unwrap().is_empty());
        assert!(!saved.read_pz_string_i16().unwrap().is_empty());
        saved.read_bytes_exact(3).unwrap();
        for bit in [2, 4] {
            if flags & bit != 0 {
                saved.read_u8().unwrap();
            }
        }
        if flags & 8 != 0 {
            assert!((-1.0..=1.0).contains(&saved.read_f32_be().unwrap()));
        }
        for _ in 0..6 {
            let len = usize::from(saved.read_u8().unwrap());
            saved.read_bytes_exact(len).unwrap();
        }
        assert_eq!(saved.read_u32_be().unwrap(), MANDATORY_ITEM_BH2);
        assert_eq!(saved.read_u8().unwrap(), 0); // Clothing.save
        assert_eq!(saved.read_i32_be().unwrap(), -1); // AlarmClockClothing.save
        assert_eq!(saved.read_i32_be().unwrap(), -1);
        assert!(!saved.read_bool().unwrap());
        assert_eq!(saved.read_f32_be().unwrap(), -1.0);
        assert_eq!(saved.read_i32_be().unwrap(), -1);
        saved.ensure_eof().unwrap();
        let full = changes.next().unwrap();
        assert_eq!(full.id, SYNC_CLOTHING);
        assert!(changes.next().is_none());
        let synced = SyncClothingPacket::decode(&full.payload).unwrap();
        let watch = synced.items.iter().find(|w| w.full_type == side).unwrap();
        assert_eq!(watch.item_id, add.items[0].item_id);
        assert_eq!(watch.body_location, slot);
        assert_eq!(
            synced
                .items
                .iter()
                .filter(|it| it.full_type.starts_with("Base.WristWatch_"))
                .count(),
            1
        );
        previous = watch.item_id;
    }
    let (_, dir) = server.shutdown_and_save().await;
    let restored = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let watch = restored.get_item(ItemId(previous as u64)).unwrap();
    assert_eq!(watch.full_type, RIGHT);
    assert_eq!(watch.condition, 9);
    assert!(restored.get_item(id).is_none());
    assert_eq!(
        restored.profile(wave::NAME).unwrap().inventory_items.len(),
        1
    );
    let server = wave::start(
        ServerConfig {
            game_dir: Some(wave::game()),
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (owner, id) = wave::join(&server, true, wave::NAME).await;
    assert!(
        owner.joined_clothing[&id]
            .items
            .iter()
            .any(|w| w.item_id == previous
                && w.full_type == RIGHT
                && w.body_location == "base:rightwrist")
    );
    server.stop().await;
}
