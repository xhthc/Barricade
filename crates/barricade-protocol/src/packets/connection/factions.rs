//! Build 42.23 faction packets (0x00F5..0x00FE).

use std::collections::BTreeSet;

use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

pub const MAX_FACTION_MEMBERS: usize = 256;
const MAX_NAME_BYTES: usize = 128;
const MAX_REQUEST_BYTES: usize = 512;

fn title(value: &str) -> Result<(), ProtocolError> {
    require(
        (3..=15).contains(&value.encode_utf16().count()),
        "faction title",
    )
}

fn username(value: &str) -> Result<(), ProtocolError> {
    require(
        !value.is_empty() && value.len() <= MAX_NAME_BYTES,
        "faction username",
    )
}

fn read_title(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    let value = r.read_string_limited(MAX_NAME_BYTES)?;
    title(&value)?;
    Ok(value)
}

fn read_username(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    let value = r.read_string_limited(MAX_NAME_BYTES)?;
    username(&value)?;
    Ok(value)
}

fn write_title(w: &mut PacketWriter, value: &str) -> Result<(), ProtocolError> {
    title(value)?;
    w.write_pz_string_i16(value)
}

fn write_username(w: &mut PacketWriter, value: &str) -> Result<(), ProtocolError> {
    username(value)?;
    w.write_pz_string_i16(value)
}

fn request_reader(payload: &[u8]) -> Result<PacketReader<'_>, ProtocolError> {
    check_limit("faction request", payload.len(), MAX_REQUEST_BYTES)?;
    Ok(PacketReader::new(payload))
}

/// Optional faction tag on the wire is a flag, UTF-8 string and packed ABGR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionTag {
    pub text: String,
    pub abgr: u32,
}

impl FactionTag {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (1..=4).contains(&self.text.encode_utf16().count()),
            "faction tag",
        )
    }

    fn read_optional(r: &mut PacketReader<'_>) -> Result<Option<Self>, ProtocolError> {
        if !r.read_bool()? {
            return Ok(None);
        }
        let tag = Self {
            text: r.read_string_limited(16)?,
            abgr: r.read_u32_be()?,
        };
        tag.validate()?;
        Ok(Some(tag))
    }

    fn write_optional(tag: Option<&Self>, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        w.write_bool(tag.is_some());
        if let Some(tag) = tag {
            tag.validate()?;
            w.write_pz_string_i16(&tag.text)?;
            w.write_u32_be(tag.abgr);
        }
        Ok(())
    }
}

/// 0x00F5, FID + Invite, in either direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionInvitePacket {
    pub faction: String,
    pub host: String,
    pub invited: String,
}

impl FactionInvitePacket {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        Ok(Self {
            faction: read_title(r)?,
            host: read_username(r)?,
            invited: read_username(r)?,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        write_title(w, &self.faction)?;
        write_username(w, &self.host)?;
        write_username(w, &self.invited)
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self::read(&mut r)?;
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.write(&mut w)?;
        Ok(frame(packet_id::FACTION_INVITE, w))
    }
}

/// 0x00F6, invitation followed by a response boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionAcceptPacket {
    pub invite: FactionInvitePacket,
    pub accepted: bool,
}

impl FactionAcceptPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            invite: FactionInvitePacket::read(&mut r)?,
            accepted: r.read_bool()?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.invite.write(&mut w)?;
        w.write_bool(self.accepted);
        Ok(frame(packet_id::FACTION_ACCEPT, w))
    }
}

/// 0x00F7 remove member or 0x00F8 change owner, FID followed by username.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionPlayerPacket {
    pub faction: String,
    pub username: String,
}

impl FactionPlayerPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            faction: read_title(&mut r)?,
            username: read_username(&mut r)?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }
}

/// 0x00F9, FID followed by a required tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionChangeTagPacket {
    pub faction: String,
    pub tag: FactionTag,
}

impl FactionChangeTagPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let faction = read_title(&mut r)?;
        let tag = FactionTag::read_optional(&mut r)?
            .ok_or(ProtocolError::InvalidField("missing faction tag"))?;
        r.ensure_eof()?;
        Ok(Self { faction, tag })
    }
}

/// 0x00FA, old FID and new title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionChangeTitlePacket {
    pub faction: String,
    pub new_title: String,
}

impl FactionChangeTitlePacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            faction: read_title(&mut r)?,
            new_title: read_title(&mut r)?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        write_title(&mut w, &self.faction)?;
        write_title(&mut w, &self.new_title)?;
        Ok(frame(packet_id::FACTION_CHANGE_TITLE, w))
    }
}

/// 0x00FB, FID only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionDisbandPacket {
    pub faction: String,
}

impl FactionDisbandPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            faction: read_title(&mut r)?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        write_title(&mut w, &self.faction)?;
        Ok(frame(packet_id::FACTION_DISBAND, w))
    }
}

/// 0x00FC, title followed by the founder's username.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionCreatePacket {
    pub title: String,
    pub username: String,
}

impl FactionCreatePacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            title: read_title(&mut r)?,
            username: read_username(&mut r)?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }
}

/// 0x00FD, Group (owner stored separately from members) followed by optional Tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionSyncPacket {
    pub title: String,
    pub owner: String,
    pub members: Vec<String>,
    pub tag: Option<FactionTag>,
}

impl FactionSyncPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        title(&self.title)?;
        username(&self.owner)?;
        check_limit("faction members", self.members.len(), MAX_FACTION_MEMBERS)?;
        let mut names = BTreeSet::from([self.owner.to_ascii_lowercase()]);
        for member in &self.members {
            username(member)?;
            require(
                names.insert(member.to_ascii_lowercase()),
                "duplicate faction member",
            )?;
        }
        Ok(())
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("faction sync", payload.len(), 65536)?;
        let mut r = PacketReader::new(payload);
        let title = read_title(&mut r)?;
        let owner = read_username(&mut r)?;
        let count = usize::from(r.read_u16_be()?);
        check_limit("faction members", count, MAX_FACTION_MEMBERS)?;
        let mut members = Vec::with_capacity(count);
        for _ in 0..count {
            members.push(read_username(&mut r)?);
        }
        let tag = FactionTag::read_optional(&mut r)?;
        r.ensure_eof()?;
        let packet = Self {
            title,
            owner,
            members,
            tag,
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        write_title(&mut w, &self.title)?;
        write_username(&mut w, &self.owner)?;
        w.write_u16_be(self.members.len() as u16);
        for member in &self.members {
            write_username(&mut w, member)?;
        }
        FactionTag::write_optional(self.tag.as_ref(), &mut w)?;
        Ok(frame(packet_id::FACTION_SYNC, w))
    }
}

/// 0x00FE, CP player slot on C->S or online ID on S->C, followed by two flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactionStatsPacket {
    pub player_id: i16,
    pub show_tag: bool,
    pub faction_pvp: bool,
}

impl FactionStatsPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = request_reader(payload)?;
        let packet = Self {
            player_id: r.read_i16_be()?,
            show_tag: r.read_bool()?,
            faction_pvp: r.read_bool()?,
        };
        require(packet.player_id >= 0, "faction stats player")?;
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "faction stats player")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        w.write_bool(self.show_tag);
        w.write_bool(self.faction_pvp);
        Ok(frame(packet_id::FACTION_STATS, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PacketId;

    #[test]
    fn exact_faction_packet_layouts() {
        let invite = FactionInvitePacket {
            faction: "Fox".into(),
            host: "alice".into(),
            invited: "bob".into(),
        };
        let request = invite.encode().unwrap();
        assert_eq!(request.id, PacketId(0xf5));
        assert_eq!(
            request.payload.as_ref(),
            b"\x00\x03Fox\x00\x05alice\x00\x03bob"
        );
        assert_eq!(
            FactionInvitePacket::decode(&request.payload).unwrap(),
            invite
        );
        let accept = FactionAcceptPacket {
            invite,
            accepted: false,
        };
        let response = accept.encode().unwrap();
        assert_eq!(response.id, PacketId(0xf6));
        assert_eq!(
            response.payload.as_ref(),
            b"\x00\x03Fox\x00\x05alice\x00\x03bob\x00"
        );
        assert_eq!(
            FactionAcceptPacket::decode(&response.payload).unwrap(),
            accept
        );
        let sync = FactionSyncPacket {
            title: "Fox".into(),
            owner: "alice".into(),
            members: vec!["bob".into()],
            tag: Some(FactionTag {
                text: "FX".into(),
                abgr: 0xff030201,
            }),
        };
        let response = sync.encode().unwrap();
        assert_eq!(response.id, PacketId(0xfd));
        assert_eq!(
            response.payload.as_ref(),
            b"\x00\x03Fox\x00\x05alice\x00\x01\x00\x03bob\x01\x00\x02FX\xff\x03\x02\x01"
        );
        assert_eq!(FactionSyncPacket::decode(&response.payload).unwrap(), sync);
        for n in 0..response.payload.len() {
            assert!(FactionSyncPacket::decode(&response.payload[..n]).is_err());
        }
        let stats = FactionStatsPacket {
            player_id: 7,
            show_tag: true,
            faction_pvp: false,
        };
        let frame = stats.encode().unwrap();
        assert_eq!(frame.id, PacketId(0xfe));
        assert_eq!(frame.payload.as_ref(), &[0, 7, 1, 0]);
        assert_eq!(FactionStatsPacket::decode(&frame.payload).unwrap(), stats);
        assert!(FactionStatsPacket::decode(&[0, 7, 1, 2]).is_err());
    }

    #[test]
    fn remaining_faction_codecs_and_limits() {
        let member = FactionPlayerPacket {
            faction: "Fox".into(),
            username: "bob".into(),
        };
        // Both remove-member and change-owner use the same inbound FID + username.
        let player_body = b"\x00\x03Fox\x00\x03bob";
        assert_eq!(FactionPlayerPacket::decode(player_body).unwrap(), member);
        for n in 0..player_body.len() {
            assert!(FactionPlayerPacket::decode(&player_body[..n]).is_err());
        }
        let change_tag = FactionChangeTagPacket {
            faction: "Fox".into(),
            tag: FactionTag {
                text: "FX".into(),
                abgr: 0xffabcdef,
            },
        };
        assert_eq!(
            FactionChangeTagPacket::decode(b"\x00\x03Fox\x01\x00\x02FX\xff\xab\xcd\xef").unwrap(),
            change_tag
        );
        assert!(FactionChangeTagPacket::decode(b"\x00\x03Fox\x00").is_err());
        let title = FactionChangeTitlePacket {
            faction: "Fox".into(),
            new_title: "Foxes".into(),
        };
        assert_eq!(
            FactionChangeTitlePacket::decode(&title.encode().unwrap().payload).unwrap(),
            title
        );
        let disband = FactionDisbandPacket {
            faction: "Fox".into(),
        };
        assert_eq!(
            FactionDisbandPacket::decode(&disband.encode().unwrap().payload).unwrap(),
            disband
        );
        let create = FactionCreatePacket {
            title: "Fox".into(),
            username: "alice".into(),
        };
        assert_eq!(
            FactionCreatePacket::decode(b"\x00\x03Fox\x00\x05alice").unwrap(),
            create
        );
        assert!(FactionCreatePacket::decode(b"\x00\x01X\x00\x05alice").is_err());
        assert!(
            FactionSyncPacket {
                title: "Fox".into(),
                owner: "alice".into(),
                members: vec!["Alice".into()],
                tag: None,
            }
            .encode()
            .is_err()
        );
        let mut trailing = disband.encode().unwrap().payload.to_vec();
        trailing.push(0);
        assert!(FactionDisbandPacket::decode(&trailing).is_err());
    }
}
