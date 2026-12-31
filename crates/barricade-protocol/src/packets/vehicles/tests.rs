use super::*;

fn physics() -> VehiclePhysicsPacket {
    VehiclePhysicsPacket {
        vehicle_id: 60,
        time_ms: 10999,
        force: 30.,
        pose: VehiclePose {
            position: [10690.5, 9380.25, 0.33],
            rotation: [0., 0.707_106_77, 0., 0.707_106_77],
            velocity: [1., 0., 0.],
            engine_speed: 1800.,
            throttle: 0.25,
        },
        gear: 3,
        wheels: vec![[0.1, 0., 1., 0.2]; 4],
        speed_kmh: 12.5,
    }
}
fn interp() -> VehicleInterp {
    let p = physics();
    VehicleInterp {
        time_ms: p.time_ms,
        pose: p.pose,
        wheels: p.wheels,
    }
}
fn door() -> VehicleDoorWire {
    VehicleDoorWire {
        open: false,
        locked: true,
        broken_lock: false,
    }
}
fn full() -> VehicleFullUpdatePacket {
    let mut save = VehicleSave253::parked("Base.CarNormal".into(), 7001);
    let mut tank = VehiclePartWire::new("GasTank".into(), 82);
    tank.content_amount = Some(29.75);
    let mut front = VehiclePartWire::new("DoorFrontLeft".into(), 90);
    front.door = Some(door());
    let mut window = VehiclePartWire::new("WindowFrontLeft".into(), 84);
    window.window = Some((84, false));
    let mut trunk = VehiclePartWire::new("TruckBed".into(), 83);
    trunk.container = Some(VehicleContainerWire {
        kind: "TruckBed".into(),
        capacity: 42,
        items: vec![vec![0, 14, 255, 0, 0, 0, 14, 0, 0]],
    });
    let mut light = VehiclePartWire::new("HeadlightLeft".into(), 88);
    light.light = Some(true);
    light.installed = Some(vec![0, 11, 255, 0, 0, 0, 11, 0, 0]);
    save.parts = vec![tank, front, window, trunk, light];
    save.headlights = true;
    save.keys_in_ignition = true;
    save.engine_running = true;
    VehicleFullUpdatePacket {
        vehicle_id: 60,
        save,
        auth: VehicleAuth { mode: 3, owner: 42 },
        interp: interp(),
        passengers: vec![42, -1, -1, 18],
    }
}

#[test]
fn physics_has_fixed_offsets_terminal_speed_and_channel_opcode() {
    use packet_id::*;
    let p = physics();
    for (reliable, id) in [
        (true, VEHICLE_PHYSICS_RELIABLE),
        (false, VEHICLE_PHYSICS_UNRELIABLE),
    ] {
        let f = p.encode(reliable).unwrap();
        assert_eq!(f.id, id);
        let b = &f.payload;
        assert_eq!(b.len(), 69 + 16 * 4);
        assert_eq!(&b[..2], &60i16.to_be_bytes());
        assert_eq!(&b[2..10], &10999i64.to_be_bytes());
        assert_eq!(&b[14..18], &10690.5f32.to_be_bytes());
        assert_eq!(&b[62..65], &[3, 0, 4]);
        assert_eq!(&b[129..], &12.5f32.to_be_bytes());
        assert_eq!(VehiclePhysicsPacket::decode(b).unwrap(), p);
        for n in 0..b.len() {
            assert!(VehiclePhysicsPacket::decode(&b[..n]).is_err());
        }
        for (start, bytes) in [
            (14, &f32::NAN.to_be_bytes()[..]),
            (42, &f32::INFINITY.to_be_bytes()[..]),
            (63, &[0, 5]),
            (62, &[10]),
            (129, &f32::NAN.to_be_bytes()[..]),
        ] {
            let mut bad = b.to_vec();
            bad[start..start + bytes.len()].copy_from_slice(bytes);
            assert!(VehiclePhysicsPacket::decode(&bad).is_err());
        }
        let mut bad = b.to_vec();
        bad[26..42].fill(0);
        assert!(VehiclePhysicsPacket::decode(&bad).is_err());
    }
}

#[test]
fn vehicle_requests_seats_and_passenger_maps_are_separate_messages() {
    use packet_id::*;
    let req = VehicleRequestPacket {
        entries: vec![(0x0123, 1), (3, 0x4000)],
    };
    let f = req.encode().unwrap();
    assert_eq!(f.id, VEHICLE_REQUEST);
    assert_eq!(&f.payload[..], &[0, 2, 1, 0x23, 0, 1, 0, 3, 0x40, 0]);
    assert_eq!(VehicleRequestPacket::decode(&f.payload).unwrap(), req);
    assert!(VehicleRequestPacket::decode(&[0x7f, 0xff]).is_err());
    let cases = [
        (
            VehicleSeatPacket::Enter {
                vehicle_id: 3,
                player: 2,
                to: 1,
            },
            VEHICLE_ENTER,
        ),
        (
            VehicleSeatPacket::Exit {
                vehicle_id: 3,
                player: 2,
                from: 1,
            },
            VEHICLE_EXIT,
        ),
        (
            VehicleSeatPacket::Switch {
                vehicle_id: 3,
                player: 2,
                from: 1,
                to: 0,
            },
            VEHICLE_SWITCH_SEAT,
        ),
    ];
    for (s, id) in cases {
        let f = s.encode().unwrap();
        assert_eq!(f.id, id);
        assert_eq!(&f.payload[..8], &[0, 3, 0, 2, 0, 0, 0, 1]);
        assert_eq!(VehicleSeatPacket::decode(id, &f.payload).unwrap(), s);
        for n in 0..f.payload.len() {
            assert!(VehicleSeatPacket::decode(id, &f.payload[..n]).is_err());
        }
    }
    let p = VehiclePassengerPositionPacket {
        vehicle_id: 10,
        seat: 1,
        position: "inside".into(),
    };
    assert_eq!(
        VehiclePassengerPositionPacket::decode(&p.encode().unwrap().payload).unwrap(),
        p
    );
    let p = VehiclePassengerRequestPacket {
        player_slot: 0,
        wx: 12,
        wy: -4,
        loaded: 11,
    };
    assert_eq!(
        VehiclePassengerRequestPacket::decode(&p.encode().unwrap().payload).unwrap(),
        p
    );
    let p = VehiclePassengerResponsePacket {
        vehicle_id: 10,
        seat: 1,
        wx: 12,
        wy: -4,
        loaded: 11,
    };
    assert_eq!(
        VehiclePassengerResponsePacket::decode(&p.encode().unwrap().payload).unwrap(),
        p
    );
    let p = VehicleRemovePacket { vehicle_id: 32766 };
    assert_eq!(
        VehicleRemovePacket::decode(&p.encode().unwrap().payload).unwrap(),
        p
    );
    assert!(VehicleRemovePacket::decode(&[127, 255]).is_err());
}

#[test]
fn full_v253_has_unframed_save_class_interpolation_and_countless_seats() {
    let p = full();
    let f = p.encode().unwrap();
    assert_eq!(f.id, packet_id::VEHICLE_FULL_UPDATE);
    let b = &f.payload;
    assert_eq!(&b[14..16], &[1, 33]);
    assert_eq!(&b[14 + 27..14 + 31], &0.33f32.to_be_bytes());
    assert_eq!(&b[14 + 47..14 + 49], &14i16.to_be_bytes());
    assert_eq!(&b[14 + 49..14 + 63], b"Base.CarNormal");
    let end = b.len();
    assert_eq!(&b[end - 9..], &[255, 0, 42, 255, 255, 255, 255, 0, 18]);
    assert_eq!(&b[end - 9 - 122 - 2..end - 9 - 122], &122i16.to_be_bytes());
    assert_eq!(VehicleFullUpdatePacket::decode(b, 4).unwrap(), p);
    assert!(VehicleFullUpdatePacket::decode(b, 3).is_err());
    assert!(VehicleFullUpdatePacket::decode(b, 5).is_err());
    for n in 0..b.len() {
        assert!(VehicleFullUpdatePacket::decode(&b[..n], 4).is_err());
    }
    let mut wrong = b.to_vec();
    wrong[15] = 31;
    assert!(VehicleFullUpdatePacket::decode(&wrong, 4).is_err());
    let mut wrong = b.to_vec();
    wrong[end - 9] = 0;
    assert!(VehicleFullUpdatePacket::decode(&wrong, 4).is_err());
}

#[test]
fn moving_save_clamps_tile_edges_but_not_physics_or_online_ids() {
    let mut snapshot = full();
    snapshot.interp.pose.position = [10., 11.9999, 2.6];
    let f = snapshot.encode().unwrap();
    let b = &f.payload;
    assert_eq!(&b[2..6], &10.0f32.to_be_bytes());
    assert_eq!(&b[14 + 10..14 + 14], &(10.0f32 + 0.0005).to_be_bytes());
    assert_eq!(&b[14 + 14..14 + 18], &(12.0f32 - 0.0005).to_be_bytes());
    assert_eq!(&b[14 + 18..14 + 22], &1.0f32.to_be_bytes());
    let mut bad = b.to_vec();
    let end = bad.len();
    bad[end - 2..].copy_from_slice(&1024i16.to_be_bytes());
    assert!(VehicleFullUpdatePacket::decode(&bad, 4).is_err());
    assert!(
        VehicleSeatPacket::decode(packet_id::VEHICLE_ENTER, &[0, 1, 4, 0, 0, 0, 0, 0]).is_err()
    );
}

#[test]
fn fuel_delta_carries_absolute_litres_in_the_part_mod_data_table() {
    let f = VehicleUpdatePacket::encode_changes(
        1,
        [0.; 3],
        vec![VehicleChange::Content {
            index: 7,
            amount: 2.,
        }],
    )
    .unwrap()
    .unwrap();
    assert_eq!(&f.payload[14..], b"\x00\x10\x00\x24\x01\x00\x20\x07\x00\x1d\x00\x00\x00\x01\x00\x00\x0dcontentAmount\x01\x40\0\0\0\0\0\0\0\xff\xff");
}

#[test]
fn siren_and_lights_share_the_horn_field_and_require_valid_modes() {
    let mut v = VehicleUpdatePacket::new(1, [0.; 3]);
    v.horn = Some(true);
    v.lightbar = [3, 2];
    let mut bytes = v.encode().unwrap().payload.to_vec();
    assert_eq!(&bytes[14..], &[4, 0, 0, 3, 4, 3, 2, 255]);
    bytes[20] = 4;
    assert!(VehicleUpdatePacket::decode(&bytes, 2).is_err());
}

#[test]
fn deltas_keep_native_field_order_and_validate_nested_frames() {
    let mut v = VehicleUpdatePacket::new(0x0123, [100., 200., 0.33]);
    v.engine = Some((7, 90, 100, 4000));
    v.engine_reason = Some(6);
    v.properties = Some(VehiclePropertiesWire::default());
    v.lights = Some((true, false, vec![true, true]));
    v.horn = Some(true);
    v.content_amounts = vec![(9, 21.75)];
    v.used_deltas = vec![(4, 0.5)];
    v.doors = vec![(6, door())];
    v.auth = Some(VehicleAuth { mode: 0, owner: -1 });
    v.passengers = Some(vec![-1, -1]);
    let f = v.encode().unwrap();
    let b = &f.payload;
    assert_eq!(f.id, packet_id::VEHICLE_UPDATE);
    assert_eq!(&b[14..16], &0x763cu16.to_be_bytes());
    assert_eq!(
        usize::from(u16::from_be_bytes([b[16], b[17]])),
        b.len() - 19
    );
    assert_eq!(
        &b[18..32],
        &[7, 0, 0, 0, 90, 0, 0, 0, 100, 0, 0, 15, 160, 6]
    );
    assert_eq!(VehicleUpdatePacket::decode(b, 2).unwrap(), v);
    for n in 0..b.len() {
        assert!(VehicleUpdatePacket::decode(&b[..n], 2).is_err());
    }
    let mut only = VehicleUpdatePacket::new(0, [0.; 3]);
    only.doors = vec![(6, door())];
    let one = only.encode().unwrap().payload;
    assert_eq!(&one[18..], &[1, 0, 6, 6, 0, 3, 0, 1, 0, 255, 255]);
    for i in [16, 17, 19, 20, 22, 23, 27, 28] {
        let mut bad = one.to_vec();
        bad[i] ^= 1;
        assert!(VehicleUpdatePacket::decode(&bad, 2).is_err());
    }
}

#[test]
fn broken_glass_removes_item_before_window_delta() {
    let mut v = VehicleUpdatePacket::new(1, [0.; 3]);
    v.removed_items = vec![15];
    v.windows = vec![(15, (0, false))];
    let b = v.encode().unwrap().payload;
    assert_eq!(
        &b[14..],
        &[0x01, 0x80, 0, 7, 15, 0, 255, 15, 0, 0, 255, 255]
    );
    assert_eq!(VehicleUpdatePacket::decode(&b, 4).unwrap(), v);
    for i in 0..b.len() {
        assert!(VehicleUpdatePacket::decode(&b[..i], 4).is_err());
    }
}

#[test]
#[ignore = "requires BARRICADE_SANDBOX_DIR/server-ref 42.23 and Python with sqlite3"]
fn stock_database_v253_records_load_without_tracked_binary_fixtures() {
    // Only SQLite extraction is delegated. All save fields, parts and framing are read by Rust.
    let sandbox = std::env::var_os("BARRICADE_SANDBOX_DIR").expect("set BARRICADE_SANDBOX_DIR");
    let db = std::path::PathBuf::from(sandbox)
        .join("server-ref/Saves/Multiplayer/barricade_ref/vehicles.db");
    let query = r#"import pathlib,sqlite3,sys,struct
p=pathlib.Path(sys.argv[1]).resolve().as_uri()+'?mode=ro&immutable=1'
with sqlite3.connect(p,uri=True) as db:
 for ident,data in db.execute('select id,data from vehicles where worldversion=253 order by id'):
  sys.stdout.buffer.write(struct.pack('>II',ident,len(data))+data)"#;
    let output = ["python3", "python"]
        .into_iter()
        .find_map(|exe| {
            let run = std::process::Command::new(exe)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .args(["-c", query])
                .arg(&db)
                .output()
                .ok()?;
            run.status.success().then_some(run)
        })
        .expect("a stock vehicles.db and Python with SQLite are required");
    let mut rows = PacketReader::new(&output.stdout);
    let mut total = 0;
    let mut parts = 0;
    let mut installed = 0;
    let mut containers = 0;
    while !rows.is_empty() {
        let id = rows.read_u32_be().unwrap();
        let record = rows.read_bytes_u32_be().unwrap();
        let mut b = PacketWriter::new();
        b.write_i16_be(0);
        write_position(&mut b, [0.; 3]).unwrap();
        b.write_bytes(record);
        VehicleAuth { mode: 0, owner: -1 }.write(&mut b).unwrap();
        VehicleInterp {
            time_ms: 0,
            pose: VehiclePose::default(),
            wheels: vec![],
        }
        .write(&mut b)
        .unwrap();
        let v = VehicleFullUpdatePacket::decode(b.as_slice(), 0)
            .unwrap_or_else(|e| panic!("stock vehicle row {id}: {e}"));
        if id == 1 {
            assert_eq!(v.save.script, "Base.CarNormal");
            assert_eq!(v.save.parts.len(), 41);
        }
        parts += v.save.parts.len();
        installed += v
            .save
            .parts
            .iter()
            .filter(|p| p.installed.is_some())
            .count();
        containers += v
            .save
            .parts
            .iter()
            .filter(|p| p.container.is_some())
            .count();
        total += 1;
    }
    assert_eq!((total, parts, installed, containers), (24, 832, 767, 120));
}
