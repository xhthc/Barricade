#![cfg(test)]

mod common;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/scenarios/zombies.rs"]
mod zombies;

use barricade_core::{ChunkCoord, OnlineId};
use barricade_protocol::packets::*;
use barricade_protocol::{PacketId, PacketWriter, packet_id};
use barricade_raknet::wire::ConnectedControlPacket as Control;
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use std::time::Duration;
use tokio::time::timeout;
use udp::*;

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
    alice.game_reply(packet_id::SERVER_MAP).await;

    let first = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&first.payload[..2], &a.to_be_bytes());
    let heartbeat = {
        let update = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE);
        tokio::pin!(update);
        assert!(
            timeout(Duration::from_millis(1800), &mut update)
                .await
                .is_err(),
            "early heartbeat"
        );

        // Wait up to 4.5s (well inside stock client's 5s timeoutRemotePlayers cutoff) for keepalive 0x000D.
        timeout(Duration::from_millis(2_700), update)
            .await
            .expect("observer must receive silent-player 0x000D heartbeat before 5s cutoff")
    };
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
    bob.game_reply(packet_id::SERVER_MAP).await;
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
async fn returning_player_case_insensitive_grid_width_and_join_sync_over_udp() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut initial = server.connect().await;
    initial.enter_world_with_grid("Alice", 10695.5, 1, 12).await;
    let (_, dir) = server.shutdown_and_save().await;

    // Returning under different ASCII casing with vanilla max grid width 20 skips CreatePlayer,
    // still receives ServerMap(width=20) + MetaData on PlayerConnect, and gets initial PlayerStats
    // ordered on channel 0 behind ConnectedPlayer.
    let restarted = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut returning = restarted.connect().await;
    returning
        .enter_world_with_grid("alice", 10695.5, 1, 20)
        .await;
    restarted.stop().await;
}
