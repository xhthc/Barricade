use super::*;
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};

async fn wait_for(client: &mut Client, id: PacketId) -> GamePacketFrame {
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            if let WireEnvelope::Game(frame) = client.receive_app().await
                && frame.id == id
            {
                return frame;
            }
        }
    })
    .await
    .expect("medical packet")
}

#[tokio::test]
async fn bite_bleeds_then_clean_bandage_heals_and_survives_restart() {
    let server = seeded_house(
        ServerConfig {
            zombies_enabled: true,
            ..Default::default()
        },
        &["Base.Bandage"],
    )
    .await;
    let mut c = server.connect().await;
    c.enter_world("survivor", 10695.5, 1).await;
    c.game_reply(ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let zombies = start_zombies(&mut c).await;
    let hit = ZombieHitPlayerPacket {
        zombie: HitZombie {
            character: HitCharacter {
                id: zombies[0].zombie_id,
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
    c.send(&hit.encode().unwrap().encode()).await;
    let wound = wait_for(&mut c, BODY_PART_SYNC).await;
    let index = usize::from(wound.payload[2]);
    let initial =
        PlayerHealthPacket::decode(&wait_for(&mut c, PLAYER_HEALTH).await.payload).unwrap();
    let untreated =
        PlayerHealthPacket::decode(&wait_for(&mut c, PLAYER_HEALTH).await.payload).unwrap();
    assert!(untreated.health.iter().sum::<f32>() < initial.health.iter().sum::<f32>());
    let action = MedicalAction {
        character_id: 0,
        patient_id: 0,
        patient_slot: 0,
        part: index as u8,
        treatment: Treatment::Bandage { apply: true },
        item: Some((ContainerId::PlayerInventory(0), 1)),
    };
    c.send(
        &NetTimedActionPacket {
            transaction_id: 51,
            player_ref: 0,
            action: TimedAction::Medical(action),
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
    let accepted =
        NetTimedActionPacket::decode(&wait_for(&mut c, NET_TIMED_ACTION).await.payload).unwrap();
    assert_eq!(accepted.action, TimedAction::Accept { duration_ms: 2400 });
    let del =
        SyncItemDeletePacket::decode(&wait_for(&mut c, SYNC_ITEM_DELETE).await.payload).unwrap();
    assert_eq!(del.item_ids, [1]);
    let applied = wait_for(&mut c, BODY_PART_SYNC).await;
    assert_eq!(&applied.payload[..3], &[0, 0, index as u8]);
    assert_eq!(&applied.payload[3..11], &0xc001966b8e_i64.to_be_bytes());
    assert_eq!(applied.payload[11], 1);
    assert_eq!(applied.payload[13], 0);
    assert!(applied.payload.windows(12).any(|s| s == b"Base.Bandage"));
    let treated =
        PlayerHealthPacket::decode(&wait_for(&mut c, PLAYER_HEALTH).await.payload).unwrap();
    assert_eq!(
        NetTimedActionPacket::decode(&wait_for(&mut c, NET_TIMED_ACTION).await.payload)
            .unwrap()
            .action,
        TimedAction::Done
    );
    let next = PlayerHealthPacket::decode(&wait_for(&mut c, PLAYER_HEALTH).await.payload).unwrap();
    assert!(next.health[index] > treated.health[index]);
    let (_, dir) = server.shutdown_and_save().await;
    let save = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let profile = save.profile("survivor").unwrap();
    assert!(profile.inventory_items.is_empty());
    let saved = profile.character.as_ref().unwrap();
    let mut stats = PlayerStatsPacket::healthy_default(OnlineId(0));
    stats.stats[1] = saved.boredom;
    stats.stats[7] = saved.hunger;
    stats.stats[19] = saved.thirst;
    stats.stats[20] = saved.unhappiness;
    stats.nutrition = [
        saved.calories,
        saved.proteins,
        saved.lipids,
        saved.carbohydrates,
        80.0,
    ];
    stats.health_from_food_timer = saved.health_from_food_timer;
    let part = &CreatePlayerResponse::decode_saved(0, &saved.character_blob, &stats)
        .unwrap()
        .body_state()
        .unwrap()[index];
    assert!(part.bandaged && !part.bleeding && part.bandage_life > 0.0);
    assert_eq!(part.bandage_type.as_deref(), Some("Base.Bandage"));
    let reboot = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut rejoined = reboot.connect().await;
    assert_eq!(rejoined.enter_world("survivor", 10695.5, 1).await, 0);
    let again =
        PlayerHealthPacket::decode(&wait_for(&mut rejoined, PLAYER_HEALTH).await.payload).unwrap();
    assert!(again.health[index] >= next.health[index]);
    reboot.stop().await;
}
