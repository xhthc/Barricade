/// Subtype zero, initial variables without an active weather period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClimateManagerPacket {
    pub variables: [f32; 13],
    pub colors: [[f32; 4]; 4],
    pub snow: bool,
    pub air_snow_wind: [f32; 6],
    pub daily_fog: bool,
    pub fog_strength: f32,
    pub winter_sprites: bool,
}

impl Default for ClimateManagerPacket {
    fn default() -> Self {
        Self {
            // Clear morning, ambient/daylight 0.85 and view distance 42.
            variables: [
                0.04, 0.35, 0.0, 0.0, 12.0, 0.0, 0.2, 0.0, 0.25, 0.85, 42.0, 0.85, 0.55,
            ],
            colors: [
                [0.58, 0.08, 0.14, 0.2],
                [0.4, 0.44, 0.49, 0.56],
                [0.9, 0.9, 0.95, 1.0],
                [0.9, 0.9, 0.95, 1.0],
            ],
            snow: false,
            air_snow_wind: [0.0, 0.0, 0.0, 0.0, 0.0, 0.2],
            daily_fog: false,
            fog_strength: 0.0,
            winter_sprites: false,
        }
    }
}

impl ClimateManagerPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(r.read_u8()? == 0, "climate subtype")?;
        let variables = read_floats(&mut r)?;
        let mut colors = [[0.0; 4]; 4];
        for color in &mut colors {
            *color = read_floats(&mut r)?;
        }
        let snow = r.read_bool()?;
        let air_snow_wind = read_floats(&mut r)?;
        let daily_fog = r.read_bool()?;
        let [fog_strength] = read_floats(&mut r)?;
        let winter_sprites = r.read_bool()?;
        require(!r.read_bool()?, "active weather period")?;
        r.ensure_eof()?;
        Ok(Self {
            variables,
            colors,
            snow,
            air_snow_wind,
            daily_fog,
            fog_strength,
            winter_sprites,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::with_capacity(149);
        w.write_u8(0);
        floats(&mut w, &self.variables)?;
        for color in &self.colors {
            floats(&mut w, color)?;
        }
        w.write_bool(self.snow);
        floats(&mut w, &self.air_snow_wind)?;
        w.write_bool(self.daily_fog);
        floats(&mut w, &[self.fog_strength])?;
        w.write_bool(self.winter_sprites);
        w.write_bool(false);
        Ok(frame(packet_id::CLIMATE_MANAGER, w))
    }
}

/// Admin panel sends subtype 6, requests subtype 5, and receives subtype 4.
/// The script-defined arrays contain 13 climate floats, two colors with two RGBA
/// components each, and a single climate boolean.
#[derive(Clone, Debug, PartialEq)]
pub struct ClimateAdminVars {
    pub numbers: [(bool, f32); 13],
    pub colors: [(bool, [[f32; 4]; 2]); 2],
    pub snow: (bool, bool),
}
impl Default for ClimateAdminVars {
    fn default() -> Self {
        Self {
            numbers: [(false, 0.); 13],
            colors: [(false, [[0.; 4]; 2]); 2],
            snow: (false, false),
        }
    }
}
impl ClimateAdminVars {
    pub fn from_packet(packet: &ClimateManagerPacket) -> Self {
        let mut v = Self::default();
        for (entry, value) in v.numbers.iter_mut().zip(packet.variables) {
            entry.1 = value;
        }
        for (pair, colors) in v.colors.iter_mut().zip(packet.colors.as_chunks::<2>().0) {
            pair.1 = *colors;
        }
        v.snow.1 = packet.snow;
        v
    }
    fn valid(&self) -> Result<(), ProtocolError> {
        for (i, (on, value)) in self.numbers.iter().enumerate() {
            let range = match i {
                4 => -100.0..=100.0,
                7 => -1.0..=1.0,
                10 => 0.0..=100.0,
                _ => 0.0..=1.0,
            };
            require(
                value.is_finite() && (!*on || range.contains(value)),
                "admin climate value",
            )?;
        }
        require(
            self.colors.iter().all(|(on, colors)| {
                colors
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite() && (!*on || (0.0..=1.0).contains(v)))
            }),
            "admin climate color",
        )
    }
    pub fn apply(&self, packet: &mut ClimateManagerPacket) {
        for ((on, value), field) in self.numbers.iter().zip(packet.variables.iter_mut()) {
            if *on {
                *field = *value;
            }
        }
        for ((on, color), fields) in self.colors.iter().zip(packet.colors.as_chunks_mut::<2>().0) {
            if *on {
                *fields = *color;
            }
        }
        if self.snow.0 {
            packet.snow = self.snow.1;
        }
    }
}
impl crate::packets::PacketDecode for ClimateAdminVars {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        require(matches!(r.read_u8()?, 4 | 6), "admin climate kind")?;
        let mut v = Self::default();
        for entry in &mut v.numbers {
            *entry = (r.read_bool()?, r.read_f32_be()?);
        }
        for entry in &mut v.colors {
            *entry = (r.read_bool()?, [read_floats(&mut r)?, read_floats(&mut r)?]);
        }
        v.snow = (r.read_bool()?, r.read_bool()?);
        r.ensure_eof()?;
        v.valid()?;
        Ok(v)
    }
}
impl crate::packets::PacketEncode for ClimateAdminVars {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.valid()?;
        let mut w = PacketWriter::new();
        w.write_u8(4);
        for &(on, value) in &self.numbers {
            w.write_bool(on);
            w.write_f32_be(value);
        }
        for (on, color) in &self.colors {
            w.write_bool(*on);
            for c in color {
                floats(&mut w, c)?;
            }
        }
        w.write_bool(self.snow.0);
        w.write_bool(self.snow.1);
        Ok(frame(packet_id::CLIMATE_MANAGER, w))
    }
}

#[cfg(test)]
mod climate_admin_tests {
    use super::*;
    use crate::packets::{PacketDecode, PacketEncode};
    #[test]
    fn native_admin_climate_records_have_fixed_array_lengths() {
        let mut v = ClimateAdminVars::default();
        v.numbers[4] = (true, -10.);
        let f = v.encode().unwrap();
        let b = &f.payload;
        assert_eq!(b.len(), 134);
        assert_eq!(b[0], 4);
        assert_eq!(&b[21..26], &[1, 193, 32, 0, 0]);
        assert_eq!(ClimateAdminVars::decode(b).unwrap(), v);
        let mut update = b.to_vec();
        update[0] = 6;
        assert_eq!(ClimateAdminVars::decode(&update).unwrap(), v);
        for n in 0..update.len() {
            assert!(ClimateAdminVars::decode(&update[..n]).is_err());
        }
        let mut packet = ClimateManagerPacket::default();
        v.apply(&mut packet);
        assert_eq!(packet.variables[4], -10.);
        update[22..26].copy_from_slice(&f32::NAN.to_be_bytes());
        assert!(ClimateAdminVars::decode(&update).is_err());
    }
}
