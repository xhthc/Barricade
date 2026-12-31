use super::*;

fn seat(value: i32) -> VResult<i32> {
    require((0..MAX_SEATS as i32).contains(&value), "vehicle seat")?;
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleRequestPacket {
    pub entries: Vec<(i16, u16)>,
}

impl PacketDecode for VehicleRequestPacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let n = count16(&mut r, MAX_REQUESTS, "vehicle requests")?;
        require(r.remaining() == 4 * n, "vehicle request length")?;
        let entries = (0..n)
            .map(|_| Ok((vehicle_id(r.read_i16_be()?)?, r.read_u16_be()?)))
            .collect::<VResult<_>>()?;
        Ok(Self { entries })
    }
}
impl PacketEncode for VehicleRequestPacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        put_count(&mut w, self.entries.len(), MAX_REQUESTS, "vehicle requests")?;
        for &(id, mask) in &self.entries {
            w.write_i16_be(vehicle_id(id)?);
            w.write_u16_be(mask);
        }
        Ok(frame(packet_id::VEHICLE_REQUEST, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehicleSeatPacket {
    Enter {
        vehicle_id: i16,
        player: i16,
        to: i32,
    },
    Exit {
        vehicle_id: i16,
        player: i16,
        from: i32,
    },
    Switch {
        vehicle_id: i16,
        player: i16,
        from: i32,
        to: i32,
    },
}
impl VehicleSeatPacket {
    /// CP denotes a local slot from a client, an online player ID from the server.
    /// # Errors
    /// Returns an error when the opcode, length, ID or seat is invalid.
    pub fn decode(id: PacketId, payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let vehicle_id = vehicle_id(r.read_i16_be()?)?;
        let player = r.read_i16_be()?;
        require((0..1024).contains(&player), "vehicle seat player")?;
        let first = seat(r.read_i32_be()?)?;
        let v = match id {
            packet_id::VEHICLE_ENTER => Self::Enter {
                vehicle_id,
                player,
                to: first,
            },
            packet_id::VEHICLE_EXIT => Self::Exit {
                vehicle_id,
                player,
                from: first,
            },
            packet_id::VEHICLE_SWITCH_SEAT => Self::Switch {
                vehicle_id,
                player,
                from: first,
                to: seat(r.read_i32_be()?)?,
            },
            _ => return Err(ProtocolError::InvalidField("vehicle seat opcode")),
        };
        r.ensure_eof()?;
        Ok(v)
    }
}
impl PacketEncode for VehicleSeatPacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let (id, car, player, first, second) = match *self {
            Self::Enter {
                vehicle_id,
                player,
                to,
            } => (packet_id::VEHICLE_ENTER, vehicle_id, player, to, None),
            Self::Exit {
                vehicle_id,
                player,
                from,
            } => (packet_id::VEHICLE_EXIT, vehicle_id, player, from, None),
            Self::Switch {
                vehicle_id,
                player,
                from,
                to,
            } => (
                packet_id::VEHICLE_SWITCH_SEAT,
                vehicle_id,
                player,
                from,
                Some(to),
            ),
        };
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(car)?);
        require((0..1024).contains(&player), "vehicle seat player")?;
        w.write_i16_be(player);
        w.write_i32_be(seat(first)?);
        if let Some(v) = second {
            w.write_i32_be(seat(v)?);
        }
        Ok(frame(id, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VehicleRemovePacket {
    pub vehicle_id: i16,
}
impl PacketDecode for VehicleRemovePacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let id = vehicle_id(r.read_i16_be()?)?;
        r.ensure_eof()?;
        Ok(Self { vehicle_id: id })
    }
}
impl PacketEncode for VehicleRemovePacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        Ok(frame(packet_id::VEHICLE_REMOVE, w))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehiclePassengerPositionPacket {
    pub vehicle_id: i16,
    pub seat: i32,
    pub position: String,
}
impl PacketDecode for VehiclePassengerPositionPacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let v = Self {
            vehicle_id: vehicle_id(r.read_i16_be()?)?,
            seat: seat(r.read_i32_be()?)?,
            position: r.read_string_limited(128)?,
        };
        r.ensure_eof()?;
        Ok(v)
    }
}
impl PacketEncode for VehiclePassengerPositionPacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        w.write_i32_be(seat(self.seat)?);
        check_limit("passenger position", self.position.len(), 128)?;
        w.write_pz_string_i16(&self.position)?;
        Ok(frame(packet_id::VEHICLE_PASSENGER_POSITION, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VehiclePassengerRequestPacket {
    pub player_slot: i32,
    pub wx: i32,
    pub wy: i32,
    pub loaded: i64,
}
impl PacketDecode for VehiclePassengerRequestPacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let v = Self {
            player_slot: r.read_i32_be()?,
            wx: r.read_i32_be()?,
            wy: r.read_i32_be()?,
            loaded: r.read_i64_be()?,
        };
        r.ensure_eof()?;
        require((0..4).contains(&v.player_slot), "passenger player slot")?;
        Ok(v)
    }
}
impl PacketEncode for VehiclePassengerRequestPacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        require((0..4).contains(&self.player_slot), "passenger player slot")?;
        w.write_i32_be(self.player_slot);
        w.write_i32_be(self.wx);
        w.write_i32_be(self.wy);
        w.write_i64_be(self.loaded);
        Ok(frame(packet_id::VEHICLE_PASSENGER_REQUEST, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VehiclePassengerResponsePacket {
    pub vehicle_id: i16,
    pub seat: i32,
    pub wx: i32,
    pub wy: i32,
    pub loaded: i64,
}
impl PacketDecode for VehiclePassengerResponsePacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let v = Self {
            vehicle_id: vehicle_id(r.read_i16_be()?)?,
            seat: seat(r.read_i32_be()?)?,
            wx: r.read_i32_be()?,
            wy: r.read_i32_be()?,
            loaded: r.read_i64_be()?,
        };
        r.ensure_eof()?;
        Ok(v)
    }
}
impl PacketEncode for VehiclePassengerResponsePacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        w.write_i32_be(seat(self.seat)?);
        w.write_i32_be(self.wx);
        w.write_i32_be(self.wy);
        w.write_i64_be(self.loaded);
        Ok(frame(packet_id::VEHICLE_PASSENGER_RESPONSE, w))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VehicleAuth {
    pub mode: i32,
    pub owner: i16,
}
impl VehicleAuth {
    fn valid(self) -> VResult<()> {
        require(
            (self.mode == 0 && self.owner == -1)
                || ((1..=4).contains(&self.mode) && (0..1024).contains(&self.owner)),
            "vehicle authority",
        )
    }
    pub(super) fn write(self, w: &mut PacketWriter) -> VResult<()> {
        self.valid()?;
        w.write_i32_be(self.mode);
        w.write_i16_be(self.owner);
        Ok(())
    }
    pub(super) fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        let v = Self {
            mode: r.read_i32_be()?,
            owner: r.read_i16_be()?,
        };
        v.valid()?;
        Ok(v)
    }
}

pub(super) fn read_passengers(r: &mut PacketReader<'_>, seat_count: usize) -> VResult<Vec<i16>> {
    check_limit("vehicle seats", seat_count, MAX_SEATS)?;
    (0..seat_count)
        .map(|_| {
            let v = r.read_i16_be()?;
            require((-1..1024).contains(&v), "vehicle passenger")?;
            Ok(v)
        })
        .collect()
}
pub(super) fn write_passengers(w: &mut PacketWriter, seats: &[i16]) -> VResult<()> {
    check_limit("vehicle seats", seats.len(), MAX_SEATS)?;
    for &v in seats {
        require((-1..1024).contains(&v), "vehicle passenger")?;
        w.write_i16_be(v);
    }
    Ok(())
}
