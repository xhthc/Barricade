use super::*;

const OBJECT: [u8; 14] = [4, 0, 0, 0, 42, 0, 0, 0, 9, 255, 0, 3, 0, 1];
const DEAD_BODY: [u8; 12] = [1, 0, 0, 0, 42, 0, 0, 0, 9, 0, 0, 0];
const WORLD_OBJ: [u8; 14] = [2, 0, 0, 0, 42, 0, 0, 0, 9, 0, 0, 0, 0, 77];
const PLAYER: [u8; 3] = [7, 0, 5];

fn check<T>(body: &[u8], decode: fn(&[u8]) -> Result<T, ProtocolError>) -> T {
    for n in 0..body.len() {
        assert!(decode(&body[..n]).is_err(), "prefix {n}");
    }
    assert!(decode(&[body, &[0]].concat()).is_err());
    decode(body).unwrap()
}

#[test]
fn container_id_01_dead_body_02_world_object_09_floor_roundtrip() {
    let dead = RequestItemsForContainerPacket {
        player_id: 7,
        container: ContainerId::DeadBody {
            square: SquareCoord { x: 42, y: 9, z: 0 },
            index: 0,
        },
    };
    let dead_wire = [&[0, 7][..], &DEAD_BODY].concat();
    assert_eq!(
        check(&dead_wire, RequestItemsForContainerPacket::decode),
        dead
    );
    assert_eq!(dead.encode().unwrap().payload.as_ref(), dead_wire);

    let world = RequestItemsForContainerPacket {
        player_id: 7,
        container: ContainerId::WorldObject {
            square: SquareCoord { x: 42, y: 9, z: 0 },
            world_item_id: 77,
        },
    };
    let world_wire = [&[0, 7][..], &WORLD_OBJ].concat();
    assert_eq!(
        check(&world_wire, RequestItemsForContainerPacket::decode),
        world
    );
    assert_eq!(world.encode().unwrap().payload.as_ref(), world_wire);

    // Floor 0x09 with 2 explicit (x, y) squares = 11 + 16 = 27 bytes.
    let floor_multi = ContainerId::Floor {
        square: SquareCoord { x: 10, y: 20, z: 0 },
        extra_squares: vec![(10, 20), (11, 20)],
    };
    let req = RequestItemsForContainerPacket {
        player_id: 0,
        container: floor_multi.clone(),
    };
    let frame = req.encode().unwrap();
    assert_eq!(frame.payload.len(), 2 + 27);
    assert_eq!(
        check(&frame.payload, RequestItemsForContainerPacket::decode),
        req
    );

    // Duplicate coordinates in 0x09 Floor must be rejected.
    let dup = RequestItemsForContainerPacket {
        player_id: 0,
        container: ContainerId::Floor {
            square: SquareCoord { x: 10, y: 20, z: 0 },
            extra_squares: vec![(10, 20), (10, 20)],
        },
    };
    assert!(dup.encode().is_err());

    for target in [&PLAYER[..], &[0], &[255]] {
        assert!(RequestItemsForContainerPacket::decode(&[&[0, 0], target].concat()).is_err());
    }
    for (i, bad) in [(0, 255), (11, 32), (12, 255), (14, 255)] {
        let mut body = [&[0, 0][..], &OBJECT].concat();
        body[i] = bad;
        assert!(RequestItemsForContainerPacket::decode(&body).is_err());
    }
}

#[test]
fn stock_ground_drop_and_world_object_sentinel_pickup() {
    let body = [
        1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 7, 0, 0, 9, 0, 0, 0, 42, 0, 0, 0, 9, 0, 0, 0,
    ];
    let packet = check(&body, ItemTransactionPacket::decode);
    assert_eq!(packet.encode().unwrap().payload.as_ref(), body);
    let inventory = ContainerId::PlayerInventory(0);
    let ground = ContainerId::floor(SquareCoord { x: 42, y: 9, z: 0 });
    assert_eq!(
        packet,
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: 1,
            player_id: 0,
            item_id: 2,
            source: inventory.clone(),
            destination: ground,
        })
    );

    // WorldObject (0x02) pickup with sentinel item_id == -1.
    let sentinel = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 2,
        player_id: 0,
        item_id: -1,
        source: ContainerId::WorldObject {
            square: SquareCoord { x: 42, y: 9, z: 0 },
            world_item_id: 77,
        },
        destination: inventory.clone(),
    });
    let frame = sentinel.encode().unwrap();
    assert_eq!(
        check(&frame.payload, ItemTransactionPacket::decode),
        sentinel
    );

    // Sentinel item_id == -1 on ordinary ObjectContainer must be rejected!
    let bad_sentinel = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 3,
        player_id: 0,
        item_id: -1,
        source: ContainerId::ObjectContainer {
            square: SquareCoord { x: 42, y: 9, z: 0 },
            object_index: 1,
            container_index: 0,
        },
        destination: inventory,
    });
    assert!(bad_sentinel.encode().is_err());

    // Request carrying drop offsets flag 0x08 decodes cleanly.
    let mut with_offsets = body[..body.len() - 1].to_vec();
    with_offsets.push(0x08);
    for v in [0.5f32, 0.25, 0.0] {
        with_offsets.extend_from_slice(&v.to_be_bytes());
    }
    assert_eq!(check(&with_offsets, ItemTransactionPacket::decode), packet);
}

#[test]
fn add_item_to_map_0081_and_remove_item_from_square_0084_roundtrip() {
    let blob = InventoryItem::new(77, 12, Some(90)).to_raw_blob().unwrap();
    let add = AddItemToMapPacket::ground_item(
        SquareCoord {
            x: 10695,
            y: 9383,
            z: 0,
        },
        3,
        blob.clone(),
        0.5,
        0.5,
        0.0,
    );
    assert_eq!(add.item_id(), Some(77));
    let frame = add.encode().unwrap();
    assert_eq!(frame.id, packet_id::ADD_ITEM_TO_MAP);
    assert_eq!(check(&frame.payload, AddItemToMapPacket::decode), add);

    // Hostile: wrong class ID, negative object index, NaN offset, short blob.
    let mut bad_cls = frame.payload.to_vec();
    bad_cls[1] = 17;
    assert!(AddItemToMapPacket::decode(&bad_cls).is_err());
    let mut bad_nan = add.clone();
    bad_nan.xoff = f32::NAN;
    assert!(bad_nan.encode().is_err());
    let mut bad_blob = add;
    bad_blob.item_blob = Bytes::from_static(&[1, 2, 3]);
    assert!(bad_blob.encode().is_err());

    let rem = RemoveItemFromSquarePacket {
        square: SquareCoord {
            x: 10695,
            y: 9383,
            z: -1,
        },
        object_index: 3,
    };
    let rem_frame = rem.encode().unwrap();
    assert_eq!(rem_frame.id, packet_id::REMOVE_ITEM_FROM_SQUARE);
    assert_eq!(rem_frame.payload.len(), 11);
    assert_eq!(
        check(&rem_frame.payload, RemoveItemFromSquarePacket::decode),
        rem
    );
    assert!(
        RemoveItemFromSquarePacket {
            square: SquareCoord { x: 0, y: 0, z: 0 },
            object_index: -1,
        }
        .encode()
        .is_err()
    );
}

#[test]
fn batch_tags_and_shared_optional_fields_match_transaction_write() {
    // Two entries, one trailing flags byte: string + direction + xyz.
    let body = crate::tests::hex(
        "0901000000000002\
        00000011050000000a0000001400000700030000002208000000000033\
        00000012060000000a000000140000070003070000\
        0b000161053f8000004000000000000000",
    );
    let batch = check(&body, ItemTransactionBatch::decode);
    assert_eq!(batch.encode().unwrap().payload.as_ref(), body);
    assert_eq!(batch.offsets, Some([1.0, 2.0, 0.0]));
    assert_eq!(batch.direction, Some(5));
    let ItemTransactionPacket::RequestBatch(entries) = batch.packet else {
        panic!("expected batch")
    };
    assert_eq!(entries.len(), 2);
    assert!(matches!(
        entries[0].source,
        ContainerId::ObjectInVehicle {
            vehicle_id: 7,
            part_index: 3,
            world_item_id: 34,
            ..
        }
    ));
    assert!(matches!(
        entries[0].destination,
        ContainerId::InventoryContainer {
            player_id: 0,
            container_item_id: 51
        }
    ));
    assert!(matches!(
        entries[1].source,
        ContainerId::Vehicle {
            vehicle_id: 7,
            part_index: 3,
            ..
        }
    ));
    for packet in [
        ItemTransactionPacket::AcceptBatch {
            transfers: entries.clone(),
            duration_ms: 999,
        },
        ItemTransactionPacket::DoneBatch {
            transfers: entries,
            duration_ms: 999,
        },
    ] {
        let frame = packet.encode().unwrap();
        assert_eq!(check(&frame.payload, ItemTransactionPacket::decode), packet);
    }
}

#[test]
fn bounded_transaction_count_and_identity() {
    for n in [0, 1, 2, 63, 64, 65] {
        let mut raw = vec![9, 1, 0, 1, 0, 0, 0, n];
        for id in 1..=n {
            raw.extend([0, 0, 0, id, 7, 0, 1, 7, 0, 2]);
        }
        raw.push(0);
        let packet = ItemTransactionPacket::decode(&raw);
        if (1..=64).contains(&n) {
            assert_eq!(packet.unwrap().encode().unwrap().payload.as_ref(), raw);
        } else {
            assert!(packet.is_err());
        }
    }
    let transfer = ItemTransfer {
        transaction_id: 1,
        player_id: 0,
        item_id: 1,
        source: ContainerId::PlayerInventory(0),
        destination: ContainerId::Undefined,
    };
    let mut other = transfer.clone();
    other.transaction_id = 2;
    assert!(
        ItemTransactionPacket::RequestBatch(vec![transfer, other])
            .encode()
            .is_err()
    );
    assert!(
        ItemTransactionPacket::RequestBatch(Vec::new())
            .encode()
            .is_err()
    );
}

#[test]
fn rejection_only_carries_the_transaction_id() {
    let packet = check(&[9, 0], ItemTransactionPacket::decode);
    assert_eq!(packet.encode().unwrap().payload.as_ref(), &[9, 0]);
}

#[test]
fn transactions_keep_both_containers_and_server_duration() {
    let transfer = ItemTransfer {
        transaction_id: 3,
        player_id: 1,
        item_id: 258,
        source: ContainerId::ObjectContainer {
            square: SquareCoord { x: 42, y: 9, z: -1 },
            object_index: 3,
            container_index: 1,
        },
        destination: ContainerId::PlayerInventory(5),
    };
    for (tag, expected) in [
        (1, ItemTransactionPacket::Request(transfer.clone())),
        (
            2,
            ItemTransactionPacket::Accept {
                transfer: transfer.clone(),
                duration_ms: 300,
            },
        ),
        (
            3,
            ItemTransactionPacket::Done {
                transfer,
                duration_ms: 300,
            },
        ),
    ] {
        let mut body = vec![3, tag, 0, 1, 0, 0, 0, 1, 0, 0, 1, 2];
        body.extend(OBJECT);
        body.extend(PLAYER);
        if tag == 1 {
            body.push(0);
        } else {
            body.push(4);
            body.extend(300i64.to_be_bytes());
        }
        let packet = check(&body, ItemTransactionPacket::decode);
        assert_eq!(packet, expected);
        let frame = packet.encode().unwrap();
        assert_eq!(frame.id.0, 120);
        assert_eq!(frame.payload.as_ref(), body);
        for i in [1, 4, 7, 12, 26, 27, 29] {
            let mut bad = body.clone();
            bad[i] = 255;
            assert!(ItemTransactionPacket::decode(&bad).is_err(), "byte {i}");
        }
    }
}

#[test]
fn removal_validates_count_before_allocating() {
    let body = [7, 0, 1, 0, 2, 0, 0, 0, 9, 0, 0, 0, 20];
    let packet = check(&body, RemoveInventoryItemFromContainerPacket::decode);
    assert_eq!(packet.item_ids, [9, 20]);
    let frame = packet.encode().unwrap();
    assert_eq!(frame.id.0, 126);
    assert_eq!(frame.payload.as_ref(), body);
    for count in [[0, 0], [255, 255]] {
        assert!(
            RemoveInventoryItemFromContainerPacket::decode(&[&PLAYER[..], &count].concat())
                .is_err()
        );
    }
}

#[test]
fn minimal_items_use_the_dictionary_and_optional_condition() {
    for condition in [None, Some(0), Some(80)] {
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(5)),
            items: vec![InventoryItem::new(25, 300, condition)],
        };
        let mut body = vec![
            7, 0, 5, 0, 1, 0, 0, 0, 1, 0, 0, 0, 16, 1, 44, 255, 0, 0, 0, 25,
        ];
        if let Some(value) = condition {
            body[12] = 17;
            body.extend([0x44, value]);
        } else {
            body.push(0x40);
        }
        body.extend(0x0200_2000u32.to_be_bytes());
        body.extend(0u32.to_be_bytes());
        let frame = packet.encode().unwrap();
        assert_eq!(frame.id.0, 125);
        assert_eq!(frame.payload.as_ref(), body);
        assert_eq!(
            check(&body, AddInventoryItemToContainerPacket::decode),
            packet
        );
        for (i, bad) in [
            (3, 255),
            (5, 255),
            (8, 0),
            (9, 128),
            (12, 7),
            (13, 255),
            (15, 0),
            (20, 0x80),
        ] {
            let mut invalid = body.clone();
            invalid[i] = bad;
            assert!(
                AddInventoryItemToContainerPacket::decode(&invalid).is_err(),
                "byte {i}"
            );
        }
    }
}

#[test]
fn minimal_items_cannot_claim_extra_variable_length_fields() {
    let frame = AddInventoryItemToContainerPacket {
        container: Some(ContainerId::PlayerInventory(1)),
        items: vec![InventoryItem::new(1, 0, None)],
    }
    .encode()
    .unwrap();
    for flags in [0x41, 0x42, 0x44, 0x48, 0x52, 0xff] {
        let mut body = frame.payload.to_vec();
        body[20] = flags;
        assert!(
            AddInventoryItemToContainerPacket::decode(&body).is_err(),
            "flags {flags:#x}"
        );
    }
}

#[test]
fn stack_ids_follow_the_length_delimited_item() {
    let mut item = InventoryItem::new(25, 1, None);
    item.stack_ids = vec![26, 27];
    let packet = AddInventoryItemToContainerPacket {
        container: None,
        items: vec![item, InventoryItem::new(30, 2, Some(10))],
    };
    let frame = packet.encode().unwrap();
    assert_eq!(&frame.payload[..7], &[0, 0, 2, 0, 0, 0, 3]);
    assert_eq!(&frame.payload[27..35], &[0, 0, 0, 26, 0, 0, 0, 27]);
    assert_eq!(
        check(&frame.payload, AddInventoryItemToContainerPacket::decode),
        packet
    );
    let mut invalid = packet;
    invalid.items[0].registry_id = -1;
    assert!(invalid.encode().is_err());
}
