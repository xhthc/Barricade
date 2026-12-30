//! Stock 42.23.0, non-Steam. Decoders receive the body after the wire header.

mod bootstrap;
mod chat;
mod chunks;
mod doors;
mod ids;
mod item_codec;
mod items;
mod lifecycle;
mod login;
mod movement;
mod player_sync;
mod spawn;
mod transfer;
mod znet;
mod zombies;

pub use crate::frame::ZNET_CLIENT_HELLO;
pub use bootstrap::*;
pub use chat::*;
pub use chunks::*;
pub use doors::*;
pub use ids::packet_id;
pub use item_codec::*;
pub use items::*;
pub use lifecycle::*;
pub use login::*;
pub use movement::*;
pub use player_sync::*;
pub use spawn::*;
pub use transfer::*;
pub use znet::*;
pub use zombies::*;

use barricade_core::{MAX_Z_LEVEL, MIN_Z_LEVEL};

use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

/// Decode the payload after the caller has selected a packet type and direction.
pub trait PacketDecode: Sized {
    /// # Errors
    /// Returns an error for malformed fields, exceeded budgets, truncation or trailing bytes.
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError>;
}

/// Encode a packet whose type determines its application opcode.
pub trait PacketEncode {
    /// # Errors
    /// Returns an error if a field or the whole packet exceeds its wire limits.
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError>;
}

// Position and saved character heights can be fractional, unlike WorldPos floors.
fn validate_xyz([x, y, z]: [f32; 3]) -> Result<(), ProtocolError> {
    require(
        x.is_finite()
            && y.is_finite()
            && (f32::from(MIN_Z_LEVEL)..f32::from(MAX_Z_LEVEL) + 1.0).contains(&z),
        "world position",
    )
}

fn read_xyz(r: &mut PacketReader<'_>) -> Result<[f32; 3], ProtocolError> {
    let xyz = [r.read_f32_be()?, r.read_f32_be()?, r.read_f32_be()?];
    validate_xyz(xyz)?;
    Ok(xyz)
}

fn write_xyz(w: &mut PacketWriter, xyz: [f32; 3]) -> Result<(), ProtocolError> {
    validate_xyz(xyz)?;
    for v in xyz {
        w.write_f32_be(v);
    }
    Ok(())
}

fn frame(id: PacketId, body: PacketWriter) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: body.finish(),
    }
}

fn require(valid: bool, field: &'static str) -> Result<(), ProtocolError> {
    if valid {
        Ok(())
    } else {
        Err(ProtocolError::InvalidField(field))
    }
}
