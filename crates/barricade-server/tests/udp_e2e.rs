#![cfg(test)]

mod common;
#[path = "udp_e2e/zombies.rs"]
mod zombies;

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use barricade_core::{ChannelId, ChunkCoord, OnlineId, SquareCoord};
use barricade_formats::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedRoom, ExtractedStove,
    ExtractedWindow, ItemCatalog, LootEntry, LootTables, ProceduralTable, RoomContainerLoot,
};
use barricade_protocol::packets::*;
use barricade_protocol::{
    GamePacketFrame, PacketId, PacketReader, PacketWriter, WireEnvelope, packet_id,
};
use barricade_raknet::ack::{AckRange, encode_ack};
use barricade_raknet::datagram::{
    DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame, SplitHeader, U24, WireReliability,
};
use barricade_raknet::wire::{
    ConnectedControlPacket as Control, DEFAULT_PROTOCOL_VERSION, OfflinePacket,
    OpenConnectionRequest1, OpenConnectionRequest2, default_internal_addresses,
};
use barricade_raknet::{DecodedDatagram, DecodedMessage, PassiveRakNetDecoder};
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::engine::EngineSummary;
use barricade_server::item_factory::ItemFactory;
use barricade_server::storage::WorldStore;
use barricade_server::transport::build_raknet_config;
use barricade_server::world::{
    ContainerKey, DoorKey, ItemId, ObjectKey, WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA,
    WorldState,
};
use barricade_server::{BoundServer, ServerError};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const LOCAL: &str = "127.0.0.1:0";
const DEADLINE: Duration = Duration::from_secs(3);
const MTU: u16 = 1200;
const SMALL: PacketId = PacketId(0xfe01);
const LARGE: PacketId = PacketId(0xfe02);
const SPAWN: SquareCoord = SquareCoord {
    x: 10695,
    y: 9383,
    z: 0,
};

struct TestServer {
    dir: common::TestDir,
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<EngineSummary>,
}

impl TestServer {
    async fn start(config: ServerConfig) -> Self {
        Self::start_in(config, common::TestDir::new()).await
    }

    async fn start_in(mut config: ServerConfig, dir: common::TestDir) -> Self {
        config.save_dir = dir.0.clone();
        config.bind_addr = LOCAL.parse().unwrap();
        let server = BoundServer::bind(config).await.unwrap();
        Self::launch(server, dir)
    }

    fn launch(server: BoundServer, dir: common::TestDir) -> Self {
        let addr = server.local_addr();
        assert_ne!(addr.port(), 0);
        let (shutdown, rx) = watch::channel(false);
        let task = tokio::spawn(server.run(rx));
        Self {
            dir,
            addr,
            shutdown,
            task,
        }
    }

    async fn connect(&self) -> Client {
        let socket = UdpSocket::bind(LOCAL).await.unwrap();
        Client::handshake(socket, self.addr).await
    }

    async fn stop(self) -> EngineSummary {
        self.shutdown_and_save().await.0
    }

    async fn shutdown_and_save(self) -> (EngineSummary, common::TestDir) {
        self.shutdown.send(true).unwrap();
        let summary = timeout(DEADLINE, self.task).await.unwrap().unwrap();
        assert_eq!(summary.unsent_commands, 0);
        assert!(summary.save_error.is_none());
        assert_eq!(summary.stats.malformed_packets, 0);
        (summary, self.dir)
    }
}

struct Client {
    socket: UdpSocket,
    server_addr: SocketAddr,
    decoder: PassiveRakNetDecoder,
    sequence: U24,
    order: U24,
}

impl Client {
    async fn handshake(socket: UdpSocket, server_address: SocketAddr) -> Self {
        let client_address = socket.local_addr().unwrap();
        let client_guid = u64::from(client_address.port());
        let mut client = Self {
            socket,
            server_addr: server_address,
            decoder: PassiveRakNetDecoder::default(),
            sequence: U24::ZERO,
            order: U24::ZERO,
        };
        let request = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            mtu_size: MTU,
        });
        let DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(first)) =
            client.offline(request).await
        else {
            panic!("expected OpenConnectionReply1");
        };
        assert_ne!(first.server_guid, 0);
        assert_eq!(first.mtu_size, MTU);

        let request = OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
            server_address,
            mtu_size: first.mtu_size,
            client_guid,
        });
        let DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(second)) =
            client.offline(request).await
        else {
            panic!("expected OpenConnectionReply2");
        };
        assert_eq!(second.server_guid, first.server_guid);
        assert_eq!(second.client_address, client_address);
        assert_eq!(second.mtu_size, MTU);

        client
            .send_control(Control::ConnectionRequest {
                client_guid,
                request_time: 123,
                use_security: false,
            })
            .await;
        let Control::ConnectionRequestAccepted {
            request_time: 123,
            reply_time,
            ..
        } = client.recv_control().await
        else {
            panic!("expected ConnectionRequestAccepted");
        };
        client
            .send_control(Control::NewIncomingConnection {
                server_address,
                internal_addresses: default_internal_addresses(),
                request_time: 123,
                reply_time,
            })
            .await;
        client.wait_ack().await;
        client
    }

    async fn offline(&mut self, packet: OfflinePacket) -> DecodedDatagram {
        self.socket
            .send_to(&packet.encode().unwrap(), self.server_addr)
            .await
            .unwrap();
        self.recv().await
    }

    async fn recv(&mut self) -> DecodedDatagram {
        let mut buf = [0; 1500];
        let deadline = Instant::now() + DEADLINE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match timeout(remaining, self.socket.recv_from(&mut buf))
                .await
                .unwrap()
            {
                Ok((n, src)) if src == self.server_addr => {
                    return self.decoder.decode(&buf[..n]).unwrap();
                }
                Ok(_) => continue,
                // ICMP Port Unreachable after server shutdown surfaces as ConnectionReset
                // on Windows (and ConnectionRefused on connected sockets on Linux).
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
                    ) =>
                {
                    continue;
                }
                Err(err) => panic!("UDP recv_from failed: {err}"),
            }
        }
    }

    async fn wait_ack(&mut self) {
        let last = self.sequence.wrapping_sub(1);
        loop {
            let DecodedDatagram::Ack { ranges, .. } = self.recv().await else {
                panic!("expected ACK for datagram {last}");
            };
            if ranges.iter().any(|r| r.contains(last)) {
                return;
            }
        }
    }

    async fn recv_control(&mut self) -> Control {
        loop {
            match self.recv().await {
                DecodedDatagram::Ack { .. } => continue,
                DecodedDatagram::Data {
                    sequence, frames, ..
                } => {
                    let ack = encode_ack(&[AckRange::single(sequence)]).unwrap();
                    self.socket.send_to(&ack, self.server_addr).await.unwrap();
                    let DecodedMessage::Control(packet) =
                        frames.into_iter().next().unwrap().message
                    else {
                        panic!("expected control packet");
                    };
                    return packet;
                }
                other => panic!("unexpected datagram: {other:?}"),
            }
        }
    }

    async fn datagram(&mut self, frames: Vec<EncapsulatedFrame>) {
        let data = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.sequence,
            frames,
        }
        .encode()
        .unwrap();
        assert!(data.len() <= usize::from(MTU));
        self.socket.send_to(&data, self.server_addr).await.unwrap();
        self.sequence = self.sequence.next();
    }

    async fn send(&mut self, payload: &[u8]) {
        if let [0x86, 0, id @ (0x0e | 0x2e | 0x74), ..] = payload {
            let sequenced = *id == 0x0e;
            self.datagram(vec![EncapsulatedFrame {
                reliability: if sequenced {
                    WireReliability::UnreliableSequenced
                } else {
                    WireReliability::Unreliable
                },
                reliable_index: None,
                sequencing_index: sequenced.then_some(self.sequence),
                ordering_index: sequenced.then_some(U24::ZERO),
                ordering_channel: sequenced.then_some(ChannelId(5)),
                split: None,
                payload: payload.to_vec().into(),
            }])
            .await;
            return;
        }
        let chunks = payload.chunks(1000);
        let count = chunks.len() as u32;
        for (index, chunk) in chunks.enumerate() {
            self.datagram(vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(self.sequence),
                sequencing_index: None,
                ordering_index: Some(self.order),
                ordering_channel: Some(ChannelId(0)),
                split: (count > 1).then_some(SplitHeader {
                    count,
                    id: self.order.value() as u16,
                    index: index as u32,
                }),
                payload: chunk.to_vec().into(),
            }])
            .await;
        }
        self.order = self.order.next();
    }

    async fn send_control(&mut self, packet: Control) {
        self.send(&packet.encode().unwrap()).await;
    }

    async fn receive_app(&mut self) -> WireEnvelope {
        loop {
            match self.recv().await {
                DecodedDatagram::Ack { .. } => continue,
                DecodedDatagram::Data {
                    sequence, frames, ..
                } => {
                    self.socket
                        .send_to(
                            &encode_ack(&[AckRange::single(sequence)]).unwrap(),
                            self.server_addr,
                        )
                        .await
                        .unwrap();
                    let Some(frame) = frames.first() else {
                        continue;
                    };
                    assert_eq!(frames.len(), 1);
                    let DecodedMessage::Application(bytes) = &frame.message else {
                        panic!("expected app frame")
                    };
                    let envelope = WireEnvelope::decode(bytes.clone()).unwrap();
                    match &envelope {
                        WireEnvelope::Game(GamePacketFrame {
                            id:
                                PacketId(
                                    40 | 43 | 49 | 50 | 54 | 55 | 56 | 100 | 102 | 105 | 106 | 108
                                    | 115 | 117 | 218 | 271 | 294,
                                ),
                            ..
                        }) => assert_eq!(frame.reliability, WireReliability::Reliable),
                        WireEnvelope::Game(GamePacketFrame {
                            id: PacketId(45 | 48 | 116),
                            ..
                        }) => assert_eq!(frame.reliability, WireReliability::Unreliable),
                        WireEnvelope::Game(GamePacketFrame {
                            id: PacketId(14), ..
                        }) => {
                            assert_eq!(frame.reliability, WireReliability::UnreliableSequenced);
                            assert_eq!(frame.ordering_channel, Some(ChannelId(5)));
                        }
                        WireEnvelope::Game(GamePacketFrame {
                            id: PacketId(168), ..
                        }) => {
                            assert_eq!(frame.reliability, WireReliability::ReliableOrdered);
                            assert_eq!(frame.ordering_channel, Some(ChannelId(12)));
                        }
                        _ => {
                            assert_eq!(frame.reliability, WireReliability::ReliableOrdered);
                            assert_eq!(frame.ordering_channel, Some(ChannelId(0)));
                        }
                    }
                    return envelope;
                }
                other => panic!("unexpected datagram: {other:?}"),
            }
        }
    }

    async fn game_reply(&mut self, id: PacketId) -> GamePacketFrame {
        let WireEnvelope::Game(frame) = self.receive_app().await else {
            panic!("expected game packet")
        };
        assert_eq!(frame.id, id);
        frame
    }

    async fn game_reply_skip_heartbeat(&mut self, id: PacketId) -> GamePacketFrame {
        loop {
            let WireEnvelope::Game(frame) = self.receive_app().await else {
                panic!("expected game packet")
            };
            if frame.id == packet_id::PLAYER_UPDATE_RELIABLE
                && id != packet_id::PLAYER_UPDATE_RELIABLE
            {
                continue;
            }
            assert_eq!(frame.id, id);
            return frame;
        }
    }

    async fn begin_login(&mut self, username: &str, pipelined: bool) {
        self.send(&[44, 0, 0, 0, 0]).await;
        let login = LoginRequest {
            username: username.into(),
            password: "x".repeat(60),
            client_version: "42.23.0".into(),
            auth_type: 1,
        }
        .encode()
        .unwrap()
        .encode();
        if pipelined {
            self.send(&login).await;
        }
        assert_eq!(
            self.receive_app().await,
            ZNetServerConfig::default().encode().unwrap()
        );
        if !pipelined {
            self.send(&login).await;
        }
    }

    async fn receive_resource(&mut self, section: DataSection) -> Vec<u8> {
        let mut parts = Vec::new();
        let mut received = 0;
        loop {
            let frame = self.game_reply(packet_id::REQUEST_DATA).await;
            let part = WorldDataChunk::decode(&frame.payload).unwrap();
            assert_eq!(part.section, section);
            received += part.data.len();
            let total = part.total_size;
            parts.push(part);
            if received >= total {
                break;
            }
        }
        WorldDataChunk::reassemble(&parts).unwrap().to_vec()
    }

    async fn phase_one(&mut self, username: &str, pipelined: bool) -> Option<Vec<u8>> {
        self.begin_login(username, pipelined).await;
        for expected in ServerBootstrapChunk::vanilla() {
            let reply = self.game_reply(packet_id::SPAWN_REGION).await;
            assert_eq!(
                ServerBootstrapChunk::decode(&reply.payload).unwrap(),
                expected
            );
        }
        let details = self.receive_resource(DataSection::ConnectionDetails).await;
        assert!(details.len() > 1024 && details.ends_with(b"DICTIONARY_PACKET_END"));
        self.send(&[134, 0, 43, 3, 0]).await;
        let clock = self.game_reply(packet_id::SYNC_CLOCK).await;
        assert_eq!(
            GameTimePacket::decode(&clock.payload).unwrap().time_of_day,
            9.0
        );
        self.send(
            &LoadPlayerProfileRequest { slot: 0 }
                .encode()
                .unwrap()
                .encode(),
        )
        .await;
        let profile = self.game_reply(packet_id::LOAD_PLAYER_PROFILE).await;
        let saved = match profile.payload.as_ref() {
            [0, 0] => None,
            [1, 0, body @ ..] => {
                let mut r = PacketReader::new(body);
                let pos = [
                    r.read_f32_be().unwrap(),
                    r.read_f32_be().unwrap(),
                    r.read_f32_be().unwrap(),
                ];
                assert_eq!(r.read_i32_be().unwrap(), 253);
                assert!(!r.read_bool().unwrap());
                assert_eq!(r.read_pz_string_i16().unwrap(), username);
                let blob = r.read_bytes_u32_be().unwrap();
                r.ensure_eof().unwrap();
                assert_eq!(&blob[..2], &[1, 1]);
                for (bytes, value) in blob[10..22].as_chunks::<4>().0.iter().zip(pos) {
                    assert_eq!(*bytes, value.to_be_bytes());
                }
                self.send(&[134, 0, 4, 1]).await;
                assert_eq!(
                    &self
                        .game_reply(packet_id::LOAD_PLAYER_PROFILE)
                        .await
                        .payload[..],
                    &[0, 1]
                );
                Some(blob.to_vec())
            }
            _ => panic!("invalid slot-zero profile"),
        };
        self.send(&[134, 0, 2]).await;
        assert_eq!(
            &self
                .game_reply(packet_id::LOGIN_QUEUE_REQUEST)
                .await
                .payload[..],
            &[1]
        );
        for id in 1..=5 {
            if id == 5 {
                self.send(&[134, 0, 194]).await;
                self.game_reply(PacketId(193)).await;
                self.game_reply(PacketId(144)).await;
                self.send(&[134, 1, 38]).await;
                let radio = self.game_reply(packet_id::RADIO_SERVER_DATA).await;
                assert_eq!(
                    RadioServerData::decode(&radio.payload).unwrap(),
                    RadioServerData::Reply(vec![])
                );
                self.send(&[134, 0, 218]).await;
                let fishing = self.game_reply(packet_id::FISHING_DATA).await;
                assert!(matches!(
                    FishingData::decode(&fishing.payload),
                    Ok(FishingData::Reply(_))
                ));
            }
            self.send(&[134, 0, 43, 1, id]).await;
            let data = self.receive_resource(id.try_into().unwrap()).await;
            match id {
                1 => {
                    assert_eq!(data.len(), 4010);
                    assert_eq!(&data[..4], b"PSTZ");
                }
                2 => assert_eq!(data, [0; 2]),
                3 => assert_eq!(data, [0; 4]),
                4 => assert_eq!(data, [0; 5]),
                5 => {
                    assert_eq!(data.len(), 3921);
                    assert_eq!(&data[..4], &4016016i32.to_be_bytes());
                    assert_eq!(&data[4..8], &3913i32.to_be_bytes());
                }
                _ => unreachable!(),
            }
        }
        saved
    }

    async fn finish_loading(&mut self) {
        self.send(&[134, 0, 3, 0, 0, 0, 0, 0, 0, 39, 94]).await;
        assert_eq!(
            &self.game_reply(packet_id::LOGIN_QUEUE_DONE).await.payload[..],
            &[0; 8]
        );
        let request = SyncClockPacket {
            client_ns: 12345,
            server_ns: 0,
        };
        self.send(&request.encode().unwrap().encode()).await;
        let clock = self.game_reply(packet_id::TIME_SYNC).await;
        let reply = SyncClockPacket::decode(&clock.payload).unwrap();
        assert_eq!(reply.client_ns, request.client_ns);
        assert!(reply.server_ns > 0);
    }

    async fn stream_chunks(&mut self, count: i32) {
        self.request_chunks(0, count).await;
        self.receive_chunks(count).await;
    }

    async fn request_chunks(&mut self, start: i32, count: i32) {
        let center = SPAWN.chunk_coord();
        let radius = if count == 1 { 0 } else { 6 };
        let mut batch = PacketWriter::new();
        batch.write_bytes(&[134, 0, 41]);
        batch.write_i32_be(count);
        for i in 0..count {
            batch.write_i32_be(start + i);
            batch.write_i32_be(center.x - radius + i % 13);
            batch.write_i32_be(center.y - radius + i / 13);
            batch.write_i64_be(0);
        }
        self.send(batch.as_slice()).await;
    }

    async fn receive_chunks(&mut self, count: i32) {
        let mut parts = std::collections::BTreeSet::new();
        let mut complete = 0;
        while complete < count {
            let frame = self.game_reply(packet_id::SENT_CHUNK).await;
            let mut r = frame.reader();
            let serial = r.read_i32_be().unwrap();
            let total = r.read_i32_be().unwrap();
            let part = r.read_i32_be().unwrap();
            let size = r.read_i32_be().unwrap();
            let offset = r.read_i32_be().unwrap();
            let len = r.read_i32_be().unwrap();
            assert!((0..count).contains(&serial) && (0..total).contains(&part));
            assert_eq!(offset, part * 1000);
            assert_eq!(len, (size - offset).min(1000));
            assert_eq!(r.remaining(), len as usize);
            if part == 0 {
                assert_eq!(r.read_u8().unwrap(), 0x78);
            }
            if parts.insert((serial, part))
                && parts.range((serial, 0)..=(serial, total)).count() == total as usize
            {
                complete += 1;
            }
        }
    }

    async fn enter_world(&mut self, name: &str, x: f32, chunks: i32) -> i16 {
        let saved = self.phase_one(name, true).await;
        self.stream_chunks(chunks).await;
        if saved.is_none() {
            let mut create = PacketWriter::new();
            create.write_bytes(&[134, 0, 5, 0]);
            create.write_pz_string_i16("Muldraugh, KY").unwrap();
            create.write_i32_be(1);
            for field in [name, "Test", "Kate"] {
                create.write_pz_string_i16(field).unwrap();
            }
            create.write_i32_be(1);
            create.write_pz_string_i16("base:unemployed").unwrap();
            create.write_i32_be(0);
            create.write_i32_be(0);
            create.write_pz_string_i16("VoiceFemale").unwrap();
            create.write_f32_be(0.0);
            create.write_i32_be(0);
            create.write_i16_be(2);
            for (slot, item, texture) in [
                ("base:belt", "Belt2", "Item_Belt"),
                ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
            ] {
                for field in [slot, item, texture] {
                    create.write_pz_string_i16(field).unwrap();
                }
                for _ in 0..4 {
                    create.write_f32_be(1.0);
                }
                create.write_i32_be(0);
                create.write_i32_be(-1);
                for _ in 0..4 {
                    create.write_f32_be(1.0);
                }
            }
            create.write_bytes(&[0; 11]); // Minimal HumanVisual
            create.write_i16_be(0);
            self.send(create.as_slice()).await;
            let spawn = self.game_reply(packet_id::CREATE_PLAYER).await;
            assert_eq!(&spawn.payload[11..15], &x.to_be_bytes());
            assert_eq!(&spawn.payload[15..19], &9383.5f32.to_be_bytes());
            for (slot, index) in [("base:belt", 0i16), ("base:pants", 1)] {
                let reference = [slot.as_bytes(), &index.to_be_bytes()].concat();
                assert!(
                    spawn
                        .payload
                        .windows(reference.len())
                        .any(|w| w == reference)
                );
            }
            for (id, len) in [
                (packet_id::SERVER_MAP, 26),
                (packet_id::META_DATA, 19),
                (packet_id::CLIMATE_MANAGER, 152),
            ] {
                assert_eq!(self.game_reply(id).await.payload.len() + 3, len);
            }
        }
        self.finish_loading().await;
        // Reliable bootstrap requests can overtake ReliableOrdered PlayerConnect.
        self.request_items(ContainerId::ObjectContainer {
            square: SPAWN,
            object_index: 3,
            container_index: 1,
        })
        .await;
        self.send(&[134, 0, 187]).await;
        self.send(&[134, 0, 209, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .await;
        self.game_reply(packet_id::SCOREBOARD_UPDATE).await;
        self.send(&[134, 0, 6, 0, 13]).await;
        self.game_reply(PacketId(269)).await;
        for kind in [0i32, 2, 6, 3, 8] {
            let join = self.game_reply(PacketId(270)).await;
            assert_eq!(&join.payload[..4], &kind.to_be_bytes());
            assert_eq!(&self.game_reply(PacketId(275)).await.payload[..], &[0, 0]);
        }
        assert!(self.game_reply(PacketId(277)).await.payload.is_empty());
        let local = self.game_reply(packet_id::CONNECTED_PLAYER).await;
        assert_eq!(&local.payload[..3], &[255, 255, 0]);
        let id = i16::from_be_bytes(local.payload[3..5].try_into().unwrap());
        let role = self.game_reply(packet_id::PLAYER_ROLE).await;
        assert_eq!(role.payload.len(), 54);
        assert_eq!(&role.payload[..2], &id.to_be_bytes());
        self.game_reply(packet_id::CLIMATE_MANAGER).await;
        if let Some(blob) = saved {
            let stats = self.game_reply(packet_id::PLAYER_STATS).await;
            let stats = PlayerStatsPacket::decode(&stats.payload).unwrap();
            assert_eq!(stats.online_id, OnlineId(id));
            let player = CreatePlayerResponse::decode_saved(0, &blob, &stats).unwrap();
            assert_eq!(player.pos.x, x);
            assert_eq!(player.display_name, name);
            assert_eq!(player.descriptor.id, i32::from(id) + 1);
            for (index, item) in player.inventory.iter().enumerate() {
                assert_eq!(
                    item.item_id,
                    STARTER_ITEM_BASE + i32::from(id) * 128 + index as i32 + 1
                );
            }
            assert_eq!(player.descriptor.forename, name);
            assert_eq!(player.worn.len(), 2);
        }
        id
    }

    async fn expect_remote(&mut self, name: &str, id: i16) {
        let other = self.game_reply(packet_id::CONNECTED_PLAYER).await;
        let presence = ConnectedPlayerPacket::decode(&other.payload).unwrap();
        assert_eq!(presence.online_id.0, id);
        assert_eq!(presence.username, name);
        let ConnectedPlayerKind::Remote(appearance) = presence.kind else {
            panic!("expected remote")
        };
        assert_eq!(appearance.items.len(), 2);
        assert_eq!(appearance.items[0].clothing_item, "Belt");
    }

    async fn items(&mut self, container: ContainerId) -> Vec<InventoryItem> {
        let frame = self
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
        let add = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(add.container, Some(container));
        add.items
    }

    async fn request_items(&mut self, container: ContainerId) {
        let request = RequestItemsForContainerPacket {
            player_id: 0,
            container,
        };
        self.send(&request.encode().unwrap().encode()).await;
    }

    async fn expect_open_door(&mut self, square: SquareCoord, index: i16) {
        let frame = self.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        let door = SyncIsoObjectPacket::decode(&frame.payload).unwrap();
        assert_eq!((door.square, door.object_index), (square, index));
        assert!(door.is_open && !door.locked);
    }

    async fn ping(&mut self) {
        self.send_control(Control::ConnectedPing { ping_time: 456 })
            .await;
        assert!(matches!(
            self.recv_control().await,
            Control::ConnectedPong { ping_time: 456, .. }
        ));
    }

    async fn expect_disconnect(&mut self) {
        assert_eq!(
            self.recv_control().await,
            Control::DisconnectionNotification
        );
    }

    async fn expect_server_quit_and_disconnect(&mut self) {
        let quit = self.game_reply_skip_heartbeat(packet_id::SERVER_QUIT).await;
        assert_eq!(quit.encode().as_ref(), &[0x86, 0x00, 0x6c]);
        assert_eq!(
            ServerQuitPacket::decode(&quit.payload).unwrap(),
            ServerQuitPacket
        );
        self.expect_disconnect().await;
    }
}

fn game(id: PacketId, len: usize) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: vec![0x42; len].into(),
    }
}

#[tokio::test]
async fn late_chunk_acks_do_not_lose_frames_when_raknet_window_fills() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.phase_one("stream", true).await;
    client.request_chunks(0, 169).await;
    client.request_chunks(169, 169).await;
    // Two batches require 676 reliable frames; the RakNet TX window holds 512.
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.receive_chunks(338).await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
}

#[tokio::test]
async fn stock_phase_one_over_udp_initializes_regions() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.phase_one("dev1", false).await;
    let summary = server.stop().await;
    assert!(summary.stats.unknown_packet_ids.is_empty());
    assert_eq!(summary.stats.accepted_packets, 13);
    client.expect_disconnect().await;
}

#[tokio::test]
async fn browser_ping_over_udp_echoes_address_before_authentication() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.send(b"\x86\x00\x74\x00\x04host").await;
    let reply = client.game_reply(packet_id::PING).await;
    assert_eq!(
        PingProbePacket::decode(&reply.payload).unwrap(),
        PingProbePacket::Reply {
            address: "host".into(),
            connections: 1,
            max_players: 32,
        }
    );
    assert!(client.phase_one("visitor", true).await.is_none());
    server.stop().await;
}

#[tokio::test]
async fn concurrent_logins_reject_only_the_duplicate_username() {
    let server = TestServer::start(ServerConfig::default()).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    tokio::join!(alice.phase_one("alice", true), bob.phase_one("bob", true));
    let mut duplicate = server.connect().await;
    duplicate.begin_login("alice", true).await;
    let denied = duplicate.game_reply(PacketId(102)).await;
    assert_eq!(
        denied.reader().read_pz_string_i16().unwrap(),
        "AlreadyConnected"
    );
    duplicate.expect_disconnect().await;
    alice.ping().await;
    bob.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    assert_eq!(summary.stats.rejected_peers, 1);
}

const DOOR: DoorKey = DoorKey {
    square: SquareCoord {
        x: 10696,
        y: 9383,
        z: 0,
    },
    north: true,
};

fn door_request(y: i32, character: i16) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 122, 7, 1, 0, 0]);
    w.write_pz_string_i16("ISOpenCloseDoor").unwrap();
    w.write_pz_string_i16("").unwrap();
    w.write_i32_be(2);
    w.write_u8(1);
    w.write_pz_string_i16("character").unwrap();
    w.write_u8(8);
    w.write_i16_be(character);
    w.write_bytes(&[0, 1]);
    w.write_pz_string_i16("item").unwrap();
    w.write_bytes(&[7, 1, 0, 1]);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(y);
    w.write_i8(0);
    w.finish().to_vec()
}

fn pickup(id: i16, item: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 120, 9, 1, 0, 0, 0, 0, 0, 1]);
    w.write_i32_be(item);
    w.write_u8(4);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(DOOR.square.y);
    w.write_bytes(&[0, 0, 1, 0, 0, 7]);
    w.write_i16_be(id);
    w.write_u8(0);
    w.finish().to_vec()
}

async fn pickup_result(client: &mut Client, own: i16, item: i32) -> i16 {
    let first = client
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(first.payload[0], 9);
    let accepted = first.payload[1] == 2;
    if !accepted {
        // Loser receives immediate Reject while winner's timer runs, then observes container sync.
        assert_eq!(&first.payload[..], &[9, 0]);
    }
    let rem = client
        .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    assert_eq!(&rem.payload[14..16], &[0, 1]);
    assert_eq!(&rem.payload[16..], &item.to_be_bytes());
    let add = client
        .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(add.payload[0], 7);
    let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
    assert_eq!(&add.payload[16..20], &item.to_be_bytes());
    assert_eq!(accepted, owner == own);
    if accepted {
        let done = client
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await;
        assert_eq!(&done.payload[..2], &[9, 3]);
        assert_eq!(&done.payload[2..4], &own.to_be_bytes());
    }
    owner
}

#[tokio::test]
async fn milestone_shared_world_race_and_restart_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    seed.register_door(DOOR, false, false);
    let locked = DoorKey {
        square: SquareCoord {
            y: 9384,
            ..DOOR.square
        },
        ..DOOR
    };
    seed.register_door(locked, false, true);
    let chest = ContainerKey::WorldContainer {
        square: DOOR.square,
        index: 1,
    };
    let item = seed.mint_item("Base.Axe", 87, chest).unwrap();
    let wire_item = i32::try_from(item.0).unwrap();
    store.save(&seed, "barricade").unwrap();
    let config = || ServerConfig {
        strict_unknown_packets: true,
        ..ServerConfig::default()
    };
    let server = TestServer::start_in(config(), dir).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 169),
        bob.enter_world("bob", 10695.5, 39)
    );
    assert_ne!(a, b);
    let chest_id = ContainerId::ObjectContainer {
        square: DOOR.square,
        object_index: 1,
        container_index: 0,
    };
    for client in [&mut alice, &mut bob] {
        let items = client.items(chest_id.clone()).await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, wire_item);
        assert_eq!(items[0].condition, Some(87));
    }
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let mut update = PacketWriter::new();
    update.write_bytes(&[134, 0, 13, 0, 99, 0]); // Untrusted player reference
    for v in [10696.5, 9383.5, 0.0, 0.5, 0.0, 0.0] {
        update.write_f32_be(v);
    }
    update.write_bytes(&[0, 64, 0, 1, 0]);
    update.write_f32_be(0.01);
    update.write_bytes(&[0, 255, 255]);
    alice.send(update.as_slice()).await;
    let moved = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&moved.payload[..2], &a.to_be_bytes());
    assert_eq!(&moved.payload[2..], &update.as_slice()[5..]);
    let mut unreliable = update.as_slice().to_vec();
    unreliable[2] = 14;
    alice.send(&unreliable).await;
    let moved = bob.game_reply(packet_id::PLAYER_UPDATE_UNRELIABLE).await;
    assert_eq!(&moved.payload[..2], &a.to_be_bytes());
    assert_eq!(&moved.payload[2..], &unreliable[5..]);
    let mut resync = vec![134, 0, 15];
    resync.extend_from_slice(&a.to_be_bytes());
    bob.send(&resync).await;
    bob.expect_remote("alice", a).await;
    bob.send(&[134, 0, 187]).await;
    let scores = bob.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    let ScoreboardUpdate::Reply(mut names) = ScoreboardUpdate::decode(&scores.payload).unwrap()
    else {
        panic!()
    };
    names.sort();
    assert_eq!(
        names,
        [
            ("alice".into(), "alice".into(), 0),
            ("bob".into(), "bob".into(), 0)
        ]
    );

    for (y, character) in [(9384, a), (9385, a), (9383, b)] {
        alice.send(&door_request(y, character)).await;
        let reject = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
        assert_eq!(&reject.payload[..2], &[7, 0]);
    }
    let mut invalid_floor = door_request(9383, b);
    *invalid_floor.last_mut().unwrap() = 32;
    bob.send(&invalid_floor).await;
    let reject = bob.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&reject.payload[..], &[7, 0, 0, b as u8]);
    alice.send(&door_request(9383, a)).await;
    let accept = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    assert_eq!(&accept.payload[4..], &[0; 8]);
    for client in [&mut alice, &mut bob] {
        let door = client.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        assert_eq!(door.payload.len(), 28);
        assert_eq!(&door.payload[12..17], &[1, 1, 0, 17, 1]);
    }
    let done = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);

    let mut fetch = vec![134, 0, 134, 0, 0];
    fetch.extend_from_slice(&pickup(0, wire_item)[15..29]);
    bob.send(&fetch).await;
    let fill = bob.items(chest_id).await;
    assert_eq!(fill.len(), 1);
    assert_eq!(fill[0].item_id, wire_item);
    assert_eq!(fill[0].condition, Some(87));

    // A client cannot address a second player's local slot to steal an item.
    alice.send(&pickup(2, wire_item)).await;
    assert_eq!(
        &alice.game_reply(packet_id::ITEM_TRANSACTION).await.payload[..],
        &[9, 0]
    );

    // Both clients use local slot zero, even when their online IDs differ.
    let take_a = pickup(0, wire_item);
    let take_b = pickup(0, wire_item);
    tokio::join!(alice.send(&take_a), bob.send(&take_b));
    let (owner_a, owner_b) = tokio::join!(
        pickup_result(&mut alice, a, wire_item),
        pickup_result(&mut bob, b, wire_item)
    );
    assert_eq!(owner_a, owner_b);
    assert!(owner_a == a || owner_a == b);
    alice.send(&pickup(0, wire_item + 1)).await;
    assert_eq!(
        &alice
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await
            .payload[..],
        &[9, 0]
    );
    let (summary, dir) = server.shutdown_and_save().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
    assert!(summary.stats.unknown_packet_ids.is_empty());
    let assert_saved = || {
        let saved = store.load().unwrap().unwrap().world;
        assert!(saved.door_state(DOOR).unwrap().is_open);
        assert_eq!(saved.door_state(DOOR).unwrap().revision, 1);
        assert_eq!(saved.door_state(locked).unwrap().revision, 0);
        assert!(saved.items_in_container(chest).is_empty());
        for (name, id) in [("alice", a), ("bob", b)] {
            let profile = saved.profile(name).unwrap();
            assert_eq!(profile.inventory_items.contains(&item), owner_a == id);
            assert_eq!(profile.inventory_items.len(), usize::from(owner_a == id));
        }
    };
    assert_saved();
    let server = TestServer::start_in(config(), dir).await;
    let mut bob = server.connect().await;
    let mut alice = server.connect().await;
    let b2 = bob.enter_world("bob", 10695.5, 1).await;
    let a2 = alice.enter_world("alice", 10696.5, 1).await;
    let (winner, new_id) = if owner_a == a {
        (&mut alice, a2)
    } else {
        (&mut bob, b2)
    };
    let inventory = winner.items(ContainerId::PlayerInventory(new_id)).await;
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].item_id, wire_item);
    for client in [&mut alice, &mut bob] {
        client.expect_open_door(DOOR.square, 1).await;
    }
    tokio::join!(
        alice.expect_remote("bob", b2),
        bob.expect_remote("alice", a2)
    );
    let query = ChunkObjectStateRequest {
        chunks: vec![DOOR.square.chunk_coord(), locked.square.chunk_coord()],
    };
    alice.send(&query.encode().unwrap().encode()).await;
    let door = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&door.payload).unwrap().is_open);
    let lock = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&lock.payload).unwrap().locked);
    // Drop the recovered item, then pick it up as the other player.
    let (winner, other, other_id) = if owner_a == a {
        (&mut alice, &mut bob, b2)
    } else {
        (&mut bob, &mut alice, a2)
    };
    let floor = ContainerId::floor(DOOR.square);
    let inventory = ContainerId::PlayerInventory(0);
    transfer_success(
        winner,
        Some(other),
        inventory.clone(),
        floor.clone(),
        wire_item,
    )
    .await;
    other.request_items(floor.clone()).await;
    let map_item = other
        .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
        .await;
    let decoded_ground = AddItemToMapPacket::decode(&map_item.payload).unwrap();
    assert_eq!(decoded_ground.item_id(), Some(wire_item));
    assert_eq!(decoded_ground.square, DOOR.square);
    let pickup = transfer_success(
        other,
        Some(winner),
        ContainerId::WorldObject {
            square: DOOR.square,
            world_item_id: wire_item,
        },
        inventory,
        -1,
    )
    .await;
    winner.send(&pickup.encode().unwrap().encode()).await;
    let reject = winner
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&reject.payload[..], &[10, 0]);
    let (summary, _dir) = server.shutdown_and_save().await;
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.door_state(DOOR).unwrap().is_open);
    assert!(
        saved
            .items_in_container(ContainerKey::GroundSquare(DOOR.square))
            .is_empty()
    );
    for (name, id) in [("alice", a2), ("bob", b2)] {
        assert_eq!(
            saved.profile(name).unwrap().inventory_items.contains(&item),
            other_id == id
        );
    }
}

async fn transfer_success(
    actor: &mut Client,
    mut observer: Option<&mut Client>,
    source: ContainerId,
    destination: ContainerId,
    item_id: i32,
) -> ItemTransactionPacket {
    let to_ground = matches!(destination, ContainerId::Floor { .. });
    let from_ground = matches!(
        source,
        ContainerId::Floor { .. } | ContainerId::WorldObject { .. }
    );
    let request = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 10,
        player_id: 0,
        item_id,
        source,
        destination,
    });
    actor.send(&request.encode().unwrap().encode()).await;
    let accept = actor
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&accept.payload[..2], &[10, 2]);
    if to_ground {
        let rem = actor
            .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
        if let Some(other) = &mut observer {
            assert_eq!(
                rem,
                other
                    .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
                    .await
            );
        }
        let add_map = actor
            .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await;
        AddItemToMapPacket::decode(&add_map.payload).unwrap();
        if let Some(other) = &mut observer {
            assert_eq!(
                add_map,
                other
                    .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
                    .await
            );
        }
    } else if from_ground {
        let rem_sq = actor
            .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await;
        RemoveItemFromSquarePacket::decode(&rem_sq.payload).unwrap();
        if let Some(other) = &mut observer {
            assert_eq!(
                rem_sq,
                other
                    .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
                    .await
            );
        }
        let _add = actor
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
    } else {
        for id in [
            packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER,
            packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER,
        ] {
            let reply = actor.game_reply_skip_heartbeat(id).await;
            if let Some(other) = &mut observer {
                assert_eq!(reply, other.game_reply_skip_heartbeat(id).await);
            }
        }
    }
    let done = actor
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&done.payload[..2], &[10, 3]);
    request
}

struct SpawnChunk;

impl ChunkProvider for SpawnChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        if coord != SPAWN.chunk_coord() {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let door = |north, obj_index| ExtractedDoor {
            square: SPAWN,
            obj_index,
            north,
            sprite_name: "test_door".into(),
            double_door_index: None,
            garage_door_index: None,
        };
        let chest = |square| ExtractedContainer {
            square,
            obj_index: 3,
            index: 1,
            container_type: "crate".into(),
            sprite_name: "test_crate".into(),
        };
        Some(LoadedChunk {
            wire_bytes: self.get_chunk_wire_bytes(coord)?,
            doors: vec![door(false, 128), door(true, 6)],
            containers: vec![
                chest(SquareCoord { x: 10694, ..SPAWN }),
                chest(SquareCoord { z: 1, ..SPAWN }),
                chest(SPAWN),
            ],
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts: HashMap::new(),
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }
}

async fn enter_spawn_world(
    dir: common::TestDir,
    bind_addr: SocketAddr,
) -> (TestServer, Client, i16) {
    let mut server = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    server.set_chunk_provider(SpawnChunk);
    let server = TestServer::launch(server, dir);
    let mut client = server.connect().await;
    let player = client.enter_world("alice", 10695.5, 1).await;
    (server, client, player)
}

#[tokio::test]
async fn spawn_chunk_loot_and_world_state_survive_udp_restarts() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let (server, mut client, player) = enter_spawn_world(dir, LOCAL.parse().unwrap()).await;
    let addr = server.addr;
    let chest = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 1,
    };
    let floor = ContainerId::floor(SPAWN);
    let starter = client.items(chest.clone()).await;
    assert_eq!(starter.len(), 2);
    assert_eq!((starter[0].item_id, starter[1].item_id), (1, 2));
    assert!(starter.iter().all(|item| item.stack_ids.is_empty()));
    let (axe, _bandage) = starter.split_at(1);
    // Stock sends the complete grid immediately after PlayerConnect. A second
    // additive inventory update here triggers "Dupe item ID" for both items.
    let center = SPAWN.chunk_coord();
    let full = ChunkObjectStateRequest {
        chunks: (-6..=6)
            .flat_map(|x| {
                (-6..=6).map(move |y| ChunkCoord {
                    x: center.x + x,
                    y: center.y + y,
                })
            })
            .collect(),
    };
    client.send(&full.encode().unwrap().encode()).await;
    // Cancel a batch that was already sent, while moving across a chunk edge.
    client.send(&[134, 0, 42, 0, 0, 0, 1, 0, 0, 0, 0]).await;
    client.send(&[134, 0, 187]).await;
    client.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    client.request_items(chest.clone()).await;
    assert_eq!(client.items(chest.clone()).await, starter);

    let wait = b"\x86\0\x7a\x06\x01\0\0\0\x14ISWaitWhileGettingUp\0\0\0\0\0\x01\x01\0\x09character\x08\0\0\0";
    client.send(wait).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[6, 2]);
    assert_eq!(&accept.payload[4..], &(-1i64).to_be_bytes());
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[6, 3]);

    let open = NetTimedActionPacket {
        transaction_id: 7,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: player,
            square: SPAWN,
            object_index: 6,
        },
    };
    client.send(&open.encode().unwrap().encode()).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    client.expect_open_door(SPAWN, 6).await;
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);
    transfer_success(&mut client, None, chest.clone(), floor.clone(), 2).await;

    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    let key = |north| DoorKey {
        square: SPAWN,
        north,
    };
    let door = saved.door_state(key(true)).unwrap();
    assert!(door.is_open);
    assert_eq!((door.object_index, door.revision), (6, 1));
    assert!(saved.door_state(key(false)).is_none());
    assert_eq!(saved.get_item(ItemId(2)).unwrap().full_type, "Base.Bandage");
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 1]),
    };
    let remaining = saved.items_in_container(chest_key);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, ItemId(1));
    assert_eq!(remaining[0].full_type, "Base.Axe");

    let (server, mut client, _) = enter_spawn_world(dir, addr).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let ground_sync =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync.item_id(), Some(2));
    assert_eq!(ground_sync.square, SPAWN);
    let query = ChunkObjectStateRequest {
        chunks: vec![SPAWN.chunk_coord()],
    };
    client.send(&query.encode().unwrap().encode()).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let ground_sync2 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync2.item_id(), Some(2));
    client.request_items(chest.clone()).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let take = transfer_success(
        &mut client,
        None,
        chest.clone(),
        ContainerId::PlayerInventory(0),
        1,
    )
    .await;
    client.send(&take.encode().unwrap().encode()).await;
    let rejected = client.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&rejected.payload[..], &[10, 0]);
    // Stock echoes a two-byte cancellation after Reject.
    client.send(&rejected.encode()).await;

    // Reloading an occupied chunk must not refill its emptied container.
    client.stream_chunks(1).await;
    client.expect_open_door(SPAWN, 6).await;
    let ground_sync3 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync3.item_id(), Some(2));
    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;

    let (server, mut client, player) = enter_spawn_world(dir, addr).await;
    assert_eq!(
        client.items(ContainerId::PlayerInventory(player)).await,
        axe
    );
    client.expect_open_door(SPAWN, 6).await;
    let ground_sync4 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync4.item_id(), Some(2));
    client.request_items(chest).await;
    client.request_items(floor).await;
    let ground_sync5 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync5.item_id(), Some(2));
    let (_, _dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.items_in_container(chest_key).is_empty());
    assert_eq!(
        saved.profile("alice").unwrap().inventory_items,
        [ItemId(1)].into()
    );
    assert_eq!(
        saved.get_item(ItemId(2)).unwrap().location,
        ContainerKey::GroundSquare(SPAWN)
    );
    assert!(saved.get_item(ItemId(3)).is_none());
}

#[test]
fn transport_limits_leave_headroom_and_saturate() {
    let mut config = ServerConfig {
        max_players: 2,
        max_packets_per_sec: 5,
        ..ServerConfig::default()
    };
    let transport = build_raknet_config(&config);
    assert_eq!(transport.max_connections, 6);
    assert_eq!(transport.max_packets_per_sec_per_peer, 10);
    config.max_packets_per_sec = u32::MAX;
    assert_eq!(
        build_raknet_config(&config).max_packets_per_sec_per_peer,
        u32::MAX
    );
}

#[tokio::test]
async fn bind_reports_invalid_config_and_occupied_socket() {
    let dir = common::TestDir::new();
    let socket = UdpSocket::bind(LOCAL).await.unwrap();
    let bind_addr = socket.local_addr().unwrap();
    let invalid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        max_players: 0,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(invalid).await,
        Err(ServerError::Config(_))
    ));
    let valid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(valid).await,
        Err(ServerError::Transport(_))
    ));
}

#[tokio::test]
async fn two_udp_clients_handshake_exchange_and_reconnect() {
    let server = TestServer::start(ServerConfig {
        max_players: 4,
        tick_rate_hz: 100,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    for client in [&mut a, &mut b] {
        client.send(&game(SMALL, 8).encode()).await;
        client.send(&game(LARGE, 3000).encode()).await;
        client.wait_ack().await;
    }
    for client in [&mut a, &mut b] {
        client
            .send_control(Control::DisconnectionNotification)
            .await;
        client.wait_ack().await;
    }
    let mut reconnected = Client::handshake(a.socket, a.server_addr).await;
    reconnected.ping().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let summary = server.stop().await;
    reconnected.expect_disconnect().await;
    assert_eq!(summary.stats.admitted_peers, 3);
    assert_eq!(summary.stats.rejected_peers, 0);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    assert_eq!(
        summary.stats.unknown_packet_ids,
        [(SMALL, 2), (LARGE, 2)].into()
    );
    assert!(summary.stats.ticks_executed > 0);
    assert_eq!(summary.final_tick.0, summary.stats.ticks_executed);
}

#[tokio::test]
async fn udp_max_players_rejects_third_client() {
    let server = TestServer::start(ServerConfig {
        max_players: 2,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    let mut excess = server.connect().await;
    let denied = excess.game_reply(PacketId(102)).await;
    assert_eq!(denied.reader().read_pz_string_i16().unwrap(), "ServerFull");
    excess.expect_disconnect().await;
    a.ping().await;
    b.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 2);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    a.expect_disconnect().await;
    b.expect_disconnect().await;
}

#[tokio::test]
async fn udp_rate_limited_flooder_disconnected_healthy_peer_survives() {
    let server = TestServer::start(ServerConfig {
        max_packets_per_sec: 5,
        rate_limit_burst: 3,
        rate_limit_disconnect_strikes: 3,
        ..ServerConfig::default()
    })
    .await;
    let mut healthy = server.connect().await;
    let mut flooder = server.connect().await;
    // Batch frames so the engine hits its strike limit below the UDP datagram cap.
    let flood_id = PacketId(0xfe03);
    let frame = EncapsulatedFrame {
        reliability: WireReliability::Unreliable,
        reliable_index: None,
        sequencing_index: None,
        ordering_index: None,
        ordering_channel: None,
        split: None,
        payload: game(flood_id, 8).encode(),
    };
    flooder.datagram(vec![frame; 12]).await;
    let kicked = flooder.game_reply(PacketId(115)).await;
    assert_eq!(
        kicked.reader().read_pz_string_i16().unwrap(),
        "UI_Policy_Kick"
    );
    flooder.expect_disconnect().await;
    healthy.send(&game(SMALL, 8).encode()).await;
    healthy.wait_ack().await;
    healthy.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 3);
    assert_eq!(summary.stats.unknown_packet_ids[&flood_id], 3);
    assert_eq!(summary.stats.unknown_packet_ids[&SMALL], 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    healthy.expect_disconnect().await;
}

#[tokio::test]
async fn udp_graceful_shutdown_disconnects_active_clients() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    client.expect_disconnect().await;
}

struct MultiClassLootChunk {
    fridge_square: SquareCoord,
}

impl ChunkProvider for MultiClassLootChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        let center = SPAWN.chunk_coord();
        let neighbor = ChunkCoord {
            x: center.x + 1,
            y: center.y,
        };
        if coord != center && coord != neighbor {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let wire_bytes = self.get_chunk_wire_bytes(coord)?;
        let center = SPAWN.chunk_coord();
        if coord == center {
            return Some(LoadedChunk {
                wire_bytes,
                doors: Vec::new(),
                containers: vec![ExtractedContainer {
                    square: SPAWN,
                    obj_index: 3,
                    index: 0,
                    container_type: "counter".into(),
                    sprite_name: "test_counter".into(),
                }],
                windows: Vec::new(),
                stoves: Vec::new(),
                light_switches: Vec::new(),
                square_object_counts: HashMap::new(),
                rooms: vec![ExtractedRoom {
                    room_id: 1,
                    name: "kitchen".into(),
                    z: 0,
                    square_count: 16,
                }],
                square_rooms: HashMap::new(),
            });
        }
        Some(LoadedChunk {
            wire_bytes,
            doors: Vec::new(),
            containers: vec![ExtractedContainer {
                square: self.fridge_square,
                obj_index: 2,
                index: 0,
                container_type: "fridge".into(),
                sprite_name: "test_fridge".into(),
            }],
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts: HashMap::new(),
            rooms: vec![ExtractedRoom {
                room_id: 2,
                name: "kitchen".into(),
                z: 0,
                square_count: 20,
            }],
            square_rooms: HashMap::new(),
        })
    }
}

fn synthetic_kitchen_loot_tables() -> LootTables {
    let mut tables = LootTables::default();
    tables.procedural.insert(
        "KitchenFridge".into(),
        ProceduralTable {
            name: "KitchenFridge".into(),
            rolls: 2,
            items: vec![LootEntry {
                item_type: "Base.Apple".into(),
                weight: 100.0,
            }],
        },
    );
    tables.rooms.insert(
        ("kitchen".into(), "fridge".into()),
        RoomContainerLoot {
            room: "kitchen".into(),
            container: "fridge".into(),
            procedural_lists: vec![("KitchenFridge".into(), 100.0)],
            direct_rolls: 0,
            direct_items: Vec::new(),
        },
    );
    tables
}

async fn request_two_chunks(client: &mut Client, first: ChunkCoord, second: ChunkCoord) {
    let mut batch = PacketWriter::new();
    batch.write_bytes(&[134, 0, 41]);
    batch.write_i32_be(2);
    for (req_id, coord) in [(0, first), (1, second)] {
        batch.write_i32_be(req_id);
        batch.write_i32_be(coord.x);
        batch.write_i32_be(coord.y);
        batch.write_i64_be(0);
    }
    client.send(batch.as_slice()).await;
    client.receive_chunks(2).await;
}

async fn race_ground_pickup(client: &mut Client, own: i16, item: i32) -> Option<i16> {
    let first = client
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(first.payload[0], 11);
    let accepted = first.payload[1] == 2;
    if !accepted {
        assert_eq!(&first.payload[..], &[11, 0]);
    }
    let rem_sq = client
        .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
        .await;
    RemoveItemFromSquarePacket::decode(&rem_sq.payload).unwrap();
    if accepted {
        let add = client
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
        assert_eq!(add.payload[0], 7);
        let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
        assert_eq!(owner, own);
        assert_eq!(&add.payload[16..20], &item.to_be_bytes());
        let done = client
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await;
        assert_eq!(&done.payload[..2], &[11, 3]);
        Some(owner)
    } else {
        None
    }
}

#[tokio::test]
async fn multi_class_loot_transfer_race_and_restart_no_reseed_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let center = SPAWN.chunk_coord();
    let neighbor = ChunkCoord {
        x: center.x + 1,
        y: center.y,
    };
    let fridge_square = SquareCoord {
        x: neighbor.x * 8 + 2,
        y: neighbor.y * 8 + 2,
        z: 0,
    };
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 0]),
    };
    let fridge_key = ContainerKey::WorldContainer {
        square: fridge_square,
        index: u16::from_le_bytes([2, 0]),
    };

    // Pre-seed the spawn counter with 6 distinct item classes and mark only the spawn chunk seeded.
    // The neighbor chunk remains unseeded so BoundServer rolls real LootTables into its fridge live!
    let mut initial = WorldState::default();
    let food_id = initial.mint_item("Base.Apple", 100, chest_key).unwrap();
    let weapon_id = initial.mint_item("Base.Axe", 100, chest_key).unwrap();
    let lit_id = initial.mint_item("Base.Book", 100, chest_key).unwrap();
    let cloth_id = initial
        .mint_item("Base.Trousers_Denim", 100, chest_key)
        .unwrap();
    let drain_id = initial
        .mint_item("Base.WaterBottle", 100, chest_key)
        .unwrap();
    let bag_id = initial
        .mint_item("Base.Bag_DuffelBag", 100, chest_key)
        .unwrap();
    initial.mark_loot_chunk_seeded(center);
    store.save(&initial, "barricade").unwrap();

    let spawn_bound = |save_dir: std::path::PathBuf| async move {
        let mut server = BoundServer::bind(ServerConfig {
            save_dir,
            bind_addr: LOCAL.parse().unwrap(),
            strict_unknown_packets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        server.set_chunk_provider(MultiClassLootChunk { fridge_square });
        server.set_loot_tables(Some(synthetic_kitchen_loot_tables()));
        server
    };

    let bound = spawn_bound(dir.0.clone()).await;
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    // Enter world while streaming both `center` (6 multi-class items) and `neighbor` (live fridge loot).
    alice.phase_one("alice", true).await;
    request_two_chunks(&mut alice, center, neighbor).await;
    // Finish alice's spawn & connect.
    let mut create_alice = PacketWriter::new();
    create_alice.write_bytes(&[134, 0, 5, 0]);
    create_alice.write_pz_string_i16("Muldraugh, KY").unwrap();
    create_alice.write_i32_be(1);
    for field in ["alice", "Test", "Kate"] {
        create_alice.write_pz_string_i16(field).unwrap();
    }
    create_alice.write_i32_be(1);
    create_alice.write_pz_string_i16("base:unemployed").unwrap();
    create_alice.write_i32_be(0);
    create_alice.write_i32_be(0);
    create_alice.write_pz_string_i16("VoiceFemale").unwrap();
    create_alice.write_f32_be(0.0);
    create_alice.write_i32_be(0);
    create_alice.write_i16_be(2);
    for (slot, item, texture) in [
        ("base:belt", "Belt2", "Item_Belt"),
        ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
    ] {
        for field in [slot, item, texture] {
            create_alice.write_pz_string_i16(field).unwrap();
        }
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
        create_alice.write_i32_be(0);
        create_alice.write_i32_be(-1);
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
    }
    create_alice.write_bytes(&[0; 11]);
    create_alice.write_i16_be(0);
    alice.send(create_alice.as_slice()).await;
    alice.game_reply(packet_id::CREATE_PLAYER).await;
    alice.game_reply(packet_id::SERVER_MAP).await;
    alice.game_reply(packet_id::META_DATA).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice.finish_loading().await;
    alice.send(&[134, 0, 6, 0, 13]).await;
    alice.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice.game_reply(PacketId(270)).await;
        alice.game_reply(PacketId(275)).await;
    }
    alice.game_reply(PacketId(277)).await;
    let local_a = alice.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a = i16::from_be_bytes(local_a.payload[3..5].try_into().unwrap());
    alice.game_reply(packet_id::PLAYER_ROLE).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;

    let chest_cid = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 0,
    };
    let fridge_cid = ContainerId::ObjectContainer {
        square: fridge_square,
        object_index: 2,
        container_index: 0,
    };

    // Initial sync delivers chest (6 items) and neighbor fridge (2 rolled apples) in sorted ContainerKey order.
    let initial_chest = alice.items(chest_cid.clone()).await;
    assert_eq!(initial_chest.len(), 6);
    let initial_fridge = alice.items(fridge_cid.clone()).await;
    assert_eq!(initial_fridge.len(), 2);
    let fridge_item_ids: Vec<i32> = initial_fridge.iter().map(|i| i.item_id).collect();

    // Connect bob so both players observe transfers and race for dropped Food.
    let b = bob.enter_world("bob", 10695.5, 1).await;
    assert_eq!(bob.items(chest_cid.clone()).await.len(), 6);
    assert_eq!(bob.items(fridge_cid.clone()).await.len(), 2);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Verify explicit 0x0086 RequestItemsForContainer returns all 6 multi-class items cleanly.
    alice.request_items(chest_cid.clone()).await;
    let fetched = alice.items(chest_cid.clone()).await;
    assert_eq!(fetched.len(), 6);
    let fetched_ids: Vec<i32> = fetched.iter().map(|i| i.item_id).collect();
    assert_eq!(
        fetched_ids,
        vec![
            food_id.0 as i32,
            weapon_id.0 as i32,
            lit_id.0 as i32,
            cloth_id.0 as i32,
            drain_id.0 as i32,
            bag_id.0 as i32,
        ]
    );

    // Alice takes Food (Apple) and Literature (Book) into inventory, and empties the neighbor fridge.
    let inv = ContainerId::PlayerInventory(0);
    transfer_success(
        &mut alice,
        Some(&mut bob),
        chest_cid.clone(),
        inv.clone(),
        food_id.0 as i32,
    )
    .await;
    transfer_success(
        &mut alice,
        Some(&mut bob),
        chest_cid.clone(),
        inv.clone(),
        lit_id.0 as i32,
    )
    .await;
    for &fid in &fridge_item_ids {
        transfer_success(
            &mut alice,
            Some(&mut bob),
            fridge_cid.clone(),
            inv.clone(),
            fid,
        )
        .await;
    }

    // Alice drops Food on ground (0x09), then Alice and Bob race to pick it up via WorldObject (0x02) sentinel!
    let ground = ContainerId::floor(SPAWN);
    transfer_success(
        &mut alice,
        Some(&mut bob),
        inv.clone(),
        ground,
        food_id.0 as i32,
    )
    .await;

    let grab = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 11,
        player_id: 0,
        item_id: -1,
        source: ContainerId::WorldObject {
            square: SPAWN,
            world_item_id: food_id.0 as i32,
        },
        destination: inv,
    })
    .encode()
    .unwrap()
    .encode();
    tokio::join!(alice.send(&grab), bob.send(&grab));
    let (owner_a, owner_b) = tokio::join!(
        race_ground_pickup(&mut alice, a, food_id.0 as i32),
        race_ground_pickup(&mut bob, b, food_id.0 as i32)
    );
    let winner_id = match (owner_a, owner_b) {
        (Some(id), None) | (None, Some(id)) => id,
        other => panic!("expected exactly one ground pickup winner, got {other:?}"),
    };
    assert!(winner_id == a || winner_id == b);

    // Shutdown cleanly and verify world.barricadedb v4 persisted both seeded chunks and exact ownership.
    let (_, dir) = server.shutdown_and_save().await;
    let saved_before_restart = store.load().unwrap().unwrap().world;
    assert!(saved_before_restart.is_loot_chunk_seeded(center));
    assert!(saved_before_restart.is_loot_chunk_seeded(neighbor));
    assert!(
        saved_before_restart
            .items_in_container(fridge_key)
            .is_empty()
    );
    assert_eq!(saved_before_restart.items_in_container(chest_key).len(), 4);

    // Restart BoundServer against the SAME save_dir and SAME LootTables -> ZERO re-seeding!
    let bound2 = spawn_bound(dir.0.clone()).await;
    let server2 = TestServer::launch(bound2, dir);
    let mut alice2 = server2.connect().await;
    assert!(alice2.phase_one("alice", true).await.is_some());
    request_two_chunks(&mut alice2, center, neighbor).await;
    alice2.finish_loading().await;
    alice2.send(&[134, 0, 6, 0, 13]).await;
    alice2.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice2.game_reply(PacketId(270)).await;
        alice2.game_reply(PacketId(275)).await;
    }
    alice2.game_reply(PacketId(277)).await;
    let local_a2 = alice2.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a2 = i16::from_be_bytes(local_a2.payload[3..5].try_into().unwrap());
    alice2.game_reply(packet_id::PLAYER_ROLE).await;
    alice2.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice2.game_reply(packet_id::PLAYER_STATS).await;

    // Restored inventory arrives first, then the remaining 4 items in chest (fridge is NOT sent because empty!).
    let restored_inv = alice2.items(ContainerId::PlayerInventory(a2)).await;
    let expected_alice_items = if winner_id == a { 4 } else { 3 }; // Book + 2 fridge apples (+ Apple if alice won)
    assert_eq!(restored_inv.len(), expected_alice_items);
    let restored_chest = alice2.items(chest_cid.clone()).await;
    assert_eq!(restored_chest.len(), 4);

    // Explicit 0x0086 on emptied fridge must NOT produce any items, and 0x0086 on chest returns the 4 remaining items.
    alice2.request_items(fridge_cid).await;
    alice2.request_items(chest_cid.clone()).await;
    assert_eq!(alice2.items(chest_cid).await.len(), 4);

    let (_, _dir) = server2.shutdown_and_save().await;
    let final_world = store.load().unwrap().unwrap().world;
    assert!(final_world.is_loot_chunk_seeded(center));
    assert!(final_world.is_loot_chunk_seeded(neighbor));
    assert!(final_world.items_in_container(fridge_key).is_empty());
    assert_eq!(final_world.items_in_container(chest_key).len(), 4);

    // Verify every single item ID (1..=8) exists exactly once across chest + alice + bob.
    let mut seen = std::collections::BTreeSet::new();
    for item in final_world.items_in_container(chest_key) {
        assert!(seen.insert(item.id));
    }
    for name in ["alice", "bob"] {
        for &id in &final_world.profile(name).unwrap().inventory_items {
            assert!(seen.insert(id), "duplicate item {id:?}");
        }
    }
    assert_eq!(seen.len(), 8);
    assert!(final_world.get_item(ItemId(9)).is_none());
}

#[tokio::test]
async fn player_timeout_0069_fifo_online_id_and_server_quit_006c_over_udp() {
    let server = TestServer::start(ServerConfig {
        max_players: 8,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await;

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_ne!(a, b);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // A peer that disconnects pre-spawn MUST NOT broadcast 0x0069 PlayerTimeout.
    let mut pre_spawn = server.connect().await;
    pre_spawn.phase_one("prespawn", true).await;
    pre_spawn
        .send_control(Control::DisconnectionNotification)
        .await;
    pre_spawn.wait_ack().await;

    // Alice disconnects while InWorld -> Bob receives exact 5-byte 0x0069 stamped with Alice's OnlineId.
    alice.send_control(Control::DisconnectionNotification).await;
    alice.wait_ack().await;
    let timeout_pkt = bob.game_reply(packet_id::PLAYER_TIMEOUT).await;
    let framed = timeout_pkt.encode();
    assert_eq!(
        framed.len(),
        5,
        "0x0069 PlayerTimeout must be exact 5 bytes"
    );
    assert_eq!(&framed[..3], &[0x86, 0x00, 0x69]);
    assert_eq!(
        PlayerTimeoutPacket::decode(&timeout_pkt.payload).unwrap(),
        PlayerTimeoutPacket {
            online_id: OnlineId(a),
        }
    );

    // Alice reconnects -> FIFO queue allocates the next fresh OnlineId instead of immediately reusing `a`.
    let mut alice2 = server.connect().await;
    let a2 = alice2.enter_world("alice", 10695.5, 1).await;
    assert_ne!(
        a2, a,
        "FIFO recycling must not immediately collide with departing OnlineId"
    );
    assert_ne!(a2, b);
    tokio::join!(
        alice2.expect_remote("bob", b),
        bob.expect_remote("alice", a2)
    );

    // Graceful server shutdown sends exact 3-byte 0x006C ServerQuit to remaining InWorld peers.
    let (_summary, _dir) = server.shutdown_and_save().await;
    tokio::join!(
        bob.expect_server_quit_and_disconnect(),
        alice2.expect_server_quit_and_disconnect()
    );
}

#[tokio::test]
async fn stationary_player_2s_heartbeat_rebroadcasts_000d_over_udp() {
    let server = TestServer::start(ServerConfig {
        max_players: 4,
        tick_rate_hz: 20,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await;

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Alice sends one movement update, then remains completely silent.
    let mut update = PacketWriter::new();
    update.write_bytes(&[134, 0, 13, 0, 0, 0]);
    for v in [10696.5, 9383.5, 0.0, 0.5, 0.0, 0.0] {
        update.write_f32_be(v);
    }
    update.write_bytes(&[0, 64, 0, 1, 0]);
    update.write_f32_be(0.01);
    update.write_bytes(&[0, 255, 255]);
    alice.send(update.as_slice()).await;

    let first = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&first.payload[..2], &a.to_be_bytes());
    let quiet_since = Instant::now();

    // Wait up to 4.5s (well inside stock client's 5s timeoutRemotePlayers cutoff) for keepalive 0x000D.
    let heartbeat = timeout(
        Duration::from_millis(4_500),
        bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE),
    )
    .await
    .expect("observer must receive silent-player 0x000D heartbeat before 5s cutoff");
    let elapsed = quiet_since.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1_800),
        "heartbeat fired too early: {elapsed:?}"
    );
    let decoded = PlayerUpdateReliable::decode(&heartbeat.payload).unwrap();
    assert_eq!(decoded.player_slot, a);
    assert_eq!(decoded.pos.x, 10696.5);
    assert_eq!(decoded.pos.y, 9383.5);
    assert_eq!(decoded.pos.z, 0);

    // Bob never sent movement after PlayerConnect, so Alice also receives Bob's stationary keepalive!
    let bob_heartbeat = timeout(
        Duration::from_millis(4_500),
        alice.game_reply(packet_id::PLAYER_UPDATE_RELIABLE),
    )
    .await
    .expect("alice must receive bob's stationary 0x000D heartbeat");
    assert_eq!(
        PlayerUpdateReliable::decode(&bob_heartbeat.payload)
            .unwrap()
            .player_slot,
        b
    );

    let (_summary, _dir) = server.shutdown_and_save().await;
    tokio::join!(
        alice.expect_server_quit_and_disconnect(),
        bob.expect_server_quit_and_disconnect()
    );
}

fn parse_wire_world_dict(details: &[u8]) -> (i16, BTreeMap<String, (i16, u8)>) {
    let wd_start = details
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut r = PacketReader::new(&details[wd_start..]);
    let dict_len = r.read_u32_be().unwrap() as usize;
    assert_eq!(dict_len, r.remaining());
    assert_eq!(r.read_i32_be().unwrap(), 1);
    let next_info_id = r.read_i16_be().unwrap();
    assert_eq!(r.read_u8().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
    let count = r.read_i32_be().unwrap() as usize;
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let id = r.read_i16_be().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0);
        let short = r.read_pz_string_i16().unwrap();
        let flags = r.read_u8().unwrap();
        out.insert(format!("Base.{short}"), (id, flags));
    }
    (next_info_id, out)
}

#[tokio::test]
async fn world_dictionary_v4_persists_ids_across_mod_changes_and_legacy_v3_upgrade() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);

    // 1. Seed a v4 world with initial catalog (Base.Axe, Base.Bandage, Base.LegacyWidget).
    let mut cat1 = ItemCatalog::new();
    cat1.ingest_script_str(
        r#"
module Base {
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
    item LegacyWidget { ItemType = base:normal, Weight = 0.5, }
}
"#,
    )
    .unwrap();
    let mut world = WorldState::default();
    world
        .reconcile_world_dictionary(cat1.stock_42_23_order())
        .unwrap();
    let axe_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap()
        .id;
    let legacy_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.LegacyWidget")
        .unwrap()
        .id;
    store.save(&world, "barricade").unwrap();

    // 2. Simulate restart after mod update: add alphabetically-earlier "Base.AAA_ModItem",
    // remove "Base.LegacyWidget" -> Base.Axe ID must NOT shift, LegacyWidget stays tombstoned (0x08).
    let mut cat2 = ItemCatalog::new();
    cat2.ingest_script_str(
        r#"
module Base {
    item AAA_ModItem { ItemType = base:normal, Weight = 0.2, }
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
}
"#,
    )
    .unwrap();
    let mut reloaded = store.load().unwrap().unwrap().world;
    assert!(
        reloaded
            .reconcile_world_dictionary(cat2.stock_42_23_order())
            .unwrap()
    );
    store.save(&reloaded, "barricade").unwrap();

    let persisted = store.load().unwrap().unwrap().world;
    let factory = ItemFactory::from_catalog_and_world_dict(
        cat2,
        persisted.world_dict(),
        persisted.next_dict_info_id(),
    )
    .unwrap();
    assert_eq!(factory.registry_id("Base.Axe"), Some(axe_id));
    assert_eq!(factory.registry_id("Base.AAA_ModItem"), Some(3));
    assert_eq!(
        factory.registry_id("Base.LegacyWidget"),
        None,
        "tombstoned removed item must not resolve as active"
    );

    // Confirm wire 0x002B/0 preserves exact IDs + tombstone flag 0x08!
    let wire_details = connection_details_with_dictionary(
        8,
        factory.next_dict_info_id(),
        factory.wire_dict_entries().unwrap(),
    )
    .unwrap();
    let (wire_next, wire_map) = parse_wire_world_dict(&wire_details);
    assert_eq!(wire_next, 4);
    assert_eq!(wire_map["Base.Axe"], (axe_id, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(wire_map["Base.AAA_ModItem"], (3, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(
        wire_map["Base.LegacyWidget"],
        (legacy_id, WORLD_DICT_FLAG_VANILLA | WORLD_DICT_FLAG_REMOVED)
    );

    // 3. Verify live BoundServer persists v4 WorldDictionary on shutdown and serves identical IDs on restart.
    let dir2 = common::TestDir::new();
    let store2 = WorldStore::new(&dir2.0);
    let server1 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c1 = server1.connect().await;
    c1.begin_login("alice", true).await;
    for _ in 0..4 {
        c1.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details1 = c1.receive_resource(DataSection::ConnectionDetails).await;
    let (next1, map1) = parse_wire_world_dict(&details1);
    assert!(map1.contains_key("Base.Axe"));
    let (_summary, dir2) = server1.shutdown_and_save().await;

    let saved_v4 = store2.load().unwrap().unwrap().world;
    assert_eq!(saved_v4.next_dict_info_id(), next1);
    assert_eq!(saved_v4.world_dict().len(), map1.len());

    let server2 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c2 = server2.connect().await;
    c2.begin_login("alice", true).await;
    for _ in 0..4 {
        c2.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details2 = c2.receive_resource(DataSection::ConnectionDetails).await;
    let (next2, map2) = parse_wire_world_dict(&details2);
    assert_eq!(next2, next1);
    assert_eq!(map2, map1);
    let (_summary, _dir2) = server2.shutdown_and_save().await;
}

#[tokio::test]
async fn timed_transfer_anti_dupe_and_mid_animation_cancel_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let chest = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 0]),
    };
    let mut seed = WorldState::default();
    let axe_id = seed.mint_item("Base.Axe", 100, chest).unwrap().0 as i32;
    let book_id = seed.mint_item("Base.Book", 100, chest).unwrap().0 as i32;
    store.save(&seed, "barricade").unwrap();

    let server = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir,
    )
    .await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    let chest_cid = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 0,
    };
    assert_eq!(alice.items(chest_cid.clone()).await.len(), 2);
    assert_eq!(bob.items(chest_cid.clone()).await.len(), 2);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let inv = ContainerId::PlayerInventory(0);
    let grab_axe = |tx_id| {
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx_id,
            player_id: 0,
            item_id: axe_id,
            source: chest_cid.clone(),
            destination: inv.clone(),
        })
        .encode()
        .unwrap()
        .encode()
    };

    // 1. Alice starts picking up Base.Axe -> receives Accept with duration_ms > 0 (NOT instant Done!).
    let started = Instant::now();
    alice.send(&grab_axe(21)).await;
    let accept_frame = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    let ItemTransactionPacket::Accept { duration_ms, .. } =
        ItemTransactionPacket::decode(&accept_frame.payload).unwrap()
    else {
        panic!("expected Accept");
    };
    assert!(
        duration_ms >= 150,
        "expected realistic positive pickup duration, got {duration_ms}ms"
    );

    // 2. While Alice's timer is running, Bob tries to grab the SAME Axe -> immediate Reject!
    bob.send(&grab_axe(22)).await;
    let bob_reject = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(
        ItemTransactionPacket::decode(&bob_reject.payload).unwrap(),
        ItemTransactionPacket::Reject { transaction_id: 22 }
    );

    // 3. After timer elapses, Alice gets 0x007E + 0x007D + Done (and Bob observes 0x007E + 0x007D).
    let rem = alice
        .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    assert_eq!(
        rem,
        bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await
    );
    let add = alice
        .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(
        add,
        bob.game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await
    );
    let done_frame = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&done_frame.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));
    assert!(
        started.elapsed() >= Duration::from_millis((duration_ms as u64).saturating_sub(100)),
        "transaction completed too early: {:?} < {duration_ms}ms",
        started.elapsed()
    );

    // 4. Mid-animation cancel: Alice starts picking up Book, immediately cancels via 0x0078 Reject!
    let grab_book = |tx_id| {
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx_id,
            player_id: 0,
            item_id: book_id,
            source: chest_cid.clone(),
            destination: inv.clone(),
        })
        .encode()
        .unwrap()
        .encode()
    };
    alice.send(&grab_book(23)).await;
    let book_accept = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&book_accept.payload).unwrap(),
        ItemTransactionPacket::Accept { duration_ms, .. } if duration_ms >= 150
    ));
    alice
        .send(
            &ItemTransactionPacket::Reject { transaction_id: 23 }
                .encode()
                .unwrap()
                .encode(),
        )
        .await;
    // Wait briefly so cancel is processed, then Bob can immediately claim the unreserved Book!
    tokio::time::sleep(Duration::from_millis(60)).await;
    bob.send(&grab_book(24)).await;
    let bob_accept = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_accept.payload).unwrap(),
        ItemTransactionPacket::Accept { .. }
    ));
    bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    bob.game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    let bob_done = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_done.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));

    let (_summary, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(saved.items_in_container(chest).is_empty());
    assert_eq!(
        saved.profile("alice").unwrap().inventory_items,
        [ItemId(axe_id as u64)].into()
    );
    assert_eq!(
        saved.profile("bob").unwrap().inventory_items,
        [ItemId(book_id as u64)].into()
    );
}

struct InteractiveChunk;

impl ChunkProvider for InteractiveChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let wire_bytes = self.get_chunk_wire_bytes(coord)?;
        if coord != SPAWN.chunk_coord() {
            return Some(LoadedChunk {
                wire_bytes,
                doors: Vec::new(),
                containers: Vec::new(),
                windows: Vec::new(),
                stoves: Vec::new(),
                light_switches: Vec::new(),
                square_object_counts: HashMap::new(),
                rooms: Vec::new(),
                square_rooms: HashMap::new(),
            });
        }
        let mut counts = HashMap::new();
        counts.insert(SPAWN, 4);
        Some(LoadedChunk {
            wire_bytes,
            doors: vec![
                // 4-part North DoubleDoor at (10692..=10695, 9382, 0)
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10692,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_1".into(),
                    double_door_index: Some(1),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10693,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_2".into(),
                    double_door_index: Some(2),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10694,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_3".into(),
                    double_door_index: Some(3),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10695,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_4".into(),
                    double_door_index: Some(4),
                    garage_door_index: None,
                },
                // 4-part West GarageDoor at (10696, 9381..=9384, 0), segments 3, 2, 2, 1 (north=false -> prev=(0,+1), next=(0,-1))
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9381,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_3".into(),
                    double_door_index: None,
                    garage_door_index: Some(3),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_2a".into(),
                    double_door_index: None,
                    garage_door_index: Some(2),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9383,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_2b".into(),
                    double_door_index: None,
                    garage_door_index: Some(2),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9384,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_1".into(),
                    double_door_index: None,
                    garage_door_index: Some(1),
                },
            ],
            containers: Vec::new(),
            windows: vec![ExtractedWindow {
                square: SquareCoord {
                    x: 10694,
                    y: 9383,
                    z: 0,
                },
                obj_index: 2,
                north: false,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            }],
            stoves: vec![ExtractedStove {
                square: SquareCoord {
                    x: 10695,
                    y: 9384,
                    z: 0,
                },
                obj_index: 2,
                container_type: Some("stove".into()),
                sprite_name: "appliances_cooking_01_12".into(),
            }],
            light_switches: vec![ExtractedLightSwitch {
                square: SquareCoord {
                    x: 10694,
                    y: 9384,
                    z: 0,
                },
                obj_index: 3,
                light_room: true,
                room_id: 40,
                sprite_name: "lighting_indoor_01_1".into(),
            }],
            square_object_counts: counts,
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }
}

#[tokio::test]
async fn interactive_appliances_equip_wear_eat_and_visual_climb_relays_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    let spawn_pos = barricade_core::WorldPos {
        x: 10695.5,
        y: 9383.5,
        z: 0,
    };
    assert!(seed.spawn_player(
        OnlineId(0),
        barricade_core::PeerId(1),
        "alice".into(),
        spawn_pos
    ));
    let axe_id = seed
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(OnlineId(0)))
        .unwrap()
        .0 as i32;
    let hat_id = seed
        .mint_item(
            "Base.Hat_GolfHat",
            100,
            ContainerKey::PlayerInventory(OnlineId(0)),
        )
        .unwrap()
        .0 as i32;
    let apple_id = seed
        .mint_item(
            "Base.Apple",
            100,
            ContainerKey::PlayerInventory(OnlineId(0)),
        )
        .unwrap()
        .0 as i32;
    seed.despawn_player(OnlineId(0));
    store.save(&seed, "barricade").unwrap();

    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_eq!(alice.items(ContainerId::PlayerInventory(a)).await.len(), 3);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let stove_sq = SquareCoord {
        x: 10695,
        y: 9384,
        z: 0,
    };
    let light_sq = SquareCoord {
        x: 10694,
        y: 9384,
        z: 0,
    };
    let win_sq = SquareCoord {
        x: 10694,
        y: 9383,
        z: 0,
    };

    // 1. Toggle IsoStove (0x007A -> Accept(20) -> 0x00C5 class 16 (24B) -> Done)
    let toggle_stove = NetTimedActionPacket {
        transaction_id: 1,
        player_ref: 0,
        action: TimedAction::ToggleStove {
            character_id: a,
            square: stove_sq,
            object_index: 2,
        },
    };
    alice.send(&toggle_stove.encode().unwrap().encode()).await;
    assert_eq!(
        NetTimedActionPacket::decode(
            &alice
                .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
                .await
                .payload
        )
        .unwrap()
        .action,
        TimedAction::Accept { duration_ms: 20 }
    );
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 24);
        assert!(matches!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Stove {
                square,
                object_index: 2,
                activated: true,
                ..
            } if square == stove_sq
        ));
    }
    assert_eq!(
        NetTimedActionPacket::decode(
            &alice
                .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
                .await
                .payload
        )
        .unwrap()
        .action,
        TimedAction::Done
    );

    // 2. Toggle IsoLightSwitch (0x007A -> Accept(20) -> 0x00C5 class 29 (16B) -> Done)
    let toggle_light = NetTimedActionPacket {
        transaction_id: 2,
        player_ref: 0,
        action: TimedAction::ToggleLight {
            character_id: a,
            square: light_sq,
            object_index: 3,
        },
    };
    alice.send(&toggle_light.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 16);
        assert_eq!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::LightSwitch {
                square: light_sq,
                object_index: 3,
                activated: true,
            }
        );
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 3. Toggle IsoWindow (0x007A -> Accept(20) -> 0x00C5 class 26 (25B) -> Done)
    let toggle_win = NetTimedActionPacket {
        transaction_id: 3,
        player_ref: 0,
        action: TimedAction::OpenCloseWindow {
            character_id: a,
            square: win_sq,
            object_index: 2,
        },
    };
    alice.send(&toggle_win.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 25);
        assert!(matches!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Window {
                square,
                object_index: 2,
                open: true,
                ..
            } if square == win_sq
        ));
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 4. Equip weapon (ISEquipWeaponAction -> Accept -> 0x0013 EquipSync to alice & bob -> Done)
    let equip_act = NetTimedActionPacket {
        transaction_id: 4,
        player_ref: 0,
        action: TimedAction::EquipWeapon {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: axe_id,
            max_time_init: Some(15),
            primary: true,
            two_hands: true,
            always_turn_on: false,
        },
    };
    alice.send(&equip_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let eq = client.game_reply_skip_heartbeat(packet_id::EQUIP).await;
        let decoded = EquipSync::decode(&eq.payload).unwrap();
        assert_eq!(decoded.online_id, OnlineId(a));
        assert!(matches!(decoded.primary, HandStatus::Item { .. }));
        assert_eq!(decoded.secondary, HandStatus::SameAsPrimary);
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 5. Wear clothing (ISWearClothing -> Accept -> 0x0011 SyncClothing to alice & bob -> Done)
    let wear_act = NetTimedActionPacket {
        transaction_id: 5,
        player_ref: 0,
        action: TimedAction::WearClothing {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: hat_id,
        },
    };
    alice.send(&wear_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let cloth = client
            .game_reply_skip_heartbeat(packet_id::SYNC_CLOTHING)
            .await;
        let decoded = SyncClothingPacket::decode(&cloth.payload).unwrap();
        assert_eq!(decoded.player_id, a);
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.items[0].item_id, hat_id);
        assert_eq!(decoded.items[0].body_location, "base:hat");
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 6a. Eat partial food (50% of Base.Apple -> 0x0088 ItemStats + 0x00A8 PlayerStats + Done)
    let eat_half = NetTimedActionPacket {
        transaction_id: 6,
        player_ref: 0,
        action: TimedAction::EatFood {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: apple_id,
            percentage: 0.5,
        },
    };
    alice.send(&eat_half.encode().unwrap().encode()).await;
    let eat_acc = alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    assert!(matches!(
        NetTimedActionPacket::decode(&eat_acc.payload).unwrap().action,
        TimedAction::Accept { duration_ms } if (1000..=4000).contains(&duration_ms)
    ));
    let item_stats_frame = alice.game_reply_skip_heartbeat(packet_id::ITEM_STATS).await;
    let item_stats = ItemStatsPacket::decode(&item_stats_frame.payload).unwrap();
    assert_eq!(item_stats.item_id, apple_id);
    assert!(item_stats.food.is_some());
    assert!((item_stats.used_delta - 0.5).abs() < 0.01);
    let pstats_frame = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_STATS)
        .await;
    assert_eq!(pstats_frame.payload.len(), PlayerStatsPacket::PAYLOAD_LEN);
    let pstats1 = PlayerStatsPacket::decode(&pstats_frame.payload).unwrap();
    assert_eq!(pstats1.online_id, OnlineId(a));
    assert!(pstats1.stats[7] < 0.2, "eating must reduce hunger");
    assert!(pstats1.nutrition[0] > 1600.0, "eating must add calories");
    assert!(
        pstats1.health_from_food_timer > 0.0,
        "eating when hunger drops low must set positive healthFromFoodTimer for Well Fed"
    );
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 6b. Eat remaining 50% -> 0x0080 SyncItemDelete + 0x00A8 PlayerStats + Done
    let eat_rest = NetTimedActionPacket {
        transaction_id: 7,
        player_ref: 0,
        action: TimedAction::EatFood {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: apple_id,
            percentage: 0.5,
        },
    };
    alice.send(&eat_rest.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    let del_frame = alice
        .game_reply_skip_heartbeat(packet_id::SYNC_ITEM_DELETE)
        .await;
    let del = SyncItemDeletePacket::decode(&del_frame.payload).unwrap();
    assert_eq!(del.item_ids, vec![apple_id]);
    let pstats2_frame = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_STATS)
        .await;
    assert_eq!(pstats2_frame.payload.len(), PlayerStatsPacket::PAYLOAD_LEN);
    let pstats2 = PlayerStatsPacket::decode(&pstats2_frame.payload).unwrap();
    assert!(
        pstats2.stats[7] < pstats1.stats[7],
        "finishing food must move hunger further toward 0.0"
    );
    assert!(
        pstats2.health_from_food_timer > pstats1.health_from_food_timer,
        "finishing food must extend healthFromFoodTimer"
    );
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 7. Validated relays: 0x0010 HumanVisual + 0x0057 ClimbThroughWindowState
    let hv = HumanVisualPacket {
        player_id: 0,
        visual: HumanVisual::default(),
    };
    alice.send(&hv.encode().unwrap().encode()).await;
    let relayed_hv = HumanVisualPacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::HUMAN_VISUAL)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(relayed_hv.player_id, a);

    let climb = StatePacket {
        x: 10694.5,
        y: 9383.5,
        z: 0.0,
        char_online_id: a,
        char_kind: 1,
        state_class: "zombie.ai.states.ClimbThroughWindowState".to_owned(),
        is_sub_state: false,
        params_raw: vec![0, 0, 0, 0].into(),
        events: Vec::new(),
        stage: 0,
    };
    alice.send(&climb.encode().unwrap().encode()).await;
    let relayed_climb = StatePacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::STATE)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(relayed_climb.char_online_id, a);
    assert!(relayed_climb.is_climb_or_vault_state());

    let (_, dir) = server.shutdown_and_save().await;
    let world = store.load().unwrap().unwrap().world;
    let stove_state = world
        .stove_state(ObjectKey {
            square: stove_sq,
            object_index: 2,
        })
        .unwrap();
    assert!(stove_state.activated);
    assert_eq!(stove_state.max_temperature, 200.0);
    let saved = world.profile("alice").unwrap().character.as_ref().unwrap();
    assert_eq!(saved.calories, pstats2.nutrition[0]);
    assert!(
        saved.health_from_food_timer > 0.0
            && saved.health_from_food_timer <= pstats2.health_from_food_timer
    );
    assert_eq!(saved.worn_items["base:hat"].0, ItemId(hat_id as u64));
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let restarted = TestServer::launch(bound, dir);
    let mut returning = restarted.connect().await;
    let id = returning.enter_world("alice", 10695.5, 1).await;
    assert_eq!(
        returning
            .items(ContainerId::PlayerInventory(id))
            .await
            .len(),
        2
    );
    assert_eq!(saved.primary_hand, Some(ItemId(axe_id as u64)));
    assert_eq!(saved.secondary_hand, saved.primary_hand);
    let frame = returning.game_reply(packet_id::EQUIP).await;
    let equip = EquipSync::decode(&frame.payload).unwrap();
    assert_eq!(equip.online_id, OnlineId(id));
    assert_eq!(equip.secondary, HandStatus::SameAsPrimary);
    let clothing = returning.game_reply(packet_id::SYNC_CLOTHING).await;
    assert_eq!(
        SyncClothingPacket::decode(&clothing.payload).unwrap().items[0].item_id,
        hat_id
    );
    let stove = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&stove.payload).unwrap(), SyncIsoObject::Stove { square, activated: true, .. } if square == stove_sq)
    );
    let light = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&light.payload).unwrap(), SyncIsoObject::LightSwitch { square, activated: true, .. } if square == light_sq)
    );
    let window = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&window.payload).unwrap(), SyncIsoObject::Window { square, open: true, .. } if square == win_sq)
    );
    restarted.stop().await;
}

#[tokio::test]
async fn live_chat_general_say_shout_and_whisper_pm_lifecycle_over_udp() {
    let server = TestServer::start(ServerConfig {
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // 1. General chat (chat_id = 0) -> Bob receives 0x0111
    let general = ChatMessagePacket {
        chat_id: 0,
        author: "alice".to_owned(),
        text: "Hello world!".to_owned(),
        tail: ChatMessageTail::General {
            from_discord: false,
        },
    };
    alice
        .send(&general.encode_from_player().unwrap().encode())
        .await;
    let recv_gen = bob
        .game_reply_skip_heartbeat(packet_id::CHAT_MESSAGE_TO_PLAYER)
        .await;
    assert_eq!(
        ChatMessagePacket::decode_for_type(&recv_gen.payload, CHAT_TYPE_GENERAL).unwrap(),
        general
    );

    // 2. Say (chat_id = 1) in range (< 30) -> Bob receives 0x0111
    let say_near = ChatMessagePacket {
        chat_id: 1,
        author: "alice".to_owned(),
        text: "Right beside you".to_owned(),
        tail: ChatMessageTail::Empty,
    };
    alice
        .send(&say_near.encode_from_player().unwrap().encode())
        .await;
    let recv_say = bob
        .game_reply_skip_heartbeat(packet_id::CHAT_MESSAGE_TO_PLAYER)
        .await;
    assert_eq!(
        ChatMessagePacket::decode_for_type(&recv_say.payload, CHAT_TYPE_SAY).unwrap(),
        say_near
    );

    // 3. Move Bob 40 tiles east (>= 30 Say range, < 60 Shout range)
    let mut move_bob = PacketWriter::new();
    move_bob.write_bytes(&[134, 0, 13, 0, 0, 0]);
    for v in [10735.5f32, 9383.5, 0.0, 0.0, 0.0, 0.0] {
        move_bob.write_f32_be(v);
    }
    move_bob.write_bytes(&[0, 64, 0, 0, 0, 255, 255]);
    bob.send(move_bob.as_slice()).await;
    alice.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;

    // Say should NOT reach Bob, whereas Shout (chat_id = 2) DOES reach Bob!
    let say_far = ChatMessagePacket {
        chat_id: 1,
        author: "alice".to_owned(),
        text: "Too far for say".to_owned(),
        tail: ChatMessageTail::Empty,
    };
    let shout = ChatMessagePacket {
        chat_id: 2,
        author: "alice".to_owned(),
        text: "HEY OVER THERE!".to_owned(),
        tail: ChatMessageTail::Empty,
    };
    alice
        .send(&say_far.encode_from_player().unwrap().encode())
        .await;
    alice
        .send(&shout.encode_from_player().unwrap().encode())
        .await;
    let recv_shout = bob
        .game_reply_skip_heartbeat(packet_id::CHAT_MESSAGE_TO_PLAYER)
        .await;
    assert_eq!(
        ChatMessagePacket::decode_for_type(&recv_shout.payload, CHAT_TYPE_SHOUT).unwrap(),
        shout
    );

    // 4. PM to nonexistent user -> 0x0116 PlayerNotFound
    let bad_pm = PlayerStartPmChatPacket {
        author: "alice".to_owned(),
        destination: "ghost".to_owned(),
    };
    alice.send(&bad_pm.encode().unwrap().encode()).await;
    let not_found = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_NOT_FOUND)
        .await;
    assert_eq!(
        PlayerNotFoundPacket::decode(&not_found.payload).unwrap(),
        PlayerNotFoundPacket {
            destination: "ghost".to_owned(),
        }
    );

    // 5. PM to Bob -> both get 0x010E Join(Whisper), Alice sends Whisper -> Bob gets 0x0111 -> Bob disconnects -> Alice gets 0x010F!
    let start_pm = PlayerStartPmChatPacket {
        author: "alice".to_owned(),
        destination: "bob".to_owned(),
    };
    alice.send(&start_pm.encode().unwrap().encode()).await;
    let join_a = PlayerJoinChatPacket::decode(
        &alice
            .game_reply_skip_heartbeat(packet_id::PLAYER_JOIN_CHAT)
            .await
            .payload,
    )
    .unwrap();
    let join_b = PlayerJoinChatPacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::PLAYER_JOIN_CHAT)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(join_a, join_b);
    assert_eq!(join_a.chat_type, CHAT_TYPE_WHISPER);
    assert_eq!(
        join_a.whisper_players,
        Some(("alice".to_owned(), "bob".to_owned()))
    );

    let pm_msg = ChatMessagePacket {
        chat_id: join_a.chat_id,
        author: "alice".to_owned(),
        text: "secret whisper".to_owned(),
        tail: ChatMessageTail::Empty,
    };
    alice
        .send(&pm_msg.encode_from_player().unwrap().encode())
        .await;
    let recv_pm = bob
        .game_reply_skip_heartbeat(packet_id::CHAT_MESSAGE_TO_PLAYER)
        .await;
    assert_eq!(
        ChatMessagePacket::decode_for_type(&recv_pm.payload, CHAT_TYPE_WHISPER).unwrap(),
        pm_msg
    );

    bob.send_control(Control::DisconnectionNotification).await;
    bob.wait_ack().await;
    let leave = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_LEAVE_CHAT)
        .await;
    assert_eq!(
        PlayerLeaveChatPacket::decode(&leave.payload).unwrap(),
        PlayerLeaveChatPacket {
            chat_id: join_a.chat_id,
            chat_type: CHAT_TYPE_WHISPER,
        }
    );
    let timeout_pkt = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_TIMEOUT)
        .await;
    assert_eq!(
        PlayerTimeoutPacket::decode(&timeout_pkt.payload).unwrap(),
        PlayerTimeoutPacket {
            online_id: OnlineId(b),
        }
    );

    let (_summary, _dir) = server.shutdown_and_save().await;
}

#[tokio::test]
async fn ground_world_items_0081_drop_and_0084_world_object_sentinel_pickup_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    let spawn_pos = barricade_core::WorldPos {
        x: 10695.5,
        y: 9383.5,
        z: 0,
    };
    assert!(seed.spawn_player(
        OnlineId(0),
        barricade_core::PeerId(1),
        "alice".into(),
        spawn_pos
    ));
    let axe_id = seed
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(OnlineId(0)))
        .unwrap()
        .0 as i32;
    seed.despawn_player(OnlineId(0));
    store.save(&seed, "barricade").unwrap();

    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_eq!(alice.items(ContainerId::PlayerInventory(a)).await.len(), 1);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Drop via 0x09 Floor -> both receive 0x0081 AddItemToMap with exact square base object_index (4).
    let drop_req = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 30,
        player_id: 0,
        item_id: axe_id,
        source: ContainerId::PlayerInventory(0),
        destination: ContainerId::floor(SPAWN),
    });
    alice.send(&drop_req.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    alice
        .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    let map_a = AddItemToMapPacket::decode(
        &alice
            .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await
            .payload,
    )
    .unwrap();
    let map_b = AddItemToMapPacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(map_a, map_b);
    assert_eq!(map_a.square, SPAWN);
    assert_eq!(map_a.object_index, 4);
    assert_eq!(map_a.item_id(), Some(axe_id));
    alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;

    // Bob picks up via 0x02 WorldObject with sentinel item_id = -1!
    let pickup_req = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 31,
        player_id: 0,
        item_id: -1,
        source: ContainerId::WorldObject {
            square: SPAWN,
            world_item_id: axe_id,
        },
        destination: ContainerId::PlayerInventory(0),
    });
    bob.send(&pickup_req.encode().unwrap().encode()).await;
    bob.game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    let rem_a = RemoveItemFromSquarePacket::decode(
        &alice
            .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await
            .payload,
    )
    .unwrap();
    let rem_b = RemoveItemFromSquarePacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(rem_a, rem_b);
    assert_eq!(rem_a.square, SPAWN);
    assert_eq!(rem_a.object_index, 4);
    let bob_added = bob.items(ContainerId::PlayerInventory(b)).await;
    assert_eq!(bob_added.len(), 1);
    assert_eq!(bob_added[0].item_id, axe_id);
    let bob_done = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_done.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));

    let (_summary, _dir) = server.shutdown_and_save().await;
}

#[tokio::test]
async fn double_door_4part_and_garage_door_npart_00c5_sync_over_udp() {
    let dir = common::TestDir::new();
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // 1. Toggle 4-part North DoubleDoor via inner segment 2 (10693, 9382, 0) -> syncs hinge 1 (10692, 9382, 0) with 28B!
    let dd_act = NetTimedActionPacket {
        transaction_id: 40,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: a,
            square: SquareCoord {
                x: 10693,
                y: 9382,
                z: 0,
            },
            object_index: 2,
        },
    };
    alice.send(&dd_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            f.payload.len(),
            28,
            "DoubleDoor 0x00C5 must be 28B (hasParts=0)"
        );
        let door = SyncIsoObjectPacket::decode(&f.payload).unwrap();
        assert_eq!(
            door.square,
            SquareCoord {
                x: 10692,
                y: 9382,
                z: 0
            }
        );
        assert_eq!(door.object_index, 2);
        assert!(door.is_open);
        assert_eq!(door.last_player_online_id, a);
        assert!(door.parts.is_empty());
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 2. Toggle 4-part West GarageDoor via segment (10696, 9382, 0) -> syncs with hasParts=1 and 4 NetObjects (77B)!
    let gd_act = NetTimedActionPacket {
        transaction_id: 41,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: a,
            square: SquareCoord {
                x: 10696,
                y: 9382,
                z: 0,
            },
            object_index: 3,
        },
    };
    alice.send(&gd_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            f.payload.len(),
            77,
            "4-part GarageDoor 0x00C5 must be 77B (29 + 4*12)"
        );
        let door = SyncIsoObjectPacket::decode(&f.payload).unwrap();
        assert_eq!(
            door.square,
            SquareCoord {
                x: 10696,
                y: 9382,
                z: 0
            }
        );
        assert!(door.is_open);
        assert_eq!(door.last_player_online_id, a);
        assert_eq!(door.parts.len(), 4);
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    let (_summary, _dir) = server.shutdown_and_save().await;
}

#[tokio::test]
async fn sync_iso_object_stove_dial_and_window_smash_broken_glass_over_udp() {
    let dir = common::TestDir::new();
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let stove_sq = SquareCoord {
        x: 10695,
        y: 9384,
        z: 0,
    };
    let light_sq = SquareCoord {
        x: 10694,
        y: 9384,
        z: 0,
    };
    let win_sq = SquareCoord {
        x: 10694,
        y: 9383,
        z: 0,
    };

    // 1. Inbound C->S 0x00C5 Stove Settings dialog clamps maxTemperature (0..=500) & secondsTimer (>=0).
    let stove_dial = SyncIsoObject::Stove {
        square: stove_sq,
        object_index: 2,
        activated: true,
        seconds_timer: -15,
        max_temperature: 999.0,
    };
    alice.send(&stove_dial.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 24);
        assert_eq!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Stove {
                square: stove_sq,
                object_index: 2,
                activated: true,
                seconds_timer: 0,
                max_temperature: 500.0,
            }
        );
    }

    // 2. Inbound C->S 0x00C5 IsoLightSwitch & IsoWindow rebroadcast to chunk subscribers.
    let light_sync = SyncIsoObject::LightSwitch {
        square: light_sq,
        object_index: 3,
        activated: true,
    };
    alice.send(&light_sync.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(SyncIsoObject::decode(&f.payload).unwrap(), light_sync);
    }

    let win_open = SyncIsoObject::Window {
        square: win_sq,
        object_index: 2,
        open: true,
        destroyed: false,
        locked: false,
        perma_locked: false,
        glass_removed: false,
        health: 50,
    };
    alice.send(&win_open.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(SyncIsoObject::decode(&f.payload).unwrap(), win_open);
    }

    // 3. Smash window (0x0059 action=0) -> broadcasts 0x00C5 (destroyed=true) + 0x0089 AddBrokenGlass.
    let smash = SmashWindowPacket {
        square: win_sq,
        object_index: 2,
        action: SMASH_WINDOW_ACTION_SMASH,
    };
    alice.send(&smash.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let win_f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            SyncIsoObject::decode(&win_f.payload).unwrap(),
            SyncIsoObject::Window {
                square: win_sq,
                object_index: 2,
                open: false,
                destroyed: true,
                locked: false,
                perma_locked: false,
                glass_removed: false,
                health: 0,
            }
        );
        let glass_f = client
            .game_reply_skip_heartbeat(packet_id::ADD_BROKEN_GLASS)
            .await;
        assert_eq!(glass_f.payload.len(), AddBrokenGlassPacket::PAYLOAD_LEN);
        assert_eq!(
            AddBrokenGlassPacket::decode(&glass_f.payload).unwrap(),
            AddBrokenGlassPacket { square: win_sq }
        );
    }

    // 4. Remove broken glass (0x0059 action=1) -> broadcasts 0x00C5 (destroyed=true, glass_removed=true).
    let remove_glass = SmashWindowPacket {
        square: win_sq,
        object_index: 2,
        action: SMASH_WINDOW_ACTION_REMOVE_GLASS,
    };
    alice.send(&remove_glass.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let win_f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            SyncIsoObject::decode(&win_f.payload).unwrap(),
            SyncIsoObject::Window {
                square: win_sq,
                object_index: 2,
                open: false,
                destroyed: true,
                locked: false,
                perma_locked: false,
                glass_removed: true,
                health: 0,
            }
        );
    }

    // 5. Direct C->S 0x0089 AddBrokenGlass on adjacent tile broadcasts to chunk subscribers.
    let adj_sq = SquareCoord {
        x: 10693,
        y: 9383,
        z: 0,
    };
    let adj_glass = AddBrokenGlassPacket { square: adj_sq };
    alice.send(&adj_glass.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let glass_f = client
            .game_reply_skip_heartbeat(packet_id::ADD_BROKEN_GLASS)
            .await;
        assert_eq!(
            AddBrokenGlassPacket::decode(&glass_f.payload).unwrap(),
            adj_glass
        );
    }

    let (_summary, _dir) = server.shutdown_and_save().await;
}
