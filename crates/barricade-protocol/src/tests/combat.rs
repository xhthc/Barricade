use super::hex;
use crate::packets::*;

fn fixture<T: PacketDecode + PacketEncode>(id: u16, bytes: &[u8]) -> T {
    let packet = T::decode(bytes).unwrap();
    let frame = packet.encode().unwrap();
    assert_eq!(frame.id.0, id);
    assert_eq!(frame.payload.as_ref(), bytes);
    for n in 0..bytes.len() {
        assert!(T::decode(&bytes[..n]).is_err(), "{id:x} at {n}");
    }
    assert!(T::decode(&[bytes, &[0]].concat()).is_err());
    packet
}

#[test]
fn captured_floor_strike() {
    // 42.23 M1 #8902, C->S, payload after 86 00 98.
    let raw = hex(
        "0000163a5ba6010000009c0000010000000000000005466c6f6f72000100000000000000003f9d41840a02030c130000\
                   000000000000000001030c13004626bae2461288683cf7669c3f544b9a3bd5e80000000064163a5ba60140000000bef2\
                   04f93e26e26803000000004023f6a6000c130200380005466c6f6f720000000000000000000546524f4e544626ba3546\
                   128875000000003e188340",
    );
    let mut packet = fixture::<PlayerHitPacket>(0x98, &raw);
    assert_eq!(packet.weapon_id, 0x163a5ba6);
    let entry = &mut packet.entries[0];
    assert!(
        matches!(&entry.target, HitTarget::Zombie { zombie, .. } if zombie.character.id == 0xc13)
    );
    assert_eq!(entry.hits[0].head, 3);
    assert_eq!(entry.hits[0].damage.to_bits(), 0x4023f6a6);
    for (offset, bad) in [
        (1, 4),
        (6, 101),
        (7, 1),
        (10, 0x9f),
        (13, 2),
        (88, 0),
        (89, 101),
        (103, 2),
    ] {
        let mut bytes = raw.clone();
        bytes[offset] = bad;
        assert!(PlayerHitPacket::decode(&bytes).is_err(), "offset {offset}");
    }
    entry.hits.resize(100, entry.hits[0]);
    let full = packet.encode().unwrap();
    assert_eq!(PlayerHitPacket::decode(&full.payload).unwrap(), packet);
    packet.entries[0].hits.push(Hit::default());
    assert!(packet.encode().is_err());
}

#[test]
fn all_six_target_ordinals_share_one_batch() {
    let mut raw = hex("00010000000706");
    for (tag, len) in [
        (0x99, 12),
        (0x9a, 16),
        (0x9b, 2),
        (0x9c, 33),
        (0x9d, 57),
        (0x9e, 2),
    ] {
        raw.extend([0, 0, 0, tag, 0, 10, 1]);
        raw.extend([0; 38]);
        raw.extend([0, 0, 0, 7, 0, 0]);
        let pos = raw.len();
        raw.resize(pos + len, 0);
        if matches!(tag, 0x9c | 0x9d) {
            raw[pos + 2] = if tag == 0x9c { 2 } else { 1 };
        }
    }
    let packet = fixture::<PlayerHitPacket>(0x98, &raw);
    assert_eq!(packet.entries.len(), 6);
    assert_eq!(packet.entries[0].wielder.character.id, 10);
}

#[test]
fn mixed_moving_objects_and_both_tracer_tails() {
    let mut raw = hex("0000000000070100000099000101");
    raw.extend([0; 38]);
    raw.extend(hex(
        "0000000700010101400000003f80000040000000000000000000000100000002ff",
    ));
    raw.extend([0; 12]);
    let mut packet = fixture::<PlayerHitPacket>(0x98, &raw);
    let entry = &mut packet.entries[0];
    assert_eq!(entry.tracers[0].end, Some([1.0, 2.0, 0.0]));
    let square = entry.tracers[0].square.unwrap();
    assert_eq!(square.z, -1);
    entry.wielder.standing.push(HitInfo {
        object: MovingObject {
            kind: 6,
            id: 0,
            square: Some(square),
        },
        window: Some(NetObjectRef {
            square,
            object_index: 128,
        }),
        ..Default::default()
    });
    entry.wielder.prone = entry.wielder.standing.clone();
    entry.wielder.prone[0].object.kind = 7;
    entry.wielder.ground_target = MovingObject {
        kind: 1,
        id: 2,
        square: Some(square),
    };
    let bytes = packet.encode().unwrap().payload;
    assert_eq!(fixture::<PlayerHitPacket>(0x98, &bytes), packet);
    packet.entries[0].wielder.ground_target.kind = 3;
    assert!(packet.encode().is_err());
}

#[test]
fn combat_actions_and_bite() {
    let mut bite = vec![0, 7, 2];
    bite.extend([0; 14]);
    bite.extend([0, 9, 1]);
    bite.extend([0; 38]);
    bite.extend(hex("00023f80000000014203"));
    let packet = fixture::<ZombieHitPlayerPacket>(0x9f, &bite);
    assert_eq!(packet.bite.reaction, "B");
    assert_eq!(packet.target.character.id, 9);
    let thump =
        fixture::<ZombieHitThumpablePacket>(0xa3, &hex("0001fffe3f800000400000000000000000000009"));
    assert_eq!(thump.hits[0].zombie_id, -2);
    assert_eq!(thump.hits[0].target.object_index, 9);
    let collision = fixture::<AttackCollisionCheckPacket>(0xad, &hex("00005734344b000000010002"));
    assert_eq!(collision.hit_count, 1);
    assert_eq!(collision.flags, 2);
    assert!(AttackCollisionCheckPacket::decode(&hex("00005734344b000000010004")).is_err());
    fixture::<PlayerEmptyShotPacket>(0xae, &[0, 3]);
    assert!(PlayerEmptyShotPacket::decode(&[0, 4]).is_err());
}

#[test]
fn seventeen_body_parts_without_max_sentinel() {
    // M1 #719.
    let mut raw = vec![0, 0];
    raw.extend([0x42, 0xc8, 0, 0].repeat(17));
    let health = fixture::<PlayerHealthPacket>(0xa9, &raw);
    assert_eq!(health.health, [100.0; 17]);
    raw[2..6].copy_from_slice(&f32::NAN.to_be_bytes());
    assert!(PlayerHealthPacket::decode(&raw).is_err());
}

#[test]
fn zombie_death_and_inventory_links() {
    // M1 #8967 death header, synthetic item groups. Replay the complete record locally.
    let mut raw = hex("4626bb87461288a4000000000068040c13020000013e18834001bf8000000000");
    raw.extend(hex("000d696e76656e746f72796d616c65000005"));
    for id in 1..=5 {
        raw.extend(hex("00000001000000080001ff000000"));
        raw.extend([id, 0]);
    }
    raw.extend(hex("000000000c01"));
    raw.extend(b"\0\x0abase:pants\0\x04\0");
    let packet = fixture::<ZombieDeathPacket>(0x35, &raw);
    assert_eq!(packet.death.victim, CharacterId::Zombie(0xc13));
    assert_eq!(packet.death.killer, CharacterId::Player(0));
    assert_eq!(packet.death.body_id, 104);
    assert_eq!(packet.inventory.worn[0], ("base:pants".into(), 4));
    assert!(PlayerDeathPacket::decode(&raw).is_err());
    let mut invalid = raw;
    let index = invalid.len() - 2;
    invalid[index] = 5;
    assert!(ZombieDeathPacket::decode(&invalid).is_err());
}

#[test]
fn player_death_and_corpse_envelopes() {
    let raw = hex(
        "3f8000004000000000000000006804000701ffff000000000001bf8000000001\
                 000d696e76656e746f72796d616c65000000000000000c0000",
    );
    let packet = fixture::<PlayerDeathPacket>(0x16, &raw);
    assert_eq!(packet.death.victim, CharacterId::Player(7));
    assert_eq!(packet.death.killer, CharacterId::Unknown);
    let remove = fixture::<RemoveCorpseFromMapPacket>(0x85, &hex("006804000701"));
    assert_eq!(remove.character, packet.death.victim);
    assert!(RemoveCorpseFromMapPacket::decode(&hex("006805000701")).is_err());
    // No Kahlua table, descriptor, container or ragdoll. Default HumanVisual is 11 B.
    let mut add = hex(
        "0068040007000000010000000200010b00000000000000003f80000040000000000000000000000300000000\
                     00680401000000000000",
    );
    add.extend([0; 11]);
    add.extend(hex(
        "003f800000bf800000010000000000000000000000000000000000010000000200000000ffffffff0000",
    ));
    let body = fixture::<AddCorpseToMapPacket>(0x83, &add);
    assert_eq!(body.body_id, 104);
    assert_eq!(body.position, [1.0, 2.0, 0.0]);
    let mut full = AddCorpseToMapPacket::from_death(&packet.death, body.square).unwrap();
    full.container = Some((104, packet.inventory));
    full.descriptor = Some(SurvivorDesc::default());
    full.ragdoll = Some(vec![(0, [1.0; 10])]);
    let bytes = full.encode().unwrap().payload;
    assert_eq!(fixture::<AddCorpseToMapPacket>(0x83, &bytes), full);
    full.ragdoll = Some(vec![(0, [0.0; 10]); 257]);
    assert!(full.encode().is_err());
    add[45] = 12;
    assert!(AddCorpseToMapPacket::decode(&add).is_err());
}
