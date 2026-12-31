//! Build 42.23 residential safehouse packets (0x0117..=0x0120).
use super::*;
use std::collections::BTreeSet;

const MAX_NAMES: usize = 128;
const MAX_TEXT: usize = 128;

fn read_text(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    let value = r.read_pz_string_i16()?;
    validate_text(&value)?;
    Ok(value)
}

fn validate_text(value: &str) -> Result<(), ProtocolError> {
    require(
        !value.trim().is_empty() && value.len() <= MAX_TEXT && !value.chars().any(char::is_control),
        "safehouse text",
    )
}

fn write_text(w: &mut PacketWriter, value: &str) -> Result<(), ProtocolError> {
    validate_text(value)?;
    w.write_pz_string_i16(value)
}

fn read_names(r: &mut PacketReader<'_>) -> Result<Vec<String>, ProtocolError> {
    let count = usize::from(r.read_u16_be()?);
    require(count <= MAX_NAMES, "safehouse member count")?;
    let names = (0..count)
        .map(|_| read_text(r))
        .collect::<Result<Vec<_>, _>>()?;
    validate_names(&names)?;
    Ok(names)
}

fn validate_names(names: &[String]) -> Result<(), ProtocolError> {
    require(
        names.len() <= MAX_NAMES && names.iter().collect::<BTreeSet<_>>().len() == names.len(),
        "safehouse members",
    )
}

fn write_names(w: &mut PacketWriter, names: &[String]) -> Result<(), ProtocolError> {
    validate_names(names)?;
    w.write_u16_be(names.len() as u16);
    for value in names {
        write_text(w, value)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafehouseInvitePacket {
    pub safehouse_id: i32,
    pub username: String,
    pub owner: String,
}

impl SafehouseInvitePacket {
    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        Ok(Self {
            safehouse_id: r.read_i32_be()?,
            username: read_text(r)?,
            owner: read_text(r)?,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        w.write_i32_be(self.safehouse_id);
        write_text(w, &self.username)?;
        write_text(w, &self.owner)
    }
}

impl PacketDecode for SafehouseInvitePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self::read(&mut r)?;
        r.ensure_eof()?;
        Ok(packet)
    }
}

impl PacketEncode for SafehouseInvitePacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.write(&mut w)?;
        Ok(frame(packet_id::SAFEHOUSE_INVITE, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafehouseAcceptPacket {
    pub invite: SafehouseInvitePacket,
    pub accepted: bool,
}

impl PacketDecode for SafehouseAcceptPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let invite = SafehouseInvitePacket::read(&mut r)?;
        let accepted = r.read_bool()?;
        r.ensure_eof()?;
        Ok(Self { invite, accepted })
    }
}

impl PacketEncode for SafehouseAcceptPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.invite.write(&mut w)?;
        w.write_bool(self.accepted);
        Ok(frame(packet_id::SAFEHOUSE_ACCEPT, w))
    }
}

macro_rules! id_text_packet {
    ($name:ident, $opcode:ident, $field:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name {
            pub safehouse_id: i32,
            pub $field: String,
        }

        impl PacketDecode for $name {
            fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
                let mut r = PacketReader::new(payload);
                let safehouse_id = r.read_i32_be()?;
                let $field = read_text(&mut r)?;
                r.ensure_eof()?;
                Ok(Self {
                    safehouse_id,
                    $field,
                })
            }
        }

        impl PacketEncode for $name {
            fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
                let mut w = PacketWriter::new();
                w.write_i32_be(self.safehouse_id);
                write_text(&mut w, &self.$field)?;
                Ok(frame(packet_id::$opcode, w))
            }
        }
    };
}

id_text_packet!(
    SafehouseChangeMemberPacket,
    SAFEHOUSE_CHANGE_MEMBER,
    username
);
id_text_packet!(SafehouseChangeOwnerPacket, SAFEHOUSE_CHANGE_OWNER, username);
id_text_packet!(SafehouseChangeTitlePacket, SAFEHOUSE_CHANGE_TITLE, title);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafehouseChangeRespawnPacket {
    pub safehouse_id: i32,
    pub username: String,
    pub enabled: bool,
}

impl PacketDecode for SafehouseChangeRespawnPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            safehouse_id: r.read_i32_be()?,
            username: read_text(&mut r)?,
            enabled: r.read_bool()?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }
}

impl PacketEncode for SafehouseChangeRespawnPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_i32_be(self.safehouse_id);
        write_text(&mut w, &self.username)?;
        w.write_bool(self.enabled);
        Ok(frame(packet_id::SAFEHOUSE_CHANGE_RESPAWN, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SafehouseReleasePacket {
    pub safehouse_id: i32,
}

impl PacketDecode for SafehouseReleasePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let safehouse_id = r.read_i32_be()?;
        r.ensure_eof()?;
        Ok(Self { safehouse_id })
    }
}

impl PacketEncode for SafehouseReleasePacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_i32_be(self.safehouse_id);
        Ok(frame(packet_id::SAFEHOUSE_RELEASE, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SafehouseClaimPacket {
    pub player_ref: i16,
    pub title: String,
    pub position: [f32; 3],
}

impl PacketDecode for SafehouseClaimPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player_ref = r.read_i16_be()?;
        require((0..4).contains(&player_ref), "safehouse player slot")?;
        let title = read_text(&mut r)?;
        let position = read_xyz(&mut r)?;
        r.ensure_eof()?;
        Ok(Self {
            player_ref,
            title,
            position,
        })
    }
}

impl PacketEncode for SafehouseClaimPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require((0..4).contains(&self.player_ref), "safehouse player slot")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_ref);
        write_text(&mut w, &self.title)?;
        write_xyz(&mut w, self.position)?;
        Ok(frame(packet_id::SAFEHOUSE_CLAIM, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafehouseSyncPacket {
    pub title: String,
    pub owner: String,
    pub members: Vec<String>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub hit_points: i32,
    pub respawn_members: Vec<String>,
}

impl SafehouseSyncPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.w > 0
                && self.h > 0
                && self.x.checked_add(self.w).is_some()
                && self.y.checked_add(self.h).is_some()
                && self.w.checked_mul(self.h).is_some()
                && self.hit_points >= 0
                && !self.members.contains(&self.owner)
                && self
                    .respawn_members
                    .iter()
                    .all(|member| member == &self.owner || self.members.contains(member)),
            "safehouse sync",
        )
    }
}

impl PacketDecode for SafehouseSyncPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let value = Self {
            title: read_text(&mut r)?,
            owner: read_text(&mut r)?,
            members: read_names(&mut r)?,
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            w: r.read_i32_be()?,
            h: r.read_i32_be()?,
            hit_points: r.read_i32_be()?,
            respawn_members: read_names(&mut r)?,
        };
        r.ensure_eof()?;
        value.validate()?;
        Ok(value)
    }
}

impl PacketEncode for SafehouseSyncPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        write_text(&mut w, &self.title)?;
        write_text(&mut w, &self.owner)?;
        write_names(&mut w, &self.members)?;
        for value in [self.x, self.y, self.w, self.h, self.hit_points] {
            w.write_i32_be(value);
        }
        write_names(&mut w, &self.respawn_members)?;
        Ok(frame(packet_id::SAFEHOUSE_SYNC, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_and_accept_follow_build42_fields() {
        let packet = SafehouseInvitePacket {
            safehouse_id: 7,
            username: "B".into(),
            owner: "A".into(),
        };
        let invite = packet.encode().unwrap();
        assert_eq!(invite.id.0, 0x0117);
        assert_eq!(&invite.payload[..], &[0, 0, 0, 7, 0, 1, b'B', 0, 1, b'A']);
        let accept = SafehouseAcceptPacket {
            invite: packet,
            accepted: true,
        };
        let wire = accept.encode().unwrap();
        assert_eq!(wire.id.0, 0x0118);
        assert_eq!(
            SafehouseAcceptPacket::decode(&wire.payload).unwrap(),
            accept
        );
        assert!(SafehouseAcceptPacket::decode(&wire.payload[..wire.payload.len() - 1]).is_err());
    }

    #[test]
    fn claim_uses_connection_slot_and_float_position() {
        let packet = SafehouseClaimPacket {
            player_ref: 0,
            title: "Home".into(),
            position: [100.0, 90.0, 0.0],
        };
        let wire = packet.encode().unwrap();
        assert_eq!(wire.id.0, 0x011e);
        assert_eq!(wire.payload.len(), 20);
        assert_eq!(SafehouseClaimPacket::decode(&wire.payload).unwrap(), packet);
        assert!(
            SafehouseClaimPacket {
                player_ref: 4,
                ..packet
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn sync_roundtrips_and_rejects_duplicate_members_and_trailing_data() {
        let packet = SafehouseSyncPacket {
            title: "Home".into(),
            owner: "Alice".into(),
            members: vec!["Bob".into()],
            x: 98,
            y: 198,
            w: 12,
            h: 12,
            hit_points: 3,
            respawn_members: vec!["Bob".into()],
        };
        let wire = packet.encode().unwrap();
        assert_eq!(wire.id.0, 0x0120);
        assert_eq!(SafehouseSyncPacket::decode(&wire.payload).unwrap(), packet);
        let mut trailing = wire.payload.to_vec();
        trailing.push(0);
        assert!(SafehouseSyncPacket::decode(&trailing).is_err());
        assert!(
            SafehouseSyncPacket {
                members: vec!["Bob".into(), "Bob".into()],
                ..packet
            }
            .encode()
            .is_err()
        );
    }
}
