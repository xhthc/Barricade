use super::*;

fn attach(actor: i16, item_id: i32, tx: u8) -> NetTimedActionPacket {
    let v = |s: &str| LuaValue::String(s.to_owned());
    NetTimedActionPacket {
        transaction_id: tx,
        player_ref: 0,
        action: TimedAction::AttachHotbar {
            character_id: actor,
            item_container: ContainerId::PlayerInventory(0),
            item_id,
            slot: "Big Weapon On Back".into(),
            slot_index: 1,
            slot_def: vec![
                (v("type"), v("Back")),
                (v("name"), v("Back")),
                (v("animset"), v("back")),
                (
                    v("attachments"),
                    LuaValue::Table(vec![(v("BigWeapon"), v("Big Weapon On Back"))]),
                ),
            ],
        },
    }
}

async fn reply(client: &mut Client, tx: u8, action: TimedAction) {
    let frame = client
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    let packet = NetTimedActionPacket::decode(&frame.payload).unwrap();
    assert_eq!(packet.transaction_id, tx);
    assert_eq!(packet.action, action);
}

async fn observer_update(observer: &mut Client, owner: i16, id: Option<i32>) {
    let frame = observer
        .game_reply_skip_heartbeat(packet_id::GAME_CHARACTER_ATTACHED_ITEM)
        .await;
    let mut r = frame.reader();
    assert_eq!(r.read_u8().unwrap(), 2);
    assert_eq!(r.read_i16_be().unwrap(), owner);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Big Weapon On Back");
    assert_eq!(r.read_bool().unwrap(), id.is_some());
    if let Some(id) = id {
        let mut item = PacketReader::new(r.read_bytes_u32_be().unwrap());
        assert!(item.read_i16_be().unwrap() >= 0);
        assert_eq!(item.read_u8().unwrap(), 0xff);
        assert_eq!(item.read_i32_be().unwrap(), id);
    }
    assert!(r.is_empty());
}

#[tokio::test]
async fn axe_back_attach_detach_and_restart_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    let owner = OnlineId(0);
    let pos = barricade_core::WorldPos {
        x: 10695.5,
        y: 9383.5,
        z: 0,
    };
    assert!(seed.spawn_player(owner, barricade_core::PeerId(1), "alice".into(), pos));
    let axe = seed
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(owner))
        .unwrap()
        .0 as i32;
    seed.despawn_player(owner);
    store.save(&seed, "barricade").unwrap();
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", pos.x, 1),
        bob.enter_world("bob", pos.x, 1)
    );
    assert_eq!(alice.items(ContainerId::PlayerInventory(a)).await.len(), 1);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    bob.send(&attach(b, axe, 1).encode().unwrap().encode())
        .await;
    reply(&mut bob, 1, TimedAction::Reject).await;
    for tx in 2..=3 {
        alice
            .send(&attach(a, axe, tx).encode().unwrap().encode())
            .await;
        reply(&mut alice, tx, TimedAction::Accept { duration_ms: -1 }).await;
        observer_update(&mut bob, a, Some(axe)).await;
        reply(&mut alice, tx, TimedAction::Done).await;
        if tx == 2 {
            // Detach is a local action: its attached-item request has undefined container and id -1.
            let mut detach = PacketWriter::new();
            detach.write_u8(2);
            detach.write_i16_be(a);
            detach.write_pz_string_i16("Big Weapon On Back").unwrap();
            detach.write_u8(0);
            detach.write_i32_be(-1);
            let f = GamePacketFrame {
                id: packet_id::GAME_CHARACTER_ATTACHED_ITEM,
                payload: detach.finish(),
            };
            alice.send(&f.encode()).await;
            observer_update(&mut bob, a, None).await;
        }
    }
    let mut newcomer = server.connect().await;
    newcomer.enter_world("visitor", pos.x, 1).await;
    let mut owners = Vec::new();
    for _ in 0..2 {
        let frame = newcomer
            .game_reply_skip_heartbeat(packet_id::CONNECTED_PLAYER)
            .await;
        owners.push(ConnectedPlayerPacket::decode(&frame.payload).unwrap());
    }
    let remote = owners.iter().find(|p| p.online_id.0 == a).unwrap();
    assert_eq!(remote.attachments.len(), 1);
    let attached = &remote.attachments[0];
    assert_eq!(
        (&*attached.location, &*attached.full_type, attached.item_id),
        ("Big Weapon On Back", "Base.Axe", axe)
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = store.load().unwrap().unwrap().world;
    let character = saved.profile("alice").unwrap().character.as_ref().unwrap();
    assert_eq!(character.hotbar[&1].item, ItemId(axe as u64));
    assert_eq!(character.hotbar[&1].slot_type, "Back");
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut alice = server.connect().await;
    let saved_blob = alice.phase_one("alice", true).await.unwrap();
    // decode_saved validates the character stream against the snapshot stats.
    let mut stats = PlayerStatsPacket::healthy_default(OnlineId(a));
    stats.stats[1] = character.boredom;
    stats.stats[7] = character.hunger;
    stats.stats[19] = character.thirst;
    stats.stats[20] = character.unhappiness;
    stats.nutrition = [
        character.calories,
        character.proteins,
        character.lipids,
        character.carbohydrates,
        80.0,
    ];
    stats.health_from_food_timer = character.health_from_food_timer;
    let player = CreatePlayerResponse::decode_saved(0, &saved_blob, &stats).unwrap();
    let matches: Vec<_> = player
        .inventory
        .iter()
        .filter(|item| item.item_id == axe)
        .collect();
    assert_eq!(matches.len(), 1);
    let SpawnItemKind::WorldItem(item) = &matches[0].kind else {
        panic!("missing owned axe");
    };
    let mut r = PacketReader::new(item);
    r.read_i16_be().unwrap();
    assert_eq!(r.read_u8().unwrap(), 0xff);
    assert_eq!(r.read_i32_be().unwrap(), axe);
    let flags = r.read_u8().unwrap();
    if flags & 1 != 0 {
        r.read_i32_be().unwrap();
    }
    if flags & 4 != 0 {
        r.read_u8().unwrap();
    }
    assert_eq!(flags & 0x48, 0x40);
    assert_eq!(r.read_u32_be().unwrap() & 0x1c0000, 0x1c0000);
    let attached = b"\0\0\0\x01\0\x04Back\0\x12Big Weapon On Back";
    assert!(
        r.read_remaining()
            .windows(attached.len())
            .any(|w| w == attached)
    );
    let (_, _dir) = server.shutdown_and_save().await;
    assert_eq!(
        store
            .load()
            .unwrap()
            .unwrap()
            .world
            .profile("alice")
            .unwrap()
            .character
            .as_ref()
            .unwrap()
            .hotbar[&1]
            .model,
        "Big Weapon On Back"
    );
}
