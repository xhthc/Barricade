use barricade_server::auth::steam::*;
use std::sync::Arc;
use std::time::Duration;
#[path = "common/steam_fixture.rs"]
mod fixture;
use fixture::*;

#[test]
fn nosteam_only_accepts_loopback_by_default_and_never_issues_steam_identity() {
    for addr in ["0.0.0.0:0", "[::]:0", "192.0.2.1:0"] {
        assert!(matches!(
            NoSteamLoopbackAuth::for_bind(addr.parse().unwrap(), false),
            Err(SteamAuthError::NonLoopback)
        ));
    }
    for addr in ["127.1.2.3:0", "[::1]:0"] {
        assert!(NoSteamLoopbackAuth::for_bind(addr.parse().unwrap(), false).is_ok());
    }
    let key = conn();
    let now = Duration::ZERO;
    let mut auth = NoSteamLoopbackAuth::default();
    assert_eq!(
        auth.poll_auth_result(key, now, &open()),
        AuthResult::Denied(SteamAuthError::MissingSession)
    );
    assert_eq!(
        auth.begin_auth_session(key, proof(), now),
        Err(SteamAuthError::WrongProof)
    );
    auth.begin_auth_session(key, AuthProof::NoSteam, now)
        .unwrap();
    assert_eq!(
        auth.poll_auth_result(key, now, &open()),
        AuthResult::NoSteam
    );
    auth.end_auth_session(key);
    let remote = AuthConnection {
        addr: "192.0.2.8:123".parse().unwrap(),
        ..key
    };
    assert_eq!(
        auth.begin_auth_session(remote, AuthProof::NoSteam, now),
        Err(SteamAuthError::NonLoopback)
    );
    let mut exposed = NoSteamLoopbackAuth::for_bind("0.0.0.0:0".parse().unwrap(), true).unwrap();
    exposed
        .begin_auth_session(remote, AuthProof::NoSteam, now)
        .unwrap();
    assert_eq!(
        exposed.poll_auth_result(remote, now, &open()),
        AuthResult::NoSteam
    );
}

#[test]
fn stock_verifier_rejects_tickets_and_no_steam_fallback() {
    assert!(matches!(
        SteamTicketAuth::new(NoSteamBackend),
        Err(SteamAuthError::NotConfigured)
    ));
    let mut a = SteamTicketAuth::<NoSteamBackend>::default();
    let key = conn();
    let now = Duration::ZERO;
    assert_eq!(
        a.begin_auth_session(key, proof(), now),
        Err(SteamAuthError::NotConfigured)
    );
    assert_eq!(
        a.begin_auth_session(key, AuthProof::NoSteam, now),
        Err(SteamAuthError::WrongProof)
    );
    for bytes in [&[][..], &[42; MAX_STEAM_TICKET_BYTES + 1][..]] {
        assert_eq!(
            a.begin_auth_session(
                key,
                AuthProof::Ticket {
                    claimed_steam_id: USER,
                    bytes
                },
                now
            ),
            Err(SteamAuthError::InvalidTicket)
        );
    }
    for id in [0, 42, u64::MAX, USER & !0xffff_ffff] {
        assert_eq!(
            a.begin_auth_session(
                key,
                AuthProof::Ticket {
                    claimed_steam_id: id,
                    bytes: &[42]
                },
                now
            ),
            Err(SteamAuthError::InvalidIdentity)
        );
    }
}

#[test]
fn pending_and_stale_generation_cannot_approve_reused_peer() {
    let key = conn();
    let next = AuthConnection {
        generation: key.generation + 1,
        ..key
    };
    let now = Duration::ZERO;
    let mut a = SteamTicketAuth::new(verifier(key, [Ok(Some(FAMILY))])).unwrap();
    a.begin_auth_session(key, proof(), now).unwrap();
    assert_eq!(
        a.begin_auth_session(next, proof(), now),
        Err(SteamAuthError::Duplicate)
    );
    a.end_auth_session(key);
    a.begin_auth_session(next, proof(), now).unwrap();
    assert_eq!(
        a.poll_auth_result(key, now, &open()),
        AuthResult::Denied(SteamAuthError::MissingSession)
    );
    assert_eq!(a.poll_auth_result(next, now, &open()), AuthResult::Pending);
    assert_eq!(
        a.poll_auth_result(next, now + Duration::from_secs(15), &open()),
        AuthResult::Denied(SteamAuthError::TimedOut)
    );
}

#[test]
fn verifies_borrower_and_owner_separately_and_rechecks_bans() {
    let key = conn();
    let now = Duration::ZERO;
    for banned in [USER, OWNER] {
        let mut a = SteamTicketAuth::new(verifier(key, [Ok(None), Ok(Some(FAMILY))])).unwrap();
        a.begin_auth_session(key, proof(), now).unwrap();
        assert_eq!(a.poll_auth_result(key, now, &open()), AuthResult::Pending);
        assert_eq!(
            a.poll_auth_result(key, now, &open()),
            AuthResult::Verified(FAMILY)
        );
        assert_eq!(
            a.poll_auth_result(key, now, &Bans(|id| Ok(id == banned))),
            AuthResult::Revoked(SteamAuthError::Banned)
        );
    }
}

#[test]
fn rejects_unrelated_or_invalid_users_and_storage_failures() {
    let key = conn();
    let now = Duration::ZERO;
    for result in [
        Ok(Some(SteamIdentity {
            steam_id: USER + 1,
            ..FAMILY
        })),
        Ok(Some(SteamIdentity {
            owner_steam_id: 0,
            ..FAMILY
        })),
        Err(SteamAuthError::InvalidIdentity),
    ] {
        let mut a = SteamTicketAuth::new(verifier(key, [result])).unwrap();
        a.begin_auth_session(key, proof(), now).unwrap();
        assert_eq!(
            a.poll_auth_result(key, now, &open()),
            AuthResult::Denied(SteamAuthError::InvalidIdentity)
        );
    }
    let mut a = SteamTicketAuth::new(verifier(key, [Ok(Some(FAMILY))])).unwrap();
    a.begin_auth_session(key, proof(), now).unwrap();
    assert_eq!(
        a.poll_auth_result(key, now, &Bans(|_| Err(SteamAuthError::Unavailable))),
        AuthResult::Denied(SteamAuthError::Unavailable)
    );
}

#[test]
fn active_sdk_sessions_closed_once_on_drop_or_explicit_end() {
    let key = conn();
    let now = Duration::ZERO;
    for explicit in [false, true] {
        let mock = verifier(key, []);
        let ended = Arc::clone(&mock.ended);
        {
            let mut a = SteamTicketAuth::new(mock).unwrap();
            a.begin_auth_session(key, proof(), now).unwrap();
            if explicit {
                a.end_auth_session(key);
                a.end_auth_session(key);
            }
        }
        assert_eq!(&*ended.lock().unwrap(), &[key]);
    }
}

#[test]
fn a_config_file_cannot_enable_the_cli_only_network_override() {
    let encoded = "bind_addr = '0.0.0.0:0'\nallow_insecure_nosteam_bind = true";
    assert!(toml::from_str::<barricade_server::config::ServerConfig>(encoded).is_err());
}
