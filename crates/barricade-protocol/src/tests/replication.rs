use super::*;
use crate::packets::*;
use barricade_core::SquareCoord;

fn check_wire<T: std::fmt::Debug + PartialEq + PacketDecode>(
    packet: &T,
    frame: GamePacketFrame,
    id: u16,
    body: &[u8],
) {
    assert_eq!(frame.id, PacketId(id));
    assert_eq!(frame.payload, body);
    assert_eq!(&T::decode(body).unwrap(), packet);
    for n in 0..body.len() {
        assert!(
            T::decode(&body[..n]).is_err(),
            "{id:#06x} accepted {n} bytes"
        );
    }
    let mut extra = body.to_vec();
    extra.push(0);
    assert!(T::decode(&extra).is_err());
}

fn check_packet<T: std::fmt::Debug + PartialEq + PacketDecode + PacketEncode>(
    packet: &T,
    id: u16,
    body: &[u8],
) {
    check_wire(packet, packet.encode().unwrap(), id, body);
}

#[test]
fn lifecycle_strings_and_ping_tail_are_exact() {
    let denied = AccessDeniedPacket {
        reason: "Full".into(),
    };
    check_wire(&denied, denied.encode().unwrap(), 0x66, b"\0\x04Full");
    let kicked = KickedPacket {
        description: "kick".into(),
        reason: String::new(),
    };
    check_wire(&kicked, kicked.encode().unwrap(), 0x73, b"\0\x04kick\0\0");
    let ping = PingProbePacket::Request {
        address: "host".into(),
    };
    check_packet(&ping, 0x74, b"\0\x04host");
    let reply = PingProbePacket::Reply {
        address: "host".into(),
        connections: 3,
        max_players: 8,
    };
    let body = b"\0\x04host\0\0\0\x03\0\0\0\x08";
    assert_eq!(reply.encode().unwrap().payload.as_ref(), body);
    assert_eq!(PingProbePacket::decode(body).unwrap(), reply);
    for n in 7..body.len() {
        assert!(PingProbePacket::decode(&body[..n]).is_err());
    }
    assert!(PingProbePacket::decode(&[0; 11]).is_err());
    assert!(PingProbePacket::decode(&[0; 10]).is_err());
    for (connections, max_players, valid) in [
        (1025, 1024, true),
        (-1, 32, false),
        (1, -1, false),
        (1026, 1024, false),
        (3, 1025, false),
    ] {
        let reply = PingProbePacket::Reply {
            address: String::new(),
            connections,
            max_players,
        };
        let payload = [
            &[0, 0][..],
            &connections.to_be_bytes(),
            &max_players.to_be_bytes(),
        ]
        .concat();
        assert_eq!(reply.encode().is_ok(), valid);
        assert_eq!(PingProbePacket::decode(&payload).is_ok(), valid);
    }
    assert!(
        PingProbePacket::Request {
            address: "x".repeat(257)
        }
        .encode()
        .is_err()
    );
    assert!(AccessDeniedPacket::decode(&[255, 255]).is_err());
    assert!(KickedPacket::decode(&[0, 0, 0, 1, 255]).is_err());
    assert!(
        AccessDeniedPacket {
            reason: "a".repeat(32768)
        }
        .encode()
        .is_err()
    );
}

#[test]
fn profile_keeps_slot_order_version_and_exact_blob() {
    for slot in 0..=4 {
        let query = LoadPlayerProfileRequest { slot };
        check_packet(&query, 4, &[slot]);
        let missing = LoadPlayerProfileResponse::Missing { slot };
        check_packet(&missing, 4, &[0, slot]);
    }
    let profile = LoadPlayerProfileResponse::Present {
        slot: 2,
        x: 1.0,
        y: -2.0,
        z: 0.5,
        saved_world_version: 252,
        dead: true,
        split_username: "é".into(),
        character_blob: Bytes::from_static(&[0x01, 0xff]),
    };
    let body = [
        1, 2, 0x3f, 128, 0, 0, 0xc0, 0, 0, 0, 0x3f, 0, 0, 0, 0, 0, 0, 252, 1, 0, 2, 195, 169, 0, 0,
        0, 2, 1, 255,
    ];
    check_packet(&profile, 4, &body);
    for (offset, value) in [
        (0, 2),
        (1, 4),
        (2, 0x7f),
        (10, 0x42),
        (18, 2),
        (19, 255),
        (23, 255),
        (26, 1),
        (26, 3),
    ] {
        let mut bad = body;
        bad[offset] = value;
        assert!(
            LoadPlayerProfileResponse::decode(&bad).is_err(),
            "offset {offset}"
        );
    }
    assert!(LoadPlayerProfileRequest::decode(&[5]).is_err());
    assert!(LoadPlayerProfileResponse::decode(&[0, 255]).is_err());
    assert!(KeepAlivePing::decode(&body).is_err());
}

#[test]
fn profile_blob_budget_includes_the_header_and_utf8_name() {
    let profile = |len| LoadPlayerProfileResponse::Present {
        slot: 0,
        x: 0.0,
        y: 1.0,
        z: 0.0,
        saved_world_version: 253,
        dead: false,
        split_username: "é".into(),
        character_blob: Bytes::from(vec![1; len]),
    };
    let max = 1_000_000 - (3 + 2 + 12 + 4 + 1 + 2 + 2 + 4);
    let largest = profile(max);
    let frame = largest.encode().unwrap();
    assert_eq!(frame.payload.len() + 3, 1_000_000);
    assert_eq!(
        LoadPlayerProfileResponse::decode(&frame.payload).unwrap(),
        largest
    );
    assert!(profile(max + 1).encode().is_err());
    let mut over = frame.payload.to_vec();
    over.push(0);
    over[23..27].copy_from_slice(&i32::try_from(max + 1).unwrap().to_be_bytes());
    assert!(LoadPlayerProfileResponse::decode(&over).is_err());
}

#[test]
fn unreliable_player_update_preserves_the_player_packet_body() {
    let mut body = [0; 34];
    body[32..].fill(255);
    let update = PlayerUpdateUnreliable::decode(&body).unwrap();
    let frame = update.encode().unwrap();
    assert_eq!(frame.id, PacketId(0x0e));
    assert_eq!(frame.payload.as_ref(), body);
    for len in 0..body.len() {
        assert!(PlayerUpdateUnreliable::decode(&body[..len]).is_err());
    }
    let reliable = PlayerUpdateReliable::decode(&body)
        .unwrap()
        .encode()
        .unwrap();
    assert_eq!(reliable.id, PacketId(13));
    assert_eq!(reliable.payload, update.encode().unwrap().payload);
    body[2] = 2;
    assert!(PlayerUpdateUnreliable::decode(&body).is_err());
}

#[test]
fn movement_bounds_player_and_variable_ordinals_independently_of_count() {
    let mut body = [0; 39];
    body[..2].copy_from_slice(&1023_i16.to_be_bytes());
    body[30] = 1;
    body[31] = 13;
    let update = PlayerUpdateUnreliable::decode(&body).unwrap();
    assert_eq!(update.encode().unwrap().payload.as_ref(), body);
    body[31] = 14;
    assert!(PlayerUpdateReliable::decode(&body).is_err());
    body[31] = 0;
    body[..2].copy_from_slice(&1024_i16.to_be_bytes());
    assert!(PlayerUpdateUnreliable::decode(&body).is_err());
}

#[test]
fn zombie_ids_are_signed_but_minus_one_is_reserved() {
    macro_rules! check_ids {
        ($ty:ident, $id:literal) => {{
            let packet = $ty {
                ids: vec![-2, 0, 256],
            };
            check_packet(&packet, $id, &[0, 3, 255, 254, 0, 0, 1, 0]);
            assert!($ty::decode(&[0, 0]).unwrap().ids.is_empty());
            assert!($ty::decode(&[0, 1, 255, 255]).is_err());
            assert!($ty::decode(&[255, 255]).is_err());
            assert!(
                $ty {
                    ids: vec![1; 32768]
                }
                .encode()
                .is_err()
            );
        }};
    }
    check_ids!(ZombieListPacket, 0x2d);
    check_ids!(ZombieDeleteOnClientPacket, 0x32);
    check_ids!(ZombieRequestPacket, 0x33);
    assert!(ZombieRequestPacket { ids: vec![1; 2048] }.encode().is_err());
}

#[test]
fn zombie_batches_distinguish_neighbor_and_reliability() {
    fn check_batch<T: std::fmt::Debug + PartialEq + PacketDecode + ZombieBatchEncode>(
        batch: &T,
        ids: [u16; 2],
        body: &[u8],
    ) {
        for id in ids {
            check_wire(batch, batch.encode(PacketId(id)).unwrap(), id, body);
        }
    }
    let record = ZombiePacketRecord {
        zombie_id: -2,
        skin_texture_index: 0x1234_5678,
        ..Default::default()
    };
    let mut body = [0; 28];
    body[1..4].copy_from_slice(&[1, 255, 254]);
    body[24..].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
    let packet = ZombieSimulationPacket {
        records: vec![record.clone()],
    };
    check_batch(&packet, [0x2e, 0x2f], &body);
    let sync = ZombieSynchronizationPacket {
        neighbor: true,
        records: vec![record],
    };
    check_batch(&sync, [0x30, 0x31], &[&[1][..], &body].concat());
    assert!(packet.encode(PacketId(0x30)).is_err());
    assert!(sync.encode(PacketId(0x2f)).is_err());
    let empty = ZombieSynchronizationPacket {
        neighbor: false,
        records: Vec::new(),
    };
    check_wire(
        &empty,
        empty.encode(PacketId(0x31)).unwrap(),
        0x31,
        &[0, 0, 0],
    );
    assert!(ZombieSynchronizationPacket::decode(&[2, 0, 0]).is_err());
    assert!(ZombieSimulationPacket::decode(&[255, 255]).is_err());
    assert!(ZombieSimulationPacket::decode(&[127, 255, 0]).is_err());
}

#[test]
fn zombie_record_uses_wire_mask_order_and_finishes_with_i32_skin() {
    let body = [
        0, 1, 0, 7, 0xff, 63, 128, 0, 0, 64, 0, 0, 0, 0, 0, 0, 3, 3, 232, 12, 0x20, 1, 255, 0, 8,
        0, 9, 255, 254, 192, 0, 0, 0, 3, 132, 8, 63, 0, 0, 0, 63, 128, 0, 0, 2, 40, 0, 10, 4, 2,
        63, 128, 0, 0, 64, 0, 0, 0, 63, 0, 0, 0, 0, 11, 0, 1, b'x', 0x12, 0x34, 0x56, 0x78,
    ];
    let batch = ZombieSimulationPacket {
        records: vec![ZombiePacketRecord {
            zombie_id: 7,
            x: 1.0,
            y: 2.0,
            outfit: 3,
            health: 1000,
            walk: 12,
            variables: Some(0x2001),
            z: Some(-1),
            target: Some(ZombieTarget {
                player_id: 8,
                time_since_seen_flesh: 9,
                target_angle: -2,
            }),
            facing: -2.0,
            movement: Some(ZombieMovement {
                speed_mod: 900,
                prediction: 8,
                real_x: 0.5,
                real_y: 1.0,
                real_z: 2,
            }),
            state: Some(40),
            body_id: Some(10),
            goal: Some(ZombieGoal::Location([1.0, 2.0, 0.5])),
            grapple: Some(ZombieGrapple {
                grappler: 11,
                shared_grapple_type: "x".into(),
            }),
            skin_texture_index: 0x1234_5678,
        }],
    };
    check_wire(&batch, batch.encode(PacketId(0x2e)).unwrap(), 0x2e, &body);
    for (offset, value) in [
        (5, 0x7f),
        (19, 13),
        (20, 0x40),
        (22, 32),
        (23, 4),
        (29, 0x7f),
        (35, 9),
        (40, 0x7f),
        (44, 32),
        (45, 41),
        (48, 3),
        (49, 9),
        (50, 0x7f),
        (58, 0x42),
        (62, 4),
        (64, 255),
        (66, 255),
    ] {
        let mut bad = body;
        bad[offset] = value;
        if offset == 29 {
            bad[30] = 128;
        }
        assert!(
            ZombieSimulationPacket::decode(&bad).is_err(),
            "offset {offset}"
        );
    }
}

#[test]
fn zombie_goal_lengths_and_explicit_defaults_do_not_shift_the_next_record() {
    for tag in 0..=8 {
        let mut body = vec![0, 2];
        body.extend([0; 22]);
        body[4] = 0x10;
        body.push(tag);
        body.resize(
            body.len()
                + match tag {
                    1 => 2,
                    2 | 3 => 12,
                    _ => 0,
                },
            0,
        );
        body.extend([0, 0, 0, 3, 0, 7, 0x08]);
        body.extend([0; 25]);
        let batch = ZombieSimulationPacket::decode(&body).unwrap();
        assert_eq!(batch.records[0].skin_texture_index, 3);
        assert_eq!(batch.records[1].zombie_id, 7);
        assert_eq!(batch.records[1].variables, Some(0));
        assert_eq!(batch.encode(PacketId(0x2f)).unwrap().payload, body);
    }
}

#[test]
fn every_zombie_update_bit_preserves_explicit_defaults() {
    for mask in 0..=u8::MAX {
        let mut body = vec![0, 1, 0, 7, mask];
        body.extend([0; 15]);
        for (bit, len) in [
            (0x08, 2),
            (0x40, 1),
            (0x02, 6),
            (0xff, 4),
            (0x04, 12),
            (0x01, 1),
            (0x20, 3),
            (0x10, 1),
            (0x80, 4),
        ] {
            if bit == 0xff || mask & bit != 0 {
                body.resize(body.len() + len, 0);
                if bit == 0x20 {
                    *body.last_mut().unwrap() = 4;
                }
            }
        }
        body.extend([255; 4]);
        let batch = ZombieSimulationPacket::decode(&body).unwrap();
        assert_eq!(batch.records[0].skin_texture_index, -1, "{mask:#04x}");
        assert_eq!(
            batch.encode(PacketId(0x2e)).unwrap().payload,
            body,
            "{mask:#04x}"
        );
    }
}

#[test]
fn zombie_batch_bounds_apply_to_the_sum_of_variable_records() {
    let mut batch = ZombieSimulationPacket {
        records: vec![ZombiePacketRecord::default(); 301],
    };
    let frame = batch.encode(PacketId(0x2f)).unwrap();
    assert_eq!(
        ZombieSimulationPacket::decode(&frame.payload).unwrap(),
        batch
    );
    batch.records.resize(2600, ZombiePacketRecord::default());
    assert!(batch.encode(PacketId(0x2e)).is_err());
    batch.records = vec![
        ZombiePacketRecord {
            grapple: Some(ZombieGrapple {
                grappler: 1,
                shared_grapple_type: "g".repeat(32_767)
            }),
            ..Default::default()
        };
        2
    ];
    assert!(batch.encode(PacketId(0x2f)).is_err());
    assert!(ZombieSimulationPacket::decode(&vec![0; 65_537]).is_err());
}

#[test]
fn zombie_actions_have_exact_sizes_and_checked_tags() {
    let stagger = ZombieStaggerPacket {
        zombie_id: 7,
        x: 1.0,
        y: 0.0,
        z: 0.5,
        direction: -2.0,
    };
    check_packet(
        &stagger,
        0x34,
        &[0, 7, 63, 128, 0, 0, 0, 0, 0, 0, 63, 0, 0, 0, 192, 0, 0, 0],
    );
    let slow = SlowFactorPacket {
        player_id: 2,
        slow_timer: 1.0,
        slow_factor: 0.5,
    };
    check_packet(&slow, 0x36, &[0, 2, 63, 128, 0, 0, 63, 0, 0, 0]);
    let control = ZombieControlPacket {
        zombie_id: -2,
        player_id: 256,
    };
    check_packet(&control, 0x37, &[255, 254, 1, 0]);
    let fall = ZombieFallPacket {
        zombie_id: -2,
        front: true,
    };
    check_packet(&fall, 0x39, &[255, 254, 1]);
    assert!(
        ZombieStaggerPacket {
            x: f32::NAN,
            ..stagger
        }
        .encode()
        .is_err()
    );
    assert!(
        SlowFactorPacket {
            slow_timer: f32::INFINITY,
            ..slow
        }
        .encode()
        .is_err()
    );
    assert!(ZombieControlPacket::decode(&[0, 1, 4, 0]).is_err());
    assert!(ZombieFallPacket::decode(&[255, 255, 1]).is_err());
    assert!(ZombieFallPacket::decode(&[0, 1, 2]).is_err());
}

#[test]
fn thump_always_includes_the_moving_object_id() {
    for kind in 0..=7 {
        let mut body = vec![0, 7, 2, kind, 0, 0];
        let tile = if matches!(kind, 1 | 6 | 7) {
            body.extend([0, 0, 0, 1, 0, 0, 0, 2, 255]);
            Some(SquareCoord { x: 1, y: 2, z: -1 })
        } else {
            None
        };
        let packet = ThumpPacket {
            zombie_id: 7,
            thump: 2,
            object_type: kind,
            object_id: 0,
            tile,
        };
        check_packet(&packet, 0x38, &body);
    }
    assert!(ThumpPacket::decode(&[0, 7, 4, 0, 0, 0]).is_err());
    assert!(ThumpPacket::decode(&[0, 7, 0, 8, 0, 0]).is_err());
}

#[test]
fn player_stats_m1_main_fields_and_stat_order() {
    // M1 #1349.
    let mut raw = super::hex(
        "000000000000359fa7df000000003f8000003788ab68000000000000000037f8793c3a06ce79000000003f8000000000\
                              00000000000000000000000000003f80000000000000000000004213fe1237cf10160000000000000000000000000000\
                              00004447f6a8bc008793bc28e1c4bd02c57a42a0000000000000000000000000000000ffffffff000000000000000000\
                              00000000bf800000bf80000000000000",
    );
    let stats = PlayerStatsPacket::decode(&raw).unwrap();
    assert_eq!(stats.stats[7].to_bits(), 0x37f8793c);
    assert_eq!(stats.stats[19].to_bits(), 0x37cf1016);
    assert_eq!(stats.encode().unwrap().payload.as_ref(), raw);
    raw[122..126].copy_from_slice(&7.0_f32.to_be_bytes());
    raw[126] = 1;
    assert_eq!(
        PlayerStatsPacket::decode(&raw)
            .unwrap()
            .encode()
            .unwrap()
            .payload
            .as_ref(),
        raw
    );
    raw[122..126].copy_from_slice(&f32::INFINITY.to_be_bytes());
    assert!(PlayerStatsPacket::decode(&raw).is_err());
}

#[test]
fn replication_registry_enforces_direction_phase_and_budgets() {
    use AuthPolicy::*;
    use DirectionPolicy::*;
    use IncomingPacketPolicy::*;
    let registry = PacketRegistry::build_42_23_default(false);
    assert_eq!(registry.len(), 154);
    for nested in 0x99..=0x9e {
        assert!(registry.get(PacketId(nested)).is_none());
    }
    for (id, direction, auth, limit) in [
        (0x7b, Bidirectional, InWorldOnly, 4096),
        (0xf5, Bidirectional, InWorldOnly, 512),
        (0xfc, ClientToServerOnly, InWorldOnly, 512),
        (0xfd, ServerToClientOnly, InWorldOnly, 65_536),
        (0x105, Bidirectional, InWorldOnly, 4),
        (0x108, Bidirectional, InWorldOnly, 8),
        (0x10a, Bidirectional, InWorldOnly, 5),
        (0x117, Bidirectional, InWorldOnly, 512),
        (0x11e, ClientToServerOnly, InWorldOnly, 512),
        (0x120, ServerToClientOnly, InWorldOnly, 65_536),
        (0x44, ClientToServerOnly, InWorldOnly, 1026),
        (0x45, ServerToClientOnly, InWorldOnly, 262144),
        (0x46, ServerToClientOnly, InWorldOnly, 32786),
        (0x47, Bidirectional, InWorldOnly, 133),
        (0x48, Bidirectional, InWorldOnly, 133),
        (0x4c, ServerToClientOnly, InWorldOnly, 2),
        (0x4e, Bidirectional, InWorldOnly, 136),
        (0x4f, ClientToServerOnly, InWorldOnly, 20),
        (0x50, ServerToClientOnly, InWorldOnly, 22),
        (0x51, Bidirectional, InWorldOnly, 8),
        (0x52, Bidirectional, InWorldOnly, 8),
        (0x53, Bidirectional, InWorldOnly, 12),
        (0x00, Bidirectional, AuthenticatedOnly, 392),
        (0x71, ClientToServerOnly, InWorldOnly, 514),
        (0xb4, Bidirectional, InWorldOnly, 36),
        (0xdf, ServerToClientOnly, InWorldOnly, 14),
        (0xe7, ClientToServerOnly, InWorldOnly, 325),
        (0xe8, ClientToServerOnly, InWorldOnly, 325),
        (0xe9, ClientToServerOnly, InWorldOnly, 325),
        (0xea, ClientToServerOnly, InWorldOnly, 325),
        (0x14, ServerToClientOnly, InWorldOnly, 15),
        (0x1c, ServerToClientOnly, InWorldOnly, 60_000),
        (0x95, Bidirectional, InWorldOnly, 60_000),
        (0x97, ServerToClientOnly, InWorldOnly, 60_000),
        (0x27, ServerToClientOnly, AuthenticatedOnly, 30),
        (0xab, ServerToClientOnly, InWorldOnly, 38),
        (0xb7, Bidirectional, InWorldOnly, 270),
        (0xc6, Bidirectional, InWorldOnly, 8192),
        (0xc8, ServerToClientOnly, InWorldOnly, 30),
        (0x16, ServerToClientOnly, InWorldOnly, 65_536),
        (0x17, Bidirectional, InWorldOnly, 12),
        (0x19, Bidirectional, InWorldOnly, 65_536),
        (0x12a, ServerToClientOnly, InWorldOnly, 32),
        (0x35, ServerToClientOnly, InWorldOnly, 65_536),
        (0x83, ServerToClientOnly, InWorldOnly, 65_536),
        (0x85, Bidirectional, InWorldOnly, 6),
        (0x98, Bidirectional, InWorldOnly, 65_536),
        (0x9f, Bidirectional, InWorldOnly, 32_768),
        (0xa3, Bidirectional, InWorldOnly, 1802),
        (0xa8, ServerToClientOnly, InWorldOnly, 160),
        (0xa9, ServerToClientOnly, InWorldOnly, 70),
        (0xad, ClientToServerOnly, InWorldOnly, 12),
        (0xae, Bidirectional, InWorldOnly, 2),
        (0x03, Bidirectional, AuthenticatedOnly, 8),
        (0x04, Bidirectional, AuthenticatedOnly, 1),
        (0x0e, Bidirectional, InWorldOnly, 52),
        (0x2d, ServerToClientOnly, InWorldOnly, 32_770),
        (0x2e, ClientToServerOnly, InWorldOnly, 65_536),
        (0x2f, ClientToServerOnly, InWorldOnly, 65_536),
        (0x30, ServerToClientOnly, InWorldOnly, 65_536),
        (0x31, ServerToClientOnly, InWorldOnly, 65_536),
        (0x32, ServerToClientOnly, InWorldOnly, 32_770),
        (0x33, ClientToServerOnly, InWorldOnly, 4096),
        (0x34, Bidirectional, InWorldOnly, 18),
        (0x36, ServerToClientOnly, InWorldOnly, 10),
        (0x37, ServerToClientOnly, InWorldOnly, 4),
        (0x38, Bidirectional, InWorldOnly, 15),
        (0x39, Bidirectional, InWorldOnly, 3),
        (0x66, ServerToClientOnly, PreAuthAllowed, 32_769),
        (0x73, ServerToClientOnly, AuthenticatedOnly, 65_538),
        (0x74, Bidirectional, PreAuthAllowed, 258),
    ] {
        let id = PacketId(id);
        let desc = registry.get(id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(
            (desc.direction, desc.auth, desc.max_payload_bytes),
            (direction, auth, limit),
            "{id}"
        );
        assert!(desc.rate_cost > 0);
        if direction == ServerToClientOnly {
            assert!(matches!(
                registry.validate_incoming(id, limit, true, true),
                Rejected(ProtocolError::InvalidDirection { .. })
            ));
        } else {
            assert!(matches!(
                registry.validate_incoming(id, limit, true, true),
                Allowed(_)
            ));
            assert!(matches!(
                registry.validate_incoming(id, limit + 1, true, true),
                Rejected(ProtocolError::PayloadTooLarge { .. })
            ));
            assert_eq!(
                matches!(
                    registry.validate_incoming(id, limit, false, false),
                    Allowed(_)
                ),
                auth == PreAuthAllowed
            );
            assert_eq!(
                matches!(
                    registry.validate_incoming(id, limit, true, false),
                    Allowed(_)
                ),
                auth != InWorldOnly
            );
        }
    }
}
