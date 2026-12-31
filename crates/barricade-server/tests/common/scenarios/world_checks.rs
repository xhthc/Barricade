use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use barricade_core::{ChunkCoord, OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_formats::{ItemCatalog, OutfitCatalog, ResolvedOutfitItem};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ItemId, WorldState};
use tokio::time::timeout;

use super::common::TestDir;
use super::udp::{Client, DEADLINE, LOCAL, SPAWN, TestServer};

// Only placement is fixed; the native test loads the installed game's item and outfit data.
struct OneZombie(i32);

fn beside_player() -> WorldPos {
    WorldPos {
        x: 10694.5,
        y: 9383.5,
        z: 0,
    }
}

impl ChunkProvider for OneZombie {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if coord == SPAWN.chunk_coord() {
            vec![(beside_player(), self.0)]
        } else {
            Vec::new()
        }
    }
}

async fn start(dir: TestDir, game: Option<PathBuf>, outfit: i32) -> TestServer {
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        game_dir: game,
        tick_rate_hz: 40,
        zombies_enabled: true,
        max_active_zombies: 1,
        // A single authorized hit is lethal regardless of the seed's minor health variation.
        sandbox: [("ZombieLore.Toughness".to_owned(), "3".to_owned())].into(),
        ..Default::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(OneZombie(outfit));
    TestServer::launch(bound, dir)
}

async fn reply(client: &mut Client, want: PacketId) -> GamePacketFrame {
    timeout(DEADLINE, async {
        loop {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                panic!("expected a game frame")
            };
            if frame.id == want {
                return frame;
            }
            if client.record_vehicle_spawn(&frame) {
                continue;
            }
            assert!(
                matches!(
                    frame.id,
                    ZOMBIE_LIST
                        | SYNC_CLOCK
                        | CLIMATE_MANAGER
                        | ZOMBIE_SYNCHRONIZATION_RELIABLE
                        | ZOMBIE_SYNCHRONIZATION_UNRELIABLE
                        | PLAYER_STATS
                        | PLAYER_UPDATE_RELIABLE
                        | WORLD_SOUND
                        | ZOMBIE_DELETE_ON_CLIENT
                ),
                "waiting for {want}: unexpected {}",
                frame.id
            );
        }
    })
    .await
    .expect("UDP world response")
}

async fn stationary_snapshot(client: &mut Client) -> ZombiePacketRecord {
    let packet = reply(client, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    let mut records = ZombieSynchronizationPacket::decode(&packet.payload)
        .unwrap()
        .records;
    assert_eq!(records.len(), 1);
    records.pop().unwrap()
}

#[tokio::test]
async fn idle_zombie_refreshes_without_client_requests_and_hears_stock_callout() {
    let server = start(TestDir::new(), None, 17).await;
    let mut owner = server.connect().await;
    let player = owner.enter_world("walker", 10695.5, 1).await;
    let initial = stationary_snapshot(&mut owner).await;
    assert!(initial.target.is_none() && initial.goal.is_none());
    // The client doesn't send movement, simulation, or 0x0033 requests after joining.
    let heartbeat = timeout(Duration::from_millis(3800), stationary_snapshot(&mut owner))
        .await
        .expect("missing stationary zombie refresh before client expiry");
    assert_eq!(initial, heartbeat);
    let shout = WorldSoundPacket {
        square: SPAWN,
        radius: 30,
        volume: 30,
        stress_humans: false,
        zombie_ignore_dist: 0.0,
        stress_mod: 1.0,
        source_is_zombie: false,
        repeating: false,
        stress_animals: true,
        stress_zombies: true,
        source: CharacterId::Player(player),
    };
    owner.send(&shout.encode().unwrap().encode()).await;
    let echo = reply(&mut owner, WORLD_SOUND).await;
    assert_eq!(WorldSoundPacket::decode(&echo.payload).unwrap(), shout);
    let after = stationary_snapshot(&mut owner).await;
    assert_eq!(after.zombie_id, initial.zombie_id);
    assert_eq!(
        after.goal,
        Some(ZombieGoal::Sound([SPAWN.x as f32, SPAWN.y as f32, 0.0]))
    );
    assert!(
        after.target.is_none(),
        "hearing a sound is not a player target"
    );
    server.stop().await;
}

fn native_jacket_outfit(game: &std::path::Path) -> (i32, Vec<ResolvedOutfitItem>) {
    let scripts = ItemCatalog::load_dir(&game.join("media/scripts")).unwrap();
    let outfits = OutfitCatalog::load_from_game_dir(game, &scripts.catalog).unwrap();
    // Generic01..05, the same indices used by the stock Muldraugh spawn provider.
    for index in 64..=68 {
        for seed in 1..=500 {
            let id = (index << 16) | seed;
            let resolved = outfits.resolve_outfit_id(id);
            if (4..=10).contains(&resolved.len())
                && resolved
                    .iter()
                    .any(|piece| piece.full_type.starts_with("Base.Jacket"))
            {
                return (id, resolved);
            }
        }
    }
    panic!("installed generic outfits did not resolve a wearable jacket");
}

fn authorized_hit(player: i16, zombie: i16) -> PlayerHitPacket {
    PlayerHitPacket {
        player_ref: 0,
        weapon_id: 1,
        entries: vec![PlayerHitEntry {
            wielder: HitPlayer {
                character: HitCharacter {
                    id: player,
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
                        id: zombie,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                fall: Fall::default(),
            },
        }],
    }
}

fn slots(inv: &CorpseInventory) -> BTreeMap<String, (i32, i16)> {
    let flat: Vec<_> = inv
        .items
        .iter()
        .flat_map(|it| {
            std::iter::once(it.item_id)
                .chain(it.stack_ids.iter().copied())
                .map(move |id| (id, it.registry_id))
        })
        .collect();
    let mut out = BTreeMap::new();
    for (name, index) in &inv.worn {
        assert!(
            out.insert(name.clone(), flat[usize::try_from(*index).unwrap()])
                .is_none(),
            "duplicate worn slot {name}"
        );
    }
    assert_eq!(
        out.values()
            .map(|(id, _)| *id)
            .collect::<BTreeSet<_>>()
            .len(),
        out.len()
    );
    out
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn installed_outfit_jacket_loots_once_and_corpse_survives_restart() {
    let game = PathBuf::from(std::env::var_os("PZ_GAME_DIR").expect("set PZ_GAME_DIR"));
    let (outfit, expected) = native_jacket_outfit(&game);
    let jacket = expected
        .iter()
        .find(|it| it.full_type.starts_with("Base.Jacket"))
        .unwrap();
    let dir = TestDir::new();
    let mut world = WorldState::default();
    let owner = OnlineId(0);
    assert!(world.spawn_player(
        owner,
        PeerId(1),
        "survivor".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0
        }
    ));
    let tool = world
        .mint_item("Base.Axe", 10, ContainerKey::PlayerInventory(owner))
        .unwrap();
    assert_eq!(tool, ItemId(1));
    world.despawn_player(owner);
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let server = start(dir, Some(game.clone()), outfit).await;
    let mut client = server.connect().await;
    client.native_muldraugh = true;
    let player = client.enter_world("survivor", 10695.5, 1).await;
    client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let z = stationary_snapshot(&mut client).await;
    assert_eq!(z.outfit, outfit);
    let equip = EquipRequest {
        player_id: player,
        primary_id: 1,
        secondary_id: -1,
    };
    client.send(&equip.encode().unwrap().encode()).await;
    client
        .send(
            &authorized_hit(player, z.zombie_id)
                .encode()
                .unwrap()
                .encode(),
        )
        .await;
    reply(&mut client, PLAYER_HIT).await;
    let death = ZombieDeathPacket::decode(&reply(&mut client, ZOMBIE_DEATH).await.payload).unwrap();
    assert_eq!(death.death.victim, CharacterId::Zombie(z.zombie_id));
    let mut initial = slots(&death.inventory);
    assert_eq!(initial.len(), expected.len());
    let jacket_id = initial[&jacket.body_location].0;
    let square = SquareCoord {
        x: death.death.position[0].floor() as i32,
        y: death.death.position[1].floor() as i32,
        z: 0,
    };
    let body = ContainerId::DeadBody {
        square,
        index: death.death.index,
    };
    let take = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 1,
        player_id: 0,
        item_id: jacket_id,
        source: body.clone(),
        destination: ContainerId::PlayerInventory(player),
    });
    client.send(&take.encode().unwrap().encode()).await;
    assert_eq!(
        &reply(&mut client, ITEM_TRANSACTION).await.payload[..2],
        &[1, 2]
    );
    reply(&mut client, REMOVE_INVENTORY_ITEM_FROM_CONTAINER).await;
    reply(&mut client, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    assert_eq!(
        &reply(&mut client, ITEM_TRANSACTION).await.payload[..2],
        &[1, 3]
    );
    client.send(&take.encode().unwrap().encode()).await;
    assert_eq!(
        &reply(&mut client, ITEM_TRANSACTION).await.payload[..],
        &[1, 0]
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    for piece in &expected {
        let (id, registry) = initial[&piece.body_location];
        let item = saved.get_item(ItemId(id as u64)).unwrap();
        assert_eq!(item.full_type, piece.full_type);
        assert!(
            saved
                .world_dict()
                .iter()
                .any(|entry| entry.id == registry && entry.full_type == item.full_type)
        );
    }
    assert_eq!(
        saved
            .profile("survivor")
            .unwrap()
            .inventory_items
            .iter()
            .filter(|&&id| id == ItemId(jacket_id as u64))
            .count(),
        1
    );
    initial.remove(&jacket.body_location);
    let restarted = start(dir, Some(game), outfit).await;
    let mut other = restarted.connect().await;
    other.native_muldraugh = true;
    other.enter_world("observer", 10695.5, 1).await;
    let replay =
        AddCorpseToMapPacket::decode(&reply(&mut other, ADD_CORPSE_TO_MAP).await.payload).unwrap();
    assert_eq!(replay.outfit_id, outfit);
    let replayed = replay.container.unwrap().1;
    assert_eq!(slots(&replayed), initial);
    assert!(
        replayed
            .items
            .iter()
            .all(|i| i.item_id != jacket_id && !i.stack_ids.contains(&jacket_id))
    );
    restarted.stop().await;
}
// The server chooses a live body part; the client cannot select it. These distinct stock
// clothing slots cover every possible roll for both bites and scratches. Masks come from
// the garments' blood locations, independent of the server's damage/selection code.
const NATIVE_ARMOR: &[(&str, u32)] = &[
    ("Base.Gloves_IceHockeyGloves_Black", 0x00003),
    ("Base.Chainmail_SleeveFull_L", 0x00015),
    ("Base.Chainmail_SleeveFull_R", 0x0002a),
    ("Base.Jacket_Fireman", 0x002fc),
    ("Base.Vest_CatcherVest_Red", 0x000c0),
    ("Base.IceHockeyNeckGuard", 0x00200),
    ("Base.Hat_RiotHelmet", 0x00100),
    ("Base.Codpiece_Metal", 0x00400),
    ("Base.Thigh_ArticMetal_L", 0x00800),
    ("Base.Thigh_ArticMetal_R", 0x01000),
    ("Base.Trousers_LeatherBlack", 0x07c00),
    ("Base.Shinpad_HockeyGoalie_L_White", 0x02000),
    ("Base.Shinpad_HockeyGoalie_R_White", 0x04000),
    ("Base.Shoes_WorkBoots", 0x18000),
];

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn worn_native_armor_absorbs_a_random_server_selected_hit_over_udp() {
    let game = PathBuf::from(std::env::var_os("PZ_GAME_DIR").expect("set PZ_GAME_DIR"));
    let scripts = ItemCatalog::load_dir(&game.join("media/scripts")).unwrap();
    let dir = TestDir::new();
    let mut world = WorldState::default();
    let actor = OnlineId(0);
    assert!(world.spawn_player(
        actor,
        PeerId(1),
        "survivor".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0
        }
    ));
    let mut items = BTreeMap::new();
    let mut protection = [[0_f32; 2]; 17];
    for &(name, mask) in NATIVE_ARMOR {
        let def = scripts.catalog.get(name).unwrap();
        let stats = def.typed_stats();
        for (index, values) in protection.iter_mut().enumerate() {
            if mask & (1 << index) != 0 {
                let modifier = if index == 9 {
                    def.property("NeckProtectionModifier")
                        .map_or(1.0, |v| v.parse::<f32>().unwrap())
                } else {
                    1.0
                };
                values[0] += stats.bite_defense * modifier;
                values[1] += stats.scratch_defense * modifier;
            }
        }
        let id = world
            .mint_item(name, 1, ContainerKey::PlayerInventory(actor))
            .unwrap();
        items.insert(id.0 as i32, mask);
    }
    assert!(protection.iter().flatten().all(|&d| d >= 100.0));
    world.despawn_player(actor);
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let server = start(dir, Some(game), 0x0040_0011).await;
    let mut client = server.connect().await;
    client.native_muldraugh = true;
    let player = client.enter_world("survivor", 10695.5, 1).await;
    client.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let zombie = stationary_snapshot(&mut client).await;
    let mut viewer = server.connect().await;
    viewer.native_muldraugh = true;
    let other = viewer.enter_world("observer", 10695.5, 1).await;
    viewer.expect_remote("survivor", player).await;
    client.expect_remote("observer", other).await;
    let mut worn = BTreeSet::new();
    for (&id, tx) in items.keys().zip(1_u8..) {
        let req = NetTimedActionPacket {
            transaction_id: tx,
            player_ref: 0,
            action: TimedAction::WearClothing {
                character_id: player,
                item_container: ContainerId::PlayerInventory(player),
                item_id: id,
            },
        };
        client.send(&req.encode().unwrap().encode()).await;
        let ack = NetTimedActionPacket::decode(&reply(&mut client, NET_TIMED_ACTION).await.payload)
            .unwrap();
        assert!(
            matches!(ack.action, TimedAction::Accept { .. }),
            "garment {id}"
        );
        let update =
            SyncClothingPacket::decode(&reply(&mut client, SYNC_CLOTHING).await.payload).unwrap();
        let seen =
            SyncClothingPacket::decode(&reply(&mut viewer, SYNC_CLOTHING).await.payload).unwrap();
        assert_eq!(seen, update);
        worn.insert(id);
        assert!(
            worn.iter()
                .all(|w| update.items.iter().any(|it| it.item_id == *w)),
            "incompatible stock garments at {id}"
        );
        let done =
            NetTimedActionPacket::decode(&reply(&mut client, NET_TIMED_ACTION).await.payload)
                .unwrap();
        assert_eq!(done.action, TimedAction::Done);
    }
    let hit = ZombieHitPlayerPacket {
        zombie: HitZombie {
            character: HitCharacter {
                id: zombie.zombie_id,
                ..Default::default()
            },
            ..Default::default()
        },
        target: HitPlayer {
            character: HitCharacter {
                id: player,
                ..Default::default()
            },
            ..Default::default()
        },
        bite: Bite {
            flags: 2,
            direction: 0.0,
            reaction: String::new(),
            body_part: 1,
        },
    };
    client.send(&hit.encode().unwrap().encode()).await;
    let wear = SyncItemFieldsPacket::decode(
        &reply(&mut client, SYNC_ITEM_FIELDS).await.payload,
        SharpnessLayout::Plain,
    )
    .unwrap();
    let result =
        ZombieHitPlayerPacket::decode(&reply(&mut viewer, ZOMBIE_HIT_PLAYER).await.payload)
            .unwrap();
    assert_eq!(result.bite.flags, 4);
    let part = usize::try_from(result.bite.body_part).unwrap();
    assert!(part < 17 && items[&wear.item_id] & (1 << part) != 0);
    assert_eq!((wear.player_id, wear.condition), (player, 0));
    assert_eq!(wear.container, ContainerId::PlayerInventory(player));
    // The following reply also acts as a barrier: an unexpected damage packet is not skipped.
    client.send(b"\x86\x00\x74\x00\x04host").await;
    reply(&mut client, PING).await;
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let damaged: Vec<_> = items
        .keys()
        .filter(|&&id| world.get_item(ItemId(id as u64)).unwrap().condition == 0)
        .copied()
        .collect();
    assert_eq!(damaged, [wear.item_id]);
}
