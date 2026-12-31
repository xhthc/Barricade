//! Stock Build 42.23 vehicle ClientCommand table payloads (TableNetworkUtils).
use super::{ProtocolHandler, ServerCommand};
use crate::{
    session::SessionManager,
    world::{WorldState, vehicle_authority::Control},
};
use barricade_core::OnlineId;
use barricade_protocol::{PacketReader, ProtocolError};

impl ProtocolHandler {
    pub(super) fn handle_vehicle_command(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        reader: PacketReader<'_>,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        // The native VehicleWindow.damage animation path sends this table even
        // before the timed action completion. Handle it idempotently.
        let mut reader = reader;
        let name = reader.read_bytes_u16_be()?;
        if name == b"damageWindow" {
            let (id, part, amount) = decode_window_damage(reader)?;
            return match world.damage_vehicle_window(actor, id, &part, amount) {
                Some((id, mask)) => self.sync_vehicle_control(sessions, world, id, mask),
                None => Ok(Vec::new()),
            };
        }
        let Some(command) = decode_named_command(name, reader)? else {
            return Ok(Vec::new());
        };
        let Some((id, mask)) = world.vehicle_command(actor, command) else {
            return Ok(Vec::new());
        };
        self.sync_vehicle_control(sessions, world, id, mask)
    }
}

fn decode_named_command(
    name: &[u8],
    mut r: PacketReader<'_>,
) -> Result<Option<Control>, ProtocolError> {
    let invalid = || ProtocolError::InvalidField("vehicle command arguments");
    if name == b"startEngine" {
        if r.read_bool()? && r.read_i32_be()? != 0 {
            return Err(invalid());
        }
        r.ensure_eof()?;
        return Ok(Some(Control::Start));
    }
    if !matches!(name, b"setHeadlightsOn" | b"onHorn" | b"setTrunkLocked") {
        return Ok(None); // Admin/debug and repair actions are intentionally unsupported.
    }
    if !r.read_bool()? || r.read_i32_be()? != 1 || r.read_u8()? != 0 {
        return Err(invalid());
    }
    let key = r.read_bytes_u16_be()?;
    let value_type = r.read_u8()?;
    let control = match (name, key, value_type) {
        (b"setHeadlightsOn", b"on", 3) => Control::Lights(r.read_bool()?),
        (b"setTrunkLocked", b"locked", 3) => Control::Trunk(r.read_bool()?),
        (b"onHorn", b"state", 0) => match r.read_bytes_u16_be()? {
            b"start" => Control::Horn(true),
            b"stop" => Control::Horn(false),
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    r.ensure_eof()?;
    Ok(Some(control))
}

fn decode_window_damage(mut r: PacketReader<'_>) -> Result<(i16, String, i8), ProtocolError> {
    let invalid = || ProtocolError::InvalidField("window damage arguments");
    if !r.read_bool()? || r.read_i32_be()? != 3 {
        return Err(invalid());
    }
    let (mut vehicle, mut part, mut amount) = (None, None, None);
    for _ in 0..3 {
        if r.read_u8()? != 0 {
            return Err(invalid());
        }
        let key = r.read_bytes_u16_be()?;
        match (key, r.read_u8()?) {
            (b"vehicle", 1) if vehicle.is_none() => {
                let n = r.read_f64_be()?;
                if !(0.0..32767.0).contains(&n) || n.fract() != 0. {
                    return Err(invalid());
                }
                vehicle = Some(n as i16);
            }
            (b"part", 0) if part.is_none() => {
                let name = r.read_pz_string_i16()?;
                if name.is_empty() || name.len() > 128 {
                    return Err(invalid());
                }
                part = Some(name);
            }
            (b"amount", 1) if amount.is_none() => {
                let n = r.read_f64_be()?;
                if !(1.0..=100.).contains(&n) || n.fract() != 0. {
                    return Err(invalid());
                }
                amount = Some(n as i8);
            }
            _ => return Err(invalid()),
        }
    }
    r.ensure_eof()?;
    Ok((
        vehicle.ok_or_else(invalid)?,
        part.ok_or_else(invalid)?,
        amount.ok_or_else(invalid)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn decode_command(mut r: PacketReader<'_>) -> Result<Option<Control>, ProtocolError> {
        let name = r.read_bytes_u16_be()?;
        decode_named_command(name, r)
    }
    #[test]
    fn stock_vehicle_commands_are_bounded_and_do_not_accept_forged_target() {
        let cases: [(&[u8], Control); 5] = [
            (b"\x00\x0bstartEngine\x00", Control::Start),
            (b"\x00\x0bstartEngine\x01\x00\x00\x00\x00", Control::Start),
            (
                b"\x00\x0fsetHeadlightsOn\x01\x00\x00\x00\x01\x00\x00\x02on\x03\x01",
                Control::Lights(true),
            ),
            (
                b"\x00\x06onHorn\x01\x00\x00\x00\x01\x00\x00\x05state\x00\x00\x04stop",
                Control::Horn(false),
            ),
            (
                b"\x00\x0esetTrunkLocked\x01\x00\x00\x00\x01\x00\x00\x06locked\x03\x00",
                Control::Trunk(false),
            ),
        ];
        for (bytes, control) in cases {
            assert_eq!(
                decode_command(PacketReader::new(bytes)).unwrap(),
                Some(control)
            );
            for len in 0..bytes.len() {
                assert!(decode_command(PacketReader::new(&bytes[..len])).is_err());
            }
            let mut forged = bytes.to_vec();
            forged.extend_from_slice(&[0, 0, 0, 1]);
            assert!(decode_command(PacketReader::new(&forged)).is_err());
        }
        assert_eq!(
            decode_command(PacketReader::new(b"\x00\x10setPartCondition")).unwrap(),
            None
        );
    }
}
