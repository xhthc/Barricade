use crate::{udp, wave};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::ContainerKey;

async fn pool(c: &mut udp::Client, player: i16) -> ForagePoolPacket {
    c.send(
        &ForageRequestZonePacket {
            player_slot: 0,
            focus: "None".into(),
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
    let packet = ForagePoolPacket::decode(&wave::frame(c, FORAGE_POOL).await.payload).unwrap();
    assert_eq!(packet.player_id, player);
    assert!(
        !packet.icons.is_empty(),
        "forest zone should offer authoritative discoveries"
    );
    packet
}
#[tokio::test]
async fn shared_search_pool_claims_one_item_and_xp_once_even_across_restart() {
    let dir = crate::common::TestDir::new();
    let server = udp::TestServer::start_in(ServerConfig::default(), dir).await;
    let (mut a, aid) = wave::join(&server, false, "search-alice").await;
    let (mut b, bid) = wave::join(&server, false, "search-bob").await;
    a.send(
        &GlobalModDataRequestPacket {
            tag: "forageData".into(),
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
    let sync =
        GlobalModDataPacket::decode(&wave::frame(&mut a, GLOBAL_MOD_DATA).await.payload).unwrap();
    assert_eq!(sync.tag, "forageData");
    assert!(sync.data.is_some(), "initial zone data must be present");
    let (ap, bp) = tokio::join!(pool(&mut a, aid), pool(&mut b, bid));
    assert_eq!(ap.zone_id, bp.zone_id);
    let common = ap
        .icons
        .iter()
        .find(|i| bp.icons.iter().any(|j| j.id == i.id))
        .expect("shared deterministic pool");
    let pos = barricade_core::WorldPos {
        x: common.x as f32 + 0.5,
        y: common.y as f32 + 0.5,
        z: common.z,
    };
    let movement = PlayerUpdateReliable {
        player_slot: 0,
        pos,
        prediction_type: 0,
        direction: 0.,
        move_direction: 0.,
        speed: 1.,
        distance: 0,
        path: None,
        state_flags: 0x4000,
        variables: vec![],
        disconnected: false,
        hit_vehicle_id: -1,
    }
    .encode()
    .unwrap()
    .encode();
    tokio::join!(a.send(&movement), b.send(&movement));
    let icon = common.id.clone();
    let kind = common.item_type.clone();
    // Discovery is a specific native packet; claiming uses the stock constructor afterwards.
    for client in [&mut a, &mut b] {
        client
            .send(
                &ForageSpotPacket {
                    player_slot: 0,
                    icon_id: icon.clone(),
                }
                .encode()
                .unwrap()
                .encode(),
            )
            .await;
    }
    let claim = |id| {
        TimedAction::Forage(ForageAction {
            character_id: id,
            icon_id: icon.clone(),
            item_type: kind.clone(),
            item_data: Vec::new(),
            target_container: Some(ContainerId::PlayerInventory(id)),
        })
    };
    tokio::join!(
        wave::send_action(&mut a, 71, claim(aid)),
        wave::send_action(&mut b, 72, claim(bid))
    );
    let (ar, br) = tokio::join!(
        wave::action_reply(&mut a, 71),
        wave::action_reply(&mut b, 72)
    );
    let (winner, tx, wait, client) = match (ar, br) {
        (TimedAction::Accept { duration_ms }, TimedAction::Reject) => {
            (aid, 71, duration_ms, &mut a)
        }
        (TimedAction::Reject, TimedAction::Accept { duration_ms }) => {
            (bid, 72, duration_ms, &mut b)
        }
        other => panic!("only the first claimant may reserve this icon: {other:?}"),
    };
    let updates = wave::finish(
        client,
        tx,
        std::time::Duration::from_millis(wait.try_into().unwrap()),
    )
    .await;
    let created = updates
        .iter()
        .filter(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
        .flat_map(|f| {
            AddInventoryItemToContainerPacket::decode(&f.payload)
                .unwrap()
                .items
        })
        .collect::<Vec<_>>();
    assert_eq!(created.len(), usize::from(common.count));
    let xp = updates
        .iter()
        .filter(|f| f.id == PLAYER_XP)
        .map(|f| PlayerXpPacket::decode(&f.payload).unwrap())
        .last()
        .expect("native XP snapshot, not multiplier");
    assert_eq!(xp.player_id, winner);
    assert!(xp.perk_xp("PlantScavenging").unwrap() > 0.);
    let item_id = barricade_server::world::ItemId(u64::try_from(created[0].item_id).unwrap());
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let item = saved.get_item(item_id).unwrap();
    assert_eq!(item.full_type, kind);
    assert!(matches!(item.location, ContainerKey::OfflinePlayer(_)));
    assert_eq!(
        ["search-alice", "search-bob"]
            .iter()
            .filter(|name| saved
                .profile(name)
                .unwrap()
                .inventory_items
                .contains(&item_id))
            .count(),
        1
    );
    drop(saved);
    let server = udp::TestServer::start_in(ServerConfig::default(), dir).await;
    let (mut client, id) = wave::join(&server, false, "search-after").await;
    let refreshed = pool(&mut client, id).await;
    assert!(!refreshed.icons.iter().any(|i| i.id == icon));
    wave::send_action(&mut client, 73, claim(id)).await;
    assert_eq!(
        wave::action_reply(&mut client, 73).await,
        TimedAction::Reject
    );
    server.stop().await;
}
