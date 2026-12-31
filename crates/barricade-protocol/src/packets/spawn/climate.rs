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
