use super::*;
use crate::chunks::FlatWorldChunkProvider;
use crate::common::TestDir;
use crate::config::ServerConfig;
use barricade_core::WorldPos;
use barricade_protocol::PacketWriter;
use barricade_protocol::packets::CHAT_TYPE_SERVER;

const MOD: PeerId = PeerId(17);
const GUEST: PeerId = PeerId(18);
const POS: WorldPos = WorldPos {
    x: 30.0,
    y: 1.0,
    z: 0,
};

fn add(
    sessions: &mut SessionManager,
    world: &mut WorldState,
    peer: PeerId,
    name: &str,
    x: f32,
) -> OnlineId {
    let id = sessions
        .admit_peer(
            peer,
            ([127, 0, 0, 1], 42).into(),
            peer.0,
            1400,
            world.tick(),
            crate::tests::test_limiter(),
        )
        .unwrap();
    let s = sessions.get_mut(peer).unwrap();
    s.username = Some(name.into());
    s.state = SessionState::InWorld;
    assert!(world.spawn_player(id, peer, name.to_owned(), WorldPos { x, ..POS }));
    world.refresh_chunk_interest(id);
    id
}

fn slash(line: &str) -> GamePacketFrame {
    let mut w = PacketWriter::new();
    w.write_pz_string_i16(line).unwrap();
    GamePacketFrame {
        id: packet_id::RECEIVE_COMMAND,
        payload: w.finish(),
    }
}

#[test]
fn command_permissions_are_the_intersection_of_packet_and_operation() {
    for id in [packet_id::RECEIVE_COMMAND, packet_id::BAN_UNBAN_USER_ACTION] {
        assert!(!allowed(
            AccountRole::User,
            id,
            &Operation::Kick(String::new())
        ));
        assert!(allowed(
            AccountRole::Admin,
            id,
            &Operation::Kick(String::new())
        ));
    }
    assert!(allowed(
        AccountRole::Moderator,
        packet_id::RECEIVE_COMMAND,
        &Operation::Kick(String::new())
    ));
    assert!(!allowed(
        AccountRole::Moderator,
        packet_id::BAN_UNBAN_USER_ACTION,
        &Operation::Kick(String::new())
    ));
    assert!(!allowed(
        AccountRole::Moderator,
        packet_id::NETWORK_USER_ACTION,
        &Operation::SetRole(AccountRole::Admin)
    ));
    assert!(allowed(
        AccountRole::Moderator,
        packet_id::TELEPORT_TO_HIM_USER_ACTION,
        &Operation::GoTo
    ));
    for r in [AccountRole::User, AccountRole::Moderator] {
        assert_eq!(wire_role(r).capabilities, capabilities(r));
    }
    let admin = wire_role(AccountRole::Admin);
    assert_eq!(admin.capabilities, Cap::all());
    assert!(
        capabilities(AccountRole::Admin)
            .iter()
            .all(|cap| admin.capabilities.contains(cap))
    );
}

#[test]
fn teleport_updates_authoritative_location_and_drops_stale_movement() {
    let mut world = WorldState::default();
    let mut sessions = SessionManager::new(2).unwrap();
    let id = add(&mut sessions, &mut world, MOD, "operator", -210.0);
    add(&mut sessions, &mut world, GUEST, "guest", POS.x);
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        ..Default::default()
    };
    let mut handler =
        ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), POS, &mut world).unwrap();
    let movement = barricade_protocol::packets::PlayerUpdateReliable {
        player_slot: 0,
        prediction_type: 0,
        pos: WorldPos { x: -210.5, ..POS },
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
    .unwrap();
    handler
        .dispatch(
            &mut sessions,
            &mut world,
            MOD,
            barricade_protocol::WireEnvelope::Game(movement),
        )
        .ok()
        .unwrap();
    let s = sessions.get(MOD).unwrap();
    assert!(s.last_movement_tx.is_some() && s.last_movement_packet.is_some());
    let mut out = Vec::new();
    assert!(relocate(&mut sessions, &mut world, Some(MOD), Some(GUEST), &mut out).unwrap());
    assert_eq!(world.player(id).unwrap().pos, POS);
    assert!(
        world
            .subscribers_for_chunk(world.player(id).unwrap().chunk())
            .unwrap()
            .contains(&id)
    );
    let s = sessions.get(MOD).unwrap();
    assert!(s.last_movement_tx.is_none() && s.last_movement_packet.is_none());
    let ServerCommand::Send(r) = &out[0] else {
        panic!("missing relocation")
    };
    assert_eq!(r.peer, MOD);
    let f = GamePacketFrame::decode(r.payload.clone()).unwrap();
    assert_eq!(f.id, packet_id::TELEPORT);
    assert_eq!(f.payload.len(), 14);
    assert_eq!(TeleportPacket::decode(&f.payload).unwrap().online_id, id);
}

#[test]
fn enrollment_during_open_session_does_not_elevate_the_guest() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        ..Default::default()
    };
    let mut world = WorldState::default();
    let mut handler =
        ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), POS, &mut world).unwrap();
    let mut sessions = SessionManager::new(2).unwrap();
    add(&mut sessions, &mut world, MOD, "operator", POS.x);
    add(&mut sessions, &mut world, GUEST, "guest", POS.x);
    for name in ["operator", "guest"] {
        handler
            .accounts
            .create_account(name, "test-credential")
            .unwrap();
    }
    handler
        .accounts
        .set_role("operator", AccountRole::Admin)
        .unwrap();
    let admin = sessions.get_mut(MOD).unwrap();
    admin.account_role = AccountRole::Admin;
    admin.account_verified = true;
    let out = handler
        .handle_admin(
            &mut sessions,
            &mut world,
            MOD,
            slash("/setaccesslevel guest moderator"),
        )
        .ok()
        .unwrap();
    assert_eq!(handler.accounts.role("guest"), Some(AccountRole::Moderator));
    assert_eq!(sessions.get(GUEST).unwrap().account_role, AccountRole::User);
    assert!(!sessions.get(GUEST).unwrap().account_verified);
    assert_eq!(out.len(), 1);
    let out = handler
        .handle_admin(&mut sessions, &mut world, GUEST, slash("/kick operator"))
        .ok()
        .unwrap();
    let ServerCommand::Send(r) = &out[0] else {
        panic!("missing denial")
    };
    assert_eq!(r.peer, GUEST);
    let f = GamePacketFrame::decode(r.payload.clone()).unwrap();
    assert_eq!(
        ChatMessagePacket::decode_for_type(&f.payload, CHAT_TYPE_SERVER)
            .unwrap()
            .text,
        "Permission denied."
    );
    assert_eq!(sessions.get(MOD).unwrap().state, SessionState::InWorld);
}
