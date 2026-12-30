use barricade_core::{OnlineId, PeerId};
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::*;
use std::time::{Duration, Instant};
use tracing::debug;

use super::{
    DispatchError, PendingTransfer, ProtocolHandler, ServerCommand, can_access, game, within_reach,
};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};

const MAX_PENDING_TRANSACTIONS_PER_PEER: usize = 16;
impl ProtocolHandler {
    pub(super) fn commit_transfer(
        &self,
        pending: PendingTransfer,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let active = sessions.get(pending.peer).is_some_and(|s| {
            s.state == SessionState::InWorld
                && s.online_id == pending.online_id
                && s.session_generation == pending.session_generation
        });
        if !active {
            return Ok(());
        }
        let reject = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                pending.peer,
                ItemTransactionPacket::Reject {
                    transaction_id: pending.transaction_id,
                }
                .encode()?,
            ));
            Ok(())
        };

        if !can_access(world, pending.online_id, pending.from)
            || !can_access(world, pending.online_id, pending.to)
            || (matches!(pending.to, ContainerKey::WorldContainer { .. })
                && !world.known_container(pending.to))
        {
            return reject(out);
        }

        let Some(record) = world.get_item(pending.item_id) else {
            return reject(out);
        };
        let Some(wire_item) = self.items.encode_wire_item(record)? else {
            return reject(out);
        };
        let Some(raw_blob) = self.items.encode_wire_item_blob(record)? else {
            return reject(out);
        };
        let prev_ground = world.ground_object(pending.item_id);

        if let Err(error) =
            world.transfer_item(pending.item_id, pending.from, pending.to, pending.online_id)
        {
            debug!(%error, "item transfer rejected at commit");
            return reject(out);
        }

        // Detach from hands/worn if the item left the actor's inventory.
        if matches!(pending.from, ContainerKey::PlayerInventory(_))
            && let Some(actor_sess) = sessions.get_mut(pending.peer)
        {
            actor_sess.character.detach_item(pending.item_id);
        }

        let wire_item_id = pending.item_id.0 as i32;
        let to_ground = matches!(pending.to, ContainerKey::GroundSquare(_));
        let from_ground = matches!(pending.from, ContainerKey::GroundSquare(_));

        if to_ground {
            // Source removal (`0x007E`) for inventory/container, or `0x0084` if ground-to-ground.
            if from_ground {
                if let Some(prev) = prev_ground {
                    let rem = RemoveItemFromSquarePacket {
                        square: prev.square,
                        object_index: prev.object_index as i16,
                    }
                    .encode()?;
                    for session in sessions.in_world() {
                        if can_access(world, session.online_id, pending.from) {
                            out.push(game(session.peer_id, rem.clone()));
                        }
                    }
                }
            } else {
                let remove = RemoveInventoryItemFromContainerPacket {
                    container: pending.transfer.source.clone(),
                    item_ids: vec![wire_item_id],
                }
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.from)
                        || can_access(world, session.online_id, pending.to)
                    {
                        out.push(game(session.peer_id, remove.clone()));
                    }
                }
            }
            // Emit real 3D ground WorldItem (`0x0081 AddItemToMap`) to all chunk subscribers!
            if let Some(meta) = world.ground_object(pending.item_id) {
                let map_add = AddItemToMapPacket::ground_item(
                    meta.square,
                    meta.object_index,
                    raw_blob,
                    meta.xoff,
                    meta.yoff,
                    meta.zoff,
                )
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.to) {
                        out.push(game(session.peer_id, map_add.clone()));
                    }
                }
            }
        } else if from_ground {
            // Emit `0x0084 RemoveItemFromSquare` to all chunk subscribers + `0x007D` to destination!
            if let Some(prev) = prev_ground {
                let rem = RemoveItemFromSquarePacket {
                    square: prev.square,
                    object_index: prev.object_index as i16,
                }
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.from) {
                        out.push(game(session.peer_id, rem.clone()));
                    }
                }
            }
            let add = AddInventoryItemToContainerPacket {
                container: Some(pending.transfer.destination.clone()),
                items: vec![wire_item],
            }
            .encode()?;
            for session in sessions.in_world() {
                if can_access(world, session.online_id, pending.to) {
                    out.push(game(session.peer_id, add.clone()));
                }
            }
        } else {
            let remove = RemoveInventoryItemFromContainerPacket {
                container: pending.transfer.source.clone(),
                item_ids: vec![wire_item_id],
            }
            .encode()?;
            let add = AddInventoryItemToContainerPacket {
                container: Some(pending.transfer.destination.clone()),
                items: vec![wire_item],
            }
            .encode()?;
            for session in sessions.in_world() {
                if can_access(world, session.online_id, pending.from)
                    || can_access(world, session.online_id, pending.to)
                {
                    out.push(game(session.peer_id, remove.clone()));
                    out.push(game(session.peer_id, add.clone()));
                }
            }
        }

        let done = ItemTransactionPacket::Done {
            transfer: pending.transfer,
            duration_ms: pending.duration_ms,
        }
        .encode()?;
        out.push(game(pending.peer, done));
        Ok(())
    }

    pub(super) fn send_items(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        container: ContainerId,
        world: &WorldState,
        key: ContainerKey,
    ) -> Result<(), DispatchError> {
        let mut items = Vec::new();
        for item in world.container_items(key) {
            if items.len() == 1024 {
                return Err(DispatchError::Denied("inventory too large"));
            }
            items.push(
                self.items
                    .encode_wire_item(item)?
                    .ok_or(DispatchError::Denied("unsupported inventory item"))?,
            );
        }
        if !items.is_empty() {
            debug!(
                peer_id = peer.0,
                ?container,
                count = items.len(),
                "AddInventoryItemToContainer"
            );
            out.push(game(
                peer,
                AddInventoryItemToContainerPacket {
                    container: Some(container),
                    items,
                }
                .encode()?,
            ));
        }
        Ok(())
    }

    pub(super) fn send_ground_items(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        key: ContainerKey,
    ) -> Result<(), DispatchError> {
        for item in world.container_items(key) {
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            let Some(meta) = world.ground_object(item.id) else {
                continue;
            };
            let Some(blob) = self.items.encode_wire_item_blob(item)? else {
                continue;
            };
            let frame = AddItemToMapPacket::ground_item(
                meta.square,
                meta.object_index,
                blob,
                meta.xoff,
                meta.yoff,
                meta.zoff,
            )
            .encode()?;
            out.push(game(peer, frame));
        }
        Ok(())
    }

    fn cancel_transfer(&mut self, peer: PeerId, transaction_id: u8) {
        if let Some(pos) = self
            .pending_transactions
            .iter()
            .position(|p| p.peer == peer && p.transaction_id == transaction_id)
        {
            let removed = self.pending_transactions.remove(pos);
            self.reserved_items.remove(&removed.item_id);
        }
    }

    pub(super) fn handle_transfer(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let mut transfer = match ItemTransactionPacket::decode(body)? {
            ItemTransactionPacket::Request(transfer) => transfer,
            ItemTransactionPacket::Reject { transaction_id } => {
                self.cancel_transfer(peer, transaction_id);
                return Ok(Vec::new());
            }
            _ => return Err(ProtocolError::InvalidField("transaction request").into()),
        };
        let transaction_id = transfer.transaction_id;
        let reject = move || {
            debug!(peer_id = peer.0, transaction_id, "ItemTransaction Reject");
            Ok(vec![game(
                peer,
                ItemTransactionPacket::Reject { transaction_id }.encode()?,
            )])
        };

        let Some(session_generation) = sessions.get(peer).map(|s| s.session_generation) else {
            return reject();
        };
        if self
            .pending_transactions
            .iter()
            .filter(|p| p.peer == peer)
            .count()
            >= MAX_PENDING_TRANSACTIONS_PER_PEER
        {
            return reject();
        }

        let (from, real_item_id) = if transfer.item_id == -1 {
            match &transfer.source {
                ContainerId::WorldObject {
                    square,
                    world_item_id,
                } if *world_item_id > 0 => (
                    ContainerKey::GroundSquare(*square),
                    ItemId(*world_item_id as u64),
                ),
                _ => return reject(),
            }
        } else {
            let Some(from_key) = container_key(&transfer.source, actor) else {
                return reject();
            };
            (from_key, ItemId(transfer.item_id as u64))
        };
        let Some(to) = container_key(&transfer.destination, actor) else {
            return reject();
        };

        if transfer.player_id != 0
            || from == to
            || !can_access(world, actor, from)
            || !can_access(world, actor, to)
            || !within_reach(world, actor, from)
            || !within_reach(world, actor, to)
            || (matches!(to, ContainerKey::WorldContainer { .. }) && !world.known_container(to))
            || self.reserved_items.contains(&real_item_id)
        {
            return reject();
        }

        let Some(record) = world.get_item(real_item_id) else {
            return reject();
        };
        if record.location != from || self.items.encode_wire_item(record)?.is_none() {
            return reject();
        }

        let weight = self.items.item_weight(&record.full_type);
        let duration_ms = compute_transfer_duration_ms(from, to, weight);

        transfer.player_id = actor.0;
        for container in [&mut transfer.source, &mut transfer.destination] {
            if let ContainerId::PlayerInventory(slot) = container {
                *slot = actor.0;
            }
        }

        let accept = ItemTransactionPacket::Accept {
            transfer: transfer.clone(),
            duration_ms,
        }
        .encode()?;

        self.reserved_items.insert(real_item_id);
        self.pending_transactions.push(PendingTransfer {
            peer,
            online_id: actor,
            session_generation,
            transaction_id,
            item_id: real_item_id,
            from,
            to,
            transfer,
            duration_ms,
            due_at: Instant::now() + Duration::from_millis(duration_ms as u64),
        });
        debug!(
            peer_id = peer.0,
            transaction_id, duration_ms, "ItemTransaction Accept queued"
        );
        Ok(vec![game(peer, accept)])
    }
}
fn compute_transfer_duration_ms(from: ContainerKey, to: ContainerKey, weight: f32) -> i64 {
    let base = if matches!(from, ContainerKey::PlayerInventory(_))
        || matches!(to, ContainerKey::PlayerInventory(_))
    {
        50.0_f64
    } else {
        120.0_f64
    };
    let w = f64::from(weight.clamp(0.1, 3.0));
    let floor_factor = if matches!(to, ContainerKey::GroundSquare(_)) {
        if matches!(from, ContainerKey::PlayerInventory(_)) {
            0.1
        } else {
            0.2
        }
    } else {
        1.0
    };
    let ms = (base * w * floor_factor * 20.0).trunc() as i64;
    ms.clamp(150, 1800)
}

pub(super) fn container_key(container: &ContainerId, actor: OnlineId) -> Option<ContainerKey> {
    match container {
        ContainerId::PlayerInventory(0) => Some(ContainerKey::PlayerInventory(actor)),
        ContainerId::PlayerInventory(_) => None,
        ContainerId::Floor { square, .. } | ContainerId::WorldObject { square, .. } => {
            Some(ContainerKey::GroundSquare(*square))
        }
        ContainerId::ObjectContainer {
            square,
            object_index,
            container_index,
        } => Some(ContainerKey::object(
            *square,
            u8::try_from(*object_index).ok()?,
            u8::try_from(*container_index).ok()?,
        )),
        ContainerId::Undefined
        | ContainerId::DeadBody { .. }
        | ContainerId::IsoObject { .. }
        | ContainerId::InventoryContainer { .. } => None,
    }
}
