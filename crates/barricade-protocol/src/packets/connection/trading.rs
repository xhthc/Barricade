//! Build 42.23 player-to-player trading. The request sender is a connection
//! slot; the relayed sender is a server-resolved online ID.

use bytes::Bytes;

use super::{MAX_ITEM_BLOB_BYTES, frame, packet_id::*, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TradeState {
    Closed = 0,
    Sealed = 1,
    Unsealed = 2,
    Finalized = 3,
}

impl TradeState {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match r.read_u8()? {
            0 => Ok(Self::Closed),
            1 => Ok(Self::Sealed),
            2 => Ok(Self::Unsealed),
            3 => Ok(Self::Finalized),
            _ => Err(ProtocolError::InvalidField("trade state")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeRequestAction {
    Request,
    Accept,
    Reject,
    AddItem(i32),
    RemoveItem(i32),
    State(TradeState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeRequest {
    pub sender_slot: i16,
    pub destination: i16,
    pub action: TradeRequestAction,
}

fn online_id(id: i16) -> Result<(), ProtocolError> {
    require((0..1024).contains(&id), "trade online ID")
}

fn item_id(id: i32) -> Result<i32, ProtocolError> {
    require(id > 0, "trade item ID")?;
    Ok(id)
}

fn write_action(
    action: TradeRequestAction,
    w: &mut PacketWriter,
) -> Result<PacketId, ProtocolError> {
    let id = match action {
        TradeRequestAction::Request => REQUEST_TRADING,
        TradeRequestAction::Accept => ACCEPT_TRADING,
        TradeRequestAction::Reject => REJECT_TRADING,
        TradeRequestAction::AddItem(item) => {
            w.write_i32_be(item_id(item)?);
            TRADING_UI_ADD_ITEM
        }
        TradeRequestAction::RemoveItem(item) => {
            w.write_i32_be(item_id(item)?);
            TRADING_UI_REMOVE_ITEM
        }
        TradeRequestAction::State(state) => {
            w.write_u8(state as u8);
            TRADING_UI_UPDATE_STATE
        }
    };
    Ok(id)
}

fn read_action(
    id: PacketId,
    r: &mut PacketReader<'_>,
) -> Result<TradeRequestAction, ProtocolError> {
    Ok(match id {
        REQUEST_TRADING => TradeRequestAction::Request,
        ACCEPT_TRADING => TradeRequestAction::Accept,
        REJECT_TRADING => TradeRequestAction::Reject,
        TRADING_UI_ADD_ITEM => TradeRequestAction::AddItem(item_id(r.read_i32_be()?)?),
        TRADING_UI_REMOVE_ITEM => TradeRequestAction::RemoveItem(item_id(r.read_i32_be()?)?),
        TRADING_UI_UPDATE_STATE => TradeRequestAction::State(TradeState::read(r)?),
        _ => return Err(ProtocolError::InvalidField("trade opcode")),
    })
}

impl TradeRequest {
    pub fn decode(frame: &GamePacketFrame) -> Result<Self, ProtocolError> {
        let mut r = frame.reader();
        let sender_slot = r.read_i16_be()?;
        let destination = r.read_i16_be()?;
        require((0..4).contains(&sender_slot), "trade sender slot")?;
        online_id(destination)?;
        let action = read_action(frame.id, &mut r)?;
        r.ensure_eof()?;
        Ok(Self {
            sender_slot,
            destination,
            action,
        })
    }

    #[cfg(test)]
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require((0..4).contains(&self.sender_slot), "trade sender slot")?;
        online_id(self.destination)?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.sender_slot);
        w.write_i16_be(self.destination);
        let id = write_action(self.action, &mut w)?;
        Ok(frame(id, w))
    }
}

/// Server-side AddItem sends one sized InventoryItem, never a client-claimed
/// item body or a container's compressed stack record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TradeNoticeAction {
    Request,
    Accept,
    Reject,
    AddItem(Bytes),
    RemoveItem(i32),
    State(TradeState),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeNotice {
    pub sender: i16,
    pub destination: i16,
    pub action: TradeNoticeAction,
}

fn validate_item_blob(blob: &[u8]) -> Result<(), ProtocolError> {
    check_limit("trade item blob", blob.len(), MAX_ITEM_BLOB_BYTES)?;
    let mut r = PacketReader::new(blob);
    require(
        r.read_i16_be()? >= 0 && r.read_u8()? == 0xff,
        "trade item header",
    )?;
    item_id(r.read_i32_be()?)?;
    require(r.read_u8()? & 0x80 == 0, "trade item flags")
}

impl TradeNotice {
    #[cfg(test)]
    pub fn decode(frame: &GamePacketFrame) -> Result<Self, ProtocolError> {
        let mut r = frame.reader();
        let sender = r.read_i16_be()?;
        let destination = r.read_i16_be()?;
        online_id(sender)?;
        online_id(destination)?;
        require(sender != destination, "trade peers")?;
        let action = if frame.id == TRADING_UI_ADD_ITEM {
            let len = r.read_u32_be()? as usize;
            check_limit("trade item blob", len, MAX_ITEM_BLOB_BYTES)?;
            let blob = r.read_bytes_exact(len)?;
            validate_item_blob(blob)?;
            TradeNoticeAction::AddItem(Bytes::copy_from_slice(blob))
        } else {
            match read_action(frame.id, &mut r)? {
                TradeRequestAction::Request => TradeNoticeAction::Request,
                TradeRequestAction::Accept => TradeNoticeAction::Accept,
                TradeRequestAction::Reject => TradeNoticeAction::Reject,
                TradeRequestAction::RemoveItem(id) => TradeNoticeAction::RemoveItem(id),
                TradeRequestAction::State(state) => TradeNoticeAction::State(state),
                TradeRequestAction::AddItem(_) => {
                    return Err(ProtocolError::InvalidField("trade notice item"));
                }
            }
        };
        r.ensure_eof()?;
        Ok(Self {
            sender,
            destination,
            action,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        online_id(self.sender)?;
        online_id(self.destination)?;
        require(self.sender != self.destination, "trade peers")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.sender);
        w.write_i16_be(self.destination);
        let action = match &self.action {
            TradeNoticeAction::Request => TradeRequestAction::Request,
            TradeNoticeAction::Accept => TradeRequestAction::Accept,
            TradeNoticeAction::Reject => TradeRequestAction::Reject,
            TradeNoticeAction::AddItem(blob) => {
                validate_item_blob(blob)?;
                w.write_u32_be(blob.len() as u32);
                w.write_bytes(blob);
                return Ok(frame(TRADING_UI_ADD_ITEM, w));
            }
            TradeNoticeAction::RemoveItem(id) => TradeRequestAction::RemoveItem(*id),
            TradeNoticeAction::State(state) => TradeRequestAction::State(*state),
        };
        let id = write_action(action, &mut w)?;
        Ok(frame(id, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::InventoryItem;

    #[test]
    fn exact_trading_client_wire_layouts() {
        let actions = [
            (TradeRequestAction::Request, 0x0105, vec![]),
            (TradeRequestAction::Accept, 0x0106, vec![]),
            (TradeRequestAction::Reject, 0x0107, vec![]),
            (TradeRequestAction::AddItem(42), 0x0108, vec![0, 0, 0, 42]),
            (
                TradeRequestAction::RemoveItem(42),
                0x0109,
                vec![0, 0, 0, 42],
            ),
            (
                TradeRequestAction::State(TradeState::Closed),
                0x010a,
                vec![0],
            ),
            (
                TradeRequestAction::State(TradeState::Sealed),
                0x010a,
                vec![1],
            ),
            (
                TradeRequestAction::State(TradeState::Unsealed),
                0x010a,
                vec![2],
            ),
            (
                TradeRequestAction::State(TradeState::Finalized),
                0x010a,
                vec![3],
            ),
        ];
        for (action, opcode, tail) in actions {
            let packet = TradeRequest {
                sender_slot: 0,
                destination: 12,
                action,
            };
            let encoded = packet.encode().unwrap();
            let mut expected = vec![0, 0, 0, 12];
            expected.extend(tail);
            assert_eq!(encoded.id, PacketId(opcode));
            assert_eq!(&encoded.payload[..], expected.as_slice());
            assert_eq!(TradeRequest::decode(&encoded).unwrap(), packet);
            let mut malformed = expected;
            malformed.push(0);
            let malformed = GamePacketFrame {
                id: encoded.id,
                payload: malformed.into(),
            };
            assert!(TradeRequest::decode(&malformed).is_err());
        }
    }

    #[test]
    fn authoritative_add_uses_one_sized_item_and_online_sender() {
        let blob = InventoryItem::new(42, 4, Some(99)).to_raw_blob().unwrap();
        let packet = TradeNotice {
            sender: 3,
            destination: 12,
            action: TradeNoticeAction::AddItem(blob.clone()),
        };
        let encoded = packet.encode().unwrap();
        assert_eq!(&encoded.payload[..4], &[0, 3, 0, 12]);
        assert_eq!(&encoded.payload[4..8], &(blob.len() as u32).to_be_bytes());
        assert_eq!(&encoded.payload[8..], blob.as_ref());
        assert_eq!(TradeNotice::decode(&encoded).unwrap(), packet);
        assert!(TradeRequest::decode(&encoded).is_err());
    }

    #[test]
    fn rejects_unknown_state_and_invalid_slots_or_ids() {
        let frame = GamePacketFrame {
            id: TRADING_UI_UPDATE_STATE,
            payload: Bytes::from_static(&[0, 0, 0, 1, 4]),
        };
        assert!(TradeRequest::decode(&frame).is_err());
        for packet in [
            TradeRequest {
                sender_slot: 4,
                destination: 1,
                action: TradeRequestAction::Request,
            },
            TradeRequest {
                sender_slot: 0,
                destination: -1,
                action: TradeRequestAction::Request,
            },
            TradeRequest {
                sender_slot: 0,
                destination: 1,
                action: TradeRequestAction::AddItem(0),
            },
        ] {
            assert!(packet.encode().is_err());
        }
    }
}
