use super::*;
use bytes::Bytes;

mod combat;
mod phase1;
mod replication;

pub(crate) fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn primitives_round_trip_and_reject_every_truncation() {
    macro_rules! check {
        ($write:ident, $read:ident, $value:expr, $wire:expr) => {{
            let mut writer = PacketWriter::new();
            assert!(writer.is_empty());
            writer.$write($value);
            assert_eq!(writer.as_slice(), &$wire);
            let bytes = writer.finish();
            for remaining in 0..bytes.len() {
                let mut reader = PacketReader::new(&bytes[..remaining]);
                assert_eq!(
                    reader.$read(),
                    Err(ProtocolError::UnexpectedEof {
                        needed: bytes.len(),
                        remaining,
                    })
                );
                assert_eq!(reader.position(), 0);
            }
            let mut reader = PacketReader::new(&bytes);
            assert_eq!(reader.$read().unwrap(), $value);
            assert!(reader.is_empty());
        }};
    }
    check!(write_u8, read_u8, 201, [201]);
    check!(write_i8, read_i8, -2, [254]);
    check!(write_bool, read_bool, false, [0]);
    check!(write_bool, read_bool, true, [1]);
    check!(write_u16_be, read_u16_be, 0x1234, [0x12, 0x34]);
    check!(write_i16_be, read_i16_be, -2, [255, 254]);
    check!(write_u32_be, read_u32_be, 123, 123u32.to_be_bytes());
    check!(write_i32_be, read_i32_be, -456, (-456i32).to_be_bytes());
    check!(write_u64_be, read_u64_be, 789, 789u64.to_be_bytes());
    check!(write_i64_be, read_i64_be, -789, (-789i64).to_be_bytes());
    check!(write_f32_be, read_f32_be, 1.5, 1.5f32.to_be_bytes());
    check!(write_f64_be, read_f64_be, -0.5, (-0.5f64).to_be_bytes());
    check!(write_u16_le, read_u16_le, 0x1234, [0x34, 0x12]);
    check!(write_i16_le, read_i16_le, -2, [254, 255]);
    check!(write_u32_le, read_u32_le, 123, 123u32.to_le_bytes());
    check!(write_i32_le, read_i32_le, -456, (-456i32).to_le_bytes());
    check!(write_u64_le, read_u64_le, 789, 789u64.to_le_bytes());
    check!(write_f32_le, read_f32_le, 1.5, 1.5f32.to_le_bytes());
}

#[test]
fn string_prefix_is_unsigned_big_endian_utf8_byte_length() {
    for text in [
        "",
        "hello",
        "Мир",
        "🦀",
        &"я".repeat(16_384),
        &"a".repeat(65_535),
    ] {
        let mut writer = PacketWriter::new();
        writer.write_pz_string(text).unwrap();
        assert_eq!(writer.len(), 2 + text.len());
        assert_eq!(&writer.as_slice()[..2], &(text.len() as u16).to_be_bytes());
        let mut reader = PacketReader::new(writer.as_slice());
        assert_eq!(reader.read_pz_string().unwrap(), text);
        reader.ensure_eof().unwrap();
    }
}

#[test]
fn oversize_writes_leave_the_buffer_unchanged() {
    let text = "я".repeat(32_768);
    let mut writer = PacketWriter::new();
    writer.write_u8(42);
    assert!(matches!(
        writer.write_pz_string(&text),
        Err(ProtocolError::LimitExceeded {
            len: 65_536,
            max: 65_535,
            ..
        })
    ));
    assert!(writer.write_bytes_u16_be(text.as_bytes()).is_err());
    assert_eq!(writer.as_slice(), &[42]);
}

#[test]
fn byte_fields_and_tail_advance_one_cursor() {
    let mut writer = PacketWriter::with_capacity(16);
    writer.write_bytes_u16_be(b"abc").unwrap();
    writer.write_u32_be(2);
    writer.write_bytes(b"xyz");
    let mut reader = PacketReader::new(writer.as_slice());
    assert_eq!(reader.read_bytes_u16_be().unwrap(), b"abc");
    assert_eq!(reader.position(), 5);
    assert_eq!(reader.read_bytes_u32_be().unwrap(), b"xy");
    assert_eq!(reader.remaining(), 1);
    assert_eq!(
        reader.ensure_eof(),
        Err(ProtocolError::TrailingBytes { count: 1 })
    );
    assert_eq!(reader.read_remaining(), b"z");
    assert!(reader.is_empty());
}

#[test]
fn reject_bad_bool_utf8_and_truncated_body() {
    assert_eq!(
        PacketReader::new(&[2]).read_bool(),
        Err(ProtocolError::InvalidBool(2))
    );
    assert_eq!(
        PacketReader::new(&[0, 1, 0xff]).read_pz_string(),
        Err(ProtocolError::InvalidUtf8)
    );
    assert_eq!(
        PacketReader::new(&[0, 3, 1]).read_bytes_u16_be(),
        Err(ProtocolError::UnexpectedEof {
            needed: 3,
            remaining: 1
        })
    );
    let mut reader = PacketReader::with_limits(
        &[1],
        PacketLimits {
            max_bytes_len: usize::MAX,
            ..PacketLimits::default()
        },
    );
    reader.read_u8().unwrap();
    assert!(matches!(
        reader.read_bytes_exact(usize::MAX),
        Err(ProtocolError::UnexpectedEof { .. })
    ));
}

#[test]
fn check_limits_before_accessing_bodies() {
    let limits = PacketLimits {
        max_string_bytes: 2,
        max_bytes_len: 3,
        max_collection_len: 4,
    };
    let mut reader = PacketReader::with_limits(&[0, 3, 0, 4, 255, 255, 255, 255], limits);
    assert!(matches!(
        reader.read_pz_string(),
        Err(ProtocolError::LimitExceeded { len: 3, max: 2, .. })
    ));
    assert!(matches!(
        reader.read_bytes_u16_be(),
        Err(ProtocolError::LimitExceeded { len: 4, max: 3, .. })
    ));
    assert!(
        matches!(reader.read_bytes_u32_be(), Err(ProtocolError::LimitExceeded {len, max: 3, ..}) if len == u32::MAX as usize)
    );
    assert!(reader.check_collection_len(4).is_ok());
    assert!(reader.check_collection_len(5).is_err());
}

#[test]
fn frame_uses_big_endian_id_and_shares_payload_storage() {
    let raw = Bytes::from(vec![0x86, 0xfe, 0x13, 1, 2, 3]);
    let frame = GamePacketFrame::decode(raw.clone()).unwrap();
    assert_eq!(frame.id, PacketId(0xfe13));
    assert_eq!(PacketId(1).to_string(), "0x0001 (1)");
    assert_eq!(frame.payload.as_ptr(), raw[3..].as_ptr());
    assert_eq!(frame.reader().read_remaining(), &[1, 2, 3]);
    assert_eq!(frame.encode(), raw);
    assert!(
        GamePacketFrame::decode(raw.slice(..3))
            .unwrap()
            .payload
            .is_empty()
    );
}

#[test]
fn reject_bad_marker_and_truncated_headers() {
    assert!(matches!(
        GamePacketFrame::decode(Bytes::from_static(&[0x85, 0, 0])),
        Err(ProtocolError::InvalidEnvelopeByte {
            expected: 0x86,
            actual: 0x85
        })
    ));
    for len in 0..3 {
        let raw = Bytes::from_static(&[0x86, 0, 0]);
        assert!(matches!(
            GamePacketFrame::decode(raw.slice(..len)),
            Err(ProtocolError::UnexpectedEof { .. })
        ));
    }
}

fn descriptor(auth: AuthPolicy) -> PacketDescriptor {
    PacketDescriptor::new(
        PacketId(0xfefe),
        "synthetic",
        DirectionPolicy::ClientToServerOnly,
        auth,
        4,
    )
}

#[test]
fn registry_preserves_first_registration_and_checks_size_and_direction() {
    let mut registry = PacketRegistry::default();
    let desc = descriptor(AuthPolicy::PreAuthAllowed);
    assert_eq!(desc.rate_cost, 1);
    assert!(registry.is_empty());
    registry.register(desc).unwrap();
    assert!(
        registry
            .register(descriptor(AuthPolicy::InWorldOnly))
            .is_err()
    );
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.get(desc.id), Some(&desc));
    assert!(matches!(
        registry.validate_incoming(desc.id, 4, false, false),
        IncomingPacketPolicy::Allowed(_)
    ));
    assert!(matches!(
        registry.validate_incoming(desc.id, 5, true, true),
        IncomingPacketPolicy::Rejected(ProtocolError::PayloadTooLarge { len: 5, max: 4, .. })
    ));
    let id = PacketId(0xfeff);
    registry
        .register(PacketDescriptor {
            id,
            direction: DirectionPolicy::ServerToClientOnly,
            ..desc
        })
        .unwrap();
    assert!(matches!(
        registry.validate_incoming(id, 0, true, true),
        IncomingPacketPolicy::Rejected(ProtocolError::InvalidDirection { .. })
    ));
    assert!(
        registry
            .register(PacketDescriptor {
                id: PacketId(0xffff),
                rate_cost: 0,
                ..desc
            })
            .is_err()
    );
}

#[test]
fn registry_enforces_auth_and_world_membership() {
    for auth in [AuthPolicy::AuthenticatedOnly, AuthPolicy::InWorldOnly] {
        let mut registry = PacketRegistry::default();
        let desc = PacketDescriptor {
            direction: DirectionPolicy::Bidirectional,
            ..descriptor(auth)
        };
        registry.register(desc).unwrap();
        for (authenticated, in_world) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let policy = registry.validate_incoming(desc.id, 0, authenticated, in_world);
            if authenticated && (in_world || auth == AuthPolicy::AuthenticatedOnly) {
                assert!(matches!(policy, IncomingPacketPolicy::Allowed(_)));
            } else {
                assert!(matches!(
                    policy,
                    IncomingPacketPolicy::Rejected(ProtocolError::UnauthenticatedPacket { .. })
                ));
            }
        }
    }
}

#[test]
fn unknown_ids_are_observed_only_when_enabled() {
    let id = PacketId(0xffff);
    assert!(matches!(
        PacketRegistry::default().validate_incoming(id, 0, true, true),
        IncomingPacketPolicy::Rejected(ProtocolError::UnknownPacketId(0xffff))
    ));
    assert!(matches!(
        PacketRegistry::new(true).validate_incoming(id, 0, false, false),
        IncomingPacketPolicy::UnknownObserved
    ));
}
