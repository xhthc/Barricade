//! Two local peers exercise the stock trade wire, rollback and persisted ownership.

use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, PacketDecode,
    RemoveInventoryItemFromContainerPacket, TradeNotice, TradeNoticeAction, TradeRequestAction,
    TradeState,
};
use barricade_protocol::{
    GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError, WireEnvelope,
};
use barricade_raknet::wire::ConnectedControlPacket;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, WorldState};

use super::{next_matching, send};
use crate::common::TestDir;
use crate::udp::{Client, DEADLINE, SPAWN, TestServer};

// Independent wire fixture: no production client-side codec is required by the server.
async fn request(client: &mut Client, destination: i16, action: TradeRequestAction) {
    let mut writer = PacketWriter::new();
    writer.write_i16_be(0);
    writer.write_i16_be(destination);
    let id = match action {
        TradeRequestAction::Request => REQUEST_TRADING,
        TradeRequestAction::Accept => ACCEPT_TRADING,
        TradeRequestAction::Reject => REJECT_TRADING,
        TradeRequestAction::AddItem(item) => {
            writer.write_i32_be(item);
            TRADING_UI_ADD_ITEM
        }
        TradeRequestAction::RemoveItem(item) => {
            writer.write_i32_be(item);
            TRADING_UI_REMOVE_ITEM
        }
        TradeRequestAction::State(state) => {
            writer.write_u8(state as u8);
            TRADING_UI_UPDATE_STATE
        }
    };
    send(
        client,
        GamePacketFrame {
            id,
            payload: writer.finish(),
        },
    )
    .await;
}

fn decode_notice(frame: &GamePacketFrame) -> Result<TradeNotice, ProtocolError> {
    let mut r = frame.reader();
    let sender = r.read_i16_be()?;
    let destination = r.read_i16_be()?;
    let action = match frame.id {
        REQUEST_TRADING => TradeNoticeAction::Request,
        ACCEPT_TRADING => TradeNoticeAction::Accept,
        REJECT_TRADING => TradeNoticeAction::Reject,
        TRADING_UI_ADD_ITEM => TradeNoticeAction::AddItem(r.read_bytes_u32_be()?.to_vec().into()),
        TRADING_UI_REMOVE_ITEM => TradeNoticeAction::RemoveItem(r.read_i32_be()?),
        TRADING_UI_UPDATE_STATE => TradeNoticeAction::State(match r.read_u8()? {
            0 => TradeState::Closed,
            1 => TradeState::Sealed,
            2 => TradeState::Unsealed,
            3 => TradeState::Finalized,
            _ => return Err(ProtocolError::InvalidField("trade fixture state")),
        }),
        _ => return Err(ProtocolError::InvalidField("trade fixture opcode")),
    };
    r.ensure_eof()?;
    Ok(TradeNotice {
        sender,
        destination,
        action,
    })
}

async fn expect_notice(
    client: &mut Client,
    opcode: PacketId,
    sender: i16,
    destination: i16,
    action: TradeNoticeAction,
) {
    next_matching(client, opcode, |frame| {
        decode_notice(frame).is_ok_and(|notice| {
            notice.sender == sender && notice.destination == destination && notice.action == action
        })
    })
    .await;
}

async fn expect_added_offer(client: &mut Client, sender: i16, destination: i16, id: i32) {
    let frame = next_matching(client, TRADING_UI_ADD_ITEM, |frame| {
        decode_notice(frame)
            .is_ok_and(|notice| notice.sender == sender && notice.destination == destination)
    })
    .await;
    let notice = decode_notice(&frame).unwrap();
    let TradeNoticeAction::AddItem(blob) = notice.action else {
        panic!("missing authoritative item blob");
    };
    let mut r = PacketReader::new(&blob);
    assert!(r.read_i16_be().unwrap() >= 0);
    assert_eq!(r.read_u8().unwrap(), 0xff);
    assert_eq!(r.read_i32_be().unwrap(), id);
}

struct Pair {
    alice: Client,
    bob: Client,
    a: i16,
    b: i16,
}

impl Pair {
    async fn handshake(&mut self) {
        request(&mut self.alice, self.b, TradeRequestAction::Request).await;
        expect_notice(
            &mut self.bob,
            REQUEST_TRADING,
            self.a,
            self.b,
            TradeNoticeAction::Request,
        )
        .await;
        request(&mut self.bob, self.a, TradeRequestAction::Accept).await;
        expect_notice(
            &mut self.alice,
            ACCEPT_TRADING,
            self.b,
            self.a,
            TradeNoticeAction::Accept,
        )
        .await;
    }

    async fn offers(&mut self, a_item: i32, b_item: i32) {
        request(&mut self.alice, self.b, TradeRequestAction::AddItem(a_item)).await;
        expect_added_offer(&mut self.bob, self.a, self.b, a_item).await;
        request(&mut self.bob, self.a, TradeRequestAction::AddItem(b_item)).await;
        expect_added_offer(&mut self.alice, self.b, self.a, b_item).await;
    }

    async fn seal(&mut self) {
        request(
            &mut self.alice,
            self.b,
            TradeRequestAction::State(TradeState::Sealed),
        )
        .await;
        expect_notice(
            &mut self.bob,
            TRADING_UI_UPDATE_STATE,
            self.a,
            self.b,
            TradeNoticeAction::State(TradeState::Sealed),
        )
        .await;
        request(
            &mut self.bob,
            self.a,
            TradeRequestAction::State(TradeState::Sealed),
        )
        .await;
        expect_notice(
            &mut self.alice,
            TRADING_UI_UPDATE_STATE,
            self.b,
            self.a,
            TradeNoticeAction::State(TradeState::Sealed),
        )
        .await;
    }

    async fn expect_close(&mut self) {
        let closed = TradeNoticeAction::State(TradeState::Closed);
        tokio::join!(
            expect_notice(
                &mut self.alice,
                TRADING_UI_UPDATE_STATE,
                self.b,
                self.a,
                closed.clone()
            ),
            expect_notice(
                &mut self.bob,
                TRADING_UI_UPDATE_STATE,
                self.a,
                self.b,
                closed
            ),
        );
    }
}

async fn assert_commit(client: &mut Client, owner: i16, other: i16, removed: i32, added: i32) {
    // Inventory deltas arrive on the stock inventory channel, while UI
    // notifications use channel zero. Do not assume order between channels.
    let mut saw_remove = false;
    let mut saw_add = false;
    let mut saw_finalized = false;
    tokio::time::timeout(DEADLINE, async {
        while !(saw_remove && saw_add && saw_finalized) {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                continue;
            };
            match frame.id {
                REMOVE_INVENTORY_ITEM_FROM_CONTAINER => {
                    let packet =
                        RemoveInventoryItemFromContainerPacket::decode(&frame.payload).unwrap();
                    assert_eq!(packet.container, ContainerId::PlayerInventory(owner));
                    assert_eq!(packet.item_ids, [removed]);
                    assert!(!saw_remove, "duplicate inventory remove");
                    saw_remove = true;
                }
                ADD_INVENTORY_ITEM_TO_CONTAINER => {
                    let packet = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
                    assert_eq!(packet.container, Some(ContainerId::PlayerInventory(owner)));
                    assert_eq!(packet.items.len(), 1);
                    assert_eq!(packet.items[0].item_id, added);
                    assert!(packet.items[0].stack_ids.is_empty());
                    assert!(!saw_add, "duplicate inventory add");
                    saw_add = true;
                }
                TRADING_UI_UPDATE_STATE => {
                    let notice = decode_notice(&frame).unwrap();
                    if notice.action != TradeNoticeAction::State(TradeState::Finalized) {
                        continue;
                    }
                    assert_eq!((notice.sender, notice.destination), (other, owner));
                    assert!(!saw_finalized, "duplicate finalize notification");
                    saw_finalized = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("atomic trade deltas");
}

#[tokio::test]
async fn atomic_trade_swap_concurrent_cancel_and_disconnect_over_udp() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let pos = WorldPos {
        x: SPAWN.x as f32 + 0.5,
        y: SPAWN.y as f32 + 0.5,
        z: 0,
    };
    let mut seed = WorldState::default();
    let mut seed_item = |online: i16, name: &str, ty: &str, condition: u16| {
        let actor = OnlineId(online);
        assert!(seed.spawn_player(actor, PeerId(online as u64 + 1), name.into(), pos));
        let id = seed
            .mint_item(ty, condition, ContainerKey::PlayerInventory(actor))
            .unwrap();
        seed.despawn_player(actor);
        id
    };
    let a_item = seed_item(0, "alice", "Base.Axe", 72);
    let b_item = seed_item(1, "bob", "Base.Bandage", 83);
    store.save(&seed, "barricade").unwrap();

    let server = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir,
    )
    .await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", pos.x, 1),
        bob.enter_world("bob", pos.x, 1),
    );
    let (a_inv, b_inv) = tokio::join!(
        alice.items(ContainerId::PlayerInventory(a)),
        bob.items(ContainerId::PlayerInventory(b)),
    );
    let (a_id, b_id) = (a_item.0 as i32, b_item.0 as i32);
    assert_eq!(
        a_inv.iter().map(|item| item.item_id).collect::<Vec<_>>(),
        [a_id]
    );
    assert_eq!(
        b_inv.iter().map(|item| item.item_id).collect::<Vec<_>>(),
        [b_id]
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));
    let mut pair = Pair { alice, bob, a, b };

    pair.handshake().await;
    pair.offers(a_id, b_id).await;
    pair.seal().await;
    request(
        &mut pair.alice,
        b,
        TradeRequestAction::State(TradeState::Finalized),
    )
    .await;
    tokio::join!(
        assert_commit(&mut pair.alice, a, b, a_id, b_id),
        assert_commit(&mut pair.bob, b, a, b_id, a_id),
    );

    // Both clients try to cancel the second trade after sealing. Exactly
    // one close transition must release both reservations.
    pair.handshake().await;
    pair.offers(b_id, a_id).await;
    pair.seal().await;
    tokio::join!(
        request(
            &mut pair.alice,
            b,
            TradeRequestAction::State(TradeState::Closed)
        ),
        request(
            &mut pair.bob,
            a,
            TradeRequestAction::State(TradeState::Closed)
        ),
    );
    pair.expect_close().await;

    // Re-offering the exact same IDs proves the concurrent cancel released
    // every lock. Disconnect the peer before finalize: no owner changes.
    pair.handshake().await;
    pair.offers(b_id, a_id).await;
    pair.seal().await;
    pair.bob
        .send_control(ConnectedControlPacket::DisconnectionNotification)
        .await;
    expect_notice(
        &mut pair.alice,
        TRADING_UI_UPDATE_STATE,
        b,
        a,
        TradeNoticeAction::State(TradeState::Closed),
    )
    .await;

    let (summary, _dir) = server.shutdown_and_save().await;
    assert!(summary.stats.unknown_packet_ids.is_empty());
    assert_eq!(summary.stats.rate_limited_drops, 0);
    let saved = store.load().unwrap().unwrap().world;
    let alice_items = &saved.profile("alice").unwrap().inventory_items;
    let bob_items = &saved.profile("bob").unwrap().inventory_items;
    assert_eq!(alice_items.len(), 1);
    assert_eq!(bob_items.len(), 1);
    assert!(alice_items.contains(&b_item));
    assert!(bob_items.contains(&a_item));
    assert!(!alice_items.contains(&a_item));
    assert!(!bob_items.contains(&b_item));
    assert_eq!(saved.get_item(a_item).unwrap().condition, 72);
    assert_eq!(saved.get_item(b_item).unwrap().condition, 83);
}
