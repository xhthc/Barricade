use super::super::chunks::{read_table, write_table};
use super::*;

pub(super) fn put_item(w: &mut PacketWriter, item: &[u8]) -> VResult<()> {
    check_limit("vehicle item", item.len(), MAX_ITEM_BLOB_BYTES)?;
    require(item.len() >= 7, "vehicle item header")?;
    w.write_i32_be(item.len() as i32);
    w.write_bytes(item);
    Ok(())
}
pub(super) fn read_item(r: &mut PacketReader<'_>) -> VResult<Vec<u8>> {
    let n = r.read_u32_be()? as usize;
    check_limit("vehicle item", n, MAX_ITEM_BLOB_BYTES)?;
    require(n >= 7, "vehicle item header")?;
    Ok(r.read_bytes_exact(n)?.to_vec())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleDoorWire {
    pub open: bool,
    pub locked: bool,
    pub broken_lock: bool,
}
impl VehicleDoorWire {
    pub(super) fn write(&self, w: &mut PacketWriter) {
        for b in [self.open, self.locked, self.broken_lock] {
            w.write_bool(b);
        }
    }
    pub(super) fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        Ok(Self {
            open: r.read_bool()?,
            locked: r.read_bool()?,
            broken_lock: r.read_bool()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleContainerWire {
    pub kind: String,
    pub capacity: i32,
    pub items: Vec<Vec<u8>>,
}
impl VehicleContainerWire {
    /// Maximum expanded direct items in a vehicle part's inventory save.
    pub const MAX_ITEMS: usize = 512;

    fn write(&self, w: &mut PacketWriter) -> VResult<()> {
        w.write_pz_string_i16(&self.kind)?;
        w.write_bool(true);
        put_count(
            w,
            self.items.len(),
            Self::MAX_ITEMS,
            "vehicle container groups",
        )?;
        for item in &self.items {
            w.write_i32_be(1);
            put_item(w, item)?;
            check_limit("vehicle container", w.len(), MAX_FULL)?;
        }
        w.write_bool(false);
        require(self.capacity >= 0, "vehicle capacity")?;
        w.write_i32_be(self.capacity);
        Ok(())
    }
    fn read(r: &mut PacketReader<'_>) -> VResult<Self> {
        let kind = r.read_string_limited(256)?;
        r.read_bool()?;
        let n = count16(r, Self::MAX_ITEMS, "vehicle container groups")?;
        let mut items = Vec::new();
        let mut expanded = 0;
        for _ in 0..n {
            let count = r.read_u32_be()? as usize;
            require(count > 0, "vehicle item count")?;
            check_limit(
                "vehicle container items",
                count,
                Self::MAX_ITEMS - items.len(),
            )?;
            let first = read_item(r)?;
            expanded += first.len() * count;
            check_limit("expanded vehicle items", expanded, MAX_FULL)?;
            items.push(first);
            for _ in 1..count {
                let mut copy = items
                    .last()
                    .ok_or(ProtocolError::InvalidField("vehicle item group"))?
                    .clone();
                copy.get_mut(3..7)
                    .ok_or(ProtocolError::InvalidField("vehicle item ID"))?
                    .copy_from_slice(&r.read_i32_be()?.to_be_bytes());
                items.push(copy);
            }
        }
        r.read_bool()?;
        let capacity = r.read_i32_be()?;
        require(capacity >= 0, "vehicle capacity")?;
        Ok(Self {
            kind,
            capacity,
            items,
        })
    }
}

// Radio data has no length prefix. Consume the stock record, preserving it as one blob.
fn radio(r: &mut PacketReader<'_>) -> VResult<()> {
    r.read_string_limited(2048)?;
    r.read_bool()?;
    r.read_i32_be()?;
    r.read_i32_be()?;
    r.read_bool()?;
    floats::<2>(r)?;
    for _ in 0..4 {
        r.read_bool()?;
    }
    for _ in 0..3 {
        r.read_i32_be()?;
    }
    r.read_bool()?;
    r.read_bool()?;
    floats::<2>(r)?;
    r.read_i32_be()?;
    if r.read_bool()? {
        r.read_i32_be()?;
        let n = r.read_u32_be()? as usize;
        check_limit("radio presets", n, 128)?;
        for _ in 0..n {
            r.read_string_limited(512)?;
            r.read_i32_be()?;
        }
    }
    r.read_i16_be()?;
    r.read_i8()?;
    if r.read_bool()? {
        r.read_string_limited(1024)?;
    }
    r.read_bool()?;
    Ok(())
}

fn components(r: &mut PacketReader<'_>) -> VResult<()> {
    let n = usize::from(r.read_u8()?);
    check_limit("vehicle part components", n, 127)?;
    for _ in 0..n {
        let len = r.read_u32_be()? as usize;
        check_limit("vehicle component", len, 65536)?;
        require(len >= 2, "vehicle component type")?;
        r.read_bytes_exact(len)?;
    }
    Ok(())
}

pub(super) fn captured(
    r: &mut PacketReader<'_>,
    src: &[u8],
    read: impl FnOnce(&mut PacketReader<'_>) -> VResult<()>,
) -> VResult<Vec<u8>> {
    let from = r.position();
    read(r)?;
    Ok(src
        .get(from..r.position())
        .ok_or(ProtocolError::InvalidField("vehicle field range"))?
        .to_vec())
}

/// Script-matched fixtures and inventory for a newly projected part. The
/// decoder additionally retains native metadata not generated by the server.
pub struct VehiclePartSetup {
    pub installed: Option<Vec<u8>>,
    pub container: Option<VehicleContainerWire>,
    pub door: Option<VehicleDoorWire>,
    pub window: Option<(i8, bool)>,
    pub light: Option<bool>,
    pub content_amount: Option<f64>,
    pub mechanics: Option<[f32; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VehiclePartWire {
    pub id: String,
    pub condition: i32,
    pub installed: Option<Vec<u8>>,
    pub container: Option<VehicleContainerWire>,
    pub door: Option<VehicleDoorWire>,
    pub window: Option<(i8, bool)>,
    pub light: Option<bool>,
    pub content_amount: Option<f64>,
    created: bool,
    last_updated: f32,
    other_mod_data: LuaTable,
    device: Option<Vec<u8>>,
    light_data: ([f32; 4], i32),
    wheel_friction: f32,
    installer_skill: i32,
    suspension: [f32; 2],
    entity: Option<Vec<u8>>,
}
impl VehiclePartWire {
    /// # Errors
    /// Returns an error for invalid values in the installed item's script.
    pub fn from_installed(id: String, condition: i32, setup: VehiclePartSetup) -> VResult<Self> {
        let mut v = Self::new(id, condition);
        if let Some([friction, compression, damping]) = setup.mechanics {
            v.set_installed_mechanics(friction, compression, damping)?;
        }
        Ok(Self {
            installed: setup.installed,
            container: setup.container,
            door: setup.door,
            window: setup.window,
            light: setup.light,
            content_amount: setup.content_amount,
            ..v
        })
    }

    pub(super) fn new(id: String, condition: i32) -> Self {
        // The three seeded scripts inherit the same headlight template; the Lua
        // initializer overrides rear distance, intensity and longitudinal offset.
        let lamp = match id.as_str() {
            "HeadlightLeft" => [0.5, 2.5, 0.75, 36.0],
            "HeadlightRight" => [-0.5, 2.5, 0.75, 36.0],
            "HeadlightRearLeft" => [0.5, -1.6, 0.2, 3.0],
            "HeadlightRearRight" => [-0.5, -1.6, 0.2, 3.0],
            _ => [0.; 4],
        };
        Self {
            id,
            condition,
            installed: None,
            container: None,
            door: None,
            window: None,
            light: None,
            content_amount: None,
            created: true,
            last_updated: 0.,
            other_mod_data: Vec::new(),
            device: None,
            light_data: (lamp, 0),
            wheel_friction: 0.,
            installer_skill: 0,
            suspension: [0.; 2],
            entity: None,
        }
    }

    /// Compute installed part statistics from the stock item's script values.
    /// # Errors
    /// Returns an error for a nonfinite or negative mechanic statistic.
    fn set_installed_mechanics(
        &mut self,
        friction: f32,
        compression: f32,
        damping: f32,
    ) -> VResult<()> {
        require(
            [friction, compression, damping]
                .into_iter()
                .all(|n| n.is_finite() && n >= 0.),
            "vehicle part mechanics",
        )?;
        let normalized = 0.2 + 0.008 * self.condition.clamp(0, 100) as f32;
        let conditioned =
            |base: f32, min: f32| ((base * normalized).max(min) * 100.).round() / 100.;
        self.wheel_friction = if friction > 0. {
            (conditioned(friction, 0.2) + self.installer_skill as f32 * 0.1).min(2.3)
        } else {
            0.
        };
        self.suspension = [conditioned(compression, 0.6), conditioned(damping, 0.6)];
        Ok(())
    }

    pub(super) fn write(&self, w: &mut PacketWriter) -> VResult<()> {
        require(
            !self.id.is_empty() && self.id.len() <= 256,
            "vehicle part ID",
        )?;
        w.write_pz_string_i16(&self.id)?;
        w.write_bool(self.created);
        w.write_f32_be(finite(self.last_updated)?);
        w.write_bool(self.installed.is_some());
        if let Some(item) = &self.installed {
            put_item(w, item)?;
        }
        w.write_bool(self.container.is_some());
        if let Some(container) = &self.container {
            container.write(w)?;
        }
        let has_table = !self.other_mod_data.is_empty() || self.content_amount.is_some();
        w.write_bool(has_table);
        if has_table {
            let mut table = self.other_mod_data.clone();
            if let Some(v) = self.content_amount {
                require(v.is_finite() && v >= 0., "vehicle content amount")?;
                table.push((
                    LuaValue::String("contentAmount".into()),
                    LuaValue::Number(v),
                ));
            }
            let mut field = PacketWriter::new();
            write_table(&mut field, &table, 0)?;
            w.write_bytes(field.as_slice());
        }
        w.write_bool(self.device.is_some());
        if let Some(radio) = &self.device {
            w.write_bytes(radio);
        }
        w.write_bool(self.light.is_some());
        if let Some(active) = self.light {
            w.write_bool(active);
            write_floats(w, self.light_data.0)?;
            w.write_i32_be(self.light_data.1);
        }
        w.write_bool(self.door.is_some());
        if let Some(d) = &self.door {
            d.write(w);
        }
        w.write_bool(self.window.is_some());
        if let Some((c, open)) = self.window {
            w.write_i8(c);
            w.write_bool(open);
        }
        w.write_i32_be(self.condition);
        w.write_f32_be(finite(self.wheel_friction)?);
        w.write_i32_be(self.installer_skill);
        write_floats(w, self.suspension)?;
        w.write_bool(self.entity.is_some());
        if let Some(e) = &self.entity {
            w.write_bytes(e);
        }
        Ok(())
    }

    pub(super) fn read(r: &mut PacketReader<'_>, src: &[u8]) -> VResult<Self> {
        let id = r.read_string_limited(256)?;
        require(!id.is_empty(), "vehicle part ID")?;
        let mut v = Self::new(id, 0);
        v.created = r.read_bool()?;
        v.last_updated = finite(r.read_f32_be()?)?;
        if r.read_bool()? {
            v.installed = Some(read_item(r)?);
        }
        if r.read_bool()? {
            v.container = Some(VehicleContainerWire::read(r)?);
        }
        if r.read_bool()? {
            for (k, val) in read_table(r, 0)? {
                match (&k, &val) {
                    (LuaValue::String(key), LuaValue::Number(n)) if key == "contentAmount" => {
                        require(*n >= 0., "vehicle content amount")?;
                        v.content_amount = Some(*n);
                    }
                    _ => v.other_mod_data.push((k, val)),
                }
            }
        }
        if r.read_bool()? {
            v.device = Some(captured(r, src, radio)?);
        }
        if r.read_bool()? {
            v.light = Some(r.read_bool()?);
            v.light_data = (floats(r)?, r.read_i32_be()?);
        }
        if r.read_bool()? {
            v.door = Some(VehicleDoorWire::read(r)?);
        }
        if r.read_bool()? {
            v.window = Some((r.read_i8()?, r.read_bool()?));
        }
        v.condition = r.read_i32_be()?;
        v.wheel_friction = finite(r.read_f32_be()?)?;
        v.installer_skill = r.read_i32_be()?;
        v.suspension = floats(r)?;
        if r.read_bool()? {
            v.entity = Some(captured(r, src, components)?);
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_tires_and_suspension_use_native_condition_scaling() {
        let mut tire = VehiclePartWire::new("TireFrontLeft".into(), 51);
        tire.set_installed_mechanics(1.4, 0., 0.).unwrap();
        assert_eq!(tire.wheel_friction, 0.85);
        assert_eq!(tire.suspension, [0.6, 0.6]);
        let mut suspension = VehiclePartWire::new("SuspensionFrontLeft".into(), 100);
        suspension.set_installed_mechanics(0., 3.83, 2.88).unwrap();
        assert_eq!(suspension.suspension, [3.83, 2.88]);
        assert!(
            suspension
                .set_installed_mechanics(f32::NAN, 0., 0.)
                .is_err()
        );
    }
}
