use super::*;
use crate::{GamePacketFrame, ProtocolError};
use barricade_core::SquareCoord;

fn target() -> HouseTarget {
    HouseTarget {
        square: SquareCoord { x: 1, y: -2, z: 0 },
        object_index: 2,
    }
}
fn item() -> HouseItem {
    HouseItem {
        container: ContainerId::PlayerInventory(2),
        item_id: 765,
    }
}

fn check<T: std::fmt::Debug + PartialEq>(
    input: &T,
    frame: GamePacketFrame,
    decode: impl Fn(&[u8]) -> Result<T, ProtocolError>,
) {
    let b = &frame.payload;
    assert_eq!(&decode(b).unwrap(), input);
    for n in 0..b.len() {
        assert!(decode(&b[..n]).is_err(), "truncation {n} of {}", b.len());
    }
    let mut extra = b.to_vec();
    extra.push(0);
    assert!(decode(&extra).is_err());
}
#[test]
fn constructors_roundtrip_and_reject_every_truncation() {
    use HouseActionKind as K;
    let t = target();
    let i = item();
    let cases = [
        K::OpenCloseCurtain(t),
        K::AddSheet(t),
        K::RemoveSheet(t),
        K::AddSheetRope {
            target: t,
            sheet_rope: true,
        },
        K::RemoveSheetRope(t),
        K::Barricade {
            target: t,
            is_metal: false,
            is_metal_bar: true,
        },
        K::Unbarricade(t),
        K::ChopTree(t),
        K::ReadBook(i.clone()),
        K::TakePill(i.clone()),
        K::TakeWater {
            target: t,
            item: Some(i.clone()),
            water_tainted: Some(true),
        },
        K::TakeWater {
            target: t,
            item: None,
            water_tainted: None,
        },
        K::DrinkFromBottle { item: i, uses: 3 },
        K::Rest {
            target: t,
            use_animations: false,
        },
    ];
    for kind in cases {
        let p = NetTimedActionPacket {
            transaction_id: 25,
            player_ref: 0,
            action: TimedAction::House(HouseAction {
                character_id: 2,
                kind,
            }),
        };
        check(&p, p.encode().unwrap(), NetTimedActionPacket::decode);
    }
}
#[test]
fn no_bottle_and_unknown_taint_use_pz_null() {
    let t = target();
    let p = NetTimedActionPacket {
        transaction_id: 6,
        player_ref: 0,
        action: TimedAction::House(HouseAction {
            character_id: 2,
            kind: HouseActionKind::TakeWater {
                target: t,
                item: None,
                water_tainted: None,
            },
        }),
    };
    let b = p.encode().unwrap().payload;
    assert_eq!(&b[..],b"\x06\x01\0\0\0\x11ISTakeWaterAction\0\0\0\0\0\x04\x01\0\x09character\x08\0\x02\0\x01\0\x04item\x1b\x01\0\x0bwaterObject\x07\x01\0\x02\0\0\0\x01\xff\xff\xff\xfe\0\x01\0\x0ewaterTaintedCL\x1b");
    let mut bad = b.to_vec();
    *bad.last_mut().unwrap() = 5;
    bad.push(2);
    assert!(NetTimedActionPacket::decode(&bad).is_err());
}
#[test]
fn object_change_golden_and_bounded() {
    for change in [
        HouseObjectChange::State(BarricadeHealth {
            planks: [1000, 700, 1, 0],
            metal: 0,
            bars: 0,
        }),
        HouseObjectChange::AddSheet(false),
        HouseObjectChange::RemoveSheet,
        HouseObjectChange::SetCurtainOpen(true),
    ] {
        let p = ObjectChangePacket {
            target: target(),
            change,
        };
        check(&p, p.encode().unwrap(), ObjectChangePacket::decode);
    }
    let b = ObjectChangePacket {
        target: target(),
        change: HouseObjectChange::SetCurtainOpen(true),
    }
    .encode()
    .unwrap()
    .payload;
    assert_eq!(
        &b[..],
        b"\0\x3f\x80\0\0\xc0\0\0\0\0\0\0\0\0\0\0\x02\x14\x01"
    );
    let mut bad = b.to_vec();
    bad[1..5].copy_from_slice(&0.5f32.to_be_bytes());
    assert!(ObjectChangePacket::decode(&bad).is_err());
}
#[test]
fn generic_map_objects_and_sync_curtain() {
    let health = BarricadeHealth {
        planks: [1000, 0, 0, 0],
        metal: 0,
        bars: 0,
    };
    for object in [
        HouseMapObject::Barricade {
            direction: 0,
            health,
        },
        HouseMapObject::Curtain {
            sprite_id: 1,
            alternate_sprite_id: 2,
            open: false,
            north: true,
            health: 1000,
            barricade_strength: 0,
        },
        HouseMapObject::SheetRope {
            sprite_id: 786,
            material: "SheetRope".into(),
            health: 100.0,
        },
        HouseMapObject::Stump { sprite_id: 73 },
    ] {
        let p = AddMapObjectPacket {
            square: target().square,
            object_index: 2,
            special: true,
            object,
        };
        let f = p.encode().unwrap();
        if matches!(p.object, HouseMapObject::Barricade { .. }) {
            assert_eq!(f.payload.len(), 34);
            assert_eq!(
                &f.payload[..16],
                b"\x01\x1b\0\x04\x03\xe8\0\0\0\0\0\0\0\0\0\0"
            );
        }
        check(&p, f, AddMapObjectPacket::decode);
    }
    let p = SyncIsoObject::Curtain {
        square: target().square,
        object_index: 2,
        open: true,
    };
    let f = p.encode().unwrap();
    assert_eq!(&f.payload[12..], &[2, 1, 1, 8]);
    check(&p, f, SyncIsoObject::decode);
}
#[test]
fn world_events_match_vanilla_field_order() {
    let p = PlayerEffectsPacket {
        player_id: 3,
        sleeping_effect: 1.0,
        sleeping_delta: 0.5,
        sleeping_pills_taken: 2,
        beta_effect: 0.1,
        ..Default::default()
    };
    let f = p.encode().unwrap();
    assert_eq!(f.payload.len(), 38);
    assert_eq!(&f.payload[10..14], &[0, 0, 0, 2]);
    check(&p, f, PlayerEffectsPacket::decode);
    let p = FallingTreePacket {
        square: target().square,
        clip_index: 2,
    };
    let f = p.encode().unwrap();
    assert_eq!(&f.payload[9..], b"\0\x0bFallingTree\0\0\0\x02");
    check(&p, f, FallingTreePacket::decode);
    let p = AddXpMultiplierPacket {
        player_id: 2,
        perk: 3,
        multiplier: 3.0,
        min_level: 1,
        max_level: 2,
    };
    let f = p.encode().unwrap();
    assert_eq!(
        &f.payload[..],
        b"\0\x02\x03\x40\x40\0\0\0\0\0\x01\0\0\0\x02"
    );
    check(&p, f, AddXpMultiplierPacket::decode);
    let p = SyncPlayerFieldsPacket {
        player_id: 3,
        recipes: vec!["Stew".into()],
        traits: vec!["base:handy".into()],
        read_books: vec!["Base.Book".into()],
    };
    let f = p.encode().unwrap();
    assert_eq!(&f.payload[..13], b"\0\x03\x07\0\0\0\x01\0\x04Stew");
    check(&p, f, SyncPlayerFieldsPacket::decode);
    assert!(SyncPlayerFieldsPacket::decode(b"\0\0\x07\x7f\xff\xff\xff").is_err());
}
#[test]
fn water_snapshot_and_untagged_sharpness() {
    let f = WaterContainerFields {
        capacity: 1.0,
        amount: 0.5,
        tainted: true,
    };
    let p = WaterItemStatsPacket {
        stats: ItemStatsPacket {
            container: ContainerId::PlayerInventory(2),
            item_id: 765,
            condition: 3,
            uses: 1,
            used_delta: 1.0,
            heat: 0.0,
            food: None,
            wet_cooldown: None,
        },
        fluid: f,
    };
    let frame = p.encode().unwrap();
    assert_eq!(&frame.payload[19..28], b"\x01\0\x46\x01\x04\x3f\0\0\0");
    check(&p, frame, WaterItemStatsPacket::decode);
    for sharp in [None, Some(0.5)] {
        let mut p = SyncItemFieldsPacket::plain(2, ContainerId::PlayerInventory(2), 765, 10, 1.0);
        p.already_read_pages = 24;
        p.custom_pages.push("page".into());
        p.sharpness = sharp;
        p.favorite = true;
        let f = p.encode().unwrap();
        assert_eq!(&f.payload[63..67], &24i32.to_be_bytes());
        let b = f.payload.clone();
        check(&p, f, |b| {
            SyncItemFieldsPacket::decode(
                b,
                if sharp.is_some() {
                    SharpnessLayout::Sharp
                } else {
                    SharpnessLayout::Plain
                },
            )
        });
        assert!(
            SyncItemFieldsPacket::decode(
                &b,
                if sharp.is_none() {
                    SharpnessLayout::Sharp
                } else {
                    SharpnessLayout::Plain
                }
            )
            .is_err()
        );
    }
}
#[test]
fn server_command_has_no_local_player_prefix() {
    let p = ServerLuaCommandPacket::Rested;
    let f = p.encode().unwrap();
    assert_eq!(&f.payload[..], b"\0\x09character\0\x06rested\0");
    check(&p, f, ServerLuaCommandPacket::decode);
    let p = ServerLuaCommandPacket::ReadLiterature {
        item_id: 765,
        player_id: 2,
    };
    check(&p, p.encode().unwrap(), ServerLuaCommandPacket::decode);
}
#[test]
fn muscle_strain_is_field_41_not_pain() {
    let p = BodyPartState {
        stiffness: 7.5,
        ..Default::default()
    };
    let pkt = p.sync_stiffness(barricade_core::OnlineId(2), 3).unwrap();
    assert_eq!(pkt.id, packet_id::BODY_PART_SYNC);
    assert_eq!(
        &pkt.payload[..],
        b"\x00\x02\x03\x00\x00\x01\x00\x00\x00\x00\x00\x40\xf0\x00\x00"
    );
}
