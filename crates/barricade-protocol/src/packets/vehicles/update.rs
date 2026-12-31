use super::super::chunks::{read_table, write_table};
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub struct VehiclePropertiesWire {
    pub hotwired: bool,
    pub keys_in_ignition: bool,
    pub previously_entered: bool,
    hotwire_broken: bool,
    regulator_speed: f32,
    key_container: i32,
    key_on_door: bool,
    key: Option<Vec<u8>>,
    rust: f32,
    blood: [f32; 4],
    hsv: [f32; 3],
    skin: i32,
    alarmed: bool,
}
impl Default for VehiclePropertiesWire {
    fn default() -> Self {
        Self {
            hotwired: false,
            keys_in_ignition: false,
            previously_entered: false,
            hotwire_broken: false,
            regulator_speed: 0.,
            key_container: -1,
            key_on_door: false,
            key: None,
            rust: 0.,
            blood: [0.; 4],
            hsv: [0., 0., 1.],
            skin: 0,
            alarmed: false,
        }
    }
}
impl VehiclePropertiesWire {
    pub fn ignition(
        hotwired: bool,
        keys_in_ignition: bool,
        previously_entered: bool,
        key: Option<Vec<u8>>,
    ) -> Self {
        Self {
            hotwired,
            keys_in_ignition,
            previously_entered,
            key,
            ..Self::default()
        }
    }
    fn write(&self, w: &mut PacketWriter) -> VResult<()> {
        w.write_bool(self.hotwired);
        w.write_bool(self.hotwire_broken);
        w.write_f32_be(finite(self.regulator_speed)?);
        w.write_bool(self.previously_entered);
        w.write_bool(self.keys_in_ignition);
        w.write_i32_be(self.key_container);
        w.write_bool(self.key_on_door);
        w.write_bool(self.key.is_some());
        if let Some(key) = &self.key {
            put_item(w, key)?;
        }
        w.write_f32_be(finite(self.rust)?);
        write_floats(w, self.blood)?;
        write_floats(w, self.hsv)?;
        w.write_i32_be(self.skin);
        w.write_bool(self.alarmed);
        Ok(())
    }
    fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        Ok(Self {
            hotwired: r.read_bool()?,
            hotwire_broken: r.read_bool()?,
            regulator_speed: finite(r.read_f32_be()?)?,
            previously_entered: r.read_bool()?,
            keys_in_ignition: r.read_bool()?,
            key_container: r.read_i32_be()?,
            key_on_door: r.read_bool()?,
            key: r.read_bool()?.then(|| read_item(r)).transpose()?,
            rust: finite(r.read_f32_be()?)?,
            blood: floats(r)?,
            hsv: floats(r)?,
            skin: r.read_i32_be()?,
            alarmed: r.read_bool()?,
        })
    }
}

fn write_parts<T>(
    w: &mut PacketWriter,
    entries: &[(u8, T)],
    write: impl Fn(&mut PacketWriter, &T) -> VResult<()>,
) -> VResult<()> {
    check_limit("vehicle changed parts", entries.len(), 127)?;
    let mut b = PacketWriter::new();
    let mut seen = std::collections::BTreeSet::new();
    for (index, v) in entries {
        require(*index < 255 && seen.insert(*index), "vehicle part index")?;
        b.write_u8(*index);
        write(&mut b, v)?;
    }
    w.write_u8(entries.len() as u8);
    put_frame(w, b)
}
fn read_parts<T>(
    r: &mut PacketReader<'_>,
    read: impl Fn(&mut PacketReader<'_>) -> VResult<T>,
) -> VResult<Vec<(u8, T)>> {
    let n = usize::from(r.read_u8()?);
    check_limit("vehicle changed parts", n, 127)?;
    let mut b = read_frame(r)?;
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..n {
        let index = b.read_u8()?;
        require(index < 255 && seen.insert(index), "vehicle part index")?;
        out.push((index, read(&mut b)?));
    }
    b.ensure_eof()?;
    Ok(out)
}
fn write_door(w: &mut PacketWriter, d: &VehicleDoorWire) -> VResult<()> {
    w.write_u16_be(3);
    d.write(w);
    Ok(())
}
fn read_door(r: &mut PacketReader<'_>) -> VResult<VehicleDoorWire> {
    require(r.read_u16_be()? == 3, "vehicle door size")?;
    VehicleDoorWire::read(r)
}

/// One authoritative change. Empty component lists do not set a wire mask.
pub enum VehicleChange {
    Position(VehicleInterp),
    Engine {
        state: u8,
        quality: i32,
        loudness: i32,
        power: i32,
        reason: Option<u8>,
    },
    Lights {
        headlights: bool,
        stoplights: bool,
        active: Vec<bool>,
    },
    Sounds {
        horn: bool,
        lightbar: [u8; 2],
    },
    Properties(VehiclePropertiesWire),
    Doors(Vec<(u8, VehicleDoorWire)>),
    Windows(Vec<(u8, (i8, bool))>),
    RemovedItems(Vec<u8>),
    Content {
        index: u8,
        amount: f64,
    },
    Charge {
        index: u8,
        fraction: f32,
    },
    Authority(VehicleAuth),
    Passengers(Vec<i16>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleUpdatePacket {
    pub vehicle_id: i16,
    pub position: [f32; 3],
    pub interp: Option<VehicleInterp>,
    pub engine: Option<(u8, i32, i32, i32)>,
    pub engine_reason: Option<u8>,
    pub properties: Option<VehiclePropertiesWire>,
    pub lights: Option<(bool, bool, Vec<bool>)>,
    pub horn: Option<bool>,
    pub content_amounts: Vec<(u8, f64)>,
    pub used_deltas: Vec<(u8, f32)>,
    pub doors: Vec<(u8, VehicleDoorWire)>,
    pub windows: Vec<(u8, (i8, bool))>,
    pub removed_items: Vec<u8>,
    pub auth: Option<VehicleAuth>,
    pub passengers: Option<Vec<i16>>,
    sound_flags: u8,
    alarm_start: Option<f64>,
    pub lightbar: [u8; 2],
}
impl VehicleUpdatePacket {
    /// Ignore absent component changes (e.g. no doors on a trailer) rather
    /// than emitting a zero-mask update that a client cannot apply.
    /// # Errors
    /// Returns an error for an invalid identity, pose, or changed field.
    pub fn encode_changes(
        vehicle_id: i16,
        position: [f32; 3],
        changes: Vec<VehicleChange>,
    ) -> VResult<Option<GamePacketFrame>> {
        let mut v = Self::new(vehicle_id, position);
        let mut any = false;
        for change in changes {
            match change {
                VehicleChange::Position(p) => v.interp = Some(p),
                VehicleChange::Engine {
                    state,
                    quality,
                    loudness,
                    power,
                    reason,
                } => {
                    v.engine = Some((state, quality, loudness, power));
                    v.engine_reason = reason;
                }
                VehicleChange::Lights {
                    headlights,
                    stoplights,
                    active,
                } => v.lights = Some((headlights, stoplights, active)),
                VehicleChange::Sounds { horn, lightbar } => {
                    v.horn = Some(horn);
                    v.lightbar = lightbar;
                }
                VehicleChange::Properties(p) => v.properties = Some(p),
                VehicleChange::Doors(doors) if doors.is_empty() => continue,
                VehicleChange::Doors(doors) => v.doors.extend(doors),
                VehicleChange::Windows(windows) if windows.is_empty() => continue,
                VehicleChange::Windows(windows) => v.windows.extend(windows),
                VehicleChange::RemovedItems(items) if items.is_empty() => continue,
                VehicleChange::RemovedItems(items) => v.removed_items.extend(items),
                VehicleChange::Content { index, amount } => v.content_amounts.push((index, amount)),
                VehicleChange::Charge { index, fraction } => v.used_deltas.push((index, fraction)),
                VehicleChange::Authority(a) => v.auth = Some(a),
                VehicleChange::Passengers(p) => v.passengers = Some(p),
            }
            any = true;
        }
        any.then(|| v.encode()).transpose()
    }

    pub(super) fn new(vehicle_id: i16, position: [f32; 3]) -> Self {
        Self {
            vehicle_id,
            position,
            interp: None,
            engine: None,
            engine_reason: None,
            properties: None,
            lights: None,
            horn: None,
            content_amounts: Vec::new(),
            used_deltas: Vec::new(),
            doors: Vec::new(),
            windows: Vec::new(),
            removed_items: Vec::new(),
            auth: None,
            passengers: None,
            sound_flags: 0,
            alarm_start: None,
            lightbar: [0; 2],
        }
    }
}
impl PacketEncode for VehicleUpdatePacket {
    fn encode(&self) -> VResult<GamePacketFrame> {
        let mut b = PacketWriter::new();
        let mut mask = 0u16;
        // Order is the stock writer order, not bit order. Each enclosing length excludes its FF.
        if let Some(interp) = &self.interp {
            mask |= 2;
            interp.write(&mut b)?;
        }
        if let Some((state, quality, loud, power)) = self.engine {
            mask |= 4;
            require(state < 8, "vehicle engine state")?;
            b.write_u8(state);
            for n in [quality, loud, power] {
                b.write_i32_be(n);
            }
            if matches!(state, 4 | 7) {
                let reason = self
                    .engine_reason
                    .ok_or(ProtocolError::InvalidField("vehicle engine reason"))?;
                require(reason <= 6, "vehicle engine reason")?;
                b.write_u8(reason);
            }
        }
        if let Some(props) = &self.properties {
            mask |= 0x1000;
            props.write(&mut b)?;
        }
        if let Some((head, stop, lights)) = &self.lights {
            mask |= 8;
            check_limit("vehicle lights", lights.len(), 127)?;
            b.write_bool(*head);
            b.write_bool(*stop);
            b.write_u8(lights.len() as u8);
            for &lit in lights {
                b.write_bool(lit);
            }
        }
        if let Some(horn) = self.horn {
            mask |= 0x400;
            let flags = (self.sound_flags & !4) | if horn { 4 } else { 0 };
            b.write_u8(flags);
            if flags & 2 != 0 {
                b.write_f64_be(
                    self.alarm_start
                        .ok_or(ProtocolError::InvalidField("vehicle alarm time"))?,
                );
            }
            b.write_bytes(&lightbar(self.lightbar)?);
        }
        if !self.content_amounts.is_empty() {
            mask |= 0x10;
            write_parts(&mut b, &self.content_amounts, |w, n| {
                require(n.is_finite() && *n >= 0., "vehicle content amount")?;
                let mut field = PacketWriter::new();
                write_table(
                    &mut field,
                    &vec![(
                        LuaValue::String("contentAmount".into()),
                        LuaValue::Number(*n),
                    )],
                    0,
                )?;
                w.write_bytes_u16_be(field.as_slice())
            })?;
        }
        if !self.used_deltas.is_empty() {
            mask |= 0x20;
            write_parts(&mut b, &self.used_deltas, |w, v| {
                require((0.0..=1.0).contains(v), "vehicle item charge")?;
                w.write_f32_be(*v);
                Ok(())
            })?;
        }
        if !self.removed_items.is_empty() {
            mask |= 0x80;
            let mut seen = std::collections::BTreeSet::new();
            for &index in &self.removed_items {
                require(index < 255 && seen.insert(index), "vehicle removed part")?;
                b.write_u8(index);
                b.write_bool(false);
            }
            b.write_u8(0xff);
        }
        if !self.doors.is_empty() {
            mask |= 0x200;
            write_parts(&mut b, &self.doors, write_door)?;
        }
        if !self.windows.is_empty() {
            mask |= 0x100;
            let mut seen = std::collections::BTreeSet::new();
            for &(index, (condition, open)) in &self.windows {
                require(
                    index < 255 && seen.insert(index) && (0..=100).contains(&condition),
                    "vehicle window delta",
                )?;
                b.write_u8(index);
                b.write_i8(condition);
                b.write_bool(open);
            }
            b.write_u8(0xff);
        }
        if let Some(auth) = self.auth {
            mask |= 0x2000;
            auth.write(&mut b)?;
        }
        if let Some(seats) = &self.passengers {
            mask |= 0x4000;
            write_passengers(&mut b, seats)?;
        }
        require(mask != 0, "empty vehicle update")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(vehicle_id(self.vehicle_id)?);
        write_position(&mut w, self.position)?;
        w.write_u16_be(mask);
        put_frame(&mut w, b)?;
        Ok(frame(packet_id::VEHICLE_UPDATE, w))
    }
}
impl VehicleScriptDecode for VehicleUpdatePacket {
    fn decode(payload: &[u8], seat_count: usize) -> VResult<Self> {
        let mut r = PacketReader::new(payload);
        let id = vehicle_id(r.read_i16_be()?)?;
        let mut v = Self::new(id, read_position(&mut r)?);
        let mask = r.read_u16_be()?;
        require(
            mask != 0 && mask & !0x77be == 0,
            "unsupported vehicle update mask",
        )?;
        let mut b = read_frame(&mut r)?;
        r.ensure_eof()?;
        if mask & 2 != 0 {
            v.interp = Some(VehicleInterp::read(&mut b)?);
        }
        if mask & 4 != 0 {
            let s = b.read_u8()?;
            require(s < 8, "vehicle engine state")?;
            v.engine = Some((s, b.read_i32_be()?, b.read_i32_be()?, b.read_i32_be()?));
            if matches!(s, 4 | 7) {
                let reason = b.read_u8()?;
                require(reason <= 6, "vehicle engine reason")?;
                v.engine_reason = Some(reason);
            }
        }
        if mask & 0x1000 != 0 {
            v.properties = Some(VehiclePropertiesWire::read(&mut b)?);
        }
        if mask & 8 != 0 {
            let h = b.read_bool()?;
            let s = b.read_bool()?;
            let n = usize::from(b.read_u8()?);
            check_limit("vehicle lights", n, 127)?;
            v.lights = Some((h, s, (0..n).map(|_| b.read_bool()).collect::<VResult<_>>()?));
        }
        if mask & 0x400 != 0 {
            let flags = b.read_u8()?;
            require(flags & 0xf0 == 0, "vehicle sound flags")?;
            v.horn = Some(flags & 4 != 0);
            v.sound_flags = flags & !4;
            if flags & 2 != 0 {
                let time = b.read_f64_be()?;
                require(time.is_finite(), "vehicle alarm time")?;
                v.alarm_start = Some(time);
            }
            v.lightbar = lightbar([b.read_u8()?, b.read_u8()?])?;
        }
        if mask & 0x10 != 0 {
            v.content_amounts = read_parts(&mut b, |r| {
                let mut field = PacketReader::new(r.read_bytes_u16_be()?);
                let table = read_table(&mut field, 0)?;
                field.ensure_eof()?;
                table
                    .into_iter()
                    .find_map(|(k, v)| match (k, v) {
                        (LuaValue::String(k), LuaValue::Number(n))
                            if k == "contentAmount" && n >= 0. =>
                        {
                            Some(n)
                        }
                        _ => None,
                    })
                    .ok_or(ProtocolError::InvalidField("vehicle content amount"))
            })?;
        }
        if mask & 0x20 != 0 {
            v.used_deltas = read_parts(&mut b, |r| {
                let v = r.read_f32_be()?;
                require((0.0..=1.0).contains(&v), "vehicle item charge")?;
                Ok(v)
            })?;
        }
        if mask & 0x80 != 0 {
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let index = b.read_u8()?;
                if index == 255 {
                    break;
                }
                require(
                    seen.insert(index) && !b.read_bool()?,
                    "vehicle removed item",
                )?;
                v.removed_items.push(index);
            }
        }
        if mask & 0x200 != 0 {
            v.doors = read_parts(&mut b, read_door)?;
        }
        if mask & 0x100 != 0 {
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let index = b.read_u8()?;
                if index == 255 {
                    break;
                }
                let condition = b.read_i8()?;
                require(
                    seen.insert(index) && (0..=100).contains(&condition),
                    "vehicle window delta",
                )?;
                v.windows.push((index, (condition, b.read_bool()?)));
            }
        }
        if mask & 0x2000 != 0 {
            v.auth = Some(VehicleAuth::read(&mut b)?);
        }
        if mask & 0x4000 != 0 {
            v.passengers = Some(read_passengers(&mut b, seat_count)?);
        }
        b.ensure_eof()?;
        Ok(v)
    }
}
