//! Stock faction wire and persistence on a headless localhost world.

use std::time::Duration;

use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};
use barricade_server::config::ServerConfig;

use super::{next_matching, send};
use crate::udp::{Client, SPAWN, TestServer};

// Directional C->S requests use the verified stock wire bytes in this client fixture.
fn inbound(id: PacketId, payload: &'static [u8]) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: payload.to_vec().into(),
    }
}

async fn expect_sync(client: &mut Client, expected: &FactionSyncPacket) {
    let frame = next_matching(client, FACTION_SYNC, |_| true).await;
    assert_eq!(
        FactionSyncPacket::decode(&frame.payload).unwrap(),
        *expected
    );
}

async fn expect_join(client: &mut Client) -> i32 {
    let frame = next_matching(client, PLAYER_JOIN_CHAT, |frame| {
        PlayerJoinChatPacket::decode(&frame.payload)
            .is_ok_and(|join| join.chat_type == CHAT_TYPE_FACTION)
    })
    .await;
    let join = PlayerJoinChatPacket::decode(&frame.payload).unwrap();
    assert_eq!(join.chat_type, CHAT_TYPE_FACTION);
    assert_eq!(join.tab_id, 0);
    assert!(join.whisper_players.is_none());
    join.chat_id
}

async fn expect_leave(client: &mut Client, chat_id: i32) {
    let frame = next_matching(client, PLAYER_LEAVE_CHAT, |_| true).await;
    assert_eq!(
        PlayerLeaveChatPacket::decode(&frame.payload).unwrap(),
        PlayerLeaveChatPacket {
            chat_id,
            chat_type: CHAT_TYPE_FACTION
        }
    );
}

async fn invite_and_answer(
    owner: &mut Client,
    invitee: &mut Client,
    username: &str,
    accepted: bool,
) -> FactionAcceptPacket {
    let invitation = FactionInvitePacket {
        faction: "Foxes".into(),
        host: "alice".into(),
        invited: username.into(),
    };
    send(owner, invitation.encode().unwrap()).await;
    let forward = next_matching(invitee, FACTION_INVITE, |_| true).await;
    assert_eq!(
        FactionInvitePacket::decode(&forward.payload).unwrap(),
        invitation
    );
    let response = FactionAcceptPacket {
        invite: invitation,
        accepted,
    };
    send(invitee, response.encode().unwrap()).await;
    response
}

async fn expect_answer(owner: &mut Client, expected: &FactionAcceptPacket) {
    let frame = next_matching(owner, FACTION_ACCEPT, |_| true).await;
    assert_eq!(
        FactionAcceptPacket::decode(&frame.payload).unwrap(),
        *expected
    );
}

async fn expect_remote(client: &mut Client, username: &str) {
    let frame = next_matching(client, CONNECTED_PLAYER, |frame| {
        ConnectedPlayerPacket::decode(&frame.payload).is_ok_and(|p| p.username == username)
    })
    .await;
    assert_eq!(
        ConnectedPlayerPacket::decode(&frame.payload)
            .unwrap()
            .username,
        username
    );
}

async fn assert_no_faction_chat(client: &mut Client, chat_id: i32) {
    let leak = tokio::time::timeout(Duration::from_millis(250), async {
        loop {
            if let WireEnvelope::Game(frame) = client.receive_app().await
                && frame.id == CHAT_MESSAGE_TO_PLAYER
                && ChatMessagePacket::peek_chat_id(&frame.payload) == Ok(chat_id)
            {
                return;
            }
        }
    })
    .await;
    assert!(leak.is_err(), "nonmember received a private faction chat");
}

#[tokio::test]
async fn tz35_factions_create_tag_invite_chat_kick_leave_restart() {
    let config = || ServerConfig {
        strict_unknown_packets: true,
        ..Default::default()
    };
    let server = TestServer::start(config()).await;
    let x = SPAWN.x as f32 + 0.5;

    let mut alice = server.connect().await;
    alice.enter_world("alice", x, 1).await;
    let mut bob = server.connect().await;
    let bob_id = bob.enter_world("bob", x, 1).await;
    tokio::join!(
        expect_remote(&mut alice, "bob"),
        expect_remote(&mut bob, "alice")
    );
    let mut outsider = server.connect().await;
    outsider.enter_world("charlie", x, 1).await;
    tokio::join!(
        expect_remote(&mut alice, "charlie"),
        expect_remote(&mut bob, "charlie")
    );
    // The newcomer receives the existing players in map iteration order.
    let mut peers = Vec::new();
    for _ in 0..2 {
        let frame = next_matching(&mut outsider, CONNECTED_PLAYER, |_| true).await;
        peers.push(
            ConnectedPlayerPacket::decode(&frame.payload)
                .unwrap()
                .username,
        );
    }
    peers.sort();
    assert_eq!(peers, ["alice", "bob"]);

    send(
        &mut alice,
        inbound(FACTION_CREATE, b"\x00\x05Foxes\x00\x05alice"),
    )
    .await;
    let mut expected = FactionSyncPacket {
        title: "Foxes".into(),
        owner: "alice".into(),
        members: Vec::new(),
        tag: None,
    };
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected),
        expect_sync(&mut outsider, &expected)
    );
    let chat_id = expect_join(&mut alice).await;

    let tag = FactionTag {
        text: "FOX".into(),
        abgr: 0xff654321,
    };
    send(
        &mut alice,
        inbound(
            FACTION_CHANGE_TAG,
            b"\x00\x05Foxes\x01\x00\x03FOX\xff\x65\x43\x21",
        ),
    )
    .await;
    expected.tag = Some(tag);
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected),
        expect_sync(&mut outsider, &expected)
    );

    let declined = invite_and_answer(&mut alice, &mut outsider, "charlie", false).await;
    expect_answer(&mut alice, &declined).await;
    let accepted = invite_and_answer(&mut alice, &mut bob, "bob", true).await;
    expected.members.push("bob".into());
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected),
        expect_sync(&mut outsider, &expected)
    );
    expect_answer(&mut alice, &accepted).await;
    assert_eq!(expect_join(&mut bob).await, chat_id);

    // Faction messages reach the joined peer, not the nearby nonmember.
    let private = ChatMessagePacket {
        chat_id,
        author: "alice".into(),
        text: "Our safehouse at dawn.".into(),
        tail: ChatMessageTail::Empty,
    };
    send(&mut alice, private.encode_from_player().unwrap()).await;
    let received = next_matching(&mut bob, CHAT_MESSAGE_TO_PLAYER, |_| true).await;
    assert_eq!(
        ChatMessagePacket::decode_for_type(&received.payload, CHAT_TYPE_FACTION).unwrap(),
        private
    );
    assert_no_faction_chat(&mut outsider, chat_id).await;

    let remove = inbound(FACTION_REMOVE_MEMBER, b"\x00\x05Foxes\x00\x03bob");
    send(&mut alice, remove.clone()).await;
    expected.members.clear();
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected),
        expect_sync(&mut outsider, &expected)
    );
    expect_leave(&mut bob, chat_id).await;

    // Rejoining makes the persisted member record nonempty and exercises chat
    // re-subscription, not merely a persisted empty faction title.
    let accepted = invite_and_answer(&mut alice, &mut bob, "bob", true).await;
    expected.members.push("bob".into());
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected),
        expect_sync(&mut outsider, &expected)
    );
    expect_answer(&mut alice, &accepted).await;
    assert_eq!(expect_join(&mut bob).await, chat_id);
    let stats = FactionStatsPacket {
        player_id: 0,
        show_tag: false,
        faction_pvp: true,
    };
    send(&mut bob, stats.encode().unwrap()).await;
    let stats_server = FactionStatsPacket {
        player_id: bob_id,
        ..stats
    };
    let updated = next_matching(&mut alice, FACTION_STATS, |_| true).await;
    assert_eq!(
        FactionStatsPacket::decode(&updated.payload).unwrap(),
        stats_server
    );
    let updated = next_matching(&mut bob, FACTION_STATS, |_| true).await;
    assert_eq!(
        FactionStatsPacket::decode(&updated.payload).unwrap(),
        stats_server
    );
    let updated = next_matching(&mut outsider, FACTION_STATS, |_| true).await;
    assert_eq!(
        FactionStatsPacket::decode(&updated.payload).unwrap(),
        stats_server
    );

    let (_, dir) = server.shutdown_and_save().await;
    drop((alice, bob, outsider));
    let bytes = std::fs::read(dir.0.join("world.barricadedb")).unwrap();
    assert!(bytes.windows(4).any(|tag| tag == b"FAC1"));
    let restarted = TestServer::start_in(config(), dir).await;
    let mut alice = restarted.connect().await;
    alice.enter_world("alice", x, 1).await;
    expect_sync(&mut alice, &expected).await;
    assert_eq!(expect_join(&mut alice).await, chat_id);
    let mut bob = restarted.connect().await;
    let new_bob_id = bob.enter_world("bob", x, 1).await;
    expect_sync(&mut bob, &expected).await;
    assert_eq!(expect_join(&mut bob).await, chat_id);
    let updated = next_matching(&mut bob, FACTION_STATS, |_| true).await;
    assert_eq!(
        FactionStatsPacket::decode(&updated.payload).unwrap(),
        FactionStatsPacket {
            player_id: new_bob_id,
            ..stats
        }
    );

    // A member is allowed to leave voluntarily (same FactionRemoveMember opcode).
    send(&mut bob, remove).await;
    expected.members.clear();
    tokio::join!(
        expect_sync(&mut alice, &expected),
        expect_sync(&mut bob, &expected)
    );
    expect_leave(&mut bob, chat_id).await;
    restarted.stop().await;
}
