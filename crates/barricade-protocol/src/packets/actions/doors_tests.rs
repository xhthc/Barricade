use super::*;

const DOOR: &[u8] = b"\x05\x01\0\x02\0\x0fISOpenCloseDoor\0\0\0\0\0\x02\
        \x01\0\x09character\x08\0\x02\x02\x01\0\x04item\x07\x01\0\x06\0\0\0\x23\0\0\0\x40\xff";

#[test]
fn nested_player_id_is_independent_of_the_local_slot() {
    let mut second = DOOR.to_vec();
    second[3] = 0;
    second[41] = 7;
    second[42] = 0;
    let packet = NetTimedActionPacket::decode(&second).unwrap();
    assert_eq!(packet.encode().unwrap().payload.as_ref(), second);
}

#[test]
fn door_request_checks_character_and_target() {
    let packet = NetTimedActionPacket::decode(DOOR).unwrap();
    assert_eq!(packet.transaction_id, 5);
    assert_eq!(packet.player_ref, 2);
    assert_eq!(
        packet.action,
        TimedAction::OpenCloseDoor {
            character_id: 2,
            square: SquareCoord {
                x: 35,
                y: 64,
                z: -1
            },
            object_index: 6,
        }
    );
    let wire = packet.encode().unwrap().encode();
    assert_eq!(&wire[..3], &[0x86, 0, 122]);
    assert_eq!(&wire[3..], DOOR);
    for n in 0..DOOR.len() {
        assert!(NetTimedActionPacket::decode(&DOOR[..n]).is_err());
    }
    for (i, bad) in [
        (1, 4),
        (3, 4),
        (4, 255),
        (6, 255),
        (22, 1),
        (23, 255),
        (26, 3),
        (27, 0),
        (30, 0),
        (39, 7),
        (40, 255),
        (42, 1),
        (46, 0),
        (50, 8),
        (51, 0),
        (52, 255),
        (62, 32),
    ] {
        let mut body = DOOR.to_vec();
        body[i] = bad;
        assert!(NetTimedActionPacket::decode(&body).is_err(), "byte {i}");
    }
    assert!(NetTimedActionPacket::decode(&[DOOR, &[0]].concat()).is_err());
}

#[test]
fn core_timed_actions_and_general_action_roundtrip() {
    let cancel = GeneralActionPacket {
        transaction_id: 9,
        state: 0,
        player_ref: 0,
    };
    let gf = cancel.encode().unwrap();
    assert_eq!(gf.id, packet_id::GENERAL_ACTION);
    assert_eq!(gf.payload.as_ref(), &[9, 0, 0, 0]);
    assert_eq!(GeneralActionPacket::decode(&gf.payload).unwrap(), cancel);
    assert!(GeneralActionPacket::decode(&[9, 4, 0, 0]).is_err());

    let sq = SquareCoord {
        x: 10692,
        y: 9385,
        z: 0,
    };
    let actions = [
        TimedAction::OpenCloseWindow {
            character_id: 1,
            square: sq,
            object_index: 3,
        },
        TimedAction::ToggleStove {
            character_id: 1,
            square: sq,
            object_index: 2,
        },
        TimedAction::ToggleLight {
            character_id: 1,
            square: sq,
            object_index: 4,
        },
        TimedAction::EquipWeapon {
            character_id: 1,
            item_container: ContainerId::PlayerInventory(0),
            item_id: 55,
            max_time_init: Some(25),
            primary: true,
            two_hands: false,
            always_turn_on: false,
        },
        TimedAction::Unequip {
            character_id: 1,
            item_container: ContainerId::PlayerInventory(0),
            item_id: 55,
            max_time_init: Some(20),
            reason: Some("drop".to_owned()),
        },
        TimedAction::WearClothing {
            character_id: 1,
            item_container: ContainerId::PlayerInventory(0),
            item_id: 88,
        },
        TimedAction::EatFood {
            character_id: 1,
            item_container: ContainerId::PlayerInventory(0),
            item_id: 99,
            percentage: 0.25,
        },
    ];
    for (idx, action) in actions.into_iter().enumerate() {
        let pkt = NetTimedActionPacket {
            transaction_id: (idx as u8) + 1,
            player_ref: 0,
            action,
        };
        let frame = pkt.encode().unwrap();
        assert_eq!(NetTimedActionPacket::decode(&frame.payload).unwrap(), pkt);
    }
}

#[test]
fn other_actions_cannot_become_door_requests() {
    let other = b"\x03\x01\0\0\0\x07ISOther\0\0\0\0\0\x02\
            \x01\0\x09character\x08\0\0\0\x01\0\x04item\x07\x01\0\x01\0\0\0\x01\0\0\0\x02\0";
    let packet = NetTimedActionPacket::decode(other).unwrap();
    assert!(matches!(packet.action, TimedAction::Other { .. }));
    assert_eq!(packet.encode().unwrap().payload.as_ref(), other);
    for n in 0..other.len() {
        assert!(NetTimedActionPacket::decode(&other[..n]).is_err());
    }
    let mut bad = *other;
    bad[15..19].fill(255);
    assert!(NetTimedActionPacket::decode(&bad).is_err());
    assert!(NetTimedActionPacket::decode(&[0; 4097]).is_err());
}

#[test]
fn only_accept_has_a_duration() {
    for (tag, action) in [
        (0, TimedAction::Reject),
        (2, TimedAction::Accept { duration_ms: -1 }),
        (3, TimedAction::Done),
    ] {
        let mut body = vec![33, tag, 0, 17];
        if tag == 2 {
            body.extend_from_slice(&(-1i64).to_be_bytes());
        }
        let packet = NetTimedActionPacket::decode(&body).unwrap();
        assert_eq!(packet.action, action);
        assert_eq!(packet.encode().unwrap().payload.as_ref(), body);
        for n in 0..body.len() {
            assert!(NetTimedActionPacket::decode(&body[..n]).is_err());
        }
        body.push(0);
        assert!(NetTimedActionPacket::decode(&body).is_err());
    }
}

#[test]
fn sync_door_fixes_offsets_and_supports_garage_parts_stove_window_lightswitch() {
    // Single door: 28B payload, last_player_online_id = -1 (0xFFFF).
    let body = [
        0, 0, 0, 20, 0, 0, 0, 30, 255, 255, 255, 255, 5, 1, 0, 17, 1, 0, 1, 1, 0, 0, 0, 1, 23, 255,
        255, 0,
    ];
    let door = SyncIsoObjectPacket::decode(&body).unwrap();
    assert!(door.is_open && !door.locked && door.locked_by_key);
    assert!(door.was_trying_toggle_locked_door);
    assert!(!door.was_trying_toggle_barricaded_door);
    assert_eq!(door.last_player_online_id, -1);
    assert!(door.parts.is_empty());
    assert_eq!(door.square.z, -1);
    assert_eq!(door.health, 279);
    let frame = door.encode().unwrap();
    assert_eq!(frame.id.0, 197);
    assert_eq!(frame.payload.as_ref(), body);
    for n in 0..body.len() {
        assert!(SyncIsoObjectPacket::decode(&body[..n]).is_err());
    }
    assert!(SyncIsoObjectPacket::decode(&[&body[..], &[0]].concat()).is_err());

    // 3-part GarageDoor: 29 + 3*12 = 65B; 4-part GarageDoor: 29 + 4*12 = 77B.
    for count in [3i32, 4] {
        let parts: Vec<NetObjectRef> = (0..count)
            .map(|i| NetObjectRef {
                square: SquareCoord {
                    x: 10709,
                    y: 9365 + i,
                    z: 0,
                },
                object_index: if i == 0 { 2 } else { 1 },
            })
            .collect();
        let garage = SyncIsoObjectPacket {
            square: parts[0].square,
            object_index: parts[0].object_index,
            is_open: true,
            locked: false,
            locked_by_key: false,
            was_trying_toggle_locked_door: false,
            was_trying_toggle_barricaded_door: false,
            health: 500,
            last_player_online_id: 2,
            parts,
        };
        let gframe = garage.encode().unwrap();
        assert_eq!(gframe.payload.len(), (29 + 12 * count) as usize);
        assert_eq!(
            SyncIsoObjectPacket::decode(&gframe.payload).unwrap(),
            garage
        );
        for n in 0..gframe.payload.len() {
            assert!(SyncIsoObjectPacket::decode(&gframe.payload[..n]).is_err());
        }
    }

    // M1 #7780/7781, #7808/7817 and #7878: same stove, two dial settings and off.
    for (wire, activated, seconds_timer) in [
        ("00002999000024ac00000000030101100000003c43020000", true, 60),
        (
            "00002999000024ac00000000030101100000070843020000",
            true,
            1800,
        ),
        (
            "00002999000024ac0000000003010010ffffffff43020000",
            false,
            -1,
        ),
    ] {
        let raw = crate::tests::hex(wire);
        let stove = SyncIsoObject::Stove {
            square: SquareCoord {
                x: 10649,
                y: 9388,
                z: 0,
            },
            object_index: 3,
            activated,
            seconds_timer,
            max_temperature: 130.0,
        };
        assert_eq!(SyncIsoObject::decode(&raw).unwrap(), stove);
        assert_eq!(stove.encode().unwrap().payload.as_ref(), raw);
    }

    // IsoWindow (class 26): exact 25B.
    let window = SyncIsoObject::Window {
        square: SquareCoord {
            x: 10692,
            y: 9384,
            z: 0,
        },
        object_index: 2,
        open: true,
        destroyed: false,
        locked: false,
        perma_locked: false,
        glass_removed: false,
        health: 50,
    };
    let wf = window.encode().unwrap();
    assert_eq!(wf.payload.len(), 25);
    assert_eq!(wf.payload[15], 26);
    assert_eq!(SyncIsoObject::decode(&wf.payload).unwrap(), window);

    // IsoLightSwitch (class 29): exact 16B.
    let light = SyncIsoObject::LightSwitch {
        square: SquareCoord {
            x: 10694,
            y: 9382,
            z: 0,
        },
        object_index: 2,
        activated: true,
    };
    let lf = light.encode().unwrap();
    assert_eq!(lf.payload.len(), 16);
    assert_eq!(lf.payload[14], 1);
    assert_eq!(lf.payload[15], 29);
    assert_eq!(SyncIsoObject::decode(&lf.payload).unwrap(), light);
}

#[test]
fn smash_window_and_add_broken_glass_match_build_42_23_wire_layout() {
    // Exact 13 B payload captured in Build 42.23.0: NetObject(kind=1, idx=3, 10691, 9418, 0) + action=0.
    let smash_raw = [
        0x01, 0x00, 0x03, 0x00, 0x00, 0x29, 0xc3, 0x00, 0x00, 0x24, 0xca, 0x00, 0x00,
    ];
    let smash = SmashWindowPacket::decode(&smash_raw).unwrap();
    let mut high_index = smash_raw;
    high_index[1..3].copy_from_slice(&128i16.to_be_bytes());
    assert_eq!(
        SmashWindowPacket::decode(&high_index)
            .unwrap()
            .encode()
            .unwrap()
            .payload
            .as_ref(),
        high_index
    );
    assert_eq!(
        smash,
        SmashWindowPacket {
            square: SquareCoord {
                x: 10691,
                y: 9418,
                z: 0,
            },
            object_index: 3,
            action: SMASH_WINDOW_ACTION_SMASH,
        }
    );
    let sf = smash.encode().unwrap();
    assert_eq!(sf.id, packet_id::SMASH_WINDOW);
    assert_eq!(sf.payload.as_ref(), smash_raw);
    for n in 0..smash_raw.len() {
        assert!(SmashWindowPacket::decode(&smash_raw[..n]).is_err());
    }
    assert!(SmashWindowPacket::decode(&[&smash_raw[..], &[0]].concat()).is_err());
    let mut bad_kind = smash_raw;
    bad_kind[0] = 0;
    assert!(SmashWindowPacket::decode(&bad_kind).is_err());
    let mut bad_action = smash_raw;
    bad_action[12] = 2;
    assert!(SmashWindowPacket::decode(&bad_action).is_err());

    let remove_glass = SmashWindowPacket {
        action: SMASH_WINDOW_ACTION_REMOVE_GLASS,
        ..smash
    };
    assert_eq!(
        SmashWindowPacket::decode(&remove_glass.encode().unwrap().payload).unwrap(),
        remove_glass
    );

    // Exact 9 B payload captured in Build 42.23.0: Tile(10690, 9418, 0).
    let glass_raw = [0x00, 0x00, 0x29, 0xc2, 0x00, 0x00, 0x24, 0xca, 0x00];
    let glass = AddBrokenGlassPacket::decode(&glass_raw).unwrap();
    assert_eq!(
        glass,
        AddBrokenGlassPacket {
            square: SquareCoord {
                x: 10690,
                y: 9418,
                z: 0,
            },
        }
    );
    let gf = glass.encode().unwrap();
    assert_eq!(gf.id, packet_id::ADD_BROKEN_GLASS);
    assert_eq!(gf.payload.as_ref(), glass_raw);
    for n in 0..glass_raw.len() {
        assert!(AddBrokenGlassPacket::decode(&glass_raw[..n]).is_err());
    }
    assert!(AddBrokenGlassPacket::decode(&[&glass_raw[..], &[0]].concat()).is_err());
    let mut bad_z = glass_raw;
    bad_z[8] = 32;
    assert!(AddBrokenGlassPacket::decode(&bad_z).is_err());
}

#[test]
fn clothing_extra_has_typed_string_and_rejects_empty_target() {
    let packet = NetTimedActionPacket {
        transaction_id: 3,
        player_ref: 0,
        action: TimedAction::ClothingExtra {
            character_id: 7,
            item_container: ContainerId::PlayerInventory(7),
            item_id: 702,
            extra: "Base.WristWatch_Right_ClassicBrown".to_owned(),
        },
    };
    let frame = packet.encode().unwrap();
    assert_eq!(frame.id, packet_id::NET_TIMED_ACTION);
    assert_eq!(
        NetTimedActionPacket::decode(&frame.payload).unwrap(),
        packet
    );
    let p = frame.payload.as_ref();
    assert!(p.windows(9).any(|w| w == b"\x01\0\x05extra\x01"));
    assert!(NetTimedActionPacket::decode(&p[..p.len() - 1]).is_err());
    let mut invalid = packet;
    if let TimedAction::ClothingExtra { extra, .. } = &mut invalid.action {
        extra.clear();
    }
    assert!(invalid.encode().is_err());
}

#[test]
fn generator_c5_has_exact_measurement_and_rejects_nonfinite_fuel() {
    let packet = SyncIsoObject::Generator {
        square: SquareCoord { x: 1, y: 2, z: 0 },
        object_index: 3,
        fuel: 5.0,
        condition: 87,
        activated: true,
        connected: true,
    };
    let frame = packet.encode().unwrap();
    let mut expected = vec![0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 3, 1, 0, 22];
    expected.extend_from_slice(&5.0_f32.to_be_bytes());
    expected.extend_from_slice(&87_i32.to_be_bytes());
    expected.extend_from_slice(&[1, 1]);
    assert_eq!(frame.payload.as_ref(), expected);
    assert_eq!(SyncIsoObject::decode(&expected).unwrap(), packet);
    expected[16..20].copy_from_slice(&f32::NAN.to_be_bytes());
    assert!(SyncIsoObject::decode(&expected).is_err());
}
