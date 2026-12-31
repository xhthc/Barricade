#![cfg(test)]

//! Exercises login and world authorization through the same UDP handshake as a client.
//! The bind test covers the actual server entry point; a Valve backend is not configured.

mod common;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/scenarios/world_checks.rs"]
mod world_checks;

use barricade_core::OnlineId;
use barricade_protocol::packets::*;
use barricade_protocol::{PacketWriter, packet_id};
use barricade_server::BoundServer;
use barricade_server::auth::{AccountRole, AccountStore, AuthMode};
use barricade_server::config::ServerConfig;
use udp::{Client, LOCAL, TestServer};

async fn login_denied(server: &TestServer, user: &str, password: &str, reason: &str) {
    let mut client = server.connect().await;
    client.login_as(user, password, false).await;
    let denial = client.game_reply(packet_id::ACCESS_DENIED).await;
    let mut wire = denial.reader();
    assert_eq!(wire.read_pz_string_i16().unwrap(), reason);
    wire.ensure_eof().unwrap();
    client.expect_disconnect().await;
}

fn accounts(mode: AuthMode) -> ServerConfig {
    ServerConfig {
        auth_mode: mode,
        allow_empty_password: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn password_whitelist_and_ban_survive_server_restarts() {
    // All credentials here are synthetic test values, never client captures.
    let password = "s".repeat(60);
    let server = TestServer::start(accounts(AuthMode::AutoCreate)).await;
    let mut first = server.connect().await;
    first.login_as("Survivor", &password, false).await;
    assert!(first.load_through_world_map("Survivor").await.is_none());
    first.load_after_world_map().await;
    let (_, dir) = server.shutdown_and_save().await;
    let saved = std::fs::read(dir.0.join("accounts.barricadedb")).unwrap();
    assert!(
        !saved
            .windows(password.len())
            .any(|window| window == password.as_bytes())
    );

    let server = TestServer::start_in(accounts(AuthMode::AutoCreate), dir).await;
    login_denied(
        &server,
        "survivor",
        &"t".repeat(60),
        "InvalidUsernamePassword",
    )
    .await;
    let mut accepted = server.connect().await;
    accepted.login_as("Survivor", &password, false).await;
    assert!(accepted.load_through_world_map("Survivor").await.is_none());
    let (_, dir) = server.shutdown_and_save().await;
    let server = TestServer::start_in(accounts(AuthMode::Whitelist), dir).await;
    login_denied(&server, "stranger", &password, "InvalidUsernamePassword").await;
    login_denied(&server, "Survivor", &password, "AccessDenied").await;
    let (_, dir) = server.shutdown_and_save().await;
    AccountStore::open(&dir.0)
        .unwrap()
        .set_whitelisted("survivor", true)
        .unwrap();
    let server = TestServer::start_in(accounts(AuthMode::Whitelist), dir).await;
    let mut whitelisted = server.connect().await;
    whitelisted.login_as("Survivor", &password, false).await;
    assert!(
        whitelisted
            .load_through_world_map("Survivor")
            .await
            .is_none()
    );
    let (_, dir) = server.shutdown_and_save().await;
    AccountStore::open(&dir.0)
        .unwrap()
        .set_banned("Survivor", true, Some("test"))
        .unwrap();
    let server = TestServer::start_in(accounts(AuthMode::Whitelist), dir).await;
    login_denied(&server, "Survivor", &password, "Banned").await;
    server.stop().await;
}

#[tokio::test]
async fn checksum_must_match_between_world_map_and_last_resource() {
    let lua = "a".repeat(32);
    let script = "b".repeat(32);
    let animation = "c".repeat(32);
    let server = TestServer::start(ServerConfig {
        do_lua_checksum: true,
        lua_checksum: Some(lua.clone()),
        script_checksum: Some(script.clone()),
        animation_checksum: Some(animation.clone()),
        ..Default::default()
    })
    .await;
    let mut good = server.connect().await;
    good.begin_login("match", true).await;
    assert!(good.load_through_world_map("match").await.is_none());
    let match_totals = ChecksumPacket::Totals {
        lua: lua.clone(),
        script: script.clone(),
        animation: animation.clone(),
    };
    good.send(&match_totals.encode().unwrap().encode()).await;
    let reply = good.game_reply(packet_id::CHECKSUM).await;
    assert_eq!(
        ChecksumPacket::decode(&reply.payload, ChecksumSender::Server).unwrap(),
        ChecksumPacket::Result {
            lua: true,
            script: true,
            animation: true
        }
    );
    good.load_after_world_map().await;

    let mut bad = server.connect().await;
    bad.begin_login("mismatch", true).await;
    assert!(bad.load_through_world_map("mismatch").await.is_none());
    let mismatch = ChecksumPacket::Totals {
        lua,
        script: "d".repeat(32),
        animation,
    };
    bad.send(&mismatch.encode().unwrap().encode()).await;
    let denied = bad.game_reply(packet_id::ACCESS_DENIED).await;
    assert!(!denied.reader().read_pz_string_i16().unwrap().is_empty());
    bad.expect_disconnect().await;

    let mut missing = server.connect().await;
    missing.begin_login("missing", true).await;
    assert!(missing.load_through_world_map("missing").await.is_none());
    missing.send(&[0x86, 0, 0x2b, 1, 5]).await;
    missing.game_reply(packet_id::ACCESS_DENIED).await;
    missing.expect_disconnect().await;
    good.ping().await;
    server.stop().await;
}

async fn slash(client: &mut Client, command: &str) {
    let mut out = PacketWriter::new();
    out.write_bytes(&[0x86, 0, 0x71]);
    out.write_pz_string_i16(command).unwrap();
    client.send(out.as_slice()).await;
}

async fn feedback(client: &mut Client, text: &str) {
    let reply = client
        .game_reply_skip_heartbeat(packet_id::CHAT_MESSAGE_TO_PLAYER)
        .await;
    let message = ChatMessagePacket::decode_for_type(&reply.payload, CHAT_TYPE_SERVER).unwrap();
    assert_eq!(message.chat_id, 5);
    assert_eq!(message.text, text);
}

#[tokio::test]
async fn moderation_checks_requester_and_persists_role_and_ban() {
    let dir = common::TestDir::new();
    let mut store = AccountStore::open(&dir.0).unwrap();
    let password = "x".repeat(60);
    for username in ["admin", "bob"] {
        store.create_account(username, &password).unwrap();
    }
    store.set_role("admin", AccountRole::Admin).unwrap();
    drop(store);
    let server = TestServer::start_in(accounts(AuthMode::AutoCreate), dir).await;
    let mut admin = server.connect().await;
    let a = admin
        .enter_world_with_role("admin", 10695.5, 1, 13, "admin")
        .await;
    let mut bob = server.connect().await;
    let b = bob.enter_world("bob", 10695.5, 1).await;
    admin.expect_remote("bob", b).await;
    bob.expect_remote("admin", a).await;
    for command in ["/kick admin", "/banuser admin"] {
        slash(&mut bob, command).await;
        feedback(&mut bob, "Permission denied.").await;
    }
    admin.ping().await;

    slash(&mut admin, "/setaccesslevel bob moderator").await;
    let changed = bob.game_reply_skip_heartbeat(packet_id::PLAYER_ROLE).await;
    let role = PlayerRolePacket::decode(&changed.payload).unwrap();
    assert_eq!(role.online_id, OnlineId(b));
    assert_eq!(role.role.name, "moderator");
    assert!(role.role.capabilities.contains(&CapabilityId::KICK_USER));

    slash(&mut admin, "/kick bob").await;
    bob.game_reply_skip_heartbeat(packet_id::KICKED).await;
    bob.expect_disconnect().await;
    let (_, dir) = server.shutdown_and_save().await;
    let server = TestServer::start_in(accounts(AuthMode::AutoCreate), dir).await;
    let mut admin = server.connect().await;
    let a = admin
        .enter_world_with_role("admin", 10695.5, 1, 13, "admin")
        .await;
    let mut bob = server.connect().await;
    let b = bob
        .enter_world_with_role("bob", 10695.5, 1, 13, "moderator")
        .await;
    admin.expect_remote("bob", b).await;
    bob.expect_remote("admin", a).await;
    slash(&mut admin, "/banuser bob").await;
    bob.game_reply_skip_heartbeat(packet_id::KICKED).await;
    bob.expect_disconnect().await;
    let (_, dir) = server.shutdown_and_save().await;
    let server = TestServer::start_in(accounts(AuthMode::AutoCreate), dir).await;
    login_denied(&server, "bob", &password, "Banned").await;
    server.stop().await;
}

#[tokio::test]
async fn nosteam_never_binds_public_by_default_or_substitutes_for_steam() {
    let dir = common::TestDir::new();
    for addr in ["0.0.0.0:0", "[::]:0"] {
        let result = BoundServer::bind(ServerConfig {
            bind_addr: addr.parse().unwrap(),
            save_dir: dir.0.clone(),
            ..Default::default()
        })
        .await;
        assert!(result.err().unwrap().to_string().contains("NoSteam"));
    }
    for insecure in [false, true] {
        let result = BoundServer::bind(ServerConfig {
            bind_addr: LOCAL.parse().unwrap(),
            save_dir: dir.0.clone(),
            steam_auth_required: true,
            allow_insecure_nosteam_bind: insecure,
            ..Default::default()
        })
        .await;
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("SteamAuthNotConfigured")
        );
    }
    let server = TestServer::start_in(ServerConfig::default(), dir).await;
    let mut local = server.connect().await;
    local.ping().await;
    server.stop().await;
}
