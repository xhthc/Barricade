use crate::common;
use barricade_core::{ChannelId, OnlineId, SquareCoord};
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
use barricade_server::BoundServer;
use barricade_server::config::ServerConfig;
use barricade_server::engine::EngineSummary;
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub const LOCAL: &str = "127.0.0.1:0";
pub const DEADLINE: Duration = Duration::from_secs(8);
pub const MTU: u16 = 1200;
pub const SPAWN: SquareCoord = SquareCoord {
    x: 10695,
    y: 9383,
    z: 0,
};

pub struct TestServer {
    dir: common::TestDir,
    pub addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<EngineSummary>,
}

impl TestServer {
    pub async fn start(config: ServerConfig) -> Self {
        Self::start_in(config, common::TestDir::new()).await
    }

    pub async fn start_in(mut config: ServerConfig, dir: common::TestDir) -> Self {
        config.save_dir = dir.0.clone();
        config.bind_addr = LOCAL.parse().unwrap();
        let server = BoundServer::bind(config).await.unwrap();
        Self::launch(server, dir)
    }

    pub fn launch(server: BoundServer, dir: common::TestDir) -> Self {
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

    pub async fn connect(&self) -> Client {
        let socket = UdpSocket::bind(LOCAL).await.unwrap();
        Client::handshake(socket, self.addr).await
    }

    pub async fn stop(self) -> EngineSummary {
        self.shutdown_and_save().await.0
    }

    pub async fn shutdown_and_save(self) -> (EngineSummary, common::TestDir) {
        self.shutdown.send(true).unwrap();
        let summary = timeout(DEADLINE, self.task).await.unwrap().unwrap();
        assert_eq!(summary.unsent_commands, 0);
        assert!(summary.save_error.is_none());
        assert_eq!(summary.stats.malformed_packets, 0);
        (summary, self.dir)
    }
}

pub struct Client {
    pub socket: UdpSocket,
    pub server_addr: SocketAddr,
    decoder: PassiveRakNetDecoder,
    sequence: U24,
    order: U24,
    delayed_acks: Vec<AckRange>,
    received: std::collections::HashSet<U24>,
    hold_until: usize,
    in_world: bool,
    pending: VecDeque<WireEnvelope>,
    frames: VecDeque<(WireReliability, Option<ChannelId>, WireEnvelope)>,
    pub joined_clothing: std::collections::BTreeMap<i16, SyncClothingPacket>,
    pub joined_role: Option<WireRole>,
    /// Unsolicited stock spawns seen while waiting for a different join or game packet.
    pub joined_vehicles: std::collections::BTreeMap<i16, GamePacketFrame>,
    pub native_muldraugh: bool,
    pub bootstrap_clock: Option<GameTimePacket>,
    pub join_climate: Option<ClimateManagerPacket>,
}

impl Client {
    pub async fn handshake(socket: UdpSocket, server_address: SocketAddr) -> Self {
        let client_address = socket.local_addr().unwrap();
        let client_guid = u64::from(client_address.port());
        let mut client = Self {
            socket,
            server_addr: server_address,
            decoder: PassiveRakNetDecoder::default(),
            sequence: U24::ZERO,
            order: U24::ZERO,
            delayed_acks: Vec::new(),
            received: Default::default(),
            hold_until: 0,
            in_world: false,
            pending: Default::default(),
            frames: Default::default(),
            joined_clothing: Default::default(),
            joined_role: None,
            joined_vehicles: Default::default(),
            native_muldraugh: false,
            bootstrap_clock: None,
            join_climate: None,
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
        timeout(DEADLINE, async {
            loop {
                match self.socket.recv_from(&mut buf).await {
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
        })
        .await
        .expect("UDP receive deadline")
    }

    pub async fn wait_ack(&mut self) {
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

    pub async fn datagram(&mut self, frames: Vec<EncapsulatedFrame>) {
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

    pub async fn send(&mut self, payload: &[u8]) {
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

    pub async fn send_control(&mut self, packet: Control) {
        self.send(&packet.encode().unwrap()).await;
    }

    pub async fn receive_app(&mut self) -> WireEnvelope {
        let message = match self.pending.pop_front() {
            Some(message) => message,
            None => self.receive_network_app().await,
        };
        if let WireEnvelope::Game(frame) = &message {
            if frame.id == packet_id::CONNECTED_PLAYER {
                let presence = ConnectedPlayerPacket::decode(&frame.payload).unwrap();
                // Each *new* presence is paired with one full look. A 0x0f
                // resync returns only 0x07; later wear-action packets stay visible.
                if !self.joined_clothing.contains_key(&presence.online_id.0) {
                    self.collect_join_clothing(presence.online_id.0).await;
                }
                if matches!(presence.kind, ConnectedPlayerKind::Local(_)) {
                    self.in_world = true;
                }
            } else if frame.id == packet_id::PLAYER_TIMEOUT {
                let gone = PlayerTimeoutPacket::decode(&frame.payload).unwrap();
                self.joined_clothing.remove(&gone.online_id.0);
            }
        }
        message
    }

    async fn receive_network_app(&mut self) -> WireEnvelope {
        loop {
            if let Some((reliability, ordering_channel, envelope)) = self.frames.pop_front() {
                match &envelope {
                    WireEnvelope::Game(GamePacketFrame {
                        id: PacketId(20 | 28 | 125 | 136 | 149 | 171),
                        ..
                    }) if !self.in_world => {
                        assert_eq!(reliability, WireReliability::ReliableOrdered);
                        assert_eq!(
                            ordering_channel,
                            Some(ChannelId(0)),
                            "join hydration: {envelope:?}"
                        );
                    }
                    // Stock safehouse packets are reliable and unordered. Connection
                    // snapshots alone follow the ordered ch0 bootstrap convention.
                    WireEnvelope::Game(GamePacketFrame {
                        id: PacketId(279 | 280 | 285),
                        ..
                    }) => {
                        assert_eq!(reliability, WireReliability::Reliable);
                        assert_eq!(ordering_channel, None);
                    }
                    WireEnvelope::Game(GamePacketFrame {
                        id: PacketId(288), ..
                    }) => {
                        if reliability == WireReliability::ReliableOrdered {
                            assert_eq!(ordering_channel, Some(ChannelId(0)));
                        } else {
                            assert_eq!(reliability, WireReliability::Reliable);
                            assert_eq!(ordering_channel, None);
                        }
                    }
                    WireEnvelope::Game(frame)
                        if match frame.id {
                            packet_id::PLAYER_JOIN_CHAT => {
                                PlayerJoinChatPacket::decode(&frame.payload)
                                    .is_ok_and(|pkt| pkt.chat_type == CHAT_TYPE_FACTION)
                            }
                            packet_id::PLAYER_LEAVE_CHAT => {
                                PlayerLeaveChatPacket::decode(&frame.payload)
                                    .is_ok_and(|pkt| pkt.chat_type == CHAT_TYPE_FACTION)
                            }
                            packet_id::CHAT_MESSAGE_TO_PLAYER => {
                                ChatMessagePacket::peek_chat_id(&frame.payload)
                                    .is_ok_and(|id| id >= 1_000_000_000)
                            }
                            _ => false,
                        } =>
                    {
                        assert_eq!(reliability, WireReliability::ReliableOrdered);
                        assert_eq!(ordering_channel, Some(ChannelId(0)));
                    }
                    WireEnvelope::Game(GamePacketFrame {
                        id:
                            PacketId(
                                16
                                | 20
                                | 28
                                | 149
                                | 151
                                | 180
                                | 183
                                | 198
                                | 25
                                | 31
                                | 147
                                | 40
                                | 43
                                | 49
                                | 50
                                | 54
                                | 55
                                | 68
                                | 71
                                | 78..=80
                                | 56
                                | 89
                                | 100
                                | 102
                                | 105
                                | 106
                                | 108
                                | 110
                                | 115
                                | 117
                                | 133
                                | 137
                                | 187
                                | 191
                                | 193
                                | 197
                                | 218
                                | 223
                                | 269..=278
                                | 23
                                | 294
                                | 298,
                            ),
                        ..
                    }) => assert_eq!(reliability, WireReliability::Reliable),
                    WireEnvelope::Game(GamePacketFrame {
                        id: PacketId(45 | 48 | 72 | 116 | 174),
                        ..
                    }) => assert_eq!(reliability, WireReliability::Unreliable),
                    WireEnvelope::Game(GamePacketFrame {
                        id: PacketId(14), ..
                    }) => {
                        assert_eq!(reliability, WireReliability::UnreliableSequenced);
                        assert_eq!(ordering_channel, Some(ChannelId(5)));
                    }
                    _ => {
                        let channel = match &envelope {
                            WireEnvelope::Game(game) => match game.id.0 {
                                13 => 5,
                                39 => 4,
                                120..=130 | 132 => 1,
                                168 => {
                                    if self.in_world {
                                        12
                                    } else {
                                        0
                                    }
                                }
                                169 => 14,
                                171 => 13,
                                172 => 11,
                                _ => 0,
                            },
                            _ => 0,
                        };
                        assert_eq!(reliability, WireReliability::ReliableOrdered);
                        assert_eq!(ordering_channel, Some(ChannelId(channel)), "{envelope:?}");
                    }
                }
                return envelope;
            }
            match self.recv().await {
                DecodedDatagram::Ack { .. } => continue,
                DecodedDatagram::Data {
                    sequence, frames, ..
                } => {
                    let ack = AckRange::single(sequence);
                    if self.hold_until != 0 && self.delayed_acks.contains(&ack) {
                        continue;
                    }
                    self.delayed_acks.push(ack);
                    if self.delayed_acks.len() >= self.hold_until {
                        for ranges in self.delayed_acks.chunks(128) {
                            self.socket
                                .send_to(&encode_ack(ranges).unwrap(), self.server_addr)
                                .await
                                .unwrap();
                        }
                        self.hold_until = 0;
                        self.delayed_acks.clear();
                    }
                    for frame in frames {
                        // ACK the datagram once, but deliver each reliable frame once.
                        // RTO can retransmit a frame in a different coalesced datagram.
                        if let Some(index) = frame.reliable_index
                            && !self.received.insert(index)
                        {
                            continue;
                        }
                        let DecodedMessage::Application(bytes) = frame.message else {
                            panic!("expected app frame")
                        };
                        self.frames.push_back((
                            frame.reliability,
                            frame.ordering_channel,
                            WireEnvelope::decode(bytes).unwrap(),
                        ));
                    }
                }
                other => panic!("unexpected datagram: {other:?}"),
            }
        }
    }

    // A joining player has a full 0x11 visual snapshot. Keep preceding inventory,
    // equipment and chunk frames in arrival order for the caller's own assertions.
    async fn collect_join_clothing(&mut self, subject: i16) {
        let visual = timeout(DEADLINE, async {
            loop {
                let wire = self.receive_network_app().await;
                if let WireEnvelope::Game(frame) = &wire
                    && frame.id == packet_id::SYNC_CLOTHING
                {
                    let visual = SyncClothingPacket::decode(&frame.payload).unwrap();
                    assert_eq!(visual.player_id, subject);
                    break visual;
                }
                self.pending.push_back(wire);
            }
        })
        .await
        .expect("missing full clothing at join");
        self.joined_clothing.insert(subject, visual);
    }

    pub async fn game_reply(&mut self, id: PacketId) -> GamePacketFrame {
        self.next_reply(id, false).await
    }

    pub async fn game_reply_skip_heartbeat(&mut self, id: PacketId) -> GamePacketFrame {
        self.next_reply(id, true).await
    }

    pub fn record_vehicle_spawn(&mut self, frame: &GamePacketFrame) -> bool {
        if frame.id != packet_id::VEHICLE_FULL_UPDATE {
            return false;
        }
        let vehicle_id = frame.reader().read_i16_be().unwrap();
        self.joined_vehicles.insert(vehicle_id, frame.clone());
        true
    }

    async fn next_reply(&mut self, id: PacketId, skip_heartbeat: bool) -> GamePacketFrame {
        timeout(DEADLINE, async {
            loop {
                let WireEnvelope::Game(frame) = self.receive_app().await else {
                    panic!("expected game packet")
                };
                if id != frame.id && self.record_vehicle_spawn(&frame) {
                    continue;
                }
                if id != frame.id
                    && (matches!(frame.id, packet_id::SYNC_CLOCK | packet_id::CLIMATE_MANAGER)
                        || skip_heartbeat
                            && matches!(
                                frame.id,
                                packet_id::PLAYER_UPDATE_RELIABLE | packet_id::PLAYER_STATS
                            ))
                {
                    continue;
                }
                assert_eq!(frame.id, id);
                return frame;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("waiting for {id}"))
    }

    pub async fn begin_login(&mut self, username: &str, pipelined: bool) {
        self.login_as(username, &"x".repeat(60), pipelined).await;
    }

    pub async fn login_as(&mut self, username: &str, credential: &str, pipelined: bool) {
        self.send(&[44, 0, 0, 0, 0]).await;
        let login = LoginRequest {
            username: username.into(),
            password: credential.into(),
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

    pub async fn receive_resource(&mut self, section: DataSection) -> Vec<u8> {
        let mut parts = Vec::new();
        let mut received = 0;
        loop {
            let frame = self.game_reply(packet_id::REQUEST_DATA).await;
            let part = WorldDataChunk::decode(&frame.payload).unwrap();
            assert_eq!(part.section, section);
            received += part.data.len();
            let total = part.total_size;
            if part.ends_window() {
                self.send(&[0x86, 0, 0x2b, 4, section as u8]).await;
            }
            parts.push(part);
            if received >= total {
                break;
            }
        }
        WorldDataChunk::reassemble(&parts).unwrap().to_vec()
    }

    pub async fn phase_one(&mut self, username: &str, pipelined: bool) -> Option<Vec<u8>> {
        self.begin_login(username, pipelined).await;
        let saved = self.load_through_world_map(username).await;
        self.load_after_world_map().await;
        saved
    }

    /// The stock checksum exchange happens after resource 4 and before resource 5.
    pub async fn load_through_world_map(&mut self, username: &str) -> Option<Vec<u8>> {
        for mut expected in ServerBootstrapChunk::vanilla() {
            if self.native_muldraugh {
                if expected.index != 1 {
                    break;
                }
                expected.points[0].1[0] =
                    [f64::from(SPAWN.x), f64::from(SPAWN.y), f64::from(SPAWN.z)];
            }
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
        let clock = GameTimePacket::decode(&clock.payload).unwrap();
        assert!((0.0..24.0).contains(&clock.time_of_day) && clock.nights_survived >= 0);
        self.bootstrap_clock = Some(clock);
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
                assert!(
                    r.read_pz_string_i16()
                        .unwrap()
                        .eq_ignore_ascii_case(username)
                );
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
        for id in 1..=4 {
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
                _ => unreachable!(),
            }
        }
        saved
    }

    pub async fn load_after_world_map(&mut self) {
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
        self.send(&[134, 0, 43, 1, 5]).await;
        let data = self.receive_resource(5.try_into().unwrap()).await;
        assert_eq!(data.len(), 3921);
        assert_eq!(&data[..4], &4016016i32.to_be_bytes());
        assert_eq!(&data[4..8], &3913i32.to_be_bytes());
    }

    pub async fn finish_loading(&mut self) {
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

    pub async fn stream_chunks(&mut self, count: i32) {
        self.request_chunks(0, count).await;
        self.receive_chunks(count).await;
    }

    pub async fn request_chunks(&mut self, start: i32, count: i32) {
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

    pub async fn receive_chunks(&mut self, count: i32) {
        self.receive_chunk_range(0, count).await;
    }

    pub async fn receive_chunks_with_delayed_acks(&mut self, count: i32, window: usize) {
        self.hold_until = window;
        self.receive_chunks(count).await;
        assert_eq!(self.hold_until, 0, "did not fill the reliable send window");
    }

    pub async fn receive_chunk_range(&mut self, first: i32, count: i32) {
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
            assert!((first..first + count).contains(&serial) && (0..total).contains(&part));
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

    pub async fn enter_world(&mut self, name: &str, x: f32, chunks: i32) -> i16 {
        self.enter_world_with_grid(name, x, chunks, 13).await
    }

    pub async fn enter_world_with_grid(
        &mut self,
        name: &str,
        x: f32,
        chunks: i32,
        grid_width: u8,
    ) -> i16 {
        self.enter_world_with_role(name, x, chunks, grid_width, "user")
            .await
    }

    pub async fn enter_world_with_role(
        &mut self,
        name: &str,
        x: f32,
        chunks: i32,
        grid_width: u8,
        expected_role: &str,
    ) -> i16 {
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
        self.send(&[134, 0, 6, 0, grid_width]).await;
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
        let decoded = PlayerRolePacket::decode(&role.payload).unwrap();
        assert_eq!(decoded.online_id, OnlineId(id));
        assert_eq!(decoded.role.name, expected_role);
        if expected_role == "user" {
            assert_eq!(role.payload.len(), 54);
            assert_eq!(decoded.role, WireRole::user());
        }
        self.joined_role = Some(decoded.role);
        let server_map = self.game_reply(packet_id::SERVER_MAP).await;
        let flags = if grid_width <= 17 { 9 } else { 16 };
        assert_eq!(server_map.payload.len(), 10 + flags + 4);
        assert!(server_map.payload[10..10 + flags].iter().all(|b| *b == 1));
        assert_eq!(&server_map.payload[10 + flags..], &[0; 4]);
        let decoded_map = ServerMapPacket::decode(&server_map.payload).unwrap();
        assert_eq!(decoded_map.slot, 0);
        assert_eq!(decoded_map.chunk_grid_width, grid_width);
        let climate = self.game_reply(packet_id::CLIMATE_MANAGER).await;
        assert_eq!(climate.payload.len() + 3, 152);
        self.join_climate = Some(ClimateManagerPacket::decode(&climate.payload).unwrap());
        let clock = self.game_reply(packet_id::SYNC_CLOCK).await;
        GameTimePacket::decode(&clock.payload).unwrap();
        let meta = self.game_reply(packet_id::META_DATA).await;
        assert_eq!(meta.payload.len() + 3, 19);
        assert_eq!(
            MetaDataPacket::decode(&meta.payload).unwrap(),
            MetaDataPacket
        );
        if let Some(blob) = saved {
            let stats = self.game_reply(packet_id::PLAYER_STATS).await;
            let stats = PlayerStatsPacket::decode(&stats.payload).unwrap();
            assert_eq!(stats.online_id, OnlineId(id));
            let player = CreatePlayerResponse::decode_saved(0, &blob, &stats).unwrap();
            assert_eq!(player.pos.x, x);
            assert!(player.display_name.eq_ignore_ascii_case(name));
            assert_eq!(player.descriptor.id, i32::from(id) + 1);
            for (index, item) in player
                .inventory
                .iter()
                .filter(|item| !matches!(item.kind, SpawnItemKind::WorldItem(_)))
                .enumerate()
            {
                assert_eq!(
                    item.item_id,
                    STARTER_ITEM_BASE + i32::from(id) * 128 + index as i32 + 1
                );
            }
            assert!(player.descriptor.forename.eq_ignore_ascii_case(name));
            for (slot, index) in [("base:belt", 0), ("base:pants", 1)] {
                assert!(
                    player
                        .worn
                        .iter()
                        .any(|(location, item)| location == slot && *item == index),
                    "missing original saved starter clothing reference {slot}/{index}"
                );
            }
        }
        id
    }

    pub async fn expect_remote(&mut self, name: &str, id: i16) {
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

    pub async fn items(&mut self, container: ContainerId) -> Vec<InventoryItem> {
        let frame = self
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
        let add = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(add.container, Some(container));
        add.items
    }

    pub async fn request_items(&mut self, container: ContainerId) {
        let request = RequestItemsForContainerPacket {
            player_id: 0,
            container,
        };
        self.send(&request.encode().unwrap().encode()).await;
    }

    pub async fn expect_open_door(&mut self, square: SquareCoord, index: i16) {
        let frame = self.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        let door = SyncIsoObjectPacket::decode(&frame.payload).unwrap();
        assert_eq!((door.square, door.object_index), (square, index));
        assert!(door.is_open && !door.locked);
    }

    pub async fn ping(&mut self) {
        self.send_control(Control::ConnectedPing { ping_time: 456 })
            .await;
        assert!(matches!(
            self.recv_control().await,
            Control::ConnectedPong { ping_time: 456, .. }
        ));
    }

    pub async fn expect_disconnect(&mut self) {
        assert_eq!(
            self.recv_control().await,
            Control::DisconnectionNotification
        );
    }

    pub async fn expect_server_quit_and_disconnect(&mut self) {
        let quit = self.game_reply_skip_heartbeat(packet_id::SERVER_QUIT).await;
        assert_eq!(quit.encode().as_ref(), &[0x86, 0x00, 0x6c]);
        assert_eq!(
            ServerQuitPacket::decode(&quit.payload).unwrap(),
            ServerQuitPacket
        );
        self.expect_disconnect().await;
    }
}
