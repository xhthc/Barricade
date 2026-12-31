use super::*;
use crate::PacketReader;
use crate::packets::{AddInventoryItemToContainerPacket, ContainerId, InventoryItem, PacketDecode};

#[test]
fn only_a_known_empty_blowtorch_encodes_an_explicit_zero() {
    let mut spec = ItemWireSpec {
        class: WireItemClass::Drainable,
        full_type: Some("Base.BlowTorch".into()),
        remaining_uses: Some(0),
        ..ItemWireSpec::default()
    };
    let empty = encode_inventory_item(&spec).unwrap();
    assert_eq!(&empty[8..12], &[0; 4]);
    spec.remaining_uses = Some(1);
    assert_eq!(encode_inventory_item(&spec).unwrap().len() + 4, empty.len());
    spec.remaining_uses = Some(0);
    spec.full_type = Some("Base.GLue".into());
    assert!(encode_inventory_item(&spec).is_err());
}

#[test]
fn stock_car_battery_charge_uses_the_native_full_range() {
    for name in ["Base.CarBattery1", "Base.CarBattery2", "Base.CarBattery3"] {
        let mut spec = ItemWireSpec {
            class: WireItemClass::Drainable,
            full_type: Some(name.into()),
            use_delta: 0.00001,
            ..ItemWireSpec::default()
        };
        for count in [0_i32, 54_321, 100_000] {
            spec.remaining_uses = Some(count);
            let bytes = encode_inventory_item(&spec).unwrap();
            assert_eq!(&bytes[8..12], &count.to_be_bytes());
        }
        spec.remaining_uses = Some(100_001);
        assert!(encode_inventory_item(&spec).is_err());
    }
}

fn non_animal_classes() -> [WireItemClass; 15] {
    [
        WireItemClass::Normal,
        WireItemClass::Weapon,
        WireItemClass::WeaponPart,
        WireItemClass::Food,
        WireItemClass::Clothing,
        WireItemClass::Drainable,
        WireItemClass::Literature,
        WireItemClass::Container,
        WireItemClass::Key,
        WireItemClass::KeyRing,
        WireItemClass::AlarmClock,
        WireItemClass::AlarmClockClothing,
        WireItemClass::Radio,
        WireItemClass::Moveable,
        WireItemClass::Map,
    ]
}

fn sample_spec(class: WireItemClass, idx: usize) -> ItemWireSpec {
    let mut spec = ItemWireSpec {
        item_id: (idx as i32) + 100,
        registry_id: idx as i16,
        class,
        full_type: Some(format!("Base.Sample{idx}")),
        condition: 10,
        condition_max: 10,
        ..ItemWireSpec::default()
    };
    match class {
        WireItemClass::Weapon => {
            spec.min_damage = 0.6;
            spec.max_damage = 1.2;
            spec.max_range = 1.25;
            spec.min_angle = 0.72;
        }
        WireItemClass::Food => {
            spec.hunger_change = -16.0;
            spec.thirst_change = -7.0;
            spec.calories = 95.0;
            spec.proteins = 0.47;
            spec.lipids = 0.31;
            spec.carbohydrates = 25.13;
            spec.days_fresh = 5;
            spec.days_totally_rotten = 8;
        }
        WireItemClass::Clothing | WireItemClass::AlarmClockClothing => {
            spec.body_location = Some("base:pants".into());
            spec.clothing_item = Some("Trousers_Denim".into());
        }
        WireItemClass::Drainable => {
            spec.use_delta = 0.1;
        }
        WireItemClass::Literature => {
            spec.num_pages = 220;
        }
        WireItemClass::Container => {
            spec.capacity = 18;
            spec.weight_reduction = 65;
            spec.body_location = Some("base:back".into());
            spec.clothing_item = Some("Bag_DuffelBag".into());
        }
        WireItemClass::Moveable => {
            spec.world_sprite = Some("appliances_television_01_4".into());
        }
        WireItemClass::Radio => {
            spec.world_sprite = Some("appliances_radio_01_8".into());
        }
        WireItemClass::Map => {
            spec.map_id = Some("MuldraughMap".into());
        }
        WireItemClass::Normal
        | WireItemClass::WeaponPart
        | WireItemClass::Key
        | WireItemClass::KeyRing
        | WireItemClass::AlarmClock
        | WireItemClass::Animal => {}
    }
    spec
}

#[test]
fn encodes_all_fifteen_non_animal_classes_and_rejects_animal_without_blob() {
    for (idx, class) in non_animal_classes().into_iter().enumerate() {
        let spec = sample_spec(class, idx);
        let blob = encode_inventory_item(&spec).unwrap();
        assert!(blob.len() >= 12, "{class:?} blob too short: {}", blob.len());
        assert_eq!(&blob[0..2], &spec.registry_id.to_be_bytes());
        assert_eq!(blob[2], 0xff);
        assert_eq!(&blob[3..7], &spec.item_id.to_be_bytes());
        assert_ne!(blob[7] & 0x40, 0, "{class:?} must set bh1 0x40");
        assert_eq!(
            blob[7] & 0x08,
            0,
            "{class:?} must omit H 0x08 ItemVisual by default"
        );
        assert!(
            blob.windows(4)
                .any(|w| w == MANDATORY_ITEM_BH2.to_be_bytes()),
            "{class:?} missing E 0x0200_0000"
        );

        let item = InventoryItem::from_wire_spec(&spec).unwrap();
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![item],
        };
        let frame = packet.encode().unwrap();
        assert_eq!(frame.id.0, 125);
        let blob_len = u32::from_be_bytes(frame.payload[9..13].try_into().unwrap()) as usize;
        assert_eq!(blob_len, blob.len(), "{class:?} 0x007D length mismatch");
        let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(
            decoded, packet,
            "{class:?} 0x007D decode roundtrip mismatch"
        );
    }

    // Animal without extra_data (or with <259B extra_data) must return typed error.
    assert!(
        encode_inventory_item(&ItemWireSpec {
            class: WireItemClass::Animal,
            ..ItemWireSpec::default()
        })
        .is_err()
    );
    assert!(
        encode_inventory_item(&ItemWireSpec {
            class: WireItemClass::Animal,
            extra_data: Some(vec![0u8; 258]),
            ..ItemWireSpec::default()
        })
        .is_err()
    );
    let mut valid_animal = vec![0u8; 267];
    valid_animal[7] = 0x40;
    valid_animal[8..12].copy_from_slice(&MANDATORY_ITEM_BH2.to_be_bytes());
    let encoded_animal = encode_inventory_item(&ItemWireSpec {
        item_id: 77,
        registry_id: 12,
        class: WireItemClass::Animal,
        extra_data: Some(valid_animal),
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(encoded_animal.len(), 267);
    assert_eq!(&encoded_animal[0..2], &12i16.to_be_bytes());
    assert_eq!(&encoded_animal[3..7], &77i32.to_be_bytes());
}

#[test]
fn clothing_and_wearable_container_omit_item_visual_by_default_and_tint_safely() {
    for class in [
        WireItemClass::Clothing,
        WireItemClass::AlarmClockClothing,
        WireItemClass::Container,
    ] {
        let default_spec = ItemWireSpec {
            item_id: 10,
            registry_id: 5,
            class,
            full_type: Some("Base.Shirt_HawaiianTINT".into()),
            body_location: Some("base:shirt".into()),
            clothing_item: Some("Shirt_HawaiianTINT".into()),
            ..ItemWireSpec::default()
        };
        let default_blob = encode_inventory_item(&default_spec).unwrap();
        assert_eq!(default_blob[7], 0x40, "{class:?} default must omit H 0x08");
        if class == WireItemClass::Clothing {
            // 12B base header + 1B clothing mask 0x00 (no redundant 0x10 wetCooldown).
            assert_eq!(default_blob.len(), 13);
            assert_eq!(default_blob[12], 0x00);
        }

        let tinted_spec = ItemWireSpec {
            visual_tint: Some([200, 120, 40]),
            ..default_spec
        };
        let tinted_blob = encode_inventory_item(&tinted_spec).unwrap();
        assert_eq!(tinted_blob[7], 0x48, "{class:?} tinted must set H 0x08");
        let mut r = PacketReader::new(&tinted_blob[8..]);
        assert_eq!(r.read_u8().unwrap(), 0x01); // tint mask MUST be non-zero 0x01
        assert_eq!(r.read_pz_string_i16().unwrap(), "Base.Shirt_HawaiianTINT");
        assert_eq!(r.read_pz_string_i16().unwrap(), "");
        assert_eq!(r.read_pz_string_i16().unwrap(), "Shirt_HawaiianTINT");
        assert_eq!(r.read_bytes_exact(3).unwrap(), &[200, 120, 40]);
        assert_eq!(r.read_bytes_exact(6).unwrap(), &[0u8; 6]);
        assert_eq!(r.read_u32_be().unwrap(), MANDATORY_ITEM_BH2);
    }
}

#[test]
fn keyring_emits_zero_byte_tail_and_no_item_visual() {
    let blob = encode_inventory_item(&ItemWireSpec {
        item_id: 21,
        registry_id: 3,
        class: WireItemClass::KeyRing,
        body_location: Some("base:keyring".into()),
        clothing_item: Some("KeyRing".into()),
        visual_tint: Some([255, 255, 255]),
        capacity: 5,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(
        blob,
        [0, 3, 0xff, 0, 0, 0, 21, 0x40, 0x02, 0x00, 0x00, 0x00]
    );
}

#[test]
fn map_trailer_writes_fonts_before_symbols_and_falls_back_from_empty_id() {
    let blob = encode_inventory_item(&ItemWireSpec {
        item_id: 49,
        registry_id: 13,
        class: WireItemClass::Map,
        map_id: Some(String::new()),
        map_fonts: vec!["text-note".into(), "handwritten".into()],
        map_symbols: vec![
            MapSymbolSpec {
                x: 100.0,
                y: 200.0,
                anchor_x: 0.5,
                anchor_y: 0.5,
                scale: 1.0,
                rotation: 0.25,
                rgba: [255, 0, 0, 255],
                collide: false,
                match_perspective: true,
                apply_zoom: false,
                min_zoom: Some(2.0),
                max_zoom: Some(18.0),
                kind: MapSymbolKind::Text {
                    text: "Safehouse".into(),
                    translated: false,
                    font_index: 1,
                },
            },
            MapSymbolSpec {
                x: 120.0,
                y: 210.0,
                anchor_x: 0.5,
                anchor_y: 0.5,
                scale: 1.5,
                rotation: 0.0,
                rgba: [0, 255, 0, 255],
                collide: true,
                match_perspective: false,
                apply_zoom: true,
                min_zoom: None,
                max_zoom: None,
                kind: MapSymbolKind::Texture {
                    symbol_id: "Cross".into(),
                },
            },
        ],
        ..ItemWireSpec::default()
    })
    .unwrap();

    let mut r = PacketReader::new(&blob[12..]);
    assert_eq!(r.read_pz_string_i16().unwrap(), DEFAULT_MAP_ID);
    assert_eq!(r.read_i16_be().unwrap(), 2); // symbolsVersion
    assert_eq!(r.read_u8().unwrap(), 2); // fontCount BEFORE symbolCount!
    assert_eq!(r.read_pz_string_i16().unwrap(), "text-note");
    assert_eq!(r.read_pz_string_i16().unwrap(), "handwritten");
    assert_eq!(r.read_i32_be().unwrap(), 2); // symbolCount
    // Symbol 0: Text
    assert_eq!(r.read_i8().unwrap(), 0);
    assert_eq!(r.read_f32_be().unwrap(), 100.0);
    assert_eq!(r.read_f32_be().unwrap(), 200.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.5);
    assert_eq!(r.read_f32_be().unwrap(), 0.5);
    assert_eq!(r.read_f32_be().unwrap(), 1.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.25);
    assert_eq!(r.read_bytes_exact(4).unwrap(), &[255, 0, 0, 255]);
    assert!(!r.read_bool().unwrap());
    assert_eq!(r.read_u8().unwrap(), 0x01 | 0x04 | 0x08);
    assert_eq!(r.read_f32_be().unwrap(), 2.0);
    assert_eq!(r.read_f32_be().unwrap(), 18.0);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Safehouse");
    assert!(!r.read_bool().unwrap());
    assert_eq!(r.read_u8().unwrap(), 1);
    // Symbol 1: Texture
    assert_eq!(r.read_i8().unwrap(), 1);
    for expected in [120.0, 210.0, 0.5, 0.5, 1.5, 0.0] {
        assert_eq!(r.read_f32_be().unwrap(), expected);
    }
    assert_eq!(r.read_bytes_exact(4).unwrap(), &[0, 255, 0, 255]);
    assert!(r.read_bool().unwrap());
    assert_eq!(r.read_u8().unwrap(), 0x02);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Cross");
    r.ensure_eof().unwrap();
}

#[test]
fn extra_data_applies_known_binding_to_nested_references() {
    // A base item with a 2-byte opaque byteData field and one ingredient of its own type.
    let raw = crate::tests::hex("0003ff000000014000000030000000020003000000010003");
    let blob = encode_inventory_item(&ItemWireSpec {
        item_id: 9,
        registry_id: 7,
        extra_data: Some(raw),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        blob,
        crate::tests::hex("0007ff000000094000000030000000020003000000010007")
    );
    // Old weapon saves can append parts as dictionary IDs alone.
    let legacy = crate::tests::hex("0001ff000000070002000000010002");
    let migrated = remap_item_registry(&legacy, |id| match id {
        1 => Some((10, WireItemClass::Weapon)),
        2 => Some((20, WireItemClass::WeaponPart)),
        _ => None,
    })
    .unwrap();
    assert_eq!(
        migrated,
        crate::tests::hex("000aff000000070002000000010014")
    );
}

#[test]
fn dictionary_remap_traverses_bags_ingredients_and_unframed_parts() {
    use WireItemClass::*;
    let weapon = crate::tests::hex(
        "0002ff0000001140000000200000000200030004000004013f800000020005ff00000012000006ff000000130407",
    );
    let mut bag = crate::tests::hex("0001ff0000001000000000070000000a000362616701000100000002");
    bag.extend((weapon.len() as i32).to_be_bytes());
    bag.extend(&weapon);
    bag.extend(crate::tests::hex("000000220000000014"));
    let resolve = |old| {
        Some((
            old + 20,
            match old {
                1 => Container,
                2 => Weapon,
                3 | 4 => Food,
                5 | 6 => WeaponPart,
                _ => return None,
            },
        ))
    };
    let result = remap_item_registry(&bag, resolve).unwrap();
    let mut expected = bag.clone();
    for i in [1, 33, 49, 51, 62, 70] {
        expected[i] += 20;
    }
    assert_eq!(result, expected);
    for n in 0..bag.len() {
        assert!(
            remap_item_registry(&bag[..n], resolve).is_err(),
            "prefix {n}"
        );
    }
    assert!(remap_item_registry(&bag, |id| if id == 6 { None } else { resolve(id) }).is_err());
    assert!(
        remap_item_registry(&bag, |id| if id == 6 {
            Some((9, Food))
        } else {
            resolve(id)
        })
        .is_err()
    );
    assert!(
        encode_inventory_item(&ItemWireSpec {
            registry_id: 21,
            class: Container,
            extra_data: Some(bag.clone()),
            ..Default::default()
        })
        .is_err()
    );
    for _ in 0..9 {
        let mut outer =
            crate::tests::hex("0001ff0000001000000000070000000a000362616701000100000001");
        outer.extend((bag.len() as i32).to_be_bytes());
        outer.extend(bag);
        outer.extend([0; 5]);
        bag = outer;
    }
    assert!(remap_item_registry(&bag, resolve).is_err());
}

#[test]
fn base_header_clamps_condition_to_i8_max_accepts_8b_extra_data_and_omits_wet_cooldown() {
    // Normal item is exact 12B (no wetCooldown 0x0000_2000).
    let normal = encode_inventory_item(&ItemWireSpec {
        item_id: 42,
        registry_id: 7,
        class: WireItemClass::Normal,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(
        normal,
        [0, 7, 0xff, 0, 0, 0, 42, 0x40, 0x02, 0x00, 0x00, 0x00]
    );

    // Condition max clamped to signed i8::MAX (127), never 255.
    let clamped_max = encode_inventory_item(&ItemWireSpec {
        item_id: 1,
        registry_id: 0,
        class: WireItemClass::Normal,
        condition: 200,
        condition_max: 255,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(clamped_max[7], 0x40); // 200 clamped to 127 == cond_max (127) -> omitted!

    let damaged = encode_inventory_item(&ItemWireSpec {
        item_id: 1,
        registry_id: 0,
        class: WireItemClass::Normal,
        condition: 126,
        condition_max: 255,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(damaged[7], 0x44);
    assert_eq!(damaged[8], 126);

    // extra_data accepts minimum valid 8-byte raw blob (H=0x00, empty tail) and rejects 7-byte.
    let raw_8b = vec![0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x05, 0x00];
    let patched = encode_inventory_item(&ItemWireSpec {
        item_id: 99,
        registry_id: 4360,
        class: WireItemClass::Normal,
        extra_data: Some(raw_8b),
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(patched.len(), 8);
    assert_eq!(&patched[0..2], &4360i16.to_be_bytes());
    assert_eq!(&patched[3..7], &99i32.to_be_bytes());
    assert_eq!(patched[7], 0x00);

    let item = InventoryItem::from_wire_spec(&ItemWireSpec {
        item_id: 99,
        registry_id: 4360,
        class: WireItemClass::Normal,
        extra_data: Some(patched),
        ..ItemWireSpec::default()
    })
    .unwrap();
    let pkt = AddInventoryItemToContainerPacket {
        container: Some(ContainerId::PlayerInventory(0)),
        items: vec![item],
    };
    let decoded =
        AddInventoryItemToContainerPacket::decode(&pkt.encode().unwrap().payload).unwrap();
    assert_eq!(decoded, pkt);

    assert!(
        encode_inventory_item(&ItemWireSpec {
            extra_data: Some(vec![0u8; 7]),
            ..ItemWireSpec::default()
        })
        .is_err()
    );
}

#[test]
fn encodes_weapon_food_radio_literature_drainable_weaponpart_key_and_moveable_accurately() {
    // Weapon: all 15 HandWeapon fields + E 0x0002_0000 current_ammo.
    let gun = encode_inventory_item(&ItemWireSpec {
        item_id: 1,
        registry_id: 2,
        class: WireItemClass::Weapon,
        current_ammo: 12,
        max_range: 15.0,
        min_range_ranged: 0.75,
        clip_size: 15,
        min_damage: 0.6,
        max_damage: 1.0,
        recoil_delay: 12,
        aiming_time: 25,
        reload_time: 30,
        hit_chance: 50,
        min_angle: 0.95,
        max_angle: 1.1,
        fire_mode: Some("Single".into()),
        cyclic_rate_multiplier: 1.2,
        min_sight_range: 3.0,
        max_sight_range: 9.0,
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&gun[8..]);
    assert_eq!(
        r.read_u32_be().unwrap(),
        MANDATORY_ITEM_BH2 | ITEM_BH2_CURRENT_AMMO
    );
    assert_eq!(r.read_i32_be().unwrap(), 12);
    let wmask = r.read_u32_be().unwrap();
    assert_eq!(wmask, 0x0182_1BFF);
    assert_eq!(r.read_f32_be().unwrap(), 15.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.75);
    assert_eq!(r.read_i32_be().unwrap(), 15);
    assert_eq!(r.read_f32_be().unwrap(), 0.6);
    assert_eq!(r.read_f32_be().unwrap(), 1.0);
    assert_eq!(r.read_i32_be().unwrap(), 12);
    assert_eq!(r.read_i32_be().unwrap(), 25);
    assert_eq!(r.read_i32_be().unwrap(), 30);
    assert_eq!(r.read_i32_be().unwrap(), 50);
    assert_eq!(r.read_f32_be().unwrap(), 0.95);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Single");
    assert_eq!(r.read_f32_be().unwrap(), 1.2);
    assert_eq!(r.read_f32_be().unwrap(), 1.1);
    assert_eq!(r.read_f32_be().unwrap(), 3.0);
    assert_eq!(r.read_f32_be().unwrap(), 9.0);
    r.ensure_eof().unwrap();

    // Food: macros, mood, cookable/dangerous, scaled stress/endurance, lastAged=-1.0, no G 0x0010_0000.
    let steak = encode_inventory_item(&ItemWireSpec {
        item_id: 2,
        registry_id: 3,
        class: WireItemClass::Food,
        calories: 220.0,
        proteins: 31.5,
        lipids: 9.25,
        carbohydrates: 1.5,
        hunger_change: -40.0,
        thirst_change: -5.0,
        unhappy_change: 20.0,
        boredom_change: -5.0,
        is_cookable: true,
        dangerous_uncooked: true,
        days_fresh: 2,
        days_totally_rotten: 4,
        pain_reduction: 7.0,
        flu_reduction: 5,
        food_sickness_change: 28,
        fatigue_change: -15.0,
        endurance_change: 2.0,
        stress_change: -10.0,
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&steak[12..]);
    assert_eq!(r.read_f32_be().unwrap(), 0.0); // age
    assert_eq!(r.read_f32_be().unwrap(), -1.0); // lastAged != 0.0
    assert_eq!(r.read_u8().unwrap(), 0x7F); // all F bits (0x01|0x02|0x04|0x08|0x10|0x20|0x40)
    assert_eq!(r.read_f32_be().unwrap(), 220.0);
    assert_eq!(r.read_f32_be().unwrap(), 31.5);
    assert_eq!(r.read_f32_be().unwrap(), 9.25);
    assert_eq!(r.read_f32_be().unwrap(), 1.5);
    assert_eq!(r.read_f32_be().unwrap(), -0.4);
    assert_eq!(r.read_f32_be().unwrap(), -0.4);
    assert_eq!(r.read_f32_be().unwrap(), 20.0);
    assert_eq!(r.read_f32_be().unwrap(), -5.0);
    assert_eq!(r.read_f32_be().unwrap(), -0.05);
    let gmask = r.read_u32_be().unwrap();
    assert_eq!(
        gmask & 0x0010_0000,
        0,
        "must omit lastFrozenUpdate when zero"
    );
    assert_eq!(gmask, 0x1300_F860);
    assert_eq!(r.read_i32_be().unwrap(), 2);
    assert_eq!(r.read_i32_be().unwrap(), 4);
    assert_eq!(r.read_f32_be().unwrap(), 7.0);
    assert_eq!(r.read_i32_be().unwrap(), 5);
    assert_eq!(r.read_i32_be().unwrap(), 28);
    assert_eq!(r.read_f32_be().unwrap(), -15.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.02);
    assert_eq!(r.read_f32_be().unwrap(), -0.1);
    r.ensure_eof().unwrap();

    // Radio: default emits has_device_data = 0; explicit emits exact mediaType: i8 tail.
    let radio_default = encode_inventory_item(&ItemWireSpec {
        item_id: 3,
        registry_id: 4,
        class: WireItemClass::Radio,
        world_sprite: Some("appliances_com_01_16".into()),
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&radio_default[12..]);
    assert_eq!(r.read_pz_string_i16().unwrap(), "appliances_com_01_16");
    assert!(!r.read_bool().unwrap()); // isLight
    assert!(!r.read_bool().unwrap()); // hasDeviceData = 0
    r.ensure_eof().unwrap();

    let radio_custom = encode_inventory_item(&ItemWireSpec {
        item_id: 4,
        registry_id: 4,
        class: WireItemClass::Radio,
        world_sprite: Some("appliances_television_01_4".into()),
        radio_device_data: Some(RadioDeviceDataSpec {
            device_name: "TvWideScreen".into(),
            two_way: false,
            transmit_range: 0,
            mic_range: 0,
            mic_muted: false,
            base_volume_range: 15.0,
            device_volume: 0.8,
            is_portable: false,
            is_television: true,
            is_high_tier: true,
            is_turned_on: true,
            channel: 200_000,
            min_channel: 200_000,
            max_channel: 1_000_000,
            is_battery_powered: false,
            has_battery: false,
            power_delta: 0.0,
            use_delta: 0.001,
            headphone_type: -1,
            max_presets: Some(10),
            presets: vec![("Life & Living".into(), 203_200)],
            media_index: 5,
            media_type: 1, // VHS
            media_item: Some("Base.VHS_Retail".into()),
            no_transmit: true,
        }),
        ..ItemWireSpec::default()
    })
    .unwrap();
    let tail_start = radio_custom.len() - (2 + 1 + 1 + 2 + "Base.VHS_Retail".len() + 1);
    let mut r = PacketReader::new(&radio_custom[tail_start..]);
    assert_eq!(r.read_i16_be().unwrap(), 5);
    assert_eq!(r.read_i8().unwrap(), 1);
    assert!(r.read_bool().unwrap());
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base.VHS_Retail");
    assert!(r.read_bool().unwrap());
    r.ensure_eof().unwrap();

    // Literature: all 3 page widths + canBeWrite + learnedRecipes.
    let lit_small = encode_inventory_item(&ItemWireSpec {
        item_id: 5,
        registry_id: 6,
        class: WireItemClass::Literature,
        num_pages: 50,
        can_be_write: true,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(&lit_small[12..], &[0x00, 0x11, 50]);

    let lit_med = encode_inventory_item(&ItemWireSpec {
        item_id: 6,
        registry_id: 6,
        class: WireItemClass::Literature,
        num_pages: 220,
        learned_recipes: vec!["MakeCake".into()],
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&lit_med[12..]);
    assert_eq!(r.read_u16_be().unwrap(), 0x0083);
    assert_eq!(r.read_i16_be().unwrap(), 220);
    assert_eq!(r.read_u16_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "MakeCake");
    r.ensure_eof().unwrap();

    let lit_large = encode_inventory_item(&ItemWireSpec {
        item_id: 7,
        registry_id: 6,
        class: WireItemClass::Literature,
        num_pages: 40_000,
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&lit_large[12..]);
    assert_eq!(r.read_u16_be().unwrap(), 0x0005);
    assert_eq!(r.read_i32_be().unwrap(), 40_000);
    r.ensure_eof().unwrap();

    // Drainable & WeaponPart: floor(), omit H 0x01 when 1, default 0.03125 -> 32 uses.
    let drain_default = encode_inventory_item(&ItemWireSpec {
        item_id: 8,
        registry_id: 7,
        class: WireItemClass::Drainable,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(drain_default[7], 0x41);
    assert_eq!(&drain_default[8..12], &32i32.to_be_bytes());

    let drain_floor = encode_inventory_item(&ItemWireSpec {
        item_id: 9,
        registry_id: 7,
        class: WireItemClass::Drainable,
        use_delta: 0.35, // 1/0.35 = 2.857 -> floor = 2 (round would give 3!)
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(drain_floor[7], 0x41);
    assert_eq!(&drain_floor[8..12], &2i32.to_be_bytes());

    let drain_one = encode_inventory_item(&ItemWireSpec {
        item_id: 10,
        registry_id: 7,
        class: WireItemClass::Drainable,
        use_delta: 1.0,
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(drain_one[7], 0x40); // omitted when uses == 1

    let gun_light = encode_inventory_item(&ItemWireSpec {
        item_id: 11,
        registry_id: 8,
        class: WireItemClass::WeaponPart,
        use_delta: 0.001, // (1.0_f32 / 0.001_f32).floor() == 999 matching Java getMaxUses()
        ..ItemWireSpec::default()
    })
    .unwrap();
    assert_eq!(gun_light[7], 0x41);
    assert_eq!(&gun_light[8..12], &999i32.to_be_bytes());

    // Key: key_id + number_of_key (Base.Padlock = 2).
    let padlock = encode_inventory_item(&ItemWireSpec {
        item_id: 12,
        registry_id: 9,
        class: WireItemClass::Key,
        key_id: 555,
        number_of_key: 2,
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&padlock[12..]);
    assert_eq!(r.read_i32_be().unwrap(), 555);
    assert_eq!(r.read_u8().unwrap(), 2);
    r.ensure_eof().unwrap();

    // Moveable with lamp light block.
    let lamp = encode_inventory_item(&ItemWireSpec {
        item_id: 13,
        registry_id: 10,
        class: WireItemClass::Moveable,
        world_sprite: Some("lighting_indoor_01_2".into()),
        moveable_light: Some(MoveableLightSpec {
            use_battery: true,
            has_battery: true,
            bulb_item: Some("Base.LightBulb".into()),
            power: 1.0,
            delta: 0.0005,
            r: 1.0,
            g: 0.9,
            b: 0.8,
        }),
        ..ItemWireSpec::default()
    })
    .unwrap();
    let mut r = PacketReader::new(&lamp[12..]);
    assert_eq!(r.read_pz_string_i16().unwrap(), "lighting_indoor_01_2");
    assert!(r.read_bool().unwrap());
    assert!(r.read_bool().unwrap());
    assert!(r.read_bool().unwrap());
    assert!(r.read_bool().unwrap());
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base.LightBulb");
    assert_eq!(r.read_f32_be().unwrap(), 1.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.0005);
    assert_eq!(r.read_f32_be().unwrap(), 1.0);
    assert_eq!(r.read_f32_be().unwrap(), 0.9);
    assert_eq!(r.read_f32_be().unwrap(), 0.8);
    r.ensure_eof().unwrap();
}

#[test]
fn outfit_textures_emit_real_item_visual_and_keep_the_class_trailer() {
    let spec = ItemWireSpec {
        item_id: 17,
        registry_id: 9,
        class: WireItemClass::Clothing,
        full_type: Some("Base.Sample".into()),
        clothing_item: Some("Sample".into()),
        visual_textures: [Some(3), Some(9)],
        ..Default::default()
    };
    for tint in [None, Some([25, 34, 92])] {
        let wire = encode_inventory_item(&ItemWireSpec {
            visual_tint: tint,
            ..spec.clone()
        })
        .unwrap();
        let mut r = PacketReader::new(&wire[8..]);
        let visual = ItemVisual::read(&mut r).unwrap();
        assert_eq!(visual.textures, [Some(3), Some(9)]);
        assert_eq!(visual.tint, Some(tint.unwrap_or([255; 3])));
        assert_eq!(r.read_u32_be().unwrap(), MANDATORY_ITEM_BH2);
        assert_eq!(r.read_u8().unwrap(), 0);
        r.ensure_eof().unwrap();
    }
}

#[test]
fn saved_weapon_model_and_owned_item_appearance_are_exact_native_fields() {
    let mut spec = ItemWireSpec {
        class: WireItemClass::Weapon,
        model_index: Some(1),
        ..Default::default()
    };
    spec.appearance.weapon_blood = 0.5;
    let blob = encode_inventory_item(&spec).unwrap();
    let mut r = PacketReader::new(&blob);
    r.read_bytes_exact(7).unwrap();
    assert_eq!(r.read_u8().unwrap(), 0x40);
    assert_eq!(r.read_u32_be().unwrap(), 0x2200_0000);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_u32_be().unwrap(), 0x0004_0000);
    assert_eq!(r.read_f32_be().unwrap(), 0.5);
    r.ensure_eof().unwrap();
    let mapped = remap_item_registry(&blob, |_| Some((42, WireItemClass::Weapon))).unwrap();
    assert_eq!(&mapped[2..], &blob[2..]);

    let mut clothing = ItemWireSpec {
        class: WireItemClass::Clothing,
        full_type: Some("Base.Jacket_Black".into()),
        clothing_item: Some("Jacket_Black".into()),
        visual_tint: Some([10, 20, 30]),
        visual_textures: [Some(0), Some(2)],
        visual_hue: Some(0.25),
        ..Default::default()
    };
    clothing.appearance.custom_color = Some([10, 20, 30, 255]);
    clothing.appearance.overlays[0][2] = 128;
    clothing.appearance.overlays[1][3] = 33;
    clothing.appearance.overlays[2][4] = 255;
    clothing.appearance.clothing_dirt = 7.5;
    clothing.appearance.clothing_blood = 2.25;
    let blob = encode_inventory_item(&clothing).unwrap();
    let mut r = PacketReader::new(&blob);
    r.read_bytes_exact(7).unwrap();
    assert_eq!(r.read_u8().unwrap(), 0x5a);
    let visual = ItemVisual::read(&mut r).unwrap();
    assert_eq!(visual.tint, clothing.visual_tint);
    assert_eq!(visual.textures, clothing.visual_textures);
    assert_eq!(visual.hue, clothing.visual_hue);
    assert_eq!(visual.overlays[0], clothing.appearance.overlays[0]);
    assert_eq!(visual.overlays[1], clothing.appearance.overlays[1]);
    assert_eq!(visual.overlays[2], clothing.appearance.overlays[2]);
    assert_eq!(r.read_bytes_exact(4).unwrap(), [10, 20, 30, 255]);
    assert_eq!(r.read_u32_be().unwrap(), 0x0200_0800);
    assert_eq!(r.read_bytes_exact(3).unwrap(), [10, 20, 30]);
    assert_eq!(r.read_u8().unwrap(), 6);
    assert_eq!(r.read_f32_be().unwrap(), 7.5);
    assert_eq!(r.read_f32_be().unwrap(), 2.25);
    r.ensure_eof().unwrap();
    let mapped = remap_item_registry(&blob, |_| Some((42, WireItemClass::Clothing))).unwrap();
    assert_eq!(&mapped[2..], &blob[2..]);
}
