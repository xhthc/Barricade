use std::collections::HashSet;

use barricade_core::SquareCoord;
use bytes::Bytes;

use super::{
    ItemWireSpec, MAX_ITEM_BLOB_BYTES, MAX_ITEMS, MIN_EXTRA_DATA_BYTES, PacketDecode,
    encode_inventory_item, frame, packet_id, read_tile, require, write_tile,
};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_ADD_BYTES: usize = 65536;
const MAX_REMOVE_BYTES: usize = 4096;
const MAX_FLOOR_EXTRA_SQUARES: usize = 127;
const MAX_EXTRA_STR: usize = 128;
const MAX_TRANSFERS: usize = 64;
const MAX_TRANSACTION_BYTES: usize = 4096;

/// Build `42.23.0` `zombie.network.fields.ContainerID` (`ContainerType` ordinals `0x00..=0x09`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContainerId {
    /// Tag `0x00`: Undefined / null container endpoint (1 B).
    Undefined,
    /// Tag `0x01`: `DeadBody` (`Tile, index: i16`, 12 B) — NOT Floor!
    DeadBody { square: SquareCoord, index: i16 },
    /// Tag `0x02`: `WorldObject` (`Tile, world_item_id: i32`, 14 B).
    WorldObject {
        square: SquareCoord,
        world_item_id: i32,
    },
    /// Tag `0x03`: `IsoObject` (`Tile, object_index: i16`, 12 B).
    IsoObject {
        square: SquareCoord,
        object_index: i16,
    },
    /// Tag `0x04`: `ObjectContainer` (`Tile, object_index: i16, container_index: i16`, 14 B).
    ObjectContainer {
        square: SquareCoord,
        object_index: i16,
        container_index: i16,
    },
    /// Tag `0x05`: a bag in a vehicle part.
    ObjectInVehicle {
        square: SquareCoord,
        vehicle_id: i16,
        part_index: i16,
        world_item_id: i32,
    },
    /// Tag `0x06`: a vehicle part's own inventory.
    Vehicle {
        square: SquareCoord,
        vehicle_id: i16,
        part_index: i16,
    },
    /// Tag `0x07`: `PlayerInventory` (`player_id: i16`, 3 B).
    PlayerInventory(i16),
    /// Tag `0x08`: `InventoryContainer` (`player_id: i16, container_item_id: i32`, 7 B).
    InventoryContainer {
        player_id: i16,
        container_item_id: i32,
    },
    /// Tag `0x09`: `Floor` (`Tile, list8((i32 x, i32 y))`, `11 + 8*n` B).
    Floor {
        square: SquareCoord,
        extra_squares: Vec<(i32, i32)>,
    },
}

impl ContainerId {
    /// Convenience constructor for a single-square `0x09 Floor` container (`extra_squares = []`).
    #[must_use]
    pub fn floor(square: SquareCoord) -> Self {
        Self::Floor {
            square,
            extra_squares: Vec::new(),
        }
    }

    pub(super) fn validate(&self) -> Result<(), ProtocolError> {
        let valid = match self {
            Self::Undefined => true,
            Self::DeadBody { square, index } => SquareCoord::is_valid_z(square.z) && *index >= 0,
            Self::WorldObject {
                square,
                world_item_id,
            } => SquareCoord::is_valid_z(square.z) && *world_item_id > 0,
            Self::IsoObject {
                square,
                object_index,
            } => SquareCoord::is_valid_z(square.z) && *object_index >= -1,
            Self::ObjectContainer {
                square,
                object_index,
                container_index,
            } => SquareCoord::is_valid_z(square.z) && *object_index >= 0 && *container_index >= 0,
            Self::ObjectInVehicle {
                square,
                vehicle_id,
                part_index,
                world_item_id,
            } => {
                SquareCoord::is_valid_z(square.z)
                    && *vehicle_id >= 0
                    && *part_index >= 0
                    && *world_item_id > 0
            }
            Self::Vehicle {
                square,
                vehicle_id,
                part_index,
            } => SquareCoord::is_valid_z(square.z) && *vehicle_id >= 0 && *part_index >= 0,
            Self::PlayerInventory(id) => (0..1024).contains(id),
            Self::InventoryContainer {
                player_id,
                container_item_id,
            } => (0..1024).contains(player_id) && *container_item_id > 0,
            Self::Floor {
                square,
                extra_squares,
            } => {
                if !SquareCoord::is_valid_z(square.z)
                    || extra_squares.len() > MAX_FLOOR_EXTRA_SQUARES
                {
                    false
                } else {
                    let mut seen = HashSet::with_capacity(extra_squares.len());
                    extra_squares.iter().all(|&xy| seen.insert(xy))
                }
            }
        };
        require(valid, "container reference")
    }

    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        Self::read_kind(r.read_u8()?, r)
    }

    pub(super) fn read_kind(kind: u8, r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let container = match kind {
            0 => Self::Undefined,
            1 => {
                let square = read_tile(r)?;
                Self::DeadBody {
                    square,
                    index: r.read_i16_be()?,
                }
            }
            2 => {
                let square = read_tile(r)?;
                Self::WorldObject {
                    square,
                    world_item_id: r.read_i32_be()?,
                }
            }
            3 => {
                let square = read_tile(r)?;
                Self::IsoObject {
                    square,
                    object_index: r.read_i16_be()?,
                }
            }
            4 => {
                let square = read_tile(r)?;
                Self::ObjectContainer {
                    square,
                    object_index: r.read_i16_be()?,
                    container_index: r.read_i16_be()?,
                }
            }
            5 => Self::ObjectInVehicle {
                square: read_tile(r)?,
                vehicle_id: r.read_i16_be()?,
                part_index: r.read_i16_be()?,
                world_item_id: r.read_i32_be()?,
            },
            6 => Self::Vehicle {
                square: read_tile(r)?,
                vehicle_id: r.read_i16_be()?,
                part_index: r.read_i16_be()?,
            },
            7 => Self::PlayerInventory(r.read_i16_be()?),
            8 => Self::InventoryContainer {
                player_id: r.read_i16_be()?,
                container_item_id: r.read_i32_be()?,
            },
            9 => {
                let square = read_tile(r)?;
                let count = usize::from(r.read_u8()?);
                check_limit("floor squares", count, MAX_FLOOR_EXTRA_SQUARES)?;
                require(count <= r.remaining() / 8, "floor squares")?;
                let mut extra_squares = Vec::with_capacity(count);
                for _ in 0..count {
                    extra_squares.push((r.read_i32_be()?, r.read_i32_be()?));
                }
                Self::Floor {
                    square,
                    extra_squares,
                }
            }
            _ => return Err(ProtocolError::InvalidField("container type")),
        };
        container.validate()?;
        Ok(container)
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        match self {
            Self::Undefined => w.write_u8(0),
            Self::DeadBody { square, index } => {
                w.write_u8(1);
                write_tile(w, *square)?;
                w.write_i16_be(*index);
            }
            Self::WorldObject {
                square,
                world_item_id,
            } => {
                w.write_u8(2);
                write_tile(w, *square)?;
                w.write_i32_be(*world_item_id);
            }
            Self::IsoObject {
                square,
                object_index,
            } => {
                w.write_u8(3);
                write_tile(w, *square)?;
                w.write_i16_be(*object_index);
            }
            Self::ObjectContainer {
                square,
                object_index,
                container_index,
            } => {
                w.write_u8(4);
                write_tile(w, *square)?;
                w.write_i16_be(*object_index);
                w.write_i16_be(*container_index);
            }
            Self::ObjectInVehicle {
                square,
                vehicle_id,
                part_index,
                world_item_id,
            } => {
                w.write_u8(5);
                write_tile(w, *square)?;
                w.write_i16_be(*vehicle_id);
                w.write_i16_be(*part_index);
                w.write_i32_be(*world_item_id);
            }
            Self::Vehicle {
                square,
                vehicle_id,
                part_index,
            } => {
                w.write_u8(6);
                write_tile(w, *square)?;
                w.write_i16_be(*vehicle_id);
                w.write_i16_be(*part_index);
            }
            Self::PlayerInventory(id) => {
                w.write_u8(7);
                w.write_i16_be(*id);
            }
            Self::InventoryContainer {
                player_id,
                container_item_id,
            } => {
                w.write_u8(8);
                w.write_i16_be(*player_id);
                w.write_i32_be(*container_item_id);
            }
            Self::Floor {
                square,
                extra_squares,
            } => {
                w.write_u8(9);
                write_tile(w, *square)?;
                w.write_u8(extra_squares.len() as u8);
                for &(x, y) in extra_squares {
                    w.write_i32_be(x);
                    w.write_i32_be(y);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestItemsForContainerPacket {
    pub player_id: i16,
    pub container: ContainerId,
}

impl RequestItemsForContainerPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.player_id >= 0
                && !matches!(
                    self.container,
                    ContainerId::Undefined | ContainerId::PlayerInventory(_)
                ),
            "container request",
        )?;
        self.container.validate()
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let request = Self {
            player_id: r.read_i16_be()?,
            container: ContainerId::read(&mut r)?,
        };
        r.ensure_eof()?;
        request.validate()?;
        Ok(request)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        self.container.write(&mut w)?;
        Ok(frame(packet_id::REQUEST_ITEMS_FOR_CONTAINER, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTransfer {
    pub transaction_id: u8,
    pub player_id: i16,
    /// Instance item ID, or `-1` sentinel when targeting a `0x02 WorldObject` / `0x01 DeadBody`.
    pub item_id: i32,
    pub source: ContainerId,
    pub destination: ContainerId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemTransactionPacket {
    Request(ItemTransfer),
    RequestBatch(Vec<ItemTransfer>),
    AcceptBatch {
        transfers: Vec<ItemTransfer>,
        duration_ms: i64,
    },
    DoneBatch {
        transfers: Vec<ItemTransfer>,
        duration_ms: i64,
    },
    Accept {
        transfer: ItemTransfer,
        duration_ms: i64,
    },
    Done {
        transfer: ItemTransfer,
        duration_ms: i64,
    },
    /// Two-byte cancellation in the server contract.
    Reject {
        transaction_id: u8,
    },
}

impl ItemTransfer {
    fn validate(&self, request: bool) -> Result<(), ProtocolError> {
        require((0..1024).contains(&self.player_id), "transaction player")?;
        require(!request || self.player_id < 4, "transaction slot")?;
        if self.item_id == -1 {
            require(
                matches!(
                    self.source,
                    ContainerId::WorldObject { .. } | ContainerId::DeadBody { .. }
                ),
                "transaction sentinel source",
            )?;
        } else {
            require(self.item_id > 0, "transaction IDs")?;
        }
        self.source.validate()?;
        self.destination.validate()
    }
}

/// A lossless transaction, including options shared by every entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemTransactionBatch {
    pub packet: ItemTransactionPacket,
    pub extra: Option<String>,
    pub direction: Option<u8>,
    pub offsets: Option<[f32; 3]>,
}

impl ItemTransactionBatch {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        use ItemTransactionPacket::*;
        check_limit("transaction", payload.len(), MAX_TRANSACTION_BYTES)?;
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let tag = r.read_u8()?;
        if tag == 0 {
            r.ensure_eof()?;
            return Ok(Self {
                packet: Reject { transaction_id },
                extra: None,
                direction: None,
                offsets: None,
            });
        }
        require(tag <= 3, "transaction state")?;
        let player_id = r.read_i16_be()?;
        let count = r.read_u32_be()? as usize;
        require(
            (1..=MAX_TRANSFERS).contains(&count) && count <= r.remaining() / 6,
            "transaction count",
        )?;
        let mut transfers = Vec::with_capacity(count);
        for _ in 0..count {
            let transfer = ItemTransfer {
                transaction_id,
                player_id,
                item_id: r.read_i32_be()?,
                source: ContainerId::read(&mut r)?,
                destination: ContainerId::read(&mut r)?,
            };
            transfer.validate(tag == 1)?;
            transfers.push(transfer);
        }
        let flags = r.read_u8()?;
        require(flags & !0x0F == 0, "transaction state or result")?;
        let extra = (flags & 1 != 0)
            .then(|| r.read_string_limited(MAX_EXTRA_STR))
            .transpose()?;
        let direction = (flags & 2 != 0).then(|| r.read_u8()).transpose()?;
        require(direction.is_none_or(|v| v <= 7), "transaction direction")?;
        let duration_ms = if flags & 0x04 != 0 {
            let ms = r.read_i64_be()?;
            require(ms >= 0, "transaction duration")?;
            Some(ms)
        } else {
            None
        };
        let offsets = if flags & 8 != 0 {
            let values = [r.read_f32_be()?, r.read_f32_be()?, r.read_f32_be()?];
            require(values.into_iter().all(f32::is_finite), "transaction offset")?;
            Some(values)
        } else {
            None
        };
        r.ensure_eof()?;
        let single = if count == 1 { transfers.pop() } else { None };
        let packet = match (tag, duration_ms, single) {
            (1, None, Some(transfer)) => Request(transfer),
            (2, Some(duration_ms), Some(transfer)) => Accept {
                transfer,
                duration_ms,
            },
            (3, Some(duration_ms), Some(transfer)) => Done {
                transfer,
                duration_ms,
            },
            (1, None, None) => RequestBatch(transfers),
            (2, Some(duration_ms), None) => AcceptBatch {
                transfers,
                duration_ms,
            },
            (3, Some(duration_ms), None) => DoneBatch {
                transfers,
                duration_ms,
            },
            _ => return Err(ProtocolError::InvalidField("transaction state or result")),
        };
        Ok(Self {
            packet,
            extra,
            direction,
            offsets,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.packet
            .encode_options(self.extra.as_deref(), self.direction, self.offsets)
    }
}

impl PacketDecode for ItemTransactionPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        Ok(ItemTransactionBatch::decode(payload)?.packet)
    }
}

impl ItemTransactionPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.encode_options(None, None, None)
    }

    fn encode_options(
        &self,
        extra: Option<&str>,
        direction: Option<u8>,
        offsets: Option<[f32; 3]>,
    ) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        let (tag, transfers, duration) = match self {
            Self::Request(transfer) => (1, std::slice::from_ref(transfer), None),
            Self::RequestBatch(transfers) => (1, transfers.as_slice(), None),
            Self::AcceptBatch {
                transfers,
                duration_ms,
            } => (2, transfers.as_slice(), Some(*duration_ms)),
            Self::DoneBatch {
                transfers,
                duration_ms,
            } => (3, transfers.as_slice(), Some(*duration_ms)),
            Self::Accept {
                transfer,
                duration_ms,
            } => (2, std::slice::from_ref(transfer), Some(*duration_ms)),
            Self::Done {
                transfer,
                duration_ms,
            } => (3, std::slice::from_ref(transfer), Some(*duration_ms)),
            Self::Reject { transaction_id } => {
                require(
                    extra.is_none() && direction.is_none() && offsets.is_none(),
                    "reject options",
                )?;
                w.write_bytes(&[*transaction_id, 0]);
                return Ok(frame(packet_id::ITEM_TRANSACTION, w));
            }
        };
        check_limit("transaction count", transfers.len(), MAX_TRANSFERS)?;
        let first = transfers
            .first()
            .ok_or(ProtocolError::InvalidField("transaction count"))?;
        w.write_u8(first.transaction_id);
        w.write_u8(tag);
        w.write_i16_be(first.player_id);
        w.write_u32_be(transfers.len() as u32);
        for transfer in transfers {
            transfer.validate(tag == 1)?;
            require(
                transfer.player_id == first.player_id
                    && transfer.transaction_id == first.transaction_id,
                "transaction identity",
            )?;
            w.write_i32_be(transfer.item_id);
            transfer.source.write(&mut w)?;
            transfer.destination.write(&mut w)?;
            check_limit("transaction", w.len(), MAX_TRANSACTION_BYTES)?;
        }
        w.write_u8(
            u8::from(extra.is_some())
                | (u8::from(direction.is_some()) << 1)
                | (u8::from(duration.is_some()) << 2)
                | (u8::from(offsets.is_some()) << 3),
        );
        if let Some(value) = extra {
            check_limit("transaction extra", value.len(), MAX_EXTRA_STR)?;
            w.write_pz_string_i16(value)?;
        }
        if let Some(value) = direction {
            require(value <= 7, "transaction direction")?;
            w.write_u8(value);
        }
        if let Some(duration) = duration {
            require(duration >= 0, "transaction duration")?;
            w.write_i64_be(duration);
        }
        if let Some(values) = offsets {
            for value in values {
                require(value.is_finite(), "transaction offset")?;
                w.write_f32_be(value);
            }
        }
        check_limit("transaction", w.len(), MAX_TRANSACTION_BYTES)?;
        Ok(frame(packet_id::ITEM_TRANSACTION, w))
    }
}

fn read_ids(r: &mut PacketReader<'_>, count: usize) -> Result<Vec<i32>, ProtocolError> {
    check_limit("item IDs", count, MAX_ITEMS)?;
    require(count <= r.remaining() / 4, "item ID count")?;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.read_i32_be()?;
        require(id > 0, "item ID")?;
        ids.push(id);
    }
    Ok(ids)
}

fn write_ids(w: &mut PacketWriter, ids: &[i32]) -> Result<(), ProtocolError> {
    for &id in ids {
        require(id > 0, "item ID")?;
        w.write_i32_be(id);
    }
    Ok(())
}

/// `0x0080` inherits the entire `0x007e` layout, including the container prefix.
pub type SyncItemDeletePacket = ItemRemovalPacket<true>;
pub type RemoveInventoryItemFromContainerPacket = ItemRemovalPacket<false>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRemovalPacket<const DELETE: bool> {
    pub container: ContainerId,
    pub item_ids: Vec<i32>,
}

impl<const DELETE: bool> PacketDecode for ItemRemovalPacket<DELETE> {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("remove inventory", payload.len(), MAX_REMOVE_BYTES)?;
        let mut r = PacketReader::new(payload);
        let container = ContainerId::read(&mut r)?;
        let count = usize::from(r.read_u16_be()?);
        require(
            count > 0 && count * 4 == r.remaining(),
            "removed item count",
        )?;
        let item_ids = read_ids(&mut r, count)?;
        Ok(Self {
            container,
            item_ids,
        })
    }
}

impl<const DELETE: bool> ItemRemovalPacket<DELETE> {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.container.write(&mut w)?;
        require(!self.item_ids.is_empty(), "removed item count")?;
        check_limit(
            "removed item count",
            self.item_ids.len(),
            (MAX_REMOVE_BYTES - w.len() - 2) / 4,
        )?;
        w.write_u16_be(self.item_ids.len() as u16);
        write_ids(&mut w, &self.item_ids)?;
        let id = if DELETE {
            packet_id::SYNC_ITEM_DELETE
        } else {
            packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER
        };
        Ok(frame(id, w))
    }
}

/// One serialized item and IDs of identical items in its stack. The server
/// maps full_type to the connection's registry ID before constructing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryItem {
    pub item_id: i32,
    pub registry_id: i16,
    /// None leaves the default condition from the dictionary item definition.
    pub condition: Option<u8>,
    pub stack_ids: Vec<i32>,
    flags: u8,
    uses: Option<i32>,
    // Length-delimited class data is preserved only on this server-to-client path.
    fields: Bytes,
}

impl InventoryItem {
    pub(super) fn stack_count(&self) -> usize {
        1 + self.stack_ids.len()
    }

    /// HandWeapon.load reads its own 32-bit property mask after InventoryItem.
    pub fn hand_weapon(item_id: i32, registry_id: i16, condition: Option<u8>) -> Self {
        Self::minimal(item_id, registry_id, condition, true)
    }

    pub fn new(item_id: i32, registry_id: i16, condition: Option<u8>) -> Self {
        Self::minimal(item_id, registry_id, condition, false)
    }

    /// Builds a wire `InventoryItem` for any Build `42.23.0` item class via [`encode_inventory_item`].
    pub fn from_wire_spec(spec: &ItemWireSpec) -> Result<Self, ProtocolError> {
        let blob = encode_inventory_item(spec)?;
        let mut r = PacketReader::new(&blob);
        let registry_id = r.read_i16_be()?;
        require(
            registry_id >= 0 && r.read_u8()? == 0xff,
            "item registry header",
        )?;
        let item_id = r.read_i32_be()?;
        require(item_id > 0, "item ID")?;
        let flags = r.read_u8()?;
        let uses = (flags & 1 != 0).then(|| r.read_i32_be()).transpose()?;
        let condition = (flags & 4 != 0).then(|| r.read_u8()).transpose()?;
        Ok(Self {
            item_id,
            registry_id,
            condition,
            stack_ids: Vec::new(),
            flags: flags & !4,
            uses,
            fields: Bytes::copy_from_slice(r.read_remaining()),
        })
    }

    /// Encodes the raw `InventoryItem.save` byte payload (without the 4-byte length prefix).
    pub fn to_raw_blob(&self) -> Result<Bytes, ProtocolError> {
        require(self.item_id > 0 && self.registry_id >= 0, "item IDs")?;
        let size = 8
            + 4 * usize::from(self.uses.is_some())
            + usize::from(self.condition.is_some())
            + self.fields.len();
        check_limit("item blob", size, MAX_ITEM_BLOB_BYTES)?;
        let mut w = PacketWriter::with_capacity(size);
        w.write_i16_be(self.registry_id);
        w.write_u8(0xff);
        w.write_i32_be(self.item_id);
        w.write_u8(self.flags | (u8::from(self.condition.is_some()) << 2));
        if let Some(uses) = self.uses {
            w.write_i32_be(uses);
        }
        if let Some(condition) = self.condition {
            w.write_u8(condition);
        }
        w.write_bytes(&self.fields);
        Ok(w.finish())
    }

    /// Serialize the v253 InventoryItem hotbar fields on a generated item.
    /// InventoryItem.save writes these immediately after currentAmmoCount.
    pub fn with_hotbar_slot(
        mut self,
        slot: u8,
        slot_type: &str,
        model: &str,
    ) -> Result<Self, ProtocolError> {
        require(
            slot != 0 && !slot_type.is_empty() && !model.is_empty(),
            "hotbar fields",
        )?;
        check_limit("hotbar slot type", slot_type.len(), MAX_EXTRA_STR)?;
        check_limit("hotbar model", model.len(), MAX_EXTRA_STR)?;
        require(
            matches!(self.flags, 0x40 | 0x41 | 0x48 | 0x49) && self.stack_ids.is_empty(),
            "hotbar item flags",
        )?;
        let mut r = PacketReader::new(&self.fields);
        if self.flags & 8 != 0 {
            super::ItemVisual::read(&mut r)?;
        }
        let offset = r.position();
        let mask = r.read_u32_be()?;
        use super::{ITEM_BH2_CURRENT_AMMO, MANDATORY_ITEM_BH2};
        require(
            mask & !ITEM_BH2_CURRENT_AMMO == MANDATORY_ITEM_BH2,
            "hotbar item layout",
        )?;
        let mut w = PacketWriter::new();
        w.write_bytes(
            self.fields
                .get(..offset)
                .ok_or(ProtocolError::InvalidField("hotbar item prefix"))?,
        );
        w.write_u32_be(mask | 0x001c_0000);
        if mask & ITEM_BH2_CURRENT_AMMO != 0 {
            w.write_i32_be(r.read_i32_be()?);
        }
        w.write_i32_be(i32::from(slot));
        w.write_pz_string_i16(slot_type)?;
        w.write_pz_string_i16(model)?;
        w.write_bytes(r.read_remaining());
        self.fields = w.finish();
        check_limit("item blob", self.to_raw_blob()?.len(), MAX_ITEM_BLOB_BYTES)?;
        Ok(self)
    }

    fn minimal(item_id: i32, registry_id: i16, condition: Option<u8>, weapon: bool) -> Self {
        let mut fields = PacketWriter::with_capacity(12);
        fields.write_u32_be(0x0200_2000); // minimal secondary flags, world version 253
        fields.write_u32_be(0);
        if weapon {
            fields.write_u32_be(0);
        }
        Self {
            item_id,
            registry_id,
            condition,
            stack_ids: Vec::new(),
            flags: 0x40,
            uses: None,
            fields: fields.finish(),
        }
    }

    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let stack_count = r.read_u32_be()? as usize;
        require((1..=MAX_ITEMS).contains(&stack_count), "item stack count")?;
        let mut item = PacketReader::new(r.read_bytes_u32_be()?);
        let registry_id = item.read_i16_be()?;
        require(
            registry_id >= 0 && item.read_u8()? == 0xff,
            "item registry header",
        )?;
        let item_id = item.read_i32_be()?;
        require(item_id > 0, "item ID")?;
        let flags = item.read_u8()?;
        require(flags & 0x80 == 0, "item flags")?;
        // Minimum bytes before extended flags: ItemVisual has a mask, three
        // StringUTF lengths and six overlay counts. 0x52/53 carry four bytes.
        let prefix = match flags & !4 {
            0x00 | 0x01 | 0x40 | 0x41 => 0,
            0x08 | 0x09 | 0x48 | 0x49 => 13,
            0x52 | 0x53 => 4,
            _ => return Err(ProtocolError::InvalidField("item flags")),
        };
        let uses = (flags & 1 != 0).then(|| item.read_i32_be()).transpose()?;
        let condition = (flags & 4 != 0).then(|| item.read_u8()).transpose()?;
        let rest = item.read_remaining();
        let has_ext = (flags & 0x40) != 0;
        require(
            rest.len() >= prefix + 4 * usize::from(has_ext),
            "item fields",
        )?;
        if has_ext && matches!(flags & !4, 0x40 | 0x41 | 0x52 | 0x53) {
            let ext_mask = u32::from_be_bytes([
                rest[prefix],
                rest[prefix + 1],
                rest[prefix + 2],
                rest[prefix + 3],
            ]);
            require(ext_mask != 0, "item extended mask")?;
            let mut min_ext = 4usize;
            if ext_mask & 0x0000_2000 != 0 {
                min_ext += 4; // wetCooldown: f32
            }
            if ext_mask & 0x0002_0000 != 0 {
                min_ext += 4; // currentAmmoCount: i32
            }
            if ext_mask & 0x0020_0000 != 0 {
                min_ext += 4; // maxCapacity: i32
            }
            require(rest.len() >= prefix + min_ext, "item fields")?;
        }
        let stack_ids = read_ids(r, stack_count - 1)?;
        Ok(Self {
            item_id,
            registry_id,
            condition,
            stack_ids,
            flags: flags & !4,
            uses,
            fields: Bytes::copy_from_slice(rest),
        })
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.item_id > 0 && self.registry_id >= 0, "item IDs")?;
        check_limit("stack IDs", self.stack_ids.len(), MAX_ITEMS - 1)?;
        let size = 8
            + 4 * usize::from(self.uses.is_some())
            + usize::from(self.condition.is_some())
            + self.fields.len();
        check_limit(
            "add inventory",
            w.len() + 8 + size + self.stack_ids.len() * 4,
            MAX_ADD_BYTES,
        )?;
        w.write_u32_be(self.stack_count() as u32);
        w.write_u32_be(size as u32);
        w.write_i16_be(self.registry_id);
        w.write_u8(0xff);
        w.write_i32_be(self.item_id);
        w.write_u8(self.flags | (u8::from(self.condition.is_some()) << 2));
        if let Some(uses) = self.uses {
            w.write_i32_be(uses);
        }
        if let Some(condition) = self.condition {
            w.write_u8(condition);
        }
        w.write_bytes(&self.fields);
        write_ids(w, &self.stack_ids)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddInventoryItemToContainerPacket {
    /// Only world sync can use the special 0x00 container.
    pub container: Option<ContainerId>,
    pub items: Vec<InventoryItem>,
}

impl PacketDecode for AddInventoryItemToContainerPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("add inventory", payload.len(), MAX_ADD_BYTES)?;
        let mut r = PacketReader::new(payload);
        let container = match r.read_u8()? {
            0 => None,
            kind => Some(ContainerId::read_kind(kind, &mut r)?),
        };
        let count = usize::from(r.read_u16_be()?);
        check_limit("item entries", count, MAX_ITEMS)?;
        require(count > 0 && count <= r.remaining() / 16, "item entry count")?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(InventoryItem::read(&mut r)?);
        }
        r.ensure_eof()?;
        Ok(Self { container, items })
    }
}

impl AddInventoryItemToContainerPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(!self.items.is_empty(), "item entry count")?;
        check_limit("item entries", self.items.len(), MAX_ITEMS)?;
        let mut w = PacketWriter::new();
        match &self.container {
            Some(container) => container.write(&mut w)?,
            None => w.write_u8(0),
        }
        w.write_u16_be(self.items.len() as u16);
        for item in &self.items {
            item.write(&mut w)?;
        }
        Ok(frame(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER, w))
    }
}

/// `0x0081 AddItemToMap` (S->C, class `6` `IsoWorldInventoryObject`) — spawns a visible 3D
/// ground item on a square (`05-items-inventory-loot.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct AddItemToMapPacket {
    pub xoff: f32,
    pub yoff: f32,
    pub zoff: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    /// Raw `InventoryItem.save` blob (preceded by `i32` length on the wire).
    pub item_blob: Bytes,
    pub drop_time: f64,
    pub flags: u8,
    pub square: SquareCoord,
    pub object_index: i32,
    pub special: bool,
    pub world: bool,
}

impl AddItemToMapPacket {
    /// Builds a standard ground world item at `square` with `object_index`.
    #[must_use]
    pub fn ground_item(
        square: SquareCoord,
        object_index: i32,
        item_blob: impl Into<Bytes>,
        xoff: f32,
        yoff: f32,
        zoff: f32,
    ) -> Self {
        Self {
            xoff,
            yoff,
            zoff,
            offset_x: 0.0,
            offset_y: 0.0,
            item_blob: item_blob.into(),
            drop_time: 0.0,
            flags: 0x00,
            square,
            object_index,
            special: false,
            world: true,
        }
    }

    /// Extracts the `item_id` (`i32` at blob offset `3..7`) from `item_blob`.
    #[must_use]
    pub fn item_id(&self) -> Option<i32> {
        let bytes: [u8; 4] = self.item_blob.get(3..7)?.try_into().ok()?;
        Some(i32::from_be_bytes(bytes))
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        for v in [
            self.xoff,
            self.yoff,
            self.zoff,
            self.offset_x,
            self.offset_y,
        ] {
            require(v.is_finite(), "world item offset")?;
        }
        require(self.drop_time.is_finite(), "world item dropTime")?;
        require(
            self.item_blob.len() >= MIN_EXTRA_DATA_BYTES
                && self.item_blob.len() <= MAX_ITEM_BLOB_BYTES,
            "world item blob",
        )?;
        // Bit 0x02 introduces variable GameEntity components; only 0x01|0x04 flag bits supported here.
        require(self.flags & !(0x01 | 0x04) == 0, "world item flags")?;
        require(
            SquareCoord::is_valid_z(self.square.z) && self.object_index >= 0,
            "world item square",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("AddItemToMap", payload.len(), MAX_ADD_BYTES)?;
        let mut r = PacketReader::new(payload);
        require(r.read_bool()? && r.read_u8()? == 6, "world item class")?;
        let xoff = r.read_f32_be()?;
        let yoff = r.read_f32_be()?;
        let zoff = r.read_f32_be()?;
        let offset_x = r.read_f32_be()?;
        let offset_y = r.read_f32_be()?;
        let blob_len_raw = r.read_i32_be()?;
        let blob_len = usize::try_from(blob_len_raw)
            .map_err(|_| ProtocolError::InvalidField("world item blob"))?;
        require(
            (MIN_EXTRA_DATA_BYTES..=MAX_ITEM_BLOB_BYTES).contains(&blob_len),
            "world item blob",
        )?;
        let item_blob = Bytes::copy_from_slice(r.read_bytes_exact(blob_len)?);
        let drop_time = r.read_f64_be()?;
        let flags = r.read_u8()?;
        let x = r.read_i32_be()?;
        let y = r.read_i32_be()?;
        let z = i8::try_from(r.read_i32_be()?)
            .map_err(|_| ProtocolError::InvalidField("world item z"))?;
        let object_index = r.read_i32_be()?;
        let special = r.read_bool()?;
        let world = r.read_bool()?;
        r.ensure_eof()?;
        let packet = Self {
            xoff,
            yoff,
            zoff,
            offset_x,
            offset_y,
            item_blob,
            drop_time,
            flags,
            square: SquareCoord { x, y, z },
            object_index,
            special,
            world,
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(53 + self.item_blob.len());
        w.write_bool(true);
        w.write_u8(6);
        for v in [
            self.xoff,
            self.yoff,
            self.zoff,
            self.offset_x,
            self.offset_y,
        ] {
            w.write_f32_be(v);
        }
        w.write_i32_be(self.item_blob.len() as i32);
        w.write_bytes(&self.item_blob);
        w.write_f64_be(self.drop_time);
        w.write_u8(self.flags);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i32_be(i32::from(self.square.z));
        w.write_i32_be(self.object_index);
        w.write_bool(self.special);
        w.write_bool(self.world);
        Ok(frame(packet_id::ADD_ITEM_TO_MAP, w))
    }
}

/// `0x0084 RemoveItemFromSquare` (S->C, exact 11 B payload / 14 B framed):
/// `Q (i32 x, i32 y, i8 z), i16 object_index` (`05-items-inventory-loot.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveItemFromSquarePacket {
    pub square: SquareCoord,
    pub object_index: i16,
}

impl RemoveItemFromSquarePacket {
    fn validate(self) -> Result<(), ProtocolError> {
        require(
            SquareCoord::is_valid_z(self.square.z) && self.object_index >= 0,
            "remove item square",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            square: SquareCoord {
                x: r.read_i32_be()?,
                y: r.read_i32_be()?,
                z: r.read_i8()?,
            },
            object_index: r.read_i16_be()?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(11);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i8(self.square.z);
        w.write_i16_be(self.object_index);
        Ok(frame(packet_id::REMOVE_ITEM_FROM_SQUARE, w))
    }
}

pub fn hand_weapon_fields(
    spec: &ItemWireSpec,
    owner: i16,
) -> Result<GamePacketFrame, ProtocolError> {
    require(
        spec.class == super::WireItemClass::Weapon && spec.item_id > 0 && spec.current_ammo >= 0,
        "hand weapon",
    )?;
    spec.weapon_state.header()?;
    let mut w = PacketWriter::new();
    w.write_i16_be(owner);
    ContainerId::PlayerInventory(owner).write(&mut w)?;
    w.write_i32_be(spec.item_id);
    w.write_i32_be(spec.current_ammo);
    w.write_bool(spec.weapon_state.chamber);
    w.write_bool(spec.weapon_state.clip);
    w.write_i32_be(0);
    w.write_bool(false);
    w.write_bool(spec.weapon_state.jammed);
    w.write_f32_be(spec.max_range);
    w.write_f32_be(spec.min_range_ranged);
    for v in [
        spec.clip_size,
        spec.reload_time,
        spec.recoil_delay,
        spec.aiming_time,
        spec.hit_chance,
    ] {
        w.write_i32_be(v);
    }
    for v in [spec.min_angle, spec.min_damage, spec.max_damage] {
        w.write_f32_be(v);
    }
    if spec.weapon_state.parts.is_empty() {
        w.write_u8(0);
    } else {
        spec.weapon_state.write_parts(&mut w)?;
    }
    w.write_bool(false);
    Ok(frame(packet_id::SYNC_HAND_WEAPON_FIELDS, w))
}
#[cfg(test)]
#[path = "item_codec/container_tests.rs"]
mod tests;
