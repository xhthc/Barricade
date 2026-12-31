use super::*;
use crate::packets::{PacketDecode, PlayerRolePacket};

const POS: WorldPos = WorldPos {
    x: 17.5,
    y: -3.5,
    z: 1,
};

fn request() -> CreatePlayerRequest {
    CreatePlayerRequest {
        slot: 2,
        spawn_region: "Town".into(),
        descriptor: SurvivorDesc {
            id: 8,
            forename: "Тест".into(),
            surname: "Example".into(),
            torso: "Test".into(),
            gender: 1,
            profession: "test:worker".into(),
            extras: Some(vec!["extra".into()]),
            xp_boosts: vec![("Test".into(), 1)],
            voice_prefix: "Voice".into(),
            voice_pitch: 0.1,
            voice_type: 1,
        },
        worn: ["Coat", "Hat"]
            .map(|name| WornItem {
                body_location: format!("test:{name}"),
                item_type: name.into(),
                texture: "Icon".into(),
                color: [1.0; 4],
                texture_indices: [2, -1],
                tint: [0.2, 0.6, 1.0, 1.0],
            })
            .to_vec(),
        visual: HumanVisual {
            colors: [None, Some([1, 2, 3]), Some([4, 5, 6])],
            styles: [None, Some("Hair".into()), None],
            overlays: [vec![0; 18], vec![1], vec![]],
            body_visuals: vec![ItemVisual {
                full_type: "Base.Test".into(),
                decal: Some("Logo".into()),
                ..Default::default()
            }],
            natural_colors: [Some([7; 3]), None],
            ..Default::default()
        },
        traits: vec!["test:careful".into()],
    }
}

#[test]
fn human_visual_serializes_hair_before_beard_and_texture_before_styles() {
    let raw = crate::tests::hex("76010203040506000000000153000142000148000000000000060708090a0b0c");
    let mut r = PacketReader::new(&raw);
    let visual = HumanVisual::read(&mut r).unwrap();
    r.ensure_eof().unwrap();
    assert_eq!(visual.colors, [Some([4, 5, 6]), Some([1, 2, 3]), None]);
    assert_eq!(
        visual.styles,
        [Some("B".into()), Some("H".into()), Some("S".into())]
    );
    assert_eq!(visual.natural_colors, [Some([10, 11, 12]), Some([7, 8, 9])]);
    let mut w = PacketWriter::new();
    visual.write(&mut w).unwrap();
    assert_eq!(w.as_slice(), raw);
}

#[test]
fn customization_is_variable_length_and_strictly_bounded() {
    let mut req = request();
    let frame = req.encode().unwrap();
    assert_eq!(frame.id, packet_id::CREATE_PLAYER);
    assert_eq!(CreatePlayerRequest::decode(&frame.payload).unwrap(), req);
    for n in 0..frame.payload.len() {
        assert!(CreatePlayerRequest::decode(&frame.payload[..n]).is_err());
    }
    let mut hostile = frame.payload.to_vec();
    hostile[1..3].copy_from_slice(&u16::MAX.to_be_bytes());
    assert!(CreatePlayerRequest::decode(&hostile).is_err());
    req.worn[0].tint[2] = f32::NAN;
    assert!(req.encode().is_err());
    req.worn.clear();
    req.visual = HumanVisual::default();
    assert_eq!(
        CreatePlayerRequest::decode(&req.encode().unwrap().payload).unwrap(),
        req
    );
}

#[test]
fn starter_watch_saves_and_switches_the_v253_alarm_subclass() {
    let mut req = request();
    req.worn.truncate(1);
    req.worn[0].item_type = "WristWatch_Left_ClassicBrown".into();
    req.worn[0].body_location = "base:leftwrist".into();
    let mut player =
        CreatePlayerResponse::from_request(&req, 31, POS, "test", |_| Some(1)).unwrap();
    let stats = fresh_stats();
    let legacy = player.encode_saved(&stats).unwrap();
    let mut previous = CreatePlayerResponse::decode_saved(2, &legacy, &stats).unwrap();
    previous.resolve_starter_alarms(|_| Some(true)).unwrap();
    let SpawnItemKind::Clothing { alarm, .. } = &mut previous.inventory[0].kind else {
        unreachable!()
    };
    assert_eq!(*alarm, Some(AlarmClockState::default()));
    *alarm = Some(AlarmClockState {
        hour: 7,
        minutes: 25,
        set: true,
        ring_since: 1.5,
        force_dont_ring: 12,
    });
    let saved = previous.encode_saved(&stats).unwrap();
    assert_eq!(saved.len(), legacy.len() + 17);
    player = CreatePlayerResponse::decode_saved(2, &saved, &stats).unwrap();
    assert_eq!(player, previous);
    let mut framed = PacketWriter::new();
    player.inventory[0].write(&mut framed).unwrap();
    let bytes = framed.finish();
    let start = bytes.len() - 17;
    assert_eq!(
        &bytes[start..],
        crate::tests::hex("0000000700000019013fc000000000000c")
    );
    for n in 1..17 {
        let mut partial = bytes[..start + n].to_vec();
        let len = (partial.len() - 8) as u32;
        partial[4..8].copy_from_slice(&len.to_be_bytes());
        assert!(SpawnItem::read(&mut PacketReader::new(&partial)).is_err());
    }
    let id = player.inventory[0].item_id;
    let (_, _, changed) = player
        .replace_starter_clothing(id, 2, "Base.Right", "Right", true)
        .unwrap();
    assert_eq!(
        changed,
        Some(AlarmClockState {
            hour: 7,
            minutes: 25,
            set: true,
            ..Default::default()
        })
    );
    assert!(player.resolve_starter_alarms(|_| Some(false)).is_err());
}

#[test]
fn saved_character_has_no_slot_prefix_and_preserves_survival_stats() {
    let player =
        CreatePlayerResponse::from_request(&request(), 31, POS, "test", |_| Some(1)).unwrap();
    let mut stats = PlayerStatsPacket::healthy_default(OnlineId(2));
    stats.stats[7] = 0.3;
    stats.stats[19] = 0.4;
    stats.nutrition[0] = 1602.0;
    stats.health_from_food_timer = 812.0;
    let blob = player.encode_saved(&stats).unwrap();
    assert_eq!(&blob[..2], &[1, 1]);
    assert_eq!(
        CreatePlayerResponse::decode_saved(2, &blob, &stats).unwrap(),
        player
    );
    assert!(CreatePlayerResponse::decode_saved(2, &blob[1..], &stats).is_err());
    for value in [0.3_f32, 0.4, 1602.0, 812.0] {
        assert!(blob.windows(4).any(|word| word == value.to_be_bytes()));
    }
    stats.nutrition[0] = f32::NAN;
    assert!(player.encode_saved(&stats).is_err());
}

#[test]
fn saved_injuries_and_xp_survive_a_checkpoint_and_remote_join() {
    let player =
        CreatePlayerResponse::from_request(&request(), 31, POS, "test", |_| Some(1)).unwrap();
    let mut stats = fresh_stats();
    let mut blob = player.encode_saved(&stats).unwrap();
    // Fresh BodyPart starts with eight flags and 100.0 health, after the 24 stats.
    let mut prefix = vec![0; 8];
    prefix.extend_from_slice(&100.0_f32.to_be_bytes());
    let part = blob
        .windows(prefix.len())
        .position(|v| v == prefix)
        .unwrap();
    blob[part + 3] = 1;
    blob[part + 8..part + 12].copy_from_slice(&62.5_f32.to_be_bytes());
    blob[part + 77..part + 81].copy_from_slice(&15.0_f32.to_be_bytes());
    blob.splice(part + 12..part + 12, 4.5_f32.to_be_bytes()); // bandage life
    let xp = blob.windows(12).position(|v| v == b"test:careful").unwrap() + 12;
    blob[xp..xp + 4].copy_from_slice(&412.5_f32.to_be_bytes());
    let mut saved = CreatePlayerResponse::decode_saved(2, &blob, &stats).unwrap();
    assert_eq!(saved.encode_saved(&stats).unwrap(), blob);
    let mut parts = saved.body_state().unwrap();
    assert_eq!(parts[0].stiffness, 15.0);
    parts[16] = BodyPartState {
        stiffness: 7.5,
        health: 85.0,
        bitten: true,
        infected: true,
        bleeding: true,
        bite_time: 30.0,
        bleeding_time: 12.0,
        ..Default::default()
    };
    saved.set_body_state(&parts).unwrap();
    stats.health_from_food_timer = 25.0;
    let checkpoint = saved.encode_saved(&stats).unwrap();
    let restored = CreatePlayerResponse::decode_saved(2, &checkpoint, &stats).unwrap();
    assert_eq!(restored.body_state().unwrap(), parts);
    assert_eq!(&checkpoint[part..part + 97], &blob[part..part + 97]);
    let remote = ConnectedPlayerPacket::remote(OnlineId(2), POS, "test", &saved).unwrap();
    let frame = remote.encode().unwrap();
    assert!(
        frame
            .payload
            .windows(4)
            .any(|v| v == 412.5_f32.to_be_bytes())
    );
    assert_eq!(
        ConnectedPlayerPacket::decode(&frame.payload).unwrap(),
        remote
    );
    for offset in [part + 8, part + 12, part + 81, xp] {
        let mut bad = blob.clone();
        bad[offset..offset + 4].copy_from_slice(&f32::NAN.to_be_bytes());
        assert!(CreatePlayerResponse::decode_saved(2, &bad, &fresh_stats()).is_err());
    }
}

#[test]
fn fitness_profile_trailer_roundtrips_pending_exercises() {
    let mut p =
        CreatePlayerResponse::from_request(&request(), 31, POS, "test", |_| Some(7)).unwrap();
    let fitness = PlayerFitness {
        pending_stiffness: vec![("legs".into(), 2.0)],
        stiffness_timer: vec![("legs".into(), 72)],
        regularity: vec![("burpees".into(), 0.08)],
        exe_timer: vec![("burpees".into(), 742201200000)],
        ..Default::default()
    };
    p.set_fitness(fitness.clone()).unwrap();
    let blob = p.encode_saved(&fresh_stats()).unwrap();
    let restored = CreatePlayerResponse::decode_saved(p.slot, &blob, &fresh_stats()).unwrap();
    assert_eq!(restored.fitness_snapshot(), fitness);
}

#[test]
fn fresh_record_resolves_every_worn_item_and_indexes_inventory() {
    let req = request();
    let mut seen = Vec::new();
    let response = CreatePlayerResponse::from_request(&req, 31, POS, "test", |name| {
        seen.push(name.to_owned());
        Some(seen.len() as i16)
    })
    .unwrap();
    assert_eq!(seen, ["Base.Coat", "Base.Hat"]);
    let frame = response.encode().unwrap();
    assert_eq!(&frame.payload[..3], &[2, 1, 1]);
    assert_eq!(&frame.payload[11..15], &POS.x.to_be_bytes());
    assert_eq!(&frame.payload[29..33], &31i32.to_be_bytes());
    let decoded = CreatePlayerResponse::decode(&frame.payload).unwrap();
    assert_eq!(decoded, response);
    assert_eq!(decoded.inventory.len(), 2);
    assert_eq!(decoded.inventory[1].registry_id, 2);
    assert_ne!(decoded.inventory[0].item_id, decoded.inventory[1].item_id);
    assert!(decoded.inventory[0].item_id >= 0x7ffe_0000);
    assert_eq!(
        decoded.worn,
        [("test:Coat".into(), 0), ("test:Hat".into(), 1)]
    );
    assert_eq!(decoded.visual, req.visual);
    assert_eq!(decoded.traits, req.traits);
    assert!(CreatePlayerResponse::from_request(&req, 1, POS, "test", |_| None).is_err());
    assert!(CreatePlayerResponse::decode(&frame.payload[..frame.payload.len() - 1]).is_err());
    let mut bad = response;
    bad.worn[0].1 = 2;
    assert!(bad.encode().is_err());
}

#[test]
fn player_trailer_uses_4_byte_extra_info_flags_and_1_byte_voice_type_without_shift() {
    // 1. Fresh trailer with non-zero voice_type must stay exact 41 bytes with voice_type at byte 36.
    let mut w = PacketWriter::new();
    let fresh = PlayerTrailer::fresh(3);
    fresh.write(&mut w).unwrap();
    let raw = w.finish();
    assert_eq!(raw.len(), 41);
    assert_eq!(&raw[0..3], &[1, 0, 1]); // showTag, factionPvP, autoDrink
    assert_eq!(&raw[3..7], &0i32.to_be_bytes()); // extraInfoFlags: PlayerCheats count = 0
    assert_eq!(raw[7], 0); // hasVehicle
    assert_eq!(raw[36], 3); // voiceType: single i8 byte
    assert_eq!(&raw[37..41], &0i32.to_be_bytes()); // craftHistory count = 0
    let mut r = PacketReader::new(&raw);
    assert_eq!(PlayerTrailer::read(&mut r).unwrap(), fresh);
    r.ensure_eof().unwrap();

    // 2. Non-zero extraInfoFlags, Fitness, readBooks, knownMediaLines, and voiceType roundtrip cleanly.
    let populated = PlayerTrailer {
        show_tag: true,
        faction_pvp: true,
        auto_drink: false,
        extra_info_flags: vec![2, 7],
        has_vehicle: false,
        mechanics_history: vec![(101, 202)],
        fitness: PlayerFitness {
            pending_stiffness: vec![("arms".into(), 12.5)],
            stiffness_timer: vec![("arms".into(), 720)],
            regularity: vec![("pushups".into(), 45.0)],
            bodypart_to_inc_stiffness: vec!["arms".into(), "chest".into()],
            exe_timer: vec![("pushups".into(), 987_654)],
        },
        read_books: vec![84, 4360],
        known_media_lines: vec!["media-guid-1".into(), "media-guid-2".into()],
        voice_type: 5,
    };
    let mut w2 = PacketWriter::new();
    populated.write(&mut w2).unwrap();
    let bytes = w2.finish();
    let mut r2 = PacketReader::new(&bytes);
    assert_eq!(PlayerTrailer::read(&mut r2).unwrap(), populated);
    r2.ensure_eof().unwrap();

    // 3. CreatePlayerResponse roundtrips with non-zero voice_type.
    let mut req = request();
    req.descriptor.voice_type = 4;
    let resp = CreatePlayerResponse::from_request(&req, 31, POS, "test", |_| Some(1)).unwrap();
    let frame = resp.encode().unwrap();
    assert_eq!(frame.payload[frame.payload.len() - 5], 4);
    assert_eq!(&frame.payload[frame.payload.len() - 4..], &[0, 0, 0, 0]);
    assert_eq!(CreatePlayerResponse::decode(&frame.payload).unwrap(), resp);
}

#[test]
fn create_player_response_zeros_all_17_body_part_stiffness_floats() {
    let req = request();
    let response = CreatePlayerResponse::from_request(&req, 1, POS, "test", |_| Some(1)).unwrap();
    let frame = response.encode().unwrap();
    let mut r = PacketReader::new(&frame.payload);
    // Parse prefix up to BodyDamage (fresh_health).
    r.read_bytes_exact(11).unwrap();
    let _ = read_pos(&mut r).unwrap();
    assert_eq!(r.read_i32_be().unwrap(), 5);
    assert!(!r.read_bool().unwrap());
    assert!(r.read_bool().unwrap());
    let _ = SurvivorDesc::read(&mut r).unwrap();
    let _ = HumanVisual::read(&mut r).unwrap();
    assert_eq!(text(&mut r).unwrap(), "none");
    assert!(r.read_bool().unwrap());
    for _ in 0..r.read_u16_be().unwrap() {
        let _ = SpawnItem::read(&mut r).unwrap();
    }
    let body_damage_offset = r.position();
    let body_parts_start = body_damage_offset + 106; // looted + cap + asleep + wake + 24 stats
    const BODY_PART_STRIDE: usize = 93;
    for part_idx in 0..17 {
        let part = &frame.payload[body_parts_start + part_idx * BODY_PART_STRIDE
            ..body_parts_start + (part_idx + 1) * BODY_PART_STRIDE];
        let health = f32::from_be_bytes(part[8..12].try_into().unwrap());
        let stiffness = f32::from_be_bytes(part[77..81].try_into().unwrap());
        assert_eq!(health, 100.0, "BodyPart[{part_idx}] health");
        assert_eq!(stiffness, 0.0, "BodyPart[{part_idx}] stiffness must be 0.0");
        assert_eq!(&part[77..81], &0.0f32.to_be_bytes());
    }
}

#[test]
fn join_distinguishes_local_clock_from_remote_appearance() {
    for width in [12u8, 13, 20] {
        assert_eq!(
            PlayerConnectRequest::decode(&[2, width])
                .unwrap()
                .encode()
                .unwrap()
                .payload
                .as_ref(),
            [2, width]
        );
    }
    for bad in [&[0, 13, 0][..], &[4, 13], &[0, 0], &[0, 11], &[0, 21], &[0]] {
        assert!(PlayerConnectRequest::decode(bad).is_err());
    }
    let player =
        CreatePlayerResponse::from_request(&request(), 11, POS, "test", |_| Some(3)).unwrap();
    let id = OnlineId(25);
    let local = ConnectedPlayerPacket::local(2, id, POS, "test");
    let remote = ConnectedPlayerPacket::remote(id, POS, "test", &player).unwrap();
    let payload = remote.encode().unwrap().payload;
    assert!(
        payload
            .windows(b"test:careful".len())
            .any(|s| s == b"test:careful")
    );
    assert!(
        payload
            .windows(b"Fitness".len())
            .filter(|s| *s == b"Fitness")
            .count()
            == 3
    );
    for packet in [local, remote] {
        let frame = packet.encode().unwrap();
        assert_eq!(frame.id, packet_id::CONNECTED_PLAYER);
        assert_eq!(
            ConnectedPlayerPacket::decode(&frame.payload).unwrap(),
            packet
        );
        for n in 0..frame.payload.len() {
            assert!(ConnectedPlayerPacket::decode(&frame.payload[..n]).is_err());
        }
    }
    let role = PlayerRolePacket {
        online_id: id,
        role: WireRole::user(),
    }
    .encode()
    .unwrap();
    assert_eq!(role.payload.len(), 54);
    assert!(PlayerRolePacket::decode(&role.payload[..53]).is_err());
    let mut bad = role.payload.to_vec();
    bad[..2].fill(0xff);
    assert!(PlayerRolePacket::decode(&bad).is_err());
    assert_eq!(
        PlayerRolePacket::decode(&role.payload).unwrap().online_id,
        id
    );
}

#[test]
fn join_world_packets_enforce_layouts() {
    let map = ServerMapPacket::initial(2, POS);
    let body = map.encode().unwrap().payload;
    assert_eq!(body.len(), 23);
    assert_eq!(ServerMapPacket::decode(&body).unwrap(), map);
    for width in 12..=20 {
        let mut expected = ServerMapPacket::for_grid(2, POS, width).unwrap();
        let size = if width < 18 { 9 } else { 16 };
        expected.loaded[size - 1] = false;
        let mut wire = body[..10].to_vec();
        wire[9] = width;
        wire.extend(std::iter::repeat_n(1, size - 1));
        wire.push(0);
        wire.extend_from_slice(&0i32.to_be_bytes());
        assert_eq!(expected.encode().unwrap().payload.as_ref(), wire);
        assert_eq!(ServerMapPacket::decode(&wire).unwrap(), expected);
    }
    let mut stale = body.to_vec();
    stale[9] = 20;
    assert!(ServerMapPacket::decode(&stale).is_err());
    let mut stale_map = map.clone();
    stale_map.chunk_grid_width = 20;
    assert!(stale_map.encode().is_err());
    for bad_width in [11u8, 21] {
        let mut bad = body.to_vec();
        bad[9] = bad_width;
        assert!(ServerMapPacket::decode(&bad).is_err());
    }
    assert!(ServerMapPacket::decode(&body[..22]).is_err());
    let mut corrupt = body.to_vec();
    corrupt[22] = 1;
    assert!(ServerMapPacket::decode(&corrupt).is_err());
    let climate = ClimateManagerPacket::default();
    let mut bytes = climate.encode().unwrap().payload.to_vec();
    assert_eq!(bytes.len(), 149);
    assert!(ClimateManagerPacket::decode(&bytes[..148]).is_err());
    assert_eq!(ClimateManagerPacket::decode(&bytes).unwrap(), climate);
    bytes[1..5].copy_from_slice(&f32::NAN.to_be_bytes());
    assert!(ClimateManagerPacket::decode(&bytes).is_err());
    assert_eq!(MetaDataPacket.encode().unwrap().payload.as_ref(), &[0; 16]);
    assert!(MetaDataPacket::decode(&[0; 15]).is_err());
    assert!(MetaDataPacket::decode(&[0xff; 16]).is_err());
}

#[test]
fn reconnect_profile_preserves_hotbar_item_and_connected_model() {
    // InventoryItem.save @866..943: ammo, attachedSlot, attachedSlotType, attachedToModel.
    let item = crate::packets::InventoryItem::from_wire_spec(&crate::packets::ItemWireSpec {
        item_id: 42,
        registry_id: 17,
        current_ammo: 3,
        ..Default::default()
    })
    .unwrap()
    .with_hotbar_slot(1, "Back", "Big Weapon On Back")
    .unwrap();
    let raw = item.to_raw_blob().unwrap();
    let mut r = PacketReader::new(&raw);
    assert_eq!(r.read_i16_be().unwrap(), 17);
    assert_eq!(r.read_u8().unwrap(), 255);
    assert_eq!(r.read_i32_be().unwrap(), 42);
    let flags = r.read_u8().unwrap();
    if flags & 4 != 0 {
        r.read_u8().unwrap();
    }
    assert_eq!(r.read_u32_be().unwrap(), 0x021e_0000);
    assert_eq!(r.read_i32_be().unwrap(), 3);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_string_limited(128).unwrap(), "Back");
    assert_eq!(r.read_string_limited(128).unwrap(), "Big Weapon On Back");
    r.ensure_eof().unwrap();

    let mut profile =
        CreatePlayerResponse::from_request(&request(), 31, POS, "test", |_| Some(1)).unwrap();
    let stats = fresh_stats();
    profile.add_saved_inventory_item(raw.clone()).unwrap();
    assert!(profile.add_saved_inventory_item(raw.clone()).is_err());
    let saved = profile.encode_saved(&stats).unwrap();
    let restored = CreatePlayerResponse::decode_saved(profile.slot, &saved, &stats).unwrap();
    assert_eq!(restored, profile);
    assert_eq!(
        restored.inventory.last().unwrap().kind,
        SpawnItemKind::WorldItem(raw)
    );

    // ConnectedPacket.write @473..543: attachment count, two UTF records, i32 ID.
    let mut remote = ConnectedPlayerPacket::remote(OnlineId(30), POS, "test", &profile).unwrap();
    remote.attachments.push(ConnectedAttachment {
        location: "Big Weapon On Back".into(),
        full_type: "Base.Axe".into(),
        item_id: 42,
    });
    let packet = remote.encode().unwrap();
    let expected = b"\0\0\0\x01\0\x12Big Weapon On Back\0\x08Base.Axe\0\0\0\x2a";
    let tail =
        &packet.payload[packet.payload.len() - 12 - expected.len()..packet.payload.len() - 12];
    assert_eq!(tail, expected);
    assert_eq!(
        ConnectedPlayerPacket::decode(&packet.payload).unwrap(),
        remote
    );
}
