use super::super::chunks::{read_table, write_table};
use super::*;

/// Persistent controls needed by a stock client when first loading the vehicle.
pub struct VehicleRunningWire {
    pub engine_running: bool,
    pub engine_quality: i32,
    pub engine_power: i32,
    pub headlights: bool,
    pub horn: bool,
    pub lightbar: [u8; 2],
    pub hotwired: bool,
    pub keys_in_ignition: bool,
    pub ignition_key: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleSave253 {
    pub script: String,
    pub key_id: i32,
    pub engine_running: bool,
    pub headlights: bool,
    pub horn: bool,
    pub hotwired: bool,
    pub keys_in_ignition: bool,
    pub engine_quality: i32,
    pub engine_power: i32,
    pub parts: Vec<VehiclePartWire>,
    offsets: [f32; 2],
    moving_data: Option<LuaTable>,
    skin: i32,
    integrity: [i32; 4],
    loudness: i32,
    key_spawned: i8,
    created: bool,
    reverse: bool,
    pub lightbar: [u8; 2],
    key_on_door: bool,
    hotwire_broken: bool,
    rust: f32,
    hsv: [f32; 3],
    mechanical_id: i32,
    alarmed: bool,
    alarm_start: f64,
    sound: String,
    siren_start: f64,
    key: Option<Vec<u8>>,
    blood: Vec<(String, i8)>,
    tow: Option<(i32, String, String, f32)>,
    towed_by: i32,
    regulator: f32,
    previously_entered: bool,
    previously_moved: bool,
    attempted_key: bool,
    animals: Vec<u8>,
}
impl VehicleSave253 {
    /// An installed, already-created parked vehicle. Runtime and persistent database IDs differ.
    pub fn from_running(
        script: String,
        key_id: i32,
        controls: VehicleRunningWire,
        parts: Vec<VehiclePartWire>,
    ) -> Self {
        Self {
            engine_running: controls.engine_running,
            engine_quality: controls.engine_quality,
            engine_power: controls.engine_power,
            headlights: controls.headlights,
            horn: controls.horn,
            lightbar: controls.lightbar,
            hotwired: controls.hotwired,
            keys_in_ignition: controls.keys_in_ignition,
            key: controls.ignition_key,
            key_spawned: i8::from(controls.keys_in_ignition),
            parts,
            ..Self::parked(script, key_id)
        }
    }

    pub(super) fn parked(script: String, key_id: i32) -> Self {
        Self {
            script,
            key_id,
            engine_running: false,
            headlights: false,
            horn: false,
            hotwired: false,
            keys_in_ignition: false,
            engine_quality: 80,
            engine_power: 4000,
            parts: Vec::new(),
            offsets: [64., 192.],
            moving_data: None,
            skin: 0,
            integrity: [100; 4],
            loudness: 100,
            key_spawned: 0,
            created: true,
            reverse: false,
            lightbar: [0; 2],
            key_on_door: false,
            hotwire_broken: false,
            rust: 0.,
            hsv: [0., 0., 1.],
            mechanical_id: 0,
            alarmed: false,
            alarm_start: 0.,
            sound: String::new(),
            siren_start: 0.,
            key: None,
            blood: Vec::new(),
            tow: None,
            towed_by: -1,
            regulator: 0.,
            previously_entered: false,
            previously_moved: false,
            attempted_key: false,
            animals: vec![0],
        }
    }
    fn write(&self, w: &mut PacketWriter, pose: &VehiclePose, live: i16) -> VResult<()> {
        w.write_u8(1);
        w.write_u8(33);
        write_floats(w, self.offsets)?;
        let [x, y, z] = pose.position;
        // The moving object stores tile Z; the separate physics transform uses Bullet height.
        // Save the moving object inside its current square without changing the
        // live transform carried in the outer header and interpolation record.
        let interior = |v: f32| {
            let tile = v.floor();
            v.max(tile + 0.0005).min(tile + 1. - 0.0005)
        };
        write_floats(w, [interior(x), interior(y), (z / LEVEL_HEIGHT).floor()])?;
        let [qx, qy, qz, qw] = pose.rotation;
        let heading = (2. * (qx * qz + qw * qy)).atan2(1. - 2. * (qx * qx + qy * qy));
        w.write_i32_be((4 + (heading / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(8));
        w.write_bool(self.moving_data.is_some());
        if let Some(t) = &self.moving_data {
            write_table(w, t, 0)?;
        }
        w.write_f32_be(finite(z)?);
        write_floats(w, pose.rotation)?;
        require(
            !self.script.is_empty() && self.script.len() <= 256,
            "vehicle script",
        )?;
        w.write_pz_string_i16(&self.script)?;
        w.write_i32_be(self.skin);
        w.write_bool(self.engine_running);
        for v in self.integrity {
            w.write_i32_be(v);
        }
        w.write_i32_be(self.loudness);
        w.write_i32_be(self.engine_quality);
        w.write_i32_be(self.key_id);
        w.write_i8(self.key_spawned);
        for b in [self.headlights, self.created, self.horn, self.reverse] {
            w.write_bool(b);
        }
        w.write_bytes(&lightbar(self.lightbar)?);
        put_count(w, self.parts.len(), MAX_PARTS, "vehicle parts")?;
        for part in &self.parts {
            part.write(w)?;
            check_limit("full vehicle", w.len(), MAX_FULL)?;
        }
        for b in [
            self.key_on_door,
            self.hotwired,
            self.hotwire_broken,
            self.keys_in_ignition,
        ] {
            w.write_bool(b);
        }
        write_floats(w, [self.rust])?;
        write_floats(w, self.hsv)?;
        w.write_i32_be(self.engine_power);
        w.write_i16_be(live);
        w.write_i32_be(self.mechanical_id);
        w.write_bool(self.alarmed);
        w.write_f64_be(self.alarm_start);
        w.write_pz_string_i16(&self.sound)?;
        w.write_f64_be(self.siren_start);
        w.write_bool(self.key.is_some());
        if let Some(key) = &self.key {
            put_item(w, key)?;
        }
        check_limit("vehicle blood", self.blood.len(), 127)?;
        w.write_u8(self.blood.len() as u8);
        for (location, intensity) in &self.blood {
            w.write_pz_string_i16(location)?;
            w.write_i8(*intensity);
        }
        w.write_bool(self.tow.is_some());
        if let Some((id, a, b, z)) = &self.tow {
            w.write_i32_be(*id);
            w.write_pz_string_i16(a)?;
            w.write_pz_string_i16(b)?;
            w.write_f32_be(finite(*z)?);
        }
        w.write_i32_be(self.towed_by);
        w.write_f32_be(finite(self.regulator)?);
        for b in [
            self.previously_entered,
            self.previously_moved,
            self.attempted_key,
        ] {
            w.write_bool(b);
        }
        w.write_i32_be(self.animals.len() as i32);
        w.write_bytes(&self.animals);
        Ok(())
    }

    fn read(r: &mut PacketReader<'_>, src: &[u8]) -> VResult<Self> {
        require(
            r.read_u8()? == 1 && r.read_u8()? == 33,
            "vehicle serialization class",
        )?;
        let offsets = floats(r)?;
        floats::<3>(r)?;
        let direction = r.read_i32_be()?;
        require((0..8).contains(&direction), "vehicle direction")?;
        let moving_data = r.read_bool()?.then(|| read_table(r, 0)).transpose()?;
        finite(r.read_f32_be()?)?;
        floats::<4>(r)?;
        let script = r.read_string_limited(256)?;
        require(!script.is_empty(), "vehicle script")?;
        let mut v = Self::parked(script, 0);
        v.offsets = offsets;
        v.moving_data = moving_data;
        v.skin = r.read_i32_be()?;
        v.engine_running = r.read_bool()?;
        for f in &mut v.integrity {
            *f = r.read_i32_be()?;
        }
        v.loudness = r.read_i32_be()?;
        v.engine_quality = r.read_i32_be()?;
        v.key_id = r.read_i32_be()?;
        v.key_spawned = r.read_i8()?;
        v.headlights = r.read_bool()?;
        v.created = r.read_bool()?;
        v.horn = r.read_bool()?;
        v.reverse = r.read_bool()?;
        v.lightbar = lightbar([r.read_u8()?, r.read_u8()?])?;
        let n = count16(r, MAX_PARTS, "vehicle parts")?;
        for _ in 0..n {
            v.parts.push(VehiclePartWire::read(r, src)?);
        }
        v.key_on_door = r.read_bool()?;
        v.hotwired = r.read_bool()?;
        v.hotwire_broken = r.read_bool()?;
        v.keys_in_ignition = r.read_bool()?;
        v.rust = finite(r.read_f32_be()?)?;
        v.hsv = floats(r)?;
        v.engine_power = r.read_i32_be()?;
        r.read_i16_be()?;
        v.mechanical_id = r.read_i32_be()?;
        v.alarmed = r.read_bool()?;
        v.alarm_start = r.read_f64_be()?;
        v.sound = r.read_string_limited(512)?;
        v.siren_start = r.read_f64_be()?;
        require(
            v.alarm_start.is_finite() && v.siren_start.is_finite(),
            "vehicle sound time",
        )?;
        if r.read_bool()? {
            v.key = Some(read_item(r)?);
        }
        let n = usize::from(r.read_u8()?);
        check_limit("vehicle blood", n, 127)?;
        for _ in 0..n {
            v.blood.push((r.read_string_limited(128)?, r.read_i8()?));
        }
        if r.read_bool()? {
            v.tow = Some((
                r.read_i32_be()?,
                r.read_string_limited(256)?,
                r.read_string_limited(256)?,
                finite(r.read_f32_be()?)?,
            ));
        }
        v.towed_by = r.read_i32_be()?;
        v.regulator = finite(r.read_f32_be()?)?;
        v.previously_entered = r.read_bool()?;
        v.previously_moved = r.read_bool()?;
        v.attempted_key = r.read_bool()?;
        let n = r.read_u32_be()? as usize;
        check_limit("vehicle animal block", n, MAX_FULL)?;
        let body = r.read_bytes_exact(n)?;
        match body.first() {
            Some(0) => require(n == 1, "empty vehicle animal block")?,
            Some(1) => require(n >= 5, "vehicle animal count")?,
            _ => return Err(ProtocolError::InvalidField("vehicle animal block")),
        };
        v.animals = body.to_vec();
        Ok(v)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleFullUpdatePacket {
    pub vehicle_id: i16,
    pub save: VehicleSave253,
    pub auth: VehicleAuth,
    pub interp: VehicleInterp,
    pub passengers: Vec<i16>,
}
impl PacketEncode for VehicleFullUpdatePacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        write_position(&mut w, self.interp.pose.position)?;
        self.save
            .write(&mut w, &self.interp.pose, self.vehicle_id)?;
        self.auth.write(&mut w)?;
        self.interp.write(&mut w)?;
        write_passengers(&mut w, &self.passengers)?;
        check_limit("full vehicle", w.len(), MAX_FULL)?;
        Ok(frame(packet_id::VEHICLE_FULL_UPDATE, w))
    }
}
impl VehicleScriptDecode for VehicleFullUpdatePacket {
    fn decode(payload: &[u8], seat_count: usize) -> VResult<Self> {
        check_limit("full vehicle", payload.len(), MAX_FULL)?;
        let mut r = PacketReader::new(payload);
        let id = vehicle_id(r.read_i16_be()?)?;
        read_position(&mut r)?;
        let save = VehicleSave253::read(&mut r, payload)?;
        let auth = VehicleAuth::read(&mut r)?;
        let interp = VehicleInterp::read(&mut r)?;
        let passengers = read_passengers(&mut r, seat_count)?;
        r.ensure_eof()?;
        Ok(Self {
            vehicle_id: id,
            save,
            auth,
            interp,
            passengers,
        })
    }
}
