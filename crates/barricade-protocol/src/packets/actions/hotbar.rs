//! 42.23 GameCharacterAttachedItem.write uses different payloads for owner requests and observers.
use super::{ContainerId, MAX_ITEM_BLOB_BYTES, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

/// C2S: MovingObject(player), location, ContainerID and item ID (-1 for detach).
#[derive(Debug, PartialEq, Eq)]
pub struct HotbarSyncRequest {
    pub player_id: i16,
    pub location: String,
    pub container: ContainerId,
    pub item_id: i32,
}

impl HotbarSyncRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_u8()? == 2, "hotbar player type")?;
        let player_id = r.read_i16_be()?;
        let location = r.read_string_limited(128)?;
        let container = ContainerId::read(&mut r)?;
        let item_id = r.read_i32_be()?;
        r.ensure_eof()?;
        require(
            player_id >= 0
                && !location.is_empty()
                && match container {
                    ContainerId::Undefined => item_id == -1,
                    _ => item_id > 0,
                },
            "hotbar attachment",
        )?;
        Ok(Self {
            player_id,
            location,
            container,
            item_id,
        })
    }
}

/// S2C: presence flag and InventoryItem.saveWithSize, never the owner's container reference.
pub fn attached_item_frame(
    player_id: i16,
    location: &str,
    item_blob: Option<&[u8]>,
) -> Result<GamePacketFrame, ProtocolError> {
    require(
        player_id >= 0 && !location.is_empty() && location.len() <= 128,
        "hotbar attachment",
    )?;
    let mut w = PacketWriter::new();
    w.write_u8(2);
    w.write_i16_be(player_id);
    w.write_pz_string_i16(location)?;
    w.write_bool(item_blob.is_some());
    if let Some(blob) = item_blob {
        require(
            (8..=MAX_ITEM_BLOB_BYTES).contains(&blob.len()),
            "hotbar item blob",
        )?;
        w.write_u32_be(blob.len() as u32);
        w.write_bytes(blob);
    }
    Ok(frame(packet_id::GAME_CHARACTER_ATTACHED_ITEM, w))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attach_lua_constructor_and_nested_slot_definition_match_stock_tags() {
        use super::super::{NetTimedActionPacket, TimedAction};
        // NetTimedAction.set stores only new() formal args; slotDef is an ordinary
        // nested Kahlua table (tag 3 outside, tags 0/2 for its strings/tables).
        let buf = [
            &b"\x05\x01\0\0\0\x12ISAttachItemHotbar\0\0\0\0\0\x05"[..],
            b"\x01\0\x09character\x08\0\x07\0",
            b"\x01\0\x04item\x06\x07\0\0\0\0\0\x2a",
            b"\x01\0\x04slot\x01\0\x12Big Weapon On Back",
            b"\x01\0\x09slotIndex\x02\x3f\xf0\0\0\0\0\0\0",
            b"\x01\0\x07slotDef\x03\0\0\0\x02",
            b"\0\0\x04type\0\0\x04Back",
            b"\0\0\x0battachments\x02\0\0\0\x01\0\0\x09BigWeapon\0\0\x12Big Weapon On Back",
        ]
        .concat();
        let packet = NetTimedActionPacket::decode(&buf).unwrap();
        assert!(matches!(
            packet.action,
            TimedAction::AttachHotbar {
                slot_index: 1,
                item_id: 42,
                character_id: 7,
                ..
            }
        ));
        assert_eq!(&packet.encode().unwrap().payload[..], buf);
        for n in 0..buf.len() {
            assert!(NetTimedActionPacket::decode(&buf[..n]).is_err());
        }
    }

    #[test]
    fn player_attachment_uses_two_distinct_payloads() {
        let c2s = b"\x02\0\x07\0\x12Big Weapon On Back\x07\0\0\0\0\0\x2a";
        let attach = HotbarSyncRequest::decode(c2s).unwrap();
        assert_eq!(
            (attach.player_id, attach.container, attach.item_id),
            (7, ContainerId::PlayerInventory(0), 42)
        );
        for n in 0..c2s.len() {
            assert!(HotbarSyncRequest::decode(&c2s[..n]).is_err());
        }
        let clear = b"\x02\0\x07\0\x12Big Weapon On Back\0\xff\xff\xff\xff";
        assert_eq!(HotbarSyncRequest::decode(clear).unwrap().item_id, -1);
        let empty = attached_item_frame(7, "Big Weapon On Back", None).unwrap();
        assert_eq!(&empty.payload[..], b"\x02\0\x07\0\x12Big Weapon On Back\0");
        let blob = b"\0\x01\xff\0\0\0\x2a\0";
        let filled = attached_item_frame(7, "Big Weapon On Back", Some(blob)).unwrap();
        assert_eq!(
            &filled.payload[23..],
            b"\x01\0\0\0\x08\0\x01\xff\0\0\0\x2a\0"
        );
    }
}
