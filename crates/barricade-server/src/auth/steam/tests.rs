use super::*;
use crate::handler::ServerCommand;
use crate::handler::notices::poll_peer_session;
use crate::rate_limit::PeerRateLimiter;
use crate::session::{SessionManager, SessionState};
use barricade_core::ServerTick;
use barricade_protocol::{GamePacketFrame, packet_id};
use barricade_raknet::DisconnectReason;
use std::time::Duration;
#[path = "../../../tests/common/steam_fixture.rs"]
mod fixture;
use fixture::*;

#[test]
fn revocation_sends_kicked_then_disconnect_for_the_verified_session() {
    let key = conn();
    let now = Duration::ZERO;
    let mut sessions = SessionManager::new(1).unwrap();
    sessions
        .admit_peer(
            key.peer,
            key.addr,
            key.guid,
            1400,
            ServerTick(0),
            PeerRateLimiter::new(25, 25, 5, None),
        )
        .unwrap();
    let s = sessions.get_mut(key.peer).unwrap();
    assert_eq!(s.session_generation, key.generation);
    let mut auth = SteamTicketAuth::new(verifier(
        key,
        [Ok(Some(FAMILY)), Err(SteamAuthError::Revoked)],
    ))
    .unwrap();
    auth.begin_auth_session(key, proof(), now).unwrap();
    let (result, commands) = poll_peer_session(&mut auth, s, now, &open());
    assert_eq!(result, AuthResult::Verified(FAMILY));
    assert!(commands.is_empty());
    s.state = SessionState::InWorld;
    let (result, commands) = poll_peer_session(&mut auth, s, now, &open());
    assert_eq!(result, AuthResult::Revoked(SteamAuthError::Revoked));
    assert_eq!(s.state, SessionState::Disconnecting);
    let [
        ServerCommand::Send(packet),
        ServerCommand::Disconnect {
            peer,
            reason: DisconnectReason::Kicked,
        },
    ] = commands.as_slice()
    else {
        panic!("expected notice then disconnect")
    };
    assert_eq!(*peer, key.peer);
    assert_eq!(packet.peer, key.peer);
    assert_eq!(
        GamePacketFrame::decode(packet.payload.clone()).unwrap().id,
        packet_id::KICKED
    );
}

#[test]
fn saved_owner_ban_denies_a_verified_borrower_before_account_login() {
    let tmp = crate::common::TestDir::new();
    let mut store = crate::auth::AccountStore::open(&tmp.0).unwrap();
    store.create_account("owner", "test-proof").unwrap();
    store.bind_steam_id("owner", OWNER).unwrap();
    store.set_banned("owner", true, None).unwrap();
    let reopened = crate::auth::AccountStore::open(&tmp.0).unwrap();
    let key = conn();
    let now = Duration::ZERO;
    let mut auth = SteamTicketAuth::new(verifier(key, [Ok(Some(FAMILY))])).unwrap();
    auth.begin_auth_session(key, proof(), now).unwrap();
    assert_eq!(
        auth.poll_auth_result(key, now, &reopened),
        AuthResult::Denied(SteamAuthError::Banned)
    );
}
