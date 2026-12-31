#![cfg(test)]

mod common;
#[path = "common/udp.rs"]
pub mod udp;

use barricade_core::{ChunkCoord, OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_formats::{ExtractedStove, ExtractedWindow};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ItemId, WorldState};
use udp::*;

async fn barrier(client: &mut Client) {
    client.send(b"\x86\x00\x74\x00\x04host").await;
    client.game_reply(PING).await;
}

struct House;

impl ChunkProvider for House {
    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if coord != SPAWN.chunk_coord() {
            return Vec::new();
        }
        (0..64)
            .map(|i| {
                (
                    WorldPos {
                        x: 10694.5 - (i % 8) as f32 * 0.5,
                        y: 9383.5 - (i / 8) as f32 * 0.5,
                        z: 0,
                    },
                    0x0040_0011 + i,
                )
            })
            .collect()
    }

    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let mut chunk = FlatWorldChunkProvider.load_chunk(coord)?;
        if coord == SPAWN.chunk_coord() {
            chunk.stoves.push(ExtractedStove {
                square: SPAWN,
                obj_index: 2,
                container_type: Some("stove".into()),
                sprite_name: "appliances_cooking_01_12".into(),
            });
            chunk.windows.push(ExtractedWindow {
                square: SquareCoord { x: 10694, ..SPAWN },
                obj_index: 3,
                north: false,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            });
        }
        Some(chunk)
    }
}

async fn house(config: ServerConfig) -> TestServer {
    seeded_house(config, &[]).await
}

async fn seeded_house(config: ServerConfig, items: &[&str]) -> TestServer {
    let dir = common::TestDir::new();
    if !items.is_empty() {
        let mut world = WorldState::default();
        let id = OnlineId(0);
        assert!(world.spawn_player(
            id,
            PeerId(1),
            "survivor".into(),
            movement(10695.5, 9383.5).pos
        ));
        for &name in items {
            let item = world
                .mint_item(name, 10, ContainerKey::PlayerInventory(id))
                .unwrap();
            if name == "Base.Pistol" {
                world.set_ammo(item, 2).unwrap();
            }
        }
        world.despawn_player(id);
        WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    }
    let mut bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        strict_unknown_packets: true,
        ..config
    })
    .await
    .unwrap();
    bound.set_chunk_provider(House);
    TestServer::launch(bound, dir)
}

async fn armed(server: &TestServer) -> Client {
    let mut client = server.connect().await;
    assert_eq!(client.enter_world("survivor", 10695.5, 1).await, 0);
    client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    client
        .send(
            &EquipRequest {
                player_id: 0,
                primary_id: 1,
                secondary_id: -1,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    client
}

#[tokio::test]
async fn axe_hit_object_shatters_the_window_and_sends_glass() {
    let server = seeded_house(ServerConfig::default(), &["Base.Axe"]).await;
    let mut client = armed(&server).await;
    // M1 #9035 PlayerHit prefix with a server-owned axe; 0x9a appends
    // Thumpable.write (three floats and i32 object index) instead of a square.
    let mut hit = [0u8; 98];
    hit[..17].copy_from_slice(&[0x86, 0, 0x98, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0x9a, 0, 0, 1]);
    hit[35..40].copy_from_slice(&[0x3f, 0x80, 0, 0, 6]);
    hit[58..60].copy_from_slice(&[1, 1]);
    hit[82..].copy_from_slice(&[
        0x46, 0x27, 0x18, 0, 0x46, 0x12, 0x9c, 0, 0, 0, 0, 0, 0, 0, 0, 3,
    ]);
    client.send(&hit).await;
    client.game_reply(PLAYER_HIT).await;
    let frame = client.game_reply(SYNC_ISO_OBJECT).await;
    assert!(matches!(
        SyncIsoObject::decode(&frame.payload).unwrap(),
        SyncIsoObject::Window {
            destroyed: true,
            health: 0,
            object_index: 3,
            ..
        }
    ));
    assert_eq!(
        &client.game_reply(ADD_BROKEN_GLASS).await.payload[..],
        &[0, 0, 0x29, 0xc6, 0, 0, 0x24, 0xa7, 0]
    );
    server.stop().await;
}

fn zombie_hit(id: i16) -> PlayerHitEntry {
    PlayerHitEntry {
        wielder: HitPlayer::default(),
        hits: vec![Hit {
            damage: 2.0,
            ..Default::default()
        }],
        tracers: vec![],
        target: HitTarget::Zombie {
            zombie: HitZombie {
                character: HitCharacter {
                    id,
                    ..Default::default()
                },
                ..Default::default()
            },
            fall: Fall::default(),
        },
    }
}

async fn start_zombies(client: &mut Client) -> Vec<ZombiePacketRecord> {
    let list = ZombieListPacket::decode(&client.game_reply(ZOMBIE_LIST).await.payload).unwrap();
    let records = ZombieSynchronizationPacket::decode(
        &client
            .game_reply(ZOMBIE_SYNCHRONIZATION_RELIABLE)
            .await
            .payload,
    )
    .unwrap()
    .records;
    assert_eq!(
        list.ids,
        records.iter().map(|z| z.zombie_id).collect::<Vec<_>>()
    );
    records
}

#[tokio::test]
#[ignore = "requires local Project Zomboid 42.23.0"]
async fn native_sandbox_login_transmits_every_option_in_order() {
    let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let mut expected =
        barricade_formats::SandboxConfig::load_from_game_dir(&game, "Rising").unwrap();
    let dir = common::TestDir::new();
    std::fs::write(
        dir.0.join("SandboxVars.lua"),
        "SandboxVars = { VERSION = 6, WaterShutModifier = 37, DayLength = 6 }",
    )
    .unwrap();
    expected.set("WaterShutModifier", "37".into()).unwrap();
    expected.set("DayLength", "7".into()).unwrap();
    let bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        game_dir: Some(game),
        save_dir: dir.0.clone(),
        sandbox_preset: "rIsInG".into(),
        sandbox: [
            ("DayLength".into(), "7".into()),
            ("PVP".into(), "false".into()),
        ]
        .into(),
        ..Default::default()
    })
    .await
    .unwrap();
    let server = TestServer::launch(bound, dir);
    let mut client = server.connect().await;
    client.begin_login("reader", false).await;
    client.game_reply(SPAWN_REGION).await;
    let details = client
        .receive_resource(DataSection::ConnectionDetails)
        .await;
    let start = details.windows(4).position(|w| w == b"SAND").unwrap();
    assert!(details[..start].windows(10).any(|s| s == b"PVP\0\x05false"));
    let mut r = barricade_protocol::PacketReader::new(&details[start + 4..]);
    assert_eq!(r.read_i32_be().unwrap(), 253);
    assert_eq!(r.read_i32_be().unwrap(), 6);
    assert_eq!(r.read_i32_be().unwrap(), 269);
    for (key, value) in expected.options {
        assert_eq!(r.read_pz_string_i16().unwrap(), key);
        assert_eq!(r.read_pz_string_i16().unwrap(), value, "{key}");
    }
    assert_eq!(r.read_pz_string_i16().unwrap(), expected.preset);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires local Project Zomboid 42.23.0"]
async fn native_muldraugh_zombies_reach_the_owner_over_udp() {
    use barricade_server::chunks::NativeMapChunkProvider;
    let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let native = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
    let dir = common::TestDir::new();
    let mut server = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        zombies_enabled: true,
        max_active_zombies: 32,
        // Stock Normal toughness is 1.5 + the per-zombie 0..0.299 roll.
        sandbox: [("ZombieLore.Toughness".into(), "2".into())].into(),
        ..Default::default()
    })
    .await
    .unwrap();
    server.set_chunk_provider(native);
    let server = TestServer::launch(server, dir);
    let mut player = server.connect().await;
    player.enter_world("walker", 10695.5, 169).await;
    // Native population now materializes in a bounded terrain scan after PlayerConnect.
    // The first list is a valid partial ownership set, not the complete active budget.
    let mut ids = std::collections::BTreeSet::new();
    let mut zombies = std::collections::BTreeMap::<i16, ZombiePacketRecord>::new();
    let mut first_roster_size = None;
    let complete = tokio::time::timeout(DEADLINE, async {
        while ids.len() < 32 || zombies.len() < 32 {
            let barricade_protocol::WireEnvelope::Game(packet) = player.receive_app().await else {
                continue;
            };
            match packet.id {
                ZOMBIE_LIST => {
                    let next = ZombieListPacket::decode(&packet.payload).unwrap().ids;
                    assert!(next.windows(2).all(|pair| pair[0] < pair[1]));
                    assert!(next.len() <= 32);
                    first_roster_size.get_or_insert(next.len());
                    let next = next.into_iter().collect();
                    assert!(
                        ids.is_subset(&next),
                        "owner roster lost a stationary zombie"
                    );
                    ids = next;
                }
                ZOMBIE_SYNCHRONIZATION_RELIABLE => {
                    let sync = ZombieSynchronizationPacket::decode(&packet.payload).unwrap();
                    assert!(!sync.neighbor, "one client owns every relevant actor");
                    let mut batch = std::collections::BTreeSet::new();
                    for z in sync.records {
                        assert!(batch.insert(z.zombie_id), "duplicate ID in a snapshot");
                        assert!(ids.contains(&z.zombie_id), "snapshot without ownership");
                        if let Some(old) = zombies.insert(z.zombie_id, z.clone()) {
                            assert_eq!((old.outfit, old.health), (z.outfit, z.health));
                        }
                    }
                }
                _ => (),
            }
        }
    })
    .await;
    assert!(
        complete.is_ok(),
        "native director did not reach cap: first={first_roster_size:?}, owned={}, observed={}",
        ids.len(),
        zombies.len()
    );
    assert_eq!(ids.len(), 32);
    assert_eq!(ids, zombies.keys().copied().collect());
    let mut outfits = std::collections::BTreeSet::new();
    for z in zombies.into_values() {
        // PersistentOutfits.getOutfit: sex, Generic01..05, intact hat, PSTZ slot.
        let [sex, outfit, hi, lo] = z.outfit.to_be_bytes();
        assert!(matches!(sex, 0 | 0x80) && (64..=68).contains(&outfit));
        assert!((1..=500).contains(&u16::from_be_bytes([hi, lo])));
        outfits.insert((sex, outfit));
        assert!((1500..1800).contains(&z.health), "stock Normal toughness");
        assert!((z.x - 10695.5).abs() <= 60.0 && (z.y - 9383.5).abs() <= 60.0);
        if z.z.unwrap_or(0) == 0 {
            assert!((z.x - 10695.5).hypot(z.y - 9383.5) > 15.0);
        }
    }
    assert!(outfits.iter().any(|&(sex, _)| sex == 0));
    assert!(outfits.iter().any(|&(sex, _)| sex == 0x80));
    assert!(outfits.len() > 2);
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let center = SPAWN.chunk_coord();
    let count: u32 = (-6..=6)
        .flat_map(|x| {
            (-6..=6).map(move |y| ChunkCoord {
                x: center.x + x,
                y: center.y + y,
            })
        })
        .filter_map(|c| world.saved_zombie_count(c))
        .sum();
    assert!(
        count >= 32,
        "virtual and materialized totals must include all 32 actors"
    );
    println!("native first roster={first_roster_size:?}; final=32; saved population={count}");
}

#[tokio::test]
async fn ownership_simulation_spoof_rejection_kill_and_single_owner_corpse_loot() {
    let server = seeded_house(
        ServerConfig {
            zombies_enabled: true,
            max_active_zombies: 1,
            ..Default::default()
        },
        &["Base.Axe"],
    )
    .await;
    let mut owner = armed(&server).await;
    let mut records = start_zombies(&mut owner).await;
    assert_eq!(records.len(), 1);
    let mut observer = server.connect().await;
    let other = observer.enter_world("watch", 10695.5, 1).await;
    observer.expect_remote("survivor", 0).await;
    owner.expect_remote("watch", other).await;
    observer.game_reply(ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    records[0].x += 0.25;
    records[0].state = Some(29); // NetworkVariables.ZombieState.StaggerBack
    let sim = ZombieSimulationPacket { records };
    let payload = sim.encode(ZOMBIE_SIMULATION_UNRELIABLE).unwrap().encode();
    observer.send(&payload).await;
    barrier(&mut observer).await;
    barrier(&mut owner).await;
    owner.send(&payload).await;
    let sync = observer.game_reply(ZOMBIE_SYNCHRONIZATION_UNRELIABLE).await;
    assert_eq!(
        ZombieSynchronizationPacket::decode(&sync.payload)
            .unwrap()
            .records[0]
            .x,
        10694.75
    );
    // PlayerHitPacket.write: slot, axe, count, i32 ordinal, PlayerHit, Zombie, Fall.
    let mut swing = [0; 115];
    swing[..17].copy_from_slice(&[0x86, 0, 0x98, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0x9c, 0, 0, 1]);
    swing[35..40].copy_from_slice(&[0x3f, 0x80, 0, 0, 6]);
    swing[58..60].copy_from_slice(&[1, 1]); // repeated weapon ID, hit count
    swing[77..81].copy_from_slice(&0.9_f32.to_be_bytes());
    swing[84] = 2; // character ID 0, type ZOMBIE
    swing[99..107].copy_from_slice(&[0x46, 0x27, 0x1b, 0, 0x46, 0x12, 0x9e, 0]);
    observer.send(&swing).await;
    barrier(&mut observer).await;

    // The observer can hit bare-handed, but cannot swing the owner's axe.
    let mut punch = swing;
    punch[8] = 7;
    punch[14..16].copy_from_slice(&other.to_be_bytes());
    punch[40] = 1; // AttackVars.isBareHeadsWeapon
    punch[58] = 7;
    punch[77..81].copy_from_slice(&0.1_f32.to_be_bytes());
    observer.send(&punch).await;
    punch[3..5].copy_from_slice(&other.to_be_bytes()); // ConnectionPlayer on relay
    for (client, neighbor) in [(&mut owner, 0), (&mut observer, 1)] {
        let echo = client.game_reply(PLAYER_HIT).await;
        assert_eq!(&echo.payload[..], &punch[3..]);
        let sync = client.game_reply(ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
        // One record, state mask, XY, outfit, 0.900 HP, walk, facing, stagger, skin.
        assert_eq!(
            &sync.payload[..],
            &[
                neighbor, 0, 1, 0, 0, 1, 0x46, 0x27, 0x1b, 0, 0x46, 0x12, 0x9e, 0, 0, 0x40, 0, 17,
                0x03, 0x84, 0, 0, 0, 0, 0, 29, 0, 0, 0, 0,
            ]
        );
    }
    // Distinct from both spawn (10694.5) and authoritative sim (10694.75).
    swing[86] = 8; // Character.isFallOnFront
    swing[99..103].copy_from_slice(&10695.25_f32.to_be_bytes());
    swing[111..115].copy_from_slice(&0.75_f32.to_be_bytes());
    owner.send(&swing).await;
    for client in [&mut owner, &mut observer] {
        let echo = client.game_reply(PLAYER_HIT).await;
        assert_eq!(&echo.payload[..], &swing[3..]);
        let frame = client.game_reply(ZOMBIE_DEATH).await;
        // DeadZombiePacket.write: 32-byte DeathRecord immediately followed by inventory.
        assert_eq!(
            &frame.payload[..32],
            &[
                0x46, 0x27, 0x1d, 0, 0x46, 0x12, 0x9e, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 2, 0, 0, 1,
                0x3f, 0x40, 0, 0, 1, 0xbf, 0x80, 0, 0, 0, 0,
            ]
        );
        assert_eq!(&frame.payload[32..50], b"\0\rinventorymale\0\0\x01");
        assert!(frame.payload.ends_with(&[0, 0, 0, 0, 12, 0, 0]));
        let death = ZombieDeathPacket::decode(&frame.payload).unwrap();
        assert_eq!(death.death.victim, CharacterId::Zombie(0));
        assert_eq!(death.inventory.items.len(), 1);
    }
    // The next tick revokes authority without deleting the pending corpse on either peer.
    assert_eq!(&owner.game_reply(ZOMBIE_LIST).await.payload[..], &[0, 0]);
    barrier(&mut observer).await;
    let body = ContainerId::DeadBody {
        square: SquareCoord { x: 10695, ..SPAWN },
        index: 0,
    };
    owner.request_items(body.clone()).await;
    let item_id = owner.items(body.clone()).await[0].item_id;
    let take = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 1,
        player_id: 0,
        item_id,
        source: body,
        destination: ContainerId::PlayerInventory(0),
    })
    .encode()
    .unwrap()
    .encode();
    owner.send(&take).await;
    assert_eq!(
        &owner.game_reply(ITEM_TRANSACTION).await.payload[..2],
        &[1, 2]
    );
    observer.send(&take).await;
    assert_eq!(
        &observer.game_reply(ITEM_TRANSACTION).await.payload[..],
        &[1, 0]
    );
    owner.game_reply(REMOVE_INVENTORY_ITEM_FROM_CONTAINER).await;
    owner.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    assert_eq!(
        &owner.game_reply(ITEM_TRANSACTION).await.payload[..2],
        &[1, 3]
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        saved
            .profile("survivor")
            .unwrap()
            .inventory_items
            .contains(&ItemId(item_id as u64))
    );
    assert!(saved.profile("watch").unwrap().inventory_items.is_empty());
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut viewer = server.connect().await;
    viewer.enter_world("late", 10695.5, 1).await;
    let replay =
        AddCorpseToMapPacket::decode(&viewer.game_reply(ADD_CORPSE_TO_MAP).await.payload).unwrap();
    assert_eq!(replay.position, [10695.25, 9383.5, 0.0]);
    assert_eq!(replay.angle, 0.75);
    assert_eq!(replay.flags & 1, 1);
    assert_eq!(replay.outfit_id, 0x0040_0011);
    assert!(replay.container.unwrap().1.items.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_discharge_with_two_targets_consumes_one_round() {
    let server = seeded_house(
        ServerConfig {
            zombies_enabled: true,
            max_active_zombies: 2,
            ..Default::default()
        },
        &["Base.Pistol"],
    )
    .await;
    let mut client = armed(&server).await;
    assert_eq!(start_zombies(&mut client).await.len(), 2);
    let shot = PlayerHitPacket {
        player_ref: 0,
        weapon_id: 1,
        entries: vec![zombie_hit(0), zombie_hit(1)],
    };
    client.send(&shot.encode().unwrap().encode()).await;
    let fields = client.game_reply(SYNC_HAND_WEAPON_FIELDS).await;
    let mut r = fields.reader();
    assert_eq!(r.read_i16_be().unwrap(), 0, "source player");
    assert_eq!(r.read_u8().unwrap(), 7, "player inventory");
    assert_eq!(r.read_i16_be().unwrap(), 0, "container owner");
    assert_eq!(r.read_i32_be().unwrap(), 1, "equipped weapon");
    assert_eq!(r.read_i32_be().unwrap(), 1, "only one round spent");
    assert!(
        !r.read_bool().unwrap(),
        "offline fixture uses a single counter"
    );
    assert!(!r.read_bool().unwrap(), "no attached magazine");
    let reply = PlayerHitPacket::decode(&client.game_reply(PLAYER_HIT).await.payload).unwrap();
    assert!(reply.entries.iter().all(|e| e.hits[0].damage == 1.0));
    for _ in 0..2 {
        client.game_reply(ZOMBIE_DEATH).await;
    }
    let (_, dir) = server.shutdown_and_save().await;
    assert_eq!(
        WorldStore::new(&dir.0)
            .load()
            .unwrap()
            .unwrap()
            .world
            .ammo(ItemId(1)),
        1
    );
}

#[tokio::test]
async fn zombie_bites_lower_health_and_move_inventory_to_player_corpse() {
    let server = seeded_house(
        ServerConfig {
            zombies_enabled: true,
            sandbox: [
                ("ZombieLore.Strength".into(), "1".into()),
                ("ZombieLore.Transmission".into(), "4".into()),
            ]
            .into(),
            ..Default::default()
        },
        &["Base.Apple"],
    )
    .await;
    let mut client = server.connect().await;
    client.enter_world("survivor", 10695.5, 1).await;
    client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let records = start_zombies(&mut client).await;
    assert_eq!(records.len(), 64);
    let weights = [
        0.1, 0.1, 0.2, 0.2, 0.3, 0.3, 0.35, 0.4, 0.6, 0.7, 0.4, 0.3, 0.3, 0.2, 0.2, 0.2, 0.2,
    ];
    let mut previous = [100.0; 17];
    for (i, record) in records.iter().enumerate() {
        let hit = ZombieHitPlayerPacket {
            zombie: HitZombie {
                character: HitCharacter {
                    id: record.zombie_id,
                    ..Default::default()
                },
                ..Default::default()
            },
            target: HitPlayer::default(),
            bite: Bite {
                flags: 2,
                direction: 0.0,
                reaction: String::new(),
                body_part: 1,
            },
        };
        client.send(&hit.encode().unwrap().encode()).await;
        let wound = client.game_reply(BODY_PART_SYNC).await;
        let part = usize::from(wound.payload[2]);
        assert!(part < 17);
        assert_eq!(wound.payload.len(), 32);
        assert_eq!(wound.payload[14], 0, "transmission disabled");
        let hp =
            PlayerHealthPacket::decode(&client.game_reply(PLAYER_HEALTH).await.payload).unwrap();
        assert_eq!(
            hp.health
                .iter()
                .zip(previous)
                .filter(|(h, prev)| **h != *prev)
                .count(),
            1
        );
        assert!(hp.health[part] < previous[part]);
        previous = hp.health;
        let overall = 100.0
            - hp.health
                .into_iter()
                .zip(weights)
                .map(|(h, w)| (100.0 - h) * w)
                .sum::<f32>();
        if i == 0 {
            assert_eq!(hp.health.iter().filter(|&&h| h < 100.0).count(), 1);
            assert!(overall > 86.0);
            for _ in 0..2 {
                client.send(&hit.encode().unwrap().encode()).await;
            }
            barrier(&mut client).await;
        }
        if overall <= 0.0 {
            assert!(i >= 7);
            break;
        }
    }
    let death = PlayerDeathPacket::decode(&client.game_reply(PLAYER_DEATH).await.payload).unwrap();
    assert_eq!(death.death.victim, CharacterId::Player(0));
    assert_eq!(death.inventory.items[0].item_id, 1);
    let (_, dir) = server.shutdown_and_save().await;
    let loaded = WorldStore::new(&dir.0).load().unwrap().unwrap();
    assert_eq!(loaded.world.profile("survivor").unwrap().health, 0.0);
    let key = ContainerKey::DeadBody {
        square: SPAWN,
        index: death.death.index,
    };
    assert_eq!(loaded.world.items_in_container(key)[0].id, ItemId(1));
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut viewer = server.connect().await;
    viewer.enter_world("looter", 10695.5, 1).await;
    let body =
        AddCorpseToMapPacket::decode(&viewer.game_reply(ADD_CORPSE_TO_MAP).await.payload).unwrap();
    assert_eq!(body.body_id, death.death.body_id);
    assert_eq!(body.container.unwrap().1.items, death.inventory.items);
    viewer
        .send(
            &RemoveCorpseFromMapPacket {
                body_id: body.body_id,
                character: death.death.victim,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    let request = ContainerId::DeadBody {
        square: SPAWN,
        index: death.death.index,
    };
    viewer.request_items(request.clone()).await;
    assert_eq!(viewer.items(request).await, death.inventory.items);
    server.stop().await;
}

#[tokio::test]
async fn sandbox_pvp_and_safety_gate_player_hit_player() {
    for (enabled, safety) in [(false, false), (true, false), (true, true)] {
        let server = house(ServerConfig {
            sandbox: [
                ("PVP".into(), enabled.to_string()),
                ("SafetySystem".into(), safety.to_string()),
            ]
            .into(),
            ..Default::default()
        })
        .await;
        let mut actor = server.connect().await;
        actor.enter_world("attacker", 10695.5, 1).await;
        let mut target = server.connect().await;
        let id = target.enter_world("target", 10695.5, 1).await;
        target.expect_remote("attacker", 0).await;
        actor.expect_remote("target", id).await;
        let mut entry = zombie_hit(0);
        entry.wielder.attack_flags = 1;
        entry.target = HitTarget::Player {
            player: HitPlayer {
                character: HitCharacter {
                    id,
                    ..Default::default()
                },
                ..Default::default()
            },
            fall: Fall::default(),
        };
        let attack = PlayerHitPacket {
            player_ref: 0,
            weapon_id: 7,
            entries: vec![entry],
        }
        .encode()
        .unwrap()
        .encode();
        if !enabled || safety {
            actor.send(&attack).await;
            barrier(&mut actor).await;
            barrier(&mut target).await;
        }
        if safety {
            actor
                .send(&[0x86, 0, 23, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0])
                .await;
            for c in [&mut actor, &mut target] {
                assert_eq!(c.game_reply(CHANGE_SAFETY).await.payload[2], 0);
            }
        }
        if enabled {
            actor.send(&attack).await;
            for c in [&mut actor, &mut target] {
                c.game_reply(PLAYER_HIT).await;
                let hp =
                    PlayerHealthPacket::decode(&c.game_reply(PLAYER_HEALTH).await.payload).unwrap();
                assert_eq!(hp.player_ref, id);
                assert_eq!(hp.health.iter().filter(|h| **h < 100.0).count(), 1);
            }
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn population_and_toughness_overrides_change_udp_spawns() {
    for (density, start, toughness, count, range) in [
        ("0.5", "0.25", "3", 8, 500..800),
        ("1.0", "1.0", "1", 12, 3500..3800),
    ] {
        let server = house(ServerConfig {
            zombies_enabled: true,
            max_active_zombies: 12,
            sandbox: [
                ("ZombieConfig.PopulationMultiplier".into(), density.into()),
                (
                    "ZombieConfig.PopulationStartMultiplier".into(),
                    start.into(),
                ),
                ("ZombieLore.Toughness".into(), toughness.into()),
            ]
            .into(),
            ..Default::default()
        })
        .await;
        let mut client = server.connect().await;
        client.enter_world("survivor", 10695.5, 1).await;
        let zombies = start_zombies(&mut client).await;
        assert_eq!(zombies.len(), count);
        assert!(zombies.iter().all(|z| range.contains(&z.health)));
        server.stop().await;
    }
}

#[tokio::test]
async fn hunger_crosses_all_four_moodles_and_food_restores_well_fed() {
    let server = seeded_house(
        ServerConfig {
            day_length_seconds: 1,
            ..Default::default()
        },
        &["Base.Apple"; 7],
    )
    .await;
    let mut client = server.connect().await;
    client.enter_world("survivor", 10695.5, 1).await;
    client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    // CharacterStat.<clinit> 339..344: slot 7 starts at CP(2) + 7 * 4.
    for (lo, hi) in [(0.15, 0.25), (0.25, 0.45), (0.45, 0.70), (0.70, 1.0)] {
        let frame = client.game_reply(PLAYER_STATS).await;
        let hunger = f32::from_be_bytes(frame.payload[30..34].try_into().unwrap());
        assert!(hunger > lo && hunger <= hi, "{lo} < {hunger} <= {hi}");
    }
    let (_, dir) = server.shutdown_and_save().await;
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut player = server.connect().await;
    let id = player.enter_world("survivor", 10695.5, 1).await;
    player.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let mut timer = 0.0;
    for item_id in 1..=7 {
        let eat = NetTimedActionPacket {
            transaction_id: item_id as u8,
            player_ref: 0,
            action: TimedAction::EatFood {
                character_id: id,
                item_container: ContainerId::PlayerInventory(0),
                item_id,
                percentage: 1.0,
            },
        };
        player.send(&eat.encode().unwrap().encode()).await;
        let accept = player.game_reply(NET_TIMED_ACTION).await;
        assert_eq!(
            NetTimedActionPacket::decode(&accept.payload)
                .unwrap()
                .action,
            TimedAction::Accept { duration_ms: 4_640 }
        );
        player.game_reply(SYNC_ITEM_DELETE).await;
        let frame = player.game_reply(PLAYER_STATS).await;
        let hunger = f32::from_be_bytes(frame.payload[30..34].try_into().unwrap());
        timer = f32::from_be_bytes(frame.payload[136..140].try_into().unwrap());
        player.game_reply(NET_TIMED_ACTION).await;
        if timer > 1600.0 {
            assert_eq!(hunger, 0.0);
            break;
        }
    }
    assert_eq!(timer, 2080.0);
    server.stop().await;
}

#[tokio::test]
async fn oven_settings_button_toggles_and_syncs_the_actual_object_index() {
    let server = house(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.enter_world("cook", 10695.5, 1).await;
    // ISOvenUI.lua:167-169; GameServer.receiveClientCommand BCI 1..42.
    // TableNetworkUtils: five UTF keys, five double values. No object index.
    let command = b"\x86\x00\xc6\0\0\x05stove\0\x16setOvenParamsAndToggle\x01\0\0\0\x05\
        \0\0\x01x\x01\x40\xc4\xe3\x80\0\0\0\0\
        \0\0\x01y\x01\x40\xc2\x53\x80\0\0\0\0\
        \0\0\x01z\x01\0\0\0\0\0\0\0\0\
        \0\0\x05timer\x01\x40\x5e\0\0\0\0\0\0\
        \0\0\x0emaxTemperature\x01\x40\x69\0\0\0\0\0\0";
    // IsoStove.syncIsoObjectSend BCI 8/19/30/47/52/61/73/81/89.
    for state in [1, 0] {
        client.send(command).await;
        let reply = client.game_reply(SYNC_ISO_OBJECT).await;
        assert_eq!(
            &reply.payload[..],
            &[
                0, 0, 0x29, 0xc7, 0, 0, 0x24, 0xa7, 0, 0, 0, 0, 2, 1, state, 16, 0, 0, 0, 120,
                0x43, 0x48, 0, 0
            ]
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn large_dictionary_waits_for_section_zero_part_ack() {
    let dir = common::TestDir::new();
    let mut world = WorldState::default();
    let items: Vec<_> = (0..9000)
        .map(|i| format!("Base.RetiredCatalogEntry{i:04}"))
        .collect();
    world
        .reconcile_world_dictionary(items.iter().map(String::as_str))
        .unwrap();
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut client = server.connect().await;
    client.begin_login("reader", true).await;
    for _ in ServerBootstrapChunk::vanilla() {
        client.game_reply(SPAWN_REGION).await;
    }
    let mut parts = Vec::new();
    for _ in 0..200 {
        let frame = client.game_reply(REQUEST_DATA).await;
        parts.push(WorldDataChunk::decode(&frame.payload).unwrap());
    }
    assert!(parts[0].total_size > 204_800);
    // #160 in the M1 trace is an empty PartData echo, not PartDataACK.
    client.send(&[0x86, 0, 43, 3, 0]).await;
    client.send(&[0x86, 0, 43, 4, 1]).await;
    barrier(&mut client).await;
    client.send(&[0x86, 0, 43, 4, 0]).await;
    while parts.len() < parts[0].total_size.div_ceil(1024) {
        let frame = client.game_reply(REQUEST_DATA).await;
        parts.push(WorldDataChunk::decode(&frame.payload).unwrap());
    }
    assert!(
        WorldDataChunk::reassemble(&parts)
            .unwrap()
            .ends_with(b"DICTIONARY_PACKET_END")
    );
    client.game_reply(SYNC_CLOCK).await;
    client.send(&[0x86, 0, 43, 4, 0]).await;
    barrier(&mut client).await;
    server.stop().await;
}

fn movement(x: f32, y: f32) -> PlayerUpdateReliable {
    PlayerUpdateReliable {
        player_slot: 0,
        pos: WorldPos { x, y, z: 0 },
        prediction_type: 0,
        direction: 0.0,
        move_direction: 0.0,
        speed: 1.0,
        distance: 0,
        path: None,
        state_flags: 0x4000,
        variables: Vec::new(),
        disconnected: false,
        hit_vehicle_id: -1,
    }
}

#[tokio::test]
async fn moving_across_cells_refreshes_server_map_and_delivers_every_chunk() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.enter_world("walker", 10695.5, 1).await;
    for step in 1..=9 {
        let pos = SquareCoord {
            x: SPAWN.x + step * 8,
            ..SPAWN
        };
        client
            .send(
                &movement(pos.x as f32 + 0.5, 9383.5)
                    .encode()
                    .unwrap()
                    .encode(),
            )
            .await;
        let map = client.game_reply(SERVER_MAP).await;
        let map = ServerMapPacket::decode(&map.payload).unwrap();
        assert_eq!((map.x, map.y, map.loaded), (pos.x, pos.y, vec![true; 9]));
        let center = pos.chunk_coord();
        let entries = (0..13)
            .map(|i| ZipRequest {
                req_id: 1000 + step * 13 + i,
                coord: ChunkCoord {
                    x: center.x + 6,
                    y: center.y - 6 + i,
                },
                client_crc: 0,
            })
            .collect();
        client
            .send(&RequestZipList { entries }.encode().unwrap().encode())
            .await;
        client.receive_chunk_range(1000 + step * 13, 13).await;
    }
    let mut observer = server.connect().await;
    observer.enter_world("distant", 10695.5, 1).await;
    observer.expect_remote("walker", 0).await;
    client.expect_remote("distant", 1).await;
    client
        .send(&movement(10767.75, 9383.5).encode().unwrap().encode())
        .await;
    barrier(&mut client).await;
    barrier(&mut observer).await;
    server.stop().await;
}

#[tokio::test]
async fn item_batch_rejects_bad_second_item_and_cancellation_releases_both() {
    let dir = common::TestDir::new();
    let mut world = WorldState::default();
    let key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: 3,
    };
    let ids = ["Base.Apple", "Base.Bandage"]
        .map(|name| world.mint_item(name, 100, key).unwrap().0 as i32);
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut client = server.connect().await;
    client.enter_world("take", 10695.5, 1).await;
    assert_eq!(
        client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await.id,
        ADD_INVENTORY_ITEM_TO_CONTAINER
    );
    // M1 #3465 entry shape; ItemTransactionPacket.write BCI 44..103 repeats it.
    let request = |transaction, second: i32| {
        let mut bytes = vec![0x86, 0, 0x78, transaction, 1, 0, 0, 0, 0, 0, 2];
        for id in [ids[0], second] {
            bytes.extend(id.to_be_bytes());
            bytes.extend([
                4, 0, 0, 0x29, 0xc7, 0, 0, 0x24, 0xa7, 0, 0, 3, 0, 0, 7, 0, 0,
            ]);
        }
        bytes.push(0);
        bytes
    };
    for (tx, second) in [(1, 99), (2, ids[0])] {
        client.send(&request(tx, second)).await;
        assert_eq!(
            &client.game_reply(ITEM_TRANSACTION).await.payload[..],
            &[tx, 0]
        );
    }
    client.send(&request(3, ids[1])).await;
    assert_eq!(
        &client.game_reply(ITEM_TRANSACTION).await.payload[..2],
        &[3, 2]
    );
    client.send(&[0x86, 0, 0x78, 3, 0]).await;
    client.send(&request(4, ids[1])).await;
    let accept = client.game_reply(ITEM_TRANSACTION).await;
    assert_eq!(&accept.payload[..8], &[4, 2, 0, 0, 0, 0, 0, 2]);
    for _ in 0..2 {
        client
            .game_reply(REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
        client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    }
    assert_eq!(
        &client.game_reply(ITEM_TRANSACTION).await.payload[..8],
        &[4, 3, 0, 0, 0, 0, 0, 2]
    );
    client.send(&request(5, ids[1])).await;
    assert_eq!(
        &client.game_reply(ITEM_TRANSACTION).await.payload[..],
        &[5, 0]
    );
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert_eq!(world.profile("take").unwrap().inventory_items.len(), 2);
    assert_eq!(world.items_in_container(key).len(), 0);
}

#[tokio::test]
async fn nested_bags_require_player_ancestry_and_survive_restart() {
    let server = seeded_house(
        ServerConfig::default(),
        &["Base.Bag_DuffelBag", "Base.Bag_DuffelBag", "Base.Bandage"],
    )
    .await;
    let mut client = server.connect().await;
    client.enter_world("survivor", 10695.5, 1).await;
    let root = ContainerId::PlayerInventory(0);
    let before = client.items(root.clone()).await;
    let bag = |container_item_id| ContainerId::InventoryContainer {
        player_id: 0,
        container_item_id,
    };
    for (transaction_id, item_id, destination, accepted) in [
        (1, 1, bag(3), false),
        (2, 2, bag(1), true),
        (3, 1, bag(2), false),
        (4, 3, bag(2), true),
    ] {
        client
            .send(
                &ItemTransactionPacket::Request(ItemTransfer {
                    transaction_id,
                    player_id: 0,
                    item_id,
                    source: root.clone(),
                    destination: destination.clone(),
                })
                .encode()
                .unwrap()
                .encode(),
            )
            .await;
        let response = client.game_reply(ITEM_TRANSACTION).await;
        if !accepted {
            assert_eq!(&response.payload[..], &[transaction_id, 0]);
            continue;
        }
        assert_eq!(&response.payload[..2], &[transaction_id, 2]);
        client
            .game_reply(REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
        assert_eq!(client.items(destination).await[0].item_id, item_id);
        client.game_reply(ITEM_TRANSACTION).await;
    }
    let (_, dir) = server.shutdown_and_save().await;
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut client = server.connect().await;
    client.enter_world("survivor", 10695.5, 1).await;
    let after = client.items(root).await;
    assert_eq!(after.len(), 1);
    let blob = after[0].to_raw_blob().unwrap();
    let migrated = remap_item_registry(&blob, |id| {
        if id == before[0].registry_id {
            Some((91, WireItemClass::Container))
        } else if id == before[2].registry_id {
            Some((92, WireItemClass::Normal))
        } else {
            None
        }
    })
    .unwrap();
    assert!(migrated.windows(7).any(|s| s == [0, 91, 255, 0, 0, 0, 2]));
    assert!(migrated.windows(7).any(|s| s == [0, 92, 255, 0, 0, 0, 3]));
    client.request_items(bag(2)).await;
    assert_eq!(client.items(bag(2)).await[0], before[2]);
    let mut stranger = server.connect().await;
    stranger.enter_world("other", 10695.5, 1).await;
    stranger.expect_remote("survivor", 0).await;
    stranger.request_items(bag(2)).await;
    barrier(&mut stranger).await;
    server.stop().await;
}

#[tokio::test]
async fn vehicle_inventory_requires_an_existing_part_and_a_direct_bag() {
    let dir = common::TestDir::new();
    let mut world = WorldState::default();
    let key = ContainerKey::VehiclePart {
        square: SPAWN,
        vehicle_id: 7,
        part_index: 4,
    };
    let bag = world.mint_item("Base.Bag_DuffelBag", 100, key).unwrap();
    let item = world
        .mint_item("Base.Bandage", 100, ContainerKey::Bag(bag))
        .unwrap();
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut client = server.connect().await;
    client.enter_world("driver", 10695.5, 1).await;
    let part = ContainerId::Vehicle {
        square: SPAWN,
        vehicle_id: 7,
        part_index: 4,
    };
    client.request_items(part.clone()).await;
    assert_eq!(client.items(part).await[0].item_id, bag.0 as i32);
    for (transaction_id, part_index) in [(1, 3), (2, 4)] {
        let source = ContainerId::ObjectInVehicle {
            square: SPAWN,
            vehicle_id: 7,
            part_index,
            world_item_id: bag.0 as i32,
        };
        let transfer = ItemTransfer {
            transaction_id,
            player_id: 0,
            item_id: item.0 as i32,
            source,
            destination: ContainerId::PlayerInventory(0),
        };
        client
            .send(
                &ItemTransactionPacket::Request(transfer)
                    .encode()
                    .unwrap()
                    .encode(),
            )
            .await;
        let frame = client.game_reply(ITEM_TRANSACTION).await;
        assert_eq!(
            &frame.payload[..2],
            &[transaction_id, if part_index == 3 { 0 } else { 2 }]
        );
    }
    client
        .game_reply(REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    assert_eq!(
        client.items(ContainerId::PlayerInventory(0)).await[0].item_id,
        item.0 as i32
    );
    client.game_reply(ITEM_TRANSACTION).await;
    server.stop().await;
}

#[path = "common/scenarios/medical.rs"]
mod medical;

#[path = "common/scenarios/thump_door.rs"]
mod thump_door;

#[path = "common/tz31/population.rs"]
mod population31;
#[path = "common/wave.rs"]
pub mod wave;
