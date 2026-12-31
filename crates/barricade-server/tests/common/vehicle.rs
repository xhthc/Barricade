use crate::{udp, wave};
use barricade_core::{SquareCoord, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketWriter};
use barricade_server::config::ServerConfig;

pub const PARK: SquareCoord = SquareCoord {
    x: 10688,
    y: 9379,
    z: 0,
};
pub const SEATS: usize = 2;

pub fn fixture() -> ServerConfig {
    // All parts and seats come through the same parser as the installed game.
    let script = r#"
module Base {
    vehicle CarNormal {
        mass = 800, engineForce = 4000, maxSpeed = 90, extents = 0.9 0.7 2.6,
        passenger FrontLeft {} passenger FrontRight {}
        part DoorFrontLeft {} part DoorFrontRight {}
        part TruckBed { container { capacity = 40, } }
        part GloveBox { container { capacity = 10, } }
        part GasTank { container { capacity = 40, contentType = Gasoline, } }
        part Battery {} part Engine {} part TrunkDoor {}
        part SeatFrontLeft {} part SeatFrontRight {}
        part HeadlightLeft {} part HeadlightRight {}
        part TireFrontLeft {} part TireFrontRight {} part TireRearLeft {} part TireRearRight {}
    }
}"#;
    ServerConfig {
        vehicles_enabled: true,
        vehicle_script: Some(script.to_owned()),
        ..Default::default()
    }
}

pub fn tile(position: [f32; 3]) -> SquareCoord {
    SquareCoord {
        x: position[0].floor() as i32,
        y: position[1].floor() as i32,
        z: 0,
    }
}

pub async fn send(client: &mut udp::Client, packet: GamePacketFrame) {
    client.send(&packet.encode()).await;
}

pub async fn on_foot(c: &mut udp::Client, square: SquareCoord) {
    send(
        c,
        PlayerUpdateReliable {
            player_slot: 0,
            pos: WorldPos {
                x: square.x as f32 + 0.5,
                y: square.y as f32 + 0.5,
                z: square.z,
            },
            prediction_type: 0,
            direction: 0.,
            move_direction: 0.,
            speed: 1.,
            distance: 0,
            path: None,
            state_flags: 0x4000,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        }
        .encode()
        .unwrap(),
    )
    .await;
}

/// A terrain request, rather than a vehicle-ID request, discovers this parked vehicle.
pub async fn discover(
    c: &mut udp::Client,
    square: SquareCoord,
    seats: usize,
) -> VehicleFullUpdatePacket {
    send(
        c,
        RequestZipList {
            entries: vec![ZipRequest {
                req_id: 501,
                coord: square.chunk_coord(),
                client_crc: 0,
            }],
        }
        .encode()
        .unwrap(),
    )
    .await;
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(c, VEHICLE_FULL_UPDATE).await;
            let mut r = f.reader();
            r.read_i16_be().unwrap();
            let pos = [
                r.read_f32_be().unwrap(),
                r.read_f32_be().unwrap(),
                r.read_f32_be().unwrap(),
            ];
            if tile(pos) == square {
                return VehicleFullUpdatePacket::decode(&f.payload, seats).unwrap();
            }
        }
    })
    .await
    .expect("fresh terrain did not include parked vehicle")
}

pub async fn snapshot(c: &mut udp::Client, id: i16, seats: usize) -> VehicleFullUpdatePacket {
    send(
        c,
        VehicleRequestPacket {
            entries: vec![(id, 1)],
        }
        .encode()
        .unwrap(),
    )
    .await;
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(c, VEHICLE_FULL_UPDATE).await;
            if f.reader().read_i16_be().unwrap() == id {
                return VehicleFullUpdatePacket::decode(&f.payload, seats).unwrap();
            }
        }
    })
    .await
    .expect("vehicle request did not return this ID")
}

pub async fn server_ms(c: &mut udp::Client) -> i64 {
    send(
        c,
        SyncClockPacket {
            client_ns: 753,
            server_ns: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let f = wave::frame(c, TIME_SYNC).await;
    let stamp = SyncClockPacket::decode(&f.payload).unwrap();
    assert_eq!(stamp.client_ns, 753);
    stamp.server_ns / 1_000_000
}

pub fn drive(car: &VehicleFullUpdatePacket, time_ms: i64, off_x: f32) -> VehiclePhysicsPacket {
    let mut pose = car.interp.pose.clone();
    pose.position[0] += off_x;
    pose.velocity = [off_x.signum(), 0., 0.];
    pose.engine_speed = 1400.;
    pose.throttle = 0.3;
    VehiclePhysicsPacket {
        vehicle_id: car.vehicle_id,
        time_ms,
        force: 10.,
        pose,
        gear: 3,
        wheels: vec![[0., 0., 1., 0.2]; 4],
        speed_kmh: 3.6,
    }
}

pub async fn lights(c: &mut udp::Client, on: bool) {
    // The dashboard sends a Lua boolean in the legacy ClientCommand table.
    let mut w = PacketWriter::new();
    w.write_i8(0);
    for s in ["vehicle", "setHeadlightsOn"] {
        w.write_pz_string_i16(s).unwrap();
    }
    w.write_bool(true);
    w.write_i32_be(1);
    w.write_u8(0);
    w.write_pz_string_i16("on").unwrap();
    w.write_u8(3);
    w.write_bool(on);
    send(
        c,
        GamePacketFrame {
            id: CLIENT_COMMAND,
            payload: w.finish(),
        },
    )
    .await;
}

pub async fn until_update(
    c: &mut udp::Client,
    id: i16,
    test: impl Fn(&VehicleUpdatePacket) -> bool,
) -> VehicleUpdatePacket {
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let frame = wave::frame(c, VEHICLE_UPDATE).await;
            let update = VehicleUpdatePacket::decode(&frame.payload, SEATS).unwrap();
            if update.vehicle_id == id && test(&update) {
                return update;
            }
        }
    })
    .await
    .expect("expected vehicle state change")
}

pub fn part<'a>(car: &'a VehicleFullUpdatePacket, name: &str) -> (i16, &'a VehiclePartWire) {
    let (index, record) = car
        .save
        .parts
        .iter()
        .enumerate()
        .find(|(_, p)| p.id == name)
        .expect("catalogue part");
    (i16::try_from(index).unwrap(), record)
}

pub fn container(car: &VehicleFullUpdatePacket, part_name: &str) -> ContainerId {
    ContainerId::Vehicle {
        square: tile(car.interp.pose.position),
        vehicle_id: car.vehicle_id,
        part_index: part(car, part_name).0,
    }
}

pub fn cargo_ids(car: &VehicleFullUpdatePacket, name: &str) -> Vec<i32> {
    let cargo = part(car, name)
        .1
        .container
        .as_ref()
        .expect("item container");
    let mut items: Vec<_> = cargo
        .items
        .iter()
        .map(|b| i32::from_be_bytes(b[3..7].try_into().unwrap()))
        .collect();
    items.sort_unstable();
    items
}

pub fn fuel(car: &VehicleFullUpdatePacket) -> f32 {
    part(car, "GasTank")
        .1
        .content_amount
        .expect("gas tank quantity") as f32
}

pub async fn response(c: &mut udp::Client) -> ItemTransactionPacket {
    let f = wave::frame(c, ITEM_TRANSACTION).await;
    ItemTransactionPacket::decode(&f.payload).unwrap()
}

pub async fn read_cargo(c: &mut udp::Client, cid: &ContainerId) -> Vec<i32> {
    c.request_items(cid.clone()).await;
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(c, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
            let data = AddInventoryItemToContainerPacket::decode(&f.payload).unwrap();
            if data.container.as_ref() != Some(cid) {
                continue;
            }
            let mut ids = Vec::new();
            for item in data.items {
                ids.push(item.item_id);
                ids.extend(item.stack_ids);
            }
            ids.sort_unstable();
            return ids;
        }
    })
    .await
    .expect("vehicle part inventory")
}

pub fn take(cargo: &ContainerId, item: i32, tx: u8) -> GamePacketFrame {
    ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: tx,
        player_id: 0,
        item_id: item,
        source: cargo.clone(),
        destination: ContainerId::PlayerInventory(0),
    })
    .encode()
    .unwrap()
}
