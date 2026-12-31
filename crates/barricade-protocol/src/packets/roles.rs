//! Role records and the bounded administrator request formats used by build 42.23.

use barricade_core::OnlineId;

use super::{PacketDecode, frame, packet_id, read_xyz, require, write_xyz};
use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

/// Stock `Capability.values()` contains ordinals 0 through 97. Wire IDs are
/// independent of our server's permission policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapabilityId(u8);

impl CapabilityId {
    pub const LOGIN: Self = Self(1);
    pub const TELEPORT_COORDS: Self = Self(10);
    pub const MEDICAL: Self = Self(24);
    pub const ADD_ITEM: Self = Self(33);
    pub const HORDE: Self = Self(38);
    pub const VEHICLES: Self = Self(83);
    pub const CLIMATE: Self = Self(78);

    pub const TELEPORT_TO_PLAYER: Self = Self(9);
    pub const TELEPORT_OTHER: Self = Self(30);
    pub const KICK_USER: Self = Self(40);
    pub const BAN_UNBAN_USER: Self = Self(47);
    pub const MANIPULATE_WHITELIST: Self = Self(49);
    pub const CHANGE_ACCESS_LEVEL: Self = Self(50);
    pub const MODIFY_NETWORK_USERS: Self = Self(70);
    const COUNT: usize = 98;
    pub fn all() -> Vec<Self> {
        (0..Self::COUNT).map(|id| Self(id as u8)).collect()
    }

    fn from_ordinal(value: u8) -> Result<Self, ProtocolError> {
        require(usize::from(value) < Self::COUNT, "capability ordinal")?;
        Ok(Self(value))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WireRole {
    pub name: String,
    pub description: String,
    pub color: [f32; 4],
    pub position: i32,
    pub capabilities: Vec<CapabilityId>,
    pub read_only: bool,
}

impl WireRole {
    #[must_use]
    pub fn user() -> Self {
        Self {
            name: "user".into(),
            description: "Have no capabilities.".into(),
            color: [0.9, 0.9, 0.9, 1.0],
            position: 2000,
            capabilities: vec![CapabilityId::LOGIN],
            read_only: true,
        }
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            !self.name.is_empty()
                && self.name.encode_utf16().count() <= 64
                && self.description.encode_utf16().count() <= 512,
            "role strings",
        )?;
        require(
            self.color
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            "role color",
        )?;
        require(
            self.capabilities.len() <= CapabilityId::COUNT,
            "role capabilities",
        )?;
        let mut seen = [false; CapabilityId::COUNT];
        for cap in &self.capabilities {
            let slot = seen
                .get_mut(usize::from(cap.0))
                .ok_or(ProtocolError::InvalidField("capability ordinal"))?;
            let previous = std::mem::replace(slot, true);
            require(!previous, "duplicate role capability")?;
        }
        Ok(())
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        w.write_pz_string_i16(&self.name)?;
        w.write_pz_string_i16(&self.description)?;
        for component in self.color {
            w.write_f32_be(component);
        }
        w.write_i32_be(self.position);
        w.write_u8(self.capabilities.len() as u8);
        for cap in &self.capabilities {
            w.write_u8(cap.0);
        }
        w.write_bool(self.read_only);
        Ok(())
    }

    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string_limited(64 * 3)?;
        let description = r.read_string_limited(512 * 3)?;
        let color = [
            r.read_f32_be()?,
            r.read_f32_be()?,
            r.read_f32_be()?,
            r.read_f32_be()?,
        ];
        let position = r.read_i32_be()?;
        let n = usize::from(r.read_u8()?);
        require(n <= CapabilityId::COUNT, "role capabilities")?;
        let mut capabilities = Vec::with_capacity(n);
        for _ in 0..n {
            capabilities.push(CapabilityId::from_ordinal(r.read_u8()?)?);
        }
        let role = Self {
            name,
            description,
            color,
            position,
            capabilities,
            read_only: r.read_bool()?,
        };
        role.validate()?;
        Ok(role)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerRolePacket {
    pub online_id: OnlineId,
    pub role: WireRole,
}

impl PlayerRolePacket {
    // At most three UTF-8 bytes per UTF-16 code unit. Includes the two string lengths.
    pub(crate) const MAX_BYTES: usize =
        2 + 4 + (64 + 512) * 3 + 16 + 4 + 1 + CapabilityId::COUNT + 1;

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "role player")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.online_id.0);
        self.role.write(&mut w)?;
        Ok(frame(packet_id::PLAYER_ROLE, w))
    }
}

impl PacketDecode for PlayerRolePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require(online_id.0 >= 0, "role player")?;
        let role = WireRole::read(&mut r)?;
        r.ensure_eof()?;
        Ok(Self { online_id, role })
    }
}

/// Stock ReceiveCommand carries one string including the leading slash.
/// Don't derive Debug: unimplemented commands can carry credentials.
pub struct ReceiveCommandPacket(pub String);

impl PacketDecode for ReceiveCommandPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let command = r.read_string_limited(512)?;
        require(
            command.starts_with('/') && !command.chars().any(char::is_control),
            "slash command",
        )?;
        r.ensure_eof()?;
        Ok(Self(command))
    }
}

// These are the only administrative action records we accept. Never interpret
// a missing/unknown operation as the first variant.
pub enum AdminUserAction {
    SetRole { target: String, role: String },
    Kick { target: String, reason: String },
    Ban { target: String, reason: String },
    Unban { target: String },
    Bring { target: String },
    GoTo { target: String },
}

impl AdminUserAction {
    pub fn decode(id: PacketId, payload: &[u8]) -> Result<Self, ProtocolError> {
        use packet_id::{
            BAN_UNBAN_USER_ACTION, NETWORK_USER_ACTION, TELEPORT_TO_HIM_USER_ACTION,
            TELEPORT_USER_ACTION,
        };
        let mut r = PacketReader::new(payload);
        let op = r.read_u8()?;
        let target = r.read_string_limited(64)?;
        let arg = r.read_string_limited(256)?;
        r.ensure_eof()?;
        require(
            !target.is_empty()
                && target.trim() == target
                && !target.chars().any(char::is_control)
                && !arg.chars().any(char::is_control),
            "administrative action text",
        )?;
        Ok(match (id, op) {
            (NETWORK_USER_ACTION, 5) => Self::SetRole { target, role: arg },
            (BAN_UNBAN_USER_ACTION, 0) => Self::Kick {
                target,
                reason: arg,
            },
            (BAN_UNBAN_USER_ACTION, 1) => Self::Ban {
                target,
                reason: arg,
            },
            (BAN_UNBAN_USER_ACTION, 2) if arg.is_empty() => Self::Unban { target },
            (TELEPORT_USER_ACTION, 0) if arg.is_empty() => Self::Bring { target },
            (TELEPORT_TO_HIM_USER_ACTION, 0) if arg.is_empty() => Self::GoTo { target },
            _ => {
                return Err(ProtocolError::InvalidField(
                    "unsupported administrative operation",
                ));
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeleportPacket {
    pub online_id: OnlineId,
    pub position: [f32; 3],
}

impl TeleportPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "teleport player")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.online_id.0);
        write_xyz(&mut w, self.position)?;
        Ok(frame(packet_id::TELEPORT, w))
    }
}

impl PacketDecode for TeleportPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require(online_id.0 >= 0, "teleport player")?;
        let position = read_xyz(&mut r)?;
        r.ensure_eof()?;
        Ok(Self {
            online_id,
            position,
        })
    }
}

/// Stock 42.23 Cheats: connection-player i16 followed by count:i32 and u8 ordinals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerCheatsPacket {
    pub player: i16,
    pub flags: Vec<u8>,
}
impl PacketDecode for PlayerCheatsPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player = r.read_i16_be()?;
        let n = r.read_u32_be()? as usize;
        require((0..1024).contains(&player) && n <= 25, "cheat packet count")?;
        let flags = r.read_bytes_exact(n)?.to_vec();
        r.ensure_eof()?;
        let v = Self { player, flags };
        v.validate()?;
        Ok(v)
    }
}
impl super::PacketEncode for PlayerCheatsPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player);
        w.write_u32_be(self.flags.len() as u32);
        w.write_bytes(&self.flags);
        Ok(frame(packet_id::CHEATS, w))
    }
}
impl PlayerCheatsPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..1024).contains(&self.player) && self.flags.len() <= 25,
            "cheat player",
        )?;
        let mut seen = std::collections::BTreeSet::new();
        require(
            self.flags
                .iter()
                .all(|flag| *flag < 25 && seen.insert(*flag)),
            "cheat flags",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cheats_packet_stock_sized_ordinals() {
        use crate::packets::PacketEncode;
        let v = PlayerCheatsPacket {
            player: 3,
            flags: vec![0, 1, 15],
        };
        let bytes = b"\0\x03\0\0\0\x03\0\x01\x0f";
        assert_eq!(PlayerCheatsPacket::decode(bytes).unwrap(), v);
        assert_eq!(v.encode().unwrap().payload.as_ref(), bytes);
        for n in 0..bytes.len() {
            assert!(PlayerCheatsPacket::decode(&bytes[..n]).is_err());
        }
        assert!(PlayerCheatsPacket::decode(b"\0\x03\0\0\0\x02\0\0").is_err());
    }

    #[test]
    fn stock_user_fixture_and_role_decoder_are_strict() {
        // Independent, literal 54-byte user record including its OnlinePlayer ID.
        const GOLDEN: &[u8] = b"\x00\x07\x00\x04user\x00\x15Have no capabilities.\x3f\x66\x66\x66\x3f\x66\x66\x66\x3f\x66\x66\x66\x3f\x80\x00\x00\x00\x00\x07\xd0\x01\x01\x01";
        let mut p = PlayerRolePacket {
            online_id: OnlineId(7),
            role: WireRole::user(),
        };
        assert_eq!(GOLDEN.len(), 54);
        assert_eq!(p.encode().unwrap().payload.as_ref(), GOLDEN);
        assert_eq!(PlayerRolePacket::decode(GOLDEN).unwrap(), p);
        for n in 0..GOLDEN.len() {
            assert!(PlayerRolePacket::decode(&GOLDEN[..n]).is_err());
        }
        for (index, value) in [(51, 99), (52, 98), (53, 2)] {
            let mut bad = GOLDEN.to_vec();
            bad[index] = value;
            assert!(PlayerRolePacket::decode(&bad).is_err());
        }
        p.role.name = "moderator".into();
        p.role.capabilities.push(CapabilityId::KICK_USER);
        assert_eq!(
            PlayerRolePacket::decode(&p.encode().unwrap().payload).unwrap(),
            p
        );
        p.role.capabilities.push(CapabilityId::KICK_USER);
        assert!(p.encode().is_err());
    }

    #[test]
    fn action_ordinals_and_trailing_data_are_not_coerced() {
        use packet_id::{BAN_UNBAN_USER_ACTION, NETWORK_USER_ACTION, TELEPORT_USER_ACTION};
        let body = b"\0\0\x03amy\0\0";
        assert!(
            matches!(AdminUserAction::decode(BAN_UNBAN_USER_ACTION, body), Ok(AdminUserAction::Kick { target, .. }) if target == "amy")
        );
        assert!(matches!(
            AdminUserAction::decode(TELEPORT_USER_ACTION, body),
            Ok(AdminUserAction::Bring { .. })
        ));
        assert!(AdminUserAction::decode(NETWORK_USER_ACTION, body).is_err());
        let mut bad = body.to_vec();
        bad[0] = 8;
        assert!(AdminUserAction::decode(BAN_UNBAN_USER_ACTION, &bad).is_err());
        assert!(
            AdminUserAction::decode(BAN_UNBAN_USER_ACTION, &[body.as_slice(), &[1]].concat())
                .is_err()
        );
    }
}
