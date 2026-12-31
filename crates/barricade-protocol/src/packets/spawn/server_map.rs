use super::{
    GamePacketFrame, PacketWriter, ProtocolError, ServerMapPacket, WorldPos, frame, packet_id,
    require,
};

impl ServerMapPacket {
    pub fn initial(slot: u8, pos: WorldPos) -> Self {
        Self::all_loaded(slot, pos, 13)
    }

    pub fn for_grid(slot: u8, pos: WorldPos, width: u8) -> Result<Self, ProtocolError> {
        Self::check_header(slot, width)?;
        Ok(if width == 13 {
            Self::initial(slot, pos)
        } else {
            Self::all_loaded(slot, pos, width)
        })
    }

    fn all_loaded(slot: u8, pos: WorldPos, width: u8) -> Self {
        Self {
            slot,
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            chunk_grid_width: width,
            loaded: vec![true; Self::flag_count(width)],
        }
    }

    pub(super) fn flag_count(width: u8) -> usize {
        let span = usize::from(width.saturating_sub(1)) * 8;
        let side = span.div_ceil(64) + 1;
        side * side
    }

    pub(super) fn check_header(slot: u8, width: u8) -> Result<(), ProtocolError> {
        require(slot < 4 && (12..=20).contains(&width), "ServerMap header")
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Self::check_header(self.slot, self.chunk_grid_width)?;
        require(
            self.loaded.len() == Self::flag_count(self.chunk_grid_width),
            "ServerMap cell count",
        )?;
        let mut w = PacketWriter::new();
        w.write_u8(self.slot);
        w.write_i32_be(self.x);
        w.write_i32_be(self.y);
        w.write_u8(self.chunk_grid_width);
        for &b in &self.loaded {
            w.write_bool(b);
        }
        w.write_u32_be(0);
        Ok(frame(packet_id::SERVER_MAP, w))
    }
}
