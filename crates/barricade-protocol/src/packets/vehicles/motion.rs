use super::*;

#[derive(Clone, Debug, PartialEq)]
pub struct VehiclePose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub engine_speed: f32,
    pub throttle: f32,
}

impl Default for VehiclePose {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            velocity: [0.; 3],
            engine_speed: 0.,
            throttle: 0.,
        }
    }
}

impl VehiclePose {
    fn valid(&self) -> VResult<()> {
        validate_position(self.position)?;
        let norm = self.rotation.into_iter().map(|n| n * n).sum::<f32>();
        require(norm.is_finite() && norm > 0.000_001, "vehicle orientation")
    }

    fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        let v = Self {
            position: floats(r)?,
            rotation: floats(r)?,
            velocity: floats(r)?,
            engine_speed: finite(r.read_f32_be()?)?,
            throttle: finite(r.read_f32_be()?)?,
        };
        v.valid()?;
        Ok(v)
    }

    fn write(&self, w: &mut PacketWriter) -> VResult<()> {
        self.valid()?;
        write_floats(w, self.position)?;
        write_floats(w, self.rotation)?;
        write_floats(w, self.velocity)?;
        write_floats(w, [self.engine_speed, self.throttle])
    }
}

fn read_wheels(r: &mut PacketReader<'_>) -> VResult<Vec<[f32; 4]>> {
    let n = count16(r, 4, "vehicle wheels")?;
    (0..n).map(|_| floats(r)).collect()
}

fn write_wheels(w: &mut PacketWriter, wheels: &[[f32; 4]]) -> VResult<()> {
    put_count(w, wheels.len(), 4, "vehicle wheels")?;
    for wheel in wheels {
        write_floats(w, *wheel)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehiclePhysicsPacket {
    pub vehicle_id: i16,
    pub time_ms: i64,
    pub force: f32,
    pub pose: VehiclePose,
    pub gear: u8,
    pub wheels: Vec<[f32; 4]>,
    pub speed_kmh: f32,
}

impl PacketDecode for VehiclePhysicsPacket {
    fn decode(payload: &[u8]) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let value = Self {
            vehicle_id: vehicle_id(r.read_i16_be()?)?,
            time_ms: r.read_i64_be()?,
            force: finite(r.read_f32_be()?)?,
            pose: VehiclePose::read(&mut r)?,
            gear: r.read_u8()?,
            wheels: read_wheels(&mut r)?,
            speed_kmh: finite(r.read_f32_be()?)?,
        };
        r.ensure_eof()?;
        require(value.gear <= 9, "vehicle transmission")?;
        Ok(value)
    }
}

impl VehiclePhysicsPacket {
    /// # Errors
    /// Returns an error for an invalid identity, transform, gear or wheel count.
    pub fn encode(&self, reliable: bool) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        w.write_i64_be(self.time_ms);
        w.write_f32_be(finite(self.force)?);
        self.pose.write(&mut w)?;
        require(self.gear <= 9, "vehicle transmission")?;
        w.write_u8(self.gear);
        write_wheels(&mut w, &self.wheels)?;
        w.write_f32_be(finite(self.speed_kmh)?);
        Ok(frame(
            if reliable {
                packet_id::VEHICLE_PHYSICS_RELIABLE
            } else {
                packet_id::VEHICLE_PHYSICS_UNRELIABLE
            },
            w,
        ))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleInterp {
    pub time_ms: i64,
    pub pose: VehiclePose,
    pub wheels: Vec<[f32; 4]>,
}

impl VehicleInterp {
    pub(super) fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        let mut b = read_frame(r)?;
        let v = Self {
            time_ms: b.read_i64_be()?,
            pose: VehiclePose::read(&mut b)?,
            wheels: read_wheels(&mut b)?,
        };
        b.ensure_eof()?;
        Ok(v)
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> VResult<()> {
        let mut b = PacketWriter::new();
        b.write_i64_be(self.time_ms);
        self.pose.write(&mut b)?;
        write_wheels(&mut b, &self.wheels)?;
        put_frame(w, b)
    }
}
