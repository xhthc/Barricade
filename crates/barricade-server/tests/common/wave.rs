use crate::common::TestDir;
use crate::udp::{Client, DEADLINE, LOCAL, SPAWN, TestServer};
use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::packets::{NetTimedActionPacket, TimedAction};
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope, packet_id};
use barricade_server::BoundServer;
use barricade_server::chunks::ChunkProvider;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, WorldState};
use std::path::PathBuf;
use std::time::Duration;

pub const NAME: &str = "playtester";

pub fn game() -> PathBuf {
    std::env::var_os("PZ_GAME_DIR")
        .expect("set PZ_GAME_DIR")
        .into()
}

pub fn seed(items: &[&str]) -> (TestDir, Vec<i32>) {
    let dir = TestDir::new();
    let mut world = WorldState::default();
    let id = OnlineId(0);
    assert!(world.spawn_player(
        id,
        PeerId(1),
        NAME.into(),
        WorldPos {
            x: SPAWN.x as f32 + 0.5,
            y: SPAWN.y as f32 + 0.5,
            z: 0,
        }
    ));
    let items = items
        .iter()
        .map(|name| {
            world
                .mint_item(*name, 10, ContainerKey::PlayerInventory(id))
                .unwrap()
                .0
                .try_into()
                .unwrap()
        })
        .collect();
    world.despawn_player(id);
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    (dir, items)
}

pub async fn start(
    config: ServerConfig,
    dir: TestDir,
    provider: impl ChunkProvider + 'static,
) -> TestServer {
    let mut bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        ..config
    })
    .await
    .unwrap();
    bound.set_chunk_provider(provider);
    TestServer::launch(bound, dir)
}

pub async fn join(server: &TestServer, native: bool, name: &str) -> (Client, i16) {
    let mut c = server.connect().await;
    c.native_muldraugh = native;
    let id = c.enter_world(name, SPAWN.x as f32 + 0.5, 1).await;
    (c, id)
}

pub async fn frame(c: &mut Client, want: PacketId) -> GamePacketFrame {
    tokio::time::timeout(DEADLINE, async {
        loop {
            if let WireEnvelope::Game(frame) = c.receive_app().await
                && frame.id == want
            {
                return frame;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing packet {want:?}"))
}

pub async fn send_action(c: &mut Client, tx: u8, action: TimedAction) {
    c.send(
        &NetTimedActionPacket {
            transaction_id: tx,
            player_ref: 0,
            action,
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
}

pub async fn action_reply(c: &mut Client, tx: u8) -> TimedAction {
    let response =
        NetTimedActionPacket::decode(&frame(c, packet_id::NET_TIMED_ACTION).await.payload).unwrap();
    assert_eq!(response.transaction_id, tx);
    response.action
}

pub async fn finish(c: &mut Client, tx: u8, wait: Duration) -> Vec<GamePacketFrame> {
    tokio::time::timeout(wait + DEADLINE, async {
        let mut observed = vec![];
        loop {
            let WireEnvelope::Game(frame) = c.receive_app().await else {
                continue;
            };
            if frame.id == packet_id::NET_TIMED_ACTION {
                let response = NetTimedActionPacket::decode(&frame.payload).unwrap();
                assert_eq!(response.transaction_id, tx);
                assert_eq!(response.action, TimedAction::Done);
                return observed;
            }
            observed.push(frame);
        }
    })
    .await
    .expect("timed action did not finish")
}

pub async fn run_action(
    c: &mut Client,
    tx: u8,
    action: TimedAction,
) -> (i64, Vec<GamePacketFrame>) {
    send_action(c, tx, action).await;
    let ack = action_reply(c, tx).await;
    let TimedAction::Accept { duration_ms } = ack else {
        panic!("action {tx} was not accepted: {ack:?}")
    };
    let updates = finish(
        c,
        tx,
        Duration::from_millis(duration_ms.try_into().unwrap()),
    )
    .await;
    (duration_ms, updates)
}
