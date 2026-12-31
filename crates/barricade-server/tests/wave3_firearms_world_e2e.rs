#![cfg(test)]
mod common;
#[path = "common/scenarios/world_life29.rs"]
mod life;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/wave.rs"]
pub mod wave;

use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::FlatWorldChunkProvider;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::ItemId;

fn reference(id: i32, actor: i16) -> HouseItem {
    HouseItem {
        container: ContainerId::PlayerInventory(actor),
        item_id: id,
    }
}

async fn maintain(
    c: &mut udp::Client,
    actor: i16,
    tx: u8,
    kind: MaintenanceKind,
) -> Vec<barricade_protocol::GamePacketFrame> {
    wave::send_action(
        c,
        tx,
        TimedAction::Maintenance(MaintenanceAction {
            character_id: actor,
            kind,
        }),
    )
    .await;
    let TimedAction::Accept { duration_ms } = wave::action_reply(c, tx).await else {
        panic!("maintenance {tx} rejected")
    };
    wave::finish(
        c,
        tx,
        std::time::Duration::from_millis(duration_ms.max(0) as u64),
    )
    .await
}

async fn equip(c: &mut udp::Client, actor: i16, tx: u8, item_id: i32) {
    wave::run_action(
        c,
        tx,
        TimedAction::EquipWeapon {
            character_id: actor,
            item_container: ContainerId::PlayerInventory(actor),
            item_id,
            max_time_init: Some(15),
            primary: true,
            two_hands: false,
            always_turn_on: false,
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn magazine_chamber_and_removed_attachment_survive_reconnect() {
    use MaintenanceKind as M;
    let (dir, i) = wave::seed(&[
        "Base.Pistol",
        "Base.9mmClip",
        "Base.Bullets9mm",
        "Base.Bullets9mm",
        "Base.Laser",
        "Base.Screwdriver",
        "Base.Revolver",
        "Base.Bullets357",
    ]);
    let server = wave::start(
        ServerConfig {
            game_dir: Some(wave::game()),
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (mut owner, p) = wave::join(&server, true, wave::NAME).await;
    wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let gun = reference(i[0], p);
    let clip = reference(i[1], p);
    equip(&mut owner, p, 8, i[6]).await;
    let reloaded = maintain(&mut owner, p, 9, M::Reload(reference(i[6], p))).await;
    assert!(reloaded.iter().any(|f| f.id == SYNC_HAND_WEAPON_FIELDS));
    equip(&mut owner, p, 10, i[0]).await;
    let (mut viewer, _) = wave::join(&server, true, "observer").await;
    owner
        .send(
            &PlayerEmptyShotPacket { player_ref: 0 }
                .encode()
                .unwrap()
                .encode(),
        )
        .await;
    let dry = wave::frame(&mut viewer, PLAYER_EMPTY_SHOT).await;
    assert_eq!(dry.payload.as_ref(), &p.to_be_bytes());
    // Exercise the same inventory the stock actions operate on; no preloaded gun state.
    let updates = maintain(
        &mut owner,
        p,
        1,
        M::LoadMagazine {
            magazine: clip.clone(),
            count: 2,
        },
    )
    .await;
    let counts: Vec<_> = updates
        .iter()
        .filter(|f| f.id == SYNC_ITEM_FIELDS)
        .map(|f| {
            SyncItemFieldsPacket::decode(&f.payload, SharpnessLayout::Plain)
                .unwrap()
                .current_ammo_count
        })
        .collect();
    assert_eq!(counts, [1, 2]);
    assert_eq!(
        updates
            .iter()
            .filter(|f| f.id == REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .count(),
        2
    );
    maintain(
        &mut owner,
        p,
        2,
        M::InsertMagazine {
            gun: gun.clone(),
            magazine: clip,
        },
    )
    .await;
    maintain(&mut owner, p, 3, M::Rack(gun.clone())).await;
    let updates = maintain(&mut owner, p, 4, M::EjectMagazine(gun.clone())).await;
    let ejected = updates
        .iter()
        .filter(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
        .flat_map(|f| {
            AddInventoryItemToContainerPacket::decode(&f.payload)
                .unwrap()
                .items
        })
        .collect::<Vec<_>>();
    assert_eq!(ejected.len(), 1);
    maintain(
        &mut owner,
        p,
        5,
        M::UnloadMagazine(reference(ejected[0].item_id, p)),
    )
    .await;
    let upgraded = maintain(
        &mut owner,
        p,
        6,
        M::Upgrade {
            weapon: gun.clone(),
            part: reference(i[4], p),
        },
    )
    .await;
    let hand = &upgraded
        .iter()
        .find(|f| f.id == SYNC_HAND_WEAPON_FIELDS)
        .unwrap()
        .payload;
    assert_eq!(&hand[13..15], &[1, 0], "chambered without a magazine");
    assert_eq!(
        i32::from_be_bytes(hand[41..45].try_into().unwrap()),
        15,
        "laser aiming time"
    );
    assert_eq!(
        i32::from_be_bytes(hand[45..49].try_into().unwrap()),
        55,
        "laser hit chance"
    );
    assert_eq!(hand[61], 1, "one attached part");
    maintain(
        &mut owner,
        p,
        7,
        M::RemoveUpgrade {
            weapon: gun,
            slot: "Canon".into(),
        },
    )
    .await;
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let profile = world.profile(wave::NAME).unwrap();
    let mut counts = std::collections::BTreeMap::new();
    for &id in &profile.inventory_items {
        *counts
            .entry(world.get_item(id).unwrap().full_type.as_str())
            .or_insert(0_u32) += 1;
    }
    assert_eq!(counts.get("Base.Laser"), Some(&1));
    assert!(profile.inventory_items.contains(&ItemId(i[4] as u64)));
    assert_eq!(world.ammo(ItemId(i[6] as u64)), 1);
    assert_eq!(counts.get("Base.9mmClip"), Some(&1));
    assert_eq!(counts.get("Base.Screwdriver"), Some(&1));
    let loose = counts.get("Base.Bullets9mm").copied().unwrap_or_default();
    assert_eq!(loose, 1, "one chambered, one loose");
    assert_eq!(world.ammo(ItemId(ejected[0].item_id as u64)), 0);
    let restart = wave::start(
        ServerConfig {
            game_dir: Some(wave::game()),
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (mut owner, returned) = wave::join(&restart, true, wave::NAME).await;
    assert_eq!(returned, p);
    wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let ejection = maintain(&mut owner, p, 11, M::Rack(reference(i[0], p))).await;
    assert_eq!(
        ejection
            .iter()
            .filter(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
            .count(),
        1,
        "chambered round survived restart"
    );
    restart.stop().await;
}

#[tokio::test]
async fn fallback_catalog_cannot_reload_a_weapon_without_ammo_metadata() {
    let (dir, ids) = wave::seed(&["Base.Pistol", "Base.Hammer"]);
    let server = wave::start(ServerConfig::default(), dir, FlatWorldChunkProvider).await;
    let (mut owner, p) = wave::join(&server, false, wave::NAME).await;
    equip(&mut owner, p, 18, ids[0]).await;
    let cmd = TimedAction::Maintenance(MaintenanceAction {
        character_id: p,
        kind: MaintenanceKind::Reload(reference(ids[0], p)),
    });
    wave::send_action(&mut owner, 19, cmd).await;
    assert_eq!(
        wave::action_reply(&mut owner, 19).await,
        TimedAction::Reject
    );
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert_eq!(world.profile(wave::NAME).unwrap().inventory_items.len(), 2);
}

#[path = "common/tz31/foraging.rs"]
mod foraging31;
