//! Stock 42.23.0, non-Steam. Decoders receive the body after the wire header.

#[path = "packets/item_codec/alarm.rs"]
mod alarm;
pub use alarm::AlarmClockState;
mod auth;
#[path = "packets/connection/bootstrap.rs"]
mod bootstrap;
mod chat;
mod chunks;
mod combat;
#[path = "packets/connection/construction.rs"]
mod construction;
#[path = "packets/actions/doors.rs"]
mod doors;
#[path = "packets/connection/factions.rs"]
mod factions;
#[path = "packets/actions/foraging.rs"]
mod foraging;
#[path = "packets/actions/hotbar.rs"]
mod hotbar;
#[path = "packets/connection/safehouses.rs"]
mod safehouses;
#[path = "packets/connection/trading.rs"]
mod trading;
pub use foraging::*;
mod ids;
#[path = "packets/actions/item_fields.rs"]
mod item_fields;
#[path = "packets/actions/object_change.rs"]
mod object_change;
#[path = "packets/actions/world_events.rs"]
mod world_events;
pub use item_fields::*;
pub use object_change::*;
pub use world_events::*;
mod item_codec;
mod items;
#[path = "packets/connection/lifecycle.rs"]
mod lifecycle;
#[path = "packets/connection/login.rs"]
mod login;
mod movement;
mod player_sync;
mod roles;
mod spawn;
mod transfer;
mod vehicles;
#[path = "packets/connection/znet.rs"]
mod znet;

pub use crate::frame::ZNET_CLIENT_HELLO;
pub use auth::*;
pub use bootstrap::*;
pub use chat::*;
pub use chunks::*;
pub use combat::*;
pub use construction::*;
pub use doors::*;
pub use factions::*;
pub use hotbar::*;
pub use ids::packet_id;
pub use item_codec::*;
pub use items::*;
pub use lifecycle::*;
pub use login::*;
pub use movement::*;
pub use player_sync::*;
pub use roles::*;
pub use safehouses::*;
pub use spawn::*;
pub use trading::*;
pub use transfer::*;
pub use vehicles::*;
pub use znet::*;

use barricade_core::{MAX_Z_LEVEL, MIN_Z_LEVEL, SquareCoord};

use crate::{GamePacketFrame, PacketId, PacketReader, PacketWriter, ProtocolError};

/// Cap serialized item blobs below the 64 KiB inventory wire-frame limit.
pub const MAX_ITEM_BLOB_BYTES: usize = 60_000;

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

fn read_tile(r: &mut PacketReader<'_>) -> Result<SquareCoord, ProtocolError> {
    let square = SquareCoord {
        x: r.read_i32_be()?,
        y: r.read_i32_be()?,
        z: r.read_i8()?,
    };
    require(SquareCoord::is_valid_z(square.z), "tile z")?;
    Ok(square)
}

fn write_tile(w: &mut PacketWriter, square: SquareCoord) -> Result<(), ProtocolError> {
    require(SquareCoord::is_valid_z(square.z), "tile z")?;
    w.write_i32_be(square.x);
    w.write_i32_be(square.y);
    w.write_i8(square.z);
    Ok(())
}

fn write_xyz(w: &mut PacketWriter, xyz: [f32; 3]) -> Result<(), ProtocolError> {
    validate_xyz(xyz)?;
    for v in xyz {
        w.write_f32_be(v);
    }
    Ok(())
}

fn write_argument_key(w: &mut PacketWriter, key: &str, tag: u8) -> Result<(), ProtocolError> {
    w.write_u8(1);
    w.write_pz_string_i16(key)?;
    w.write_u8(tag);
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
#[cfg(test)]
#[path = "packets/actions/wave2_tests.rs"]
mod wave2_tests;
