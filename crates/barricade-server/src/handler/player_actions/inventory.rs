use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};
use std::time::{Duration, Instant};
use tracing::debug;

use super::{
    DispatchError, PendingTransfer, ProtocolHandler, ServerCommand, can_access, game, within_reach,
};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};

const MAX_PENDING_TRANSACTIONS_PER_PEER: usize = 16;

enum Addition {
    Container(GamePacketFrame),
    Ground(InventoryItem),
}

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

        if !self.items.bags_fit(world, &pending.moves) {
            return reject(out);
        }
        let mut checked_bags = std::collections::HashSet::new();
        let mut updates = Vec::with_capacity(pending.moves.len());
        for (&(id, from, to), transfer) in pending.moves.iter().zip(pending.entries) {
            if !accessible(world, pending.online_id, from, to)
                || self.container_key(world, &transfer.source, pending.online_id) != Some(from)
                || self.container_key(world, &transfer.destination, pending.online_id) != Some(to)
            {
                return reject(out);
            }
            let mut parent = to;
            while let ContainerKey::Bag(id) = parent {
                let Some(bag) = world.get_item(id) else {
                    return reject(out);
                };
                parent = bag.location;
                if !matches!(parent, ContainerKey::Bag(_))
                    && checked_bags.insert(id)
                    && !matches!(
                        self.items.encode_projected(bag, world, &pending.moves, 0),
                        Ok(Some(_))
                    )
                {
                    return reject(out);
                }
            }
            let Some(record) = world.get_item(id) else {
                return reject(out);
            };
            let Some(item) = self.items.encode_wire_item(record, world)? else {
                return reject(out);
            };
            let ground = world.ground_object(id);
            let remove = if let Some(prev) = ground {
                let Ok(object_index) = i16::try_from(prev.object_index) else {
                    return reject(out);
                };
                RemoveItemFromSquarePacket {
                    square: prev.square,
                    object_index,
                }
                .encode()?
            } else {
                RemoveInventoryItemFromContainerPacket {
                    container: transfer.source,
                    item_ids: vec![item.item_id],
                }
                .encode()?
            };
            let add = if matches!(to, ContainerKey::GroundSquare(_)) {
                Addition::Ground(item)
            } else {
                Addition::Container(
                    AddInventoryItemToContainerPacket {
                        container: Some(transfer.destination),
                        items: vec![item],
                    }
                    .encode()?,
                )
            };
            updates.push((ground.map(|m| m.object_index), id, from, to, remove, add));
        }
        let result = match pending.moves.as_slice() {
            &[(id, from, to)] => world
                .transfer_item(id, from, to, pending.online_id)
                .map(|_| ()),
            moves => world.transfer_batch(moves, pending.online_id),
        };
        if let Err(error) = result {
            debug!(%error, "item batch rejected at commit");
            return reject(out);
        }
        // Removing the highest indices first preserves the remaining Java ArrayList indices.
        updates.sort_by_key(|u| std::cmp::Reverse(u.0));
        let mut clothing_changed = false;
        for (ground, id, from, to, remove, add) in updates {
            if matches!(from, ContainerKey::PlayerInventory(_))
                && let Some(actor) = sessions.get_mut(pending.peer)
            {
                let detached = actor
                    .character
                    .hotbar
                    .values()
                    .find(|slot| slot.item == id)
                    .map(|slot| slot.model.clone());
                clothing_changed |= actor.character.worn_items.values().any(|(i, _)| *i == id);
                actor.character.detach_item(id);
                if let Some(model) = detached {
                    Self::relay_hotbar_clear(pending.online_id, &model, sessions, world, out)?;
                }
            }
            let add = match add {
                Addition::Container(frame) => frame,
                Addition::Ground(item) => {
                    let meta = world
                        .ground_object(id)
                        .ok_or(ProtocolError::InvalidField("ground placement"))?;
                    AddItemToMapPacket::ground_item(
                        meta.square,
                        meta.object_index,
                        item.to_raw_blob()?,
                        meta.xoff,
                        meta.yoff,
                        meta.zoff,
                    )
                    .encode()?
                }
            };
            for session in sessions.in_world() {
                let source = can_access(world, session.online_id, from);
                let destination = can_access(world, session.online_id, to);
                if source || ground.is_none() && destination {
                    out.push(game(session.peer_id, remove.clone()));
                }
                if destination
                    || source && ground.is_none() && !matches!(to, ContainerKey::GroundSquare(_))
                {
                    // Item hydration depends on the new root-inventory item already existing.
                    if to == ContainerKey::PlayerInventory(session.online_id)
                        && let Some(record) = world.get_item(id)
                        && world.survival_item(id).is_some()
                    {
                        out.push(super::game_ordered_ch0(session.peer_id, add.clone()));
                        for f in self.item_survival_frames(world, session.online_id, record)? {
                            out.push(super::game_ordered_ch0(session.peer_id, f));
                        }
                    } else {
                        out.push(game(session.peer_id, add.clone()));
                    }
                }
            }
        }
        if clothing_changed && let Some(actor) = sessions.get(pending.peer) {
            let frame = Self::clothing_frame(actor)?;
            for s in sessions
                .in_world()
                .filter(|s| super::player_relevant(world, s.online_id, pending.online_id))
            {
                out.push(game(s.peer_id, frame.clone()));
            }
        }
        out.push(game(pending.peer, pending.done));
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
        self.send_items_except(out, peer, container, world, key, &[])
    }

    /// The local profile already contains restored hotbar items before world entry.
    pub(super) fn send_items_except(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        container: ContainerId,
        world: &WorldState,
        key: ContainerKey,
        excluded: &[ItemId],
    ) -> Result<(), DispatchError> {
        let mut items = Vec::new();
        for item in world
            .container_items(key)
            .filter(|item| !excluded.contains(&item.id))
        {
            if items.len() == 1024 {
                return Err(DispatchError::Denied("inventory too large"));
            }
            items.push(
                self.items
                    .encode_wire_item(item, world)?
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
            let send = if matches!(key, ContainerKey::OfflinePlayer(_)) {
                super::game_ordered_ch0
            } else {
                game
            };
            out.push(send(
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
            let Some(blob) = self.items.encode_wire_item_blob(item, world)? else {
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
            for (id, _, _) in removed.moves {
                self.reserved_items.remove(&id);
            }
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
        let mut batch = ItemTransactionBatch::decode(body)?;
        let mut entries = match batch.packet {
            ItemTransactionPacket::Request(entry) => vec![entry],
            ItemTransactionPacket::RequestBatch(entries) => entries,
            ItemTransactionPacket::Reject { transaction_id } => {
                self.cancel_transfer(peer, transaction_id);
                return Ok(Vec::new());
            }
            _ => return Err(ProtocolError::InvalidField("transaction request").into()),
        };
        let transaction_id = entries
            .first()
            .ok_or(ProtocolError::InvalidField("empty transaction"))?
            .transaction_id;
        let reject = || {
            Ok(vec![game(
                peer,
                ItemTransactionPacket::Reject { transaction_id }.encode()?,
            )])
        };
        let Some(session_generation) = sessions.get(peer).map(|s| s.session_generation) else {
            return reject();
        };
        let mut count = 0;
        for tx in self.pending_transactions.iter().filter(|p| p.peer == peer) {
            count += 1;
            if tx.transaction_id == transaction_id || count >= MAX_PENDING_TRANSACTIONS_PER_PEER {
                return reject();
            }
        }
        let mut moves = Vec::with_capacity(entries.len());
        let mut duration_ms = 0;
        for entry in &mut entries {
            let (Some(from), Some(to)) = (
                self.container_key(world, &entry.source, actor),
                self.container_key(world, &entry.destination, actor),
            ) else {
                return reject();
            };
            let raw = match entry.source {
                ContainerId::WorldObject { world_item_id, .. }
                    if entry.item_id == -1 || entry.item_id == world_item_id =>
                {
                    world_item_id
                }
                ContainerId::WorldObject { .. } => return reject(),
                _ => entry.item_id,
            };
            if raw <= 0 || entry.player_id != 0 || !accessible(world, actor, from, to) {
                return reject();
            }
            let id = ItemId(raw as u64);
            if self.reserved_items.contains(&id) {
                return reject();
            }
            let Some(record) = world.get_item(id) else {
                return reject();
            };
            if record.location != from || self.items.encode_wire_item(record, world)?.is_none() {
                return reject();
            }
            duration_ms +=
                compute_transfer_duration_ms(from, to, self.items.item_weight(&record.full_type));
            entry.player_id = actor.0;
            for container in [&mut entry.source, &mut entry.destination] {
                if let ContainerId::PlayerInventory(slot)
                | ContainerId::InventoryContainer {
                    player_id: slot, ..
                } = container
                {
                    if *slot != 0 {
                        return reject();
                    }
                    *slot = actor.0;
                }
            }
            moves.push((id, from, to));
        }
        if world.validate_batch(&moves, actor).is_err() || !self.items.bags_fit(world, &moves) {
            return reject();
        }
        batch.packet = ItemTransactionPacket::AcceptBatch {
            transfers: entries.clone(),
            duration_ms,
        };
        let accept = batch.encode()?;
        batch.packet = ItemTransactionPacket::DoneBatch {
            transfers: entries.clone(),
            duration_ms,
        };
        let done = batch.encode()?;
        self.reserved_items.extend(moves.iter().map(|m| m.0));
        self.pending_transactions.push(PendingTransfer {
            peer,
            online_id: actor,
            session_generation,
            transaction_id,
            moves,
            entries,
            done,
            due_at: Instant::now() + Duration::from_millis(duration_ms as u64),
        });
        Ok(vec![game(peer, accept)])
    }
}

fn accessible(world: &WorldState, actor: OnlineId, from: ContainerKey, to: ContainerKey) -> bool {
    [from, to]
        .into_iter()
        .all(|key| can_access(world, actor, key) && within_reach(world, actor, key))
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

impl ProtocolHandler {
    pub(super) fn container_key(
        &self,
        world: &WorldState,
        container: &ContainerId,
        actor: OnlineId,
    ) -> Option<ContainerKey> {
        let bag = |raw: i32| {
            let id = ItemId(u64::try_from(raw).ok()?);
            let item = world.get_item(id)?;
            (self.items.typed_stats(&item.full_type)?.class
                == barricade_formats::ItemClass::Container)
                .then_some((ContainerKey::Bag(id), item.location))
        };
        match container {
            ContainerId::PlayerInventory(slot) if *slot == 0 || *slot == actor.0 => {
                Some(ContainerKey::PlayerInventory(actor))
            }
            ContainerId::InventoryContainer {
                player_id,
                container_item_id,
            } if *player_id == 0 || *player_id == actor.0 => {
                let (key, _) = bag(*container_item_id)?;
                (world.container_root(key)? == ContainerKey::PlayerInventory(actor)).then_some(key)
            }
            ContainerId::Vehicle {
                square,
                vehicle_id,
                part_index,
            }
            | ContainerId::ObjectInVehicle {
                square,
                vehicle_id,
                part_index,
                ..
            } => {
                let part = ContainerKey::VehiclePart {
                    square: *square,
                    vehicle_id: *vehicle_id,
                    part_index: *part_index,
                };
                if !world.known_container(part) {
                    return None;
                }
                if let ContainerId::ObjectInVehicle { world_item_id, .. } = container {
                    let (key, parent) = bag(*world_item_id)?;
                    (parent == part).then_some(key)
                } else {
                    Some(part)
                }
            }
            // 03 addresses a moveable, with no ordinary inventory slot (including sentinel -1).
            ContainerId::IsoObject { .. } => None,
            ContainerId::Floor {
                square,
                extra_squares,
            } if extra_squares.is_empty() => Some(ContainerKey::GroundSquare(*square)),
            ContainerId::WorldObject {
                square,
                world_item_id,
            } => (world.ground_object(ItemId(*world_item_id as u64))?.square == *square)
                .then_some(ContainerKey::GroundSquare(*square)),
            ContainerId::ObjectContainer {
                square,
                object_index,
                container_index,
            } => Some(ContainerKey::object(
                *square,
                world.base_object_index(*square, u8::try_from(*object_index).ok()?)?,
                u8::try_from(*container_index).ok()?,
            )),
            ContainerId::DeadBody { square, index } => Some(ContainerKey::DeadBody {
                square: *square,
                index: *index,
            }),
            _ => None,
        }
    }
}
