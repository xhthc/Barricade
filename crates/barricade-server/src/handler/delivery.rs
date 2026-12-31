use barricade_core::{ChannelId, Reliability};
use barricade_protocol::PacketId;

/// Build 42.23 PacketType ordinals, including legacy callbacks. RakNet omits
/// the channel on unordered frames; the registry still assigns one.
#[must_use]
pub(super) fn packet_delivery_policy(id: PacketId) -> (Reliability, ChannelId) {
    use Reliability::{Reliable, ReliableOrdered, Unreliable, UnreliableSequenced};
    use barricade_protocol::packet_id::*;
    match id {
        PacketId(0x00f5..=0x00fe | 0x0105..=0x0107 | 0x0117..=0x011e | 0x0120) => {
            (Reliable, ChannelId(0))
        }
        FORAGE_REQUEST_ZONE
        | FORAGE_POOL
        | FORAGE_SPOT
        | GLOBAL_MOD_DATA
        | GLOBAL_MOD_DATA_REQUEST => (Reliable, ChannelId(0)),
        VEHICLE_REQUEST
        | VEHICLE_PASSENGER_POSITION
        | VEHICLE_PASSENGER_REQUEST
        | VEHICLE_PASSENGER_RESPONSE => (Reliable, ChannelId(0)),
        VEHICLE_FULL_UPDATE | VEHICLE_UPDATE | VEHICLE_REMOVE | VEHICLE_ENTER | VEHICLE_EXIT
        | VEHICLE_SWITCH_SEAT => (ReliableOrdered, ChannelId(0)),
        ACCESS_DENIED | KICKED | WORLD_SOUND | PacketId(20 | 28 | 183) => (Reliable, ChannelId(0)),
        PacketId(45 | 46 | 48 | 93 | 116 | 289..=291) => (Unreliable, ChannelId(0)),
        PacketId(118 | 186) => (UnreliableSequenced, ChannelId(0)),
        // SGlobalObjectNetwork.sendPacket @55 calls endPacketImmediate (0/3/0).
        GLOBAL_OBJECTS
        | ADD_CORPSE_TO_MAP
        | PLAYER_HIT
        | PLAYER_HIT_SQUARE
        | PLAYER_HIT_OBJECT
        | PLAYER_HIT_VEHICLE
        | PLAYER_HIT_ZOMBIE
        | PLAYER_HIT_PLAYER
        | PLAYER_HIT_ANIMAL
        | PacketId(
            0..=7
            | 17..=19
            | 22
            | 26
            | 38
            | 52
            | 53
            | 57
            | 64
            | 73
            | 74
            | 87
            | 103
            | 104
            | 113
            | 136
            | 159..=166
            | 173
            | 200
            | 222
            | 232..=234
            | 264..=266
            | 297
            | 301..=304,
        ) => (ReliableOrdered, ChannelId(0)),
        PacketId(33 | 58 | 120..=130 | 132 | 143 | 199 | 305) => (ReliableOrdered, ChannelId(1)),
        SYNC_ITEM_FIELDS | PacketId(150) | SYNC_HAND_WEAPON_FIELDS => (Reliable, ChannelId(1)),
        SYNC_ISO_OBJECT | PacketId(215 | 216) => (Reliable, ChannelId(3)),
        SERVER_MAP => (ReliableOrdered, ChannelId(4)),
        PacketId(40..=44) => (Reliable, ChannelId(4)),
        PLAYER_UPDATE_RELIABLE => (ReliableOrdered, ChannelId(5)),
        PLAYER_UPDATE_UNRELIABLE => (UnreliableSequenced, ChannelId(5)),
        PacketId(24) => (Reliable, ChannelId(5)),
        PLAYER_EMPTY_SHOT => (Unreliable, ChannelId(5)),
        PacketId(59) => (ReliableOrdered, ChannelId(7)),
        PacketId(60 | 62) => (Unreliable, ChannelId(7)),
        PacketId(61 | 63 | 67) => (Reliable, ChannelId(7)),
        VEHICLE_PHYSICS_RELIABLE | PacketId(84..=86) => (Reliable, ChannelId(8)),
        VEHICLE_PHYSICS_UNRELIABLE => (Unreliable, ChannelId(8)),
        PacketId(170) => (ReliableOrdered, ChannelId(9)),
        PacketId(167) => (ReliableOrdered, ChannelId(10)),
        PacketId(172) => (ReliableOrdered, ChannelId(11)),
        PLAYER_STATS => (ReliableOrdered, ChannelId(12)),
        PacketId(171) => (ReliableOrdered, ChannelId(13)),
        PLAYER_HEALTH => (ReliableOrdered, ChannelId(14)),
        _ => (Reliable, ChannelId(0)),
    }
}

#[test]
fn delivery_matches_build_42_23_channels() {
    use Reliability::{Reliable, ReliableOrdered, Unreliable, UnreliableSequenced};

    for (id, reliability, channel) in [
        (1, ReliableOrdered, 0),
        (13, ReliableOrdered, 5),
        (14, UnreliableSequenced, 5),
        (39, ReliableOrdered, 4),
        (40, Reliable, 4),
        (45, Unreliable, 0),
        (60, Unreliable, 7),
        (68, Reliable, 0),
        (69, ReliableOrdered, 0),
        (70, ReliableOrdered, 0),
        (71, Reliable, 8),
        (72, Unreliable, 8),
        (76, ReliableOrdered, 0),
        (78, Reliable, 0),
        (79, Reliable, 0),
        (80, Reliable, 0),
        (81, ReliableOrdered, 0),
        (82, ReliableOrdered, 0),
        (83, ReliableOrdered, 0),
        (120, ReliableOrdered, 1),
        (144, ReliableOrdered, 0),
        (167, ReliableOrdered, 10),
        (168, ReliableOrdered, 12),
        (169, ReliableOrdered, 14),
        (180, Reliable, 0),
        (170, ReliableOrdered, 9),
        (171, ReliableOrdered, 13),
        (172, ReliableOrdered, 11),
        (193, Reliable, 0),
        (197, Reliable, 3),
        (305, ReliableOrdered, 1),
    ] {
        assert_eq!(
            packet_delivery_policy(PacketId(id)),
            (reliability, ChannelId(channel)),
            "id {id}"
        );
    }
}

#[test]
#[ignore = "requires the local stock 42.23 M1 capture"]
fn stock_m1_delivery_and_codec_parity() {
    use barricade_protocol::GamePacketFrame;
    use barricade_protocol::packet_id::*;
    use barricade_protocol::packets::*;
    use barricade_raknet::datagram::WireReliability;
    use barricade_raknet::{DecodedDatagram, DecodedMessage, PassiveRakNetDecoder};
    let path = std::path::PathBuf::from(std::env::var_os("BARRICADE_SANDBOX_DIR").unwrap())
        .join("captures/1798593222_b4223_m1_flow.barricadecap");
    let capture = std::fs::read(path).unwrap();
    assert_eq!(&capture[..10], b"BARRCAP1\x01\x00");
    let mut data = &capture[32..];
    let mut decoders = [
        PassiveRakNetDecoder::default(),
        PassiveRakNetDecoder::default(),
    ];
    let mut counts = std::collections::BTreeMap::new();
    let mut datagrams = 0;
    let mut checked = 0;
    let mut details = Vec::new();
    while !data.is_empty() {
        datagrams += 1;
        let (header, rest) = data.split_at(14);
        let direction = usize::from(header[9]);
        let size = u32::from_le_bytes(header[10..].try_into().unwrap()) as usize;
        let (udp, tail) = rest.split_at(size);
        data = tail;
        let DecodedDatagram::Data { frames, .. } = decoders[direction].decode(udp).unwrap() else {
            continue;
        };
        for frame in frames {
            let DecodedMessage::Application(bytes) = frame.message else {
                continue;
            };
            if bytes.first() != Some(&0x86) {
                continue;
            }
            let packet = GamePacketFrame::decode(bytes).unwrap();
            let id = packet.id;
            if direction == 1 {
                let (mode, channel) = packet_delivery_policy(id);
                let expected = match mode {
                    Reliability::Reliable => WireReliability::Reliable,
                    Reliability::ReliableOrdered => WireReliability::ReliableOrdered,
                    // RakNet upgrades split payloads (M1 0x003e, datagrams 5206/5211/8287).
                    Reliability::Unreliable if frame.was_split => WireReliability::Reliable,
                    Reliability::Unreliable => WireReliability::Unreliable,
                    Reliability::UnreliableSequenced => WireReliability::UnreliableSequenced,
                    _ => panic!("unexpected mode {mode:?}"),
                };
                assert_eq!(frame.reliability, expected, "#{datagrams} {id}");
                if let Some(actual) = frame.ordering_channel {
                    assert_eq!(actual, channel, "#{datagrams} {id}");
                }
                checked += 1;
            }
            let body = &packet.payload;
            let rebuilt = match id {
                PLAYER_HIT => PlayerHitPacket::decode(body).unwrap().encode(),
                ZOMBIE_DEATH => ZombieDeathPacket::decode(body).unwrap().encode(),
                PLAYER_STATS => PlayerStatsPacket::decode(body).unwrap().encode(),
                PLAYER_HEALTH => PlayerHealthPacket::decode(body).unwrap().encode(),
                SMASH_WINDOW => SmashWindowPacket::decode(body).unwrap().encode(),
                ADD_BROKEN_GLASS => AddBrokenGlassPacket::decode(body).unwrap().encode(),
                ITEM_TRANSACTION => ItemTransactionBatch::decode(body).unwrap().encode(),
                SERVER_MAP => ServerMapPacket::decode(body).unwrap().encode(),
                REQUEST_ZIP_LIST => RequestZipList::decode(body).unwrap().encode(),
                SENT_CHUNK => SentChunk::decode(body).unwrap().encode(),
                REQUEST_DATA if direction == 0 => WorldDataRequest::decode(body).unwrap().encode(),
                REQUEST_DATA => {
                    let chunk = WorldDataChunk::decode(body).unwrap();
                    if chunk.section == DataSection::ConnectionDetails {
                        details.push(chunk.clone());
                    }
                    chunk.encode()
                }
                _ => continue,
            }
            .unwrap();
            assert!(packet == rebuilt, "#{datagrams} {id}");
            *counts.entry(id.0).or_insert(0) += 1;
        }
    }
    assert_eq!(datagrams, 9265);
    if let Some(game) = std::env::var_os("PZ_GAME_DIR") {
        let stock = WorldDataChunk::reassemble(&details).unwrap();
        let cfg = barricade_formats::SandboxConfig::load_from_game_dir(
            std::path::Path::new(&game),
            "Apocalypse",
        )
        .unwrap();
        let start = stock.windows(4).position(|w| w == b"SAND").unwrap();
        let mut r = barricade_protocol::PacketReader::new(&stock[start + 4..]);
        assert_eq!(r.read_i32_be().unwrap(), 253);
        assert_eq!(r.read_i32_be().unwrap(), cfg.version);
        assert_eq!(r.read_i32_be().unwrap() as usize, cfg.options.len());
        for (k, v) in cfg.options {
            assert_eq!(r.read_pz_string_i16().unwrap(), k);
            assert_eq!(r.read_pz_string_i16().unwrap(), v, "{k}");
        }
        assert_eq!(r.read_pz_string_i16().unwrap(), cfg.preset);
    }
    assert_eq!(
        counts,
        std::collections::BTreeMap::from([
            (39, 15),
            (40, 1177),
            (41, 48),
            (43, 161),
            (53, 2),
            (89, 2),
            (120, 42),
            (137, 2),
            (152, 14),
            (168, 272),
            (169, 544)
        ])
    );
    eprintln!(
        "M1: {checked} S->C delivery checks, {} codec roundtrips",
        counts.values().sum::<i32>()
    );
}
