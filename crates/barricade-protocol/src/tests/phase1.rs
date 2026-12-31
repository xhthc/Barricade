use super::*;
use crate::packets::*;

#[test]
fn control_and_game_envelopes_use_separate_namespaces() {
    let hello = ZNetClientHello.encode().unwrap();
    assert_eq!(&hello.encode()[..], &[44, 0, 0, 0, 0]);
    let config = ZNetServerConfig::default().encode().unwrap();
    let wire = config.encode();
    assert_eq!(wire.len(), 33);
    assert_eq!(&wire[5..9], &24000i32.to_be_bytes());
    assert_eq!(&wire[21..25], &10f32.to_be_bytes());
    assert_eq!(&wire[25..29], &100f32.to_be_bytes());
    assert_eq!(
        ZNetServerConfig::decode(&wire[1..])
            .unwrap()
            .encode()
            .unwrap(),
        config
    );
    for envelope in [
        hello,
        config,
        WireEnvelope::Game(LoginStage02::Request.encode().unwrap()),
    ] {
        let raw = envelope.encode();
        assert_eq!(WireEnvelope::decode(raw.clone()).unwrap(), envelope);
        for n in 0..raw.len() {
            assert!(WireEnvelope::decode(raw.slice(..n)).is_err());
        }
    }
    for n in 0..32 {
        assert!(ZNetServerConfig::decode(&wire[1..1 + n]).is_err());
    }
    assert!(ZNetClientHello::decode(&[0; 3]).is_err());
    assert!(ZNetClientHello::decode(&[1; 4]).is_err());
    assert!(ZNetServerConfig::decode(&[255; 32]).is_err());
    assert!(WireEnvelope::decode(Bytes::from_static(&[46, 0])).is_err());
}

#[test]
fn signed_string_utf_limits_are_local_to_game_codecs() {
    for text in ["", "город", "🦀", &"x".repeat(32767)] {
        let mut w = PacketWriter::new();
        w.write_pz_string_i16(text).unwrap();
        assert_eq!(
            PacketReader::new(w.as_slice())
                .read_pz_string_i16()
                .unwrap(),
            text
        );
    }
    assert!(PacketReader::new(&[255, 255]).read_pz_string_i16().is_err());
    assert!(
        PacketWriter::new()
            .write_pz_string_i16(&"x".repeat(32768))
            .is_err()
    );
}

#[test]
fn login_has_three_strings_and_one_auth_word() {
    let mut login = LoginRequest {
        username: "dev1".into(),
        password: "x".repeat(60),
        client_version: "42.23.0".into(),
        auth_type: 1,
    };
    let frame = login.encode().unwrap();
    assert_eq!(frame.id, PacketId(1));
    assert_eq!(frame.encode().len(), 84);
    assert_eq!(&frame.payload[68..], b"\x00\x0742.23.0\0\0\0\x01");
    let decoded = LoginRequest::decode(&frame.payload).unwrap();
    assert!(decoded == login);
    for n in 0..frame.payload.len() {
        assert!(LoginRequest::decode(&frame.payload[..n]).is_err());
    }
    login.username = "a".repeat(33);
    assert!(login.encode().is_err());
    assert!(LoginRequest::decode(&[0, 33]).is_err());
    assert!(LoginRequest::decode(b"\0\x01\xff").is_err());
    login.username = "user".into();
    login.password = "x".repeat(257);
    assert!(login.encode().is_err());
}

#[test]
fn spawn_region_tables_are_typed_and_bounded() {
    for region in ServerBootstrapChunk::vanilla() {
        let frame = region.encode().unwrap();
        assert_eq!(frame.id, PacketId(117));
        assert_eq!(&frame.payload[4..14], b"\0\0\0\x03\0\0\x04nam");
        assert_eq!(
            ServerBootstrapChunk::decode(&frame.payload).unwrap(),
            region
        );
        for n in 0..frame.payload.len() {
            assert!(ServerBootstrapChunk::decode(&frame.payload[..n]).is_err());
        }
        let mut bad = frame.payload.to_vec();
        bad[4..8].fill(255);
        assert!(ServerBootstrapChunk::decode(&bad).is_err());
        let end = bad.len();
        bad = frame.payload.to_vec();
        bad[end - 8..].fill(255);
        assert!(ServerBootstrapChunk::decode(&bad).is_err());
    }
}

#[test]
fn details_contain_options_sandbox_and_a_length_delimited_dictionary() {
    let data = connection_details(8, ["Axe", "Hammer"]).unwrap();
    assert!(data.len() >= 1024);
    let mut r = PacketReader::new(&data);
    assert_eq!(r.read_bytes_exact(7).unwrap(), &[0, 0, 0, 0, 8, 0, 0]);
    assert_eq!(r.read_pz_string_i16().unwrap(), "user");
    r.read_pz_string_i16().unwrap();
    r.read_bytes_exact(23).unwrap();
    assert_eq!(r.read_pz_string_i16().unwrap(), "Muldraugh, KY");
    assert_eq!(r.read_i32_be().unwrap(), 0);
    r.read_bytes_exact(12).unwrap();
    let mut options = std::collections::HashMap::new();
    for _ in 0..r.read_i32_be().unwrap() {
        options.insert(
            r.read_pz_string_i16().unwrap(),
            r.read_pz_string_i16().unwrap(),
        );
    }
    assert_eq!(options["DoLuaChecksum"], "false");
    assert_eq!(options["MaxPlayers"], "8");
    assert_eq!(r.read_bytes_exact(4).unwrap(), b"SAND");
    assert_eq!(r.read_i32_be().unwrap(), 253);
    assert_eq!(r.read_i32_be().unwrap(), 6);
    let start = data
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut d = PacketReader::new(&data[start..]);
    assert_eq!(d.read_u32_be().unwrap() as usize, d.remaining());
    assert_eq!(d.read_i32_be().unwrap(), 1);
    assert_eq!(d.read_i16_be().unwrap(), 2);
    assert!(data.ends_with(b"\0\x15DICTIONARY_PACKET_END"));
    assert!(connection_details(8, ["a".repeat(32768).as_str()]).is_err());
}

#[test]
fn request_data_distinguishes_requests_acks_full_and_parts() {
    use DataSection::*;
    for (wire, req) in [
        ([3, 0], WorldDataRequest::Ack(ConnectionDetails)),
        ([4, 0], WorldDataRequest::WindowAck(ConnectionDetails)),
        ([4, 5], WorldDataRequest::WindowAck(PlayerVisited)),
        ([1, 5], WorldDataRequest::Request(PlayerVisited)),
    ] {
        assert_eq!(WorldDataRequest::decode(&wire).unwrap(), req);
        assert_eq!(&req.encode().unwrap().payload[..], &wire);
        assert!(WorldDataRequest::decode(&wire[..1]).is_err());
        assert!(WorldDataChunk::decode(&wire).is_err());
    }
    for bad in [
        &[3, 6][..],
        &[1, 0, 0],
        &[4, 6],
        &[2, 2],
        &[4, 0, 0],
        &[3, 1],
    ] {
        assert!(WorldDataRequest::decode(bad).is_err());
    }
    for len in [2, 1023, 1024, 1025, 2048, 133396] {
        let data = Bytes::from((0..len).map(|i| (i % 251) as u8).collect::<Vec<_>>());
        let mut parts = WorldDataChunk::split(ConnectionDetails, data.clone()).unwrap();
        assert_eq!(parts.len(), data.len().div_ceil(1024));
        for part in &parts {
            let frame = part.encode().unwrap();
            assert_eq!(frame.id, PacketId(43));
            assert_eq!(frame.payload[0], if len < 1024 { 2 } else { 3 });
            assert_eq!(WorldDataChunk::decode(&frame.payload).unwrap(), *part);
        }
        parts.reverse();
        assert_eq!(WorldDataChunk::reassemble(&parts).unwrap(), data);
        if parts.len() > 1 {
            assert!(WorldDataChunk::reassemble(&parts[1..]).is_err());
            parts[0] = parts[1].clone();
            assert!(WorldDataChunk::reassemble(&parts).is_err());
        }
    }
    let part = WorldDataChunk::split(ConnectionDetails, Bytes::from(vec![1; 1024])).unwrap()[0]
        .encode()
        .unwrap();
    for n in 0..part.payload.len() {
        assert!(WorldDataChunk::decode(&part.payload[..n]).is_err());
    }
    for idx in [2, 6, 10] {
        let mut bad = part.payload.to_vec();
        bad[idx..idx + 4].fill(255);
        assert!(WorldDataChunk::decode(&bad).is_err());
    }
    assert!(WorldDataChunk::reassemble(&[]).is_err());
    assert!(WorldDataChunk::split(ConnectionDetails, Bytes::new()).is_err());
    assert!(
        WorldDataChunk::split(ConnectionDetails, Bytes::from(vec![0; TRANSFER_LIMIT + 1])).is_err()
    );
}

#[test]
fn request_data_continues_only_after_whole_windows() {
    let section = DataSection::ConnectionDetails;
    assert!(
        !WorldDataRequest::decode(&[3, 0])
            .unwrap()
            .is_window_ack(section)
    );
    assert!(
        WorldDataRequest::decode(&[4, 0])
            .unwrap()
            .is_window_ack(section)
    );
    assert!(
        !WorldDataRequest::decode(&[4, 1])
            .unwrap()
            .is_window_ack(section)
    );
    for windows in 1..=2 {
        let boundary = windows * 204800;
        for len in [boundary - 1, boundary, boundary + 1] {
            let data = Bytes::from(vec![99; len]);
            let all = WorldDataChunk::split(section, data.clone()).unwrap();
            assert_eq!(all.len(), len.div_ceil(1024));
            for (i, expected) in all.chunks(200).enumerate() {
                let window = WorldDataChunk::split_window(section, &data, i * 204800).unwrap();
                assert_eq!(window, expected);
                assert_eq!(
                    window.last().unwrap().ends_window(),
                    (i + 1) * 204800 <= len
                );
            }
            let next = WorldDataChunk::split_window(section, &data, boundary);
            if len > boundary {
                let tail = next.unwrap();
                assert_eq!(tail.len(), 1);
                assert_eq!(tail[0].offset, boundary);
                assert_eq!(tail[0].data.as_ref(), [99]);
            } else {
                assert!(next.is_err());
            }
            assert!(WorldDataChunk::split_window(section, &data, 1024).is_err());
            assert!(WorldDataChunk::split_window(section, &data, usize::MAX).is_err());
        }
    }
}

#[test]
fn vanilla_unvisited_map_matches_the_empty_m1_section() {
    let data = initial_resource(DataSection::PlayerVisited).unwrap();
    // Independent Adler-32 of the entire section, including sizes and zlib header.
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65521;
        (a, (b + a) % 65521)
    });
    assert_eq!((b << 16) | a, 0x14a5093f);
}

#[test]
fn service_frames_match_the_wire_and_reject_wrong_lengths() {
    macro_rules! check {
        ($ty:ident, $id:expr, $body:expr) => {{
            let body: &[u8] = $body;
            let packet = $ty::decode(body).unwrap();
            let frame = packet.encode().unwrap();
            assert_eq!(frame.id, PacketId($id));
            assert_eq!(&frame.payload[..], body);
            let mut extra = body.to_vec();
            extra.push(255);
            assert!($ty::decode(&extra).is_err());
        }};
    }
    check!(LoadPlayerProfileRequest, 4, &[0]);
    check!(LoadPlayerProfileResponse, 4, &[0, 0]);
    check!(LoginStage02, 2, &[]);
    check!(LoginStage02, 2, &[1]);
    check!(KeepAlivePing, 3, &10078i64.to_be_bytes());
    check!(
        GameTimePacket,
        106,
        &[0, 0x41, 0x12, 0xea, 0xbb, 0, 0, 0, 0]
    );
    check!(
        SyncClockPacket,
        100,
        &[0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 12]
    );
    check!(IsoRegionClientRequestFullUpdate, 194, &[]);
    check!(FishingData, 218, &[]);
    check!(
        FishingData,
        218,
        &[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(RadioServerData, 294, &[]);
    check!(
        RadioServerData,
        294,
        b"\0\0\0\x01\0\x02FM\0\0\0\x01\0\0\0\x05\0\x03abc\0"
    );
    assert!(GameTimePacket::decode(&[0; 8]).is_err());
    assert!(GameTimePacket::decode(&[0, 255, 255, 255, 255, 0, 0, 0, 0]).is_err());
    assert!(LoadPlayerProfileRequest::decode(&[]).is_err());
    assert!(LoadPlayerProfileResponse::decode(&[]).is_err());
    assert!(LoginStage02::decode(&[2]).is_err());
    assert!(KeepAlivePing::decode(&[0; 7]).is_err());
    assert!(SyncClockPacket::decode(&[0; 15]).is_err());
    assert!(FishingData::decode(&[0; 15]).is_err());
    assert!(RadioServerData::decode(&[255; 4]).is_err());
    assert!(RadioServerData::decode(&[0; 4]).is_err());
}

#[test]
fn build_registry_applies_pre_auth_and_client_size_limits() {
    use IncomingPacketPolicy::*;
    let reg = PacketRegistry::build_42_23_default(true);
    assert!(matches!(
        reg.validate_incoming(packet_id::LOGIN, 81, false, false),
        Allowed(_)
    ));
    for id in [2, 3, 4, 43, 100, 194, 218, 294] {
        assert!(matches!(
            reg.validate_incoming(PacketId(id), 0, false, false),
            Rejected(ProtocolError::UnauthenticatedPacket { .. })
        ));
    }
    for id in [106, 117] {
        assert!(matches!(
            reg.validate_incoming(PacketId(id), 0, true, true),
            Rejected(ProtocolError::InvalidDirection { .. })
        ));
    }
    assert!(matches!(
        reg.validate_incoming(PacketId(43), 3, true, false),
        Rejected(ProtocolError::PayloadTooLarge { .. })
    ));
    assert!(matches!(
        reg.validate_incoming(PacketId(41), 8004, true, false),
        Allowed(_)
    ));
    assert!(matches!(
        reg.validate_incoming(PacketId(41), 8005, true, false),
        Rejected(ProtocolError::PayloadTooLarge { .. })
    ));
    assert_eq!(
        reg.validate_incoming(PacketId(0xffff), 0, true, false),
        UnknownObserved
    );
}

#[test]
fn milestone_packets_require_the_right_phase_and_direction() {
    use IncomingPacketPolicy::*;
    let reg = PacketRegistry::build_42_23_default(false);
    for (id, len) in [
        (5, 813),
        (6, 2),
        (41, 804),
        (42, 56),
        (134, 16), // First furniture request precedes PlayerConnect in Muldraugh.
        (187, 0),
        (209, 13),
        (210, 5),
        (216, 680),
    ] {
        assert!(matches!(
            reg.validate_incoming(PacketId(id), len, false, false),
            Rejected(ProtocolError::UnauthenticatedPacket { .. })
        ));
        assert!(matches!(
            reg.validate_incoming(PacketId(id), len, true, false),
            Allowed(_)
        ));
    }
    for id in [
        7, 39, 40, 105, 108, 110, 125, 126, 193, 269, 270, 271, 275, 277, 304,
    ] {
        assert!(matches!(
            reg.validate_incoming(PacketId(id), 0, true, true),
            Rejected(ProtocolError::InvalidDirection { .. })
        ));
    }
    for (id, len) in [
        (13, 44),
        (17, 502),
        (18, 1852),
        (19, 10),
        (51, 52),
        (87, 349),
        (120, 30),
        (121, 4),
        (122, 126),
        (177, 24),
        (191, 1),
        (222, 6),
        (197, 77),
        (198, 537),
        (208, 0),
        (297, 21),
    ] {
        assert!(
            matches!(
                reg.validate_incoming(PacketId(id), len, true, false),
                Rejected(ProtocolError::UnauthenticatedPacket { .. })
            ),
            "{id}"
        );
        assert!(
            matches!(
                reg.validate_incoming(PacketId(id), len, true, true),
                Allowed(_)
            ),
            "{id}"
        );
    }
}
