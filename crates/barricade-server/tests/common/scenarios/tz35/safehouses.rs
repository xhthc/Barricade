//! Safehouse authority and SFH1 restart coverage over localhost UDP.
use std::time::Duration;

use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_protocol::WireEnvelope;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{
    ContainerKey, ItemId, SafehouseBounds, SafehouseBuilding, SafehouseSettings, WorldState,
};

use super::{next_matching, send};
use crate::common::TestDir;
use crate::udp::{Client, LOCAL, SPAWN, TestServer};

const HOME: SquareCoord = SquareCoord {
    x: SPAWN.x + 3,
    ..SPAWN
};
const CHEST: ContainerKey = ContainerKey::WorldContainer {
    square: HOME,
    index: 3,
};

struct Residential;

impl ChunkProvider for Residential {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn safehouse_building(&self, square: SquareCoord) -> Option<SafehouseBuilding> {
        (square.z == 0
            && (HOME.x..HOME.x + 2).contains(&square.x)
            && (HOME.y..HOME.y + 2).contains(&square.y))
        .then(|| SafehouseBuilding {
            bounds: SafehouseBounds {
                x: HOME.x,
                y: HOME.y,
                w: 2,
                h: 2,
            },
            room_names: vec!["bedroom".into(), "bathroom".into()],
        })
    }
}

async fn start(dir: TestDir) -> TestServer {
    let mut bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        strict_unknown_packets: true,
        vehicles_enabled: false,
        safehouses: SafehouseSettings {
            player_safehouse: true,
            allow_loot: false,
            allow_trespass: true,
            allow_respawn: true,
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(Residential);
    TestServer::launch(bound, dir)
}

async fn join(server: &TestServer, name: &str, x: i32) -> Client {
    let mut client = server.connect().await;
    client.enter_world(name, x as f32 + 0.5, 1).await;
    client
}

async fn move_to(client: &mut Client, square: SquareCoord) {
    send(
        client,
        PlayerUpdateReliable {
            player_slot: 0,
            prediction_type: 0,
            pos: WorldPos {
                x: square.x as f32 + 0.5,
                y: square.y as f32 + 0.5,
                z: square.z,
            },
            direction: 0.0,
            move_direction: 0.0,
            speed: 0.0,
            distance: 0,
            path: None,
            state_flags: 0,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        }
        .encode()
        .unwrap(),
    )
    .await;
    // Ordered scoreboard request fences movement without waiting for a map change.
    client.send(&[0x86, 0, 0xbb]).await;
    next_matching(client, SCOREBOARD_UPDATE, |_| true).await;
}

async fn claim(client: &mut Client, title: &str) -> SafehouseSyncPacket {
    send(
        client,
        SafehouseClaimPacket {
            player_ref: 0,
            title: title.into(),
            position: [HOME.x as f32, HOME.y as f32, 0.0],
        }
        .encode()
        .unwrap(),
    )
    .await;
    let frame = next_matching(client, SAFEHOUSE_SYNC, |frame| {
        SafehouseSyncPacket::decode(&frame.payload).is_ok_and(|sync| sync.title == title)
    })
    .await;
    SafehouseSyncPacket::decode(&frame.payload).unwrap()
}

fn online_id(sync: &SafehouseSyncPacket) -> i32 {
    let sum = sync.x.wrapping_add(sync.y);
    (sum.wrapping_mul(sum.wrapping_add(1)) / 2).wrapping_add(sync.x)
}

fn chest_cid() -> ContainerId {
    ContainerId::ObjectContainer {
        square: HOME,
        object_index: 3,
        container_index: 0,
    }
}

async fn request_chest_blocked(client: &mut Client) {
    client.request_items(chest_cid()).await;
    let observed = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                continue;
            };
            if frame.id == ADD_INVENTORY_ITEM_TO_CONTAINER
                && AddInventoryItemToContainerPacket::decode(&frame.payload)
                    .is_ok_and(|add| add.container == Some(chest_cid()))
            {
                return;
            }
        }
    })
    .await;
    assert!(
        observed.is_err(),
        "nonmember received protected chest items"
    );
}

async fn transaction(client: &mut Client, item_id: i32, tx: u8, allowed: bool) {
    send(
        client,
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx,
            player_id: 0,
            item_id,
            source: chest_cid(),
            destination: ContainerId::PlayerInventory(0),
        })
        .encode()
        .unwrap(),
    )
    .await;
    let reply = next_matching(client, ITEM_TRANSACTION, |frame| {
        frame.payload.first() == Some(&tx)
    })
    .await;
    if allowed {
        assert_eq!(&reply.payload[..2], &[tx, 2]);
        let done = next_matching(client, ITEM_TRANSACTION, |frame| {
            frame.payload.first() == Some(&tx)
        })
        .await;
        assert_eq!(&done.payload[..2], &[tx, 3]);
    } else {
        assert_eq!(
            ItemTransactionPacket::decode(&reply.payload).unwrap(),
            ItemTransactionPacket::Reject { transaction_id: tx }
        );
    }
}

#[tokio::test]
async fn safehouse_consented_looting_and_release_survive_restart() {
    let dir = TestDir::new();
    let mut seed = WorldState::default();
    let item = seed.mint_item("Base.Bandage", 100, CHEST).unwrap();
    let item_id = i32::try_from(item.0).unwrap();
    WorldStore::new(&dir.0).save(&seed, "barricade").unwrap();

    let server = start(dir).await;
    let mut alice = join(&server, "alice", SPAWN.x).await;
    move_to(&mut alice, HOME).await;
    let sync = claim(&mut alice, "RP home").await;
    assert_eq!(sync.owner, "alice");
    assert_eq!(
        (sync.x, sync.y, sync.w, sync.h),
        (HOME.x - 2, HOME.y - 2, 6, 6)
    );
    let id = online_id(&sync);

    let mut bob = join(&server, "bob", SPAWN.x).await;
    let known = next_matching(&mut bob, SAFEHOUSE_SYNC, |_| true).await;
    assert_eq!(SafehouseSyncPacket::decode(&known.payload).unwrap(), sync);
    request_chest_blocked(&mut bob).await;
    transaction(&mut bob, item_id, 1, false).await;

    let invitation = SafehouseInvitePacket {
        safehouse_id: id,
        username: "bob".into(),
        owner: "alice".into(),
    };
    send(&mut alice, invitation.encode().unwrap()).await;
    let invite = next_matching(&mut bob, SAFEHOUSE_INVITE, |_| true).await;
    assert_eq!(
        SafehouseInvitePacket::decode(&invite.payload).unwrap(),
        invitation
    );
    send(
        &mut bob,
        SafehouseAcceptPacket {
            invite: invitation,
            accepted: true,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let accepted = next_matching(&mut bob, SAFEHOUSE_SYNC, |frame| {
        SafehouseSyncPacket::decode(&frame.payload).is_ok_and(|packet| packet.members == ["bob"])
    })
    .await;
    let accepted = SafehouseSyncPacket::decode(&accepted.payload).unwrap();
    assert_eq!(online_id(&accepted), id);

    bob.request_items(chest_cid()).await;
    let chest = next_matching(&mut bob, ADD_INVENTORY_ITEM_TO_CONTAINER, |frame| {
        AddInventoryItemToContainerPacket::decode(&frame.payload)
            .is_ok_and(|add| add.container == Some(chest_cid()))
    })
    .await;
    let items = AddInventoryItemToContainerPacket::decode(&chest.payload)
        .unwrap()
        .items;
    assert_eq!(
        items.iter().map(|item| item.item_id).collect::<Vec<_>>(),
        vec![item_id]
    );
    transaction(&mut bob, item_id, 2, true).await;
    let (_, dir) = server.shutdown_and_save().await;
    let persisted = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(persisted.items_in_container(CHEST).is_empty());
    assert!(
        persisted
            .profile("bob")
            .unwrap()
            .inventory_items
            .contains(&ItemId(item.0))
    );

    let server = start(dir).await;
    let mut alice = join(&server, "alice", HOME.x).await;
    let restored = next_matching(&mut alice, SAFEHOUSE_SYNC, |_| true).await;
    assert_eq!(
        SafehouseSyncPacket::decode(&restored.payload).unwrap(),
        accepted
    );
    send(
        &mut alice,
        SafehouseReleasePacket { safehouse_id: id }
            .encode()
            .unwrap(),
    )
    .await;
    let release = next_matching(&mut alice, SAFEHOUSE_RELEASE, |_| true).await;
    assert_eq!(
        SafehouseReleasePacket::decode(&release.payload)
            .unwrap()
            .safehouse_id,
        id
    );
    let (_, dir) = server.shutdown_and_save().await;

    // A restart after release must not resurrect the old protected rectangle.
    let server = start(dir).await;
    let mut alice = join(&server, "alice", HOME.x).await;
    let reclaimed = claim(&mut alice, "Reclaimed").await;
    assert_eq!(online_id(&reclaimed), id);
    assert!(reclaimed.members.is_empty());
    server.stop().await;
}
