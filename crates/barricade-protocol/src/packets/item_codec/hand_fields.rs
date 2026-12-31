use super::{PacketWriter, ProtocolError, require};
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeaponWireState {
    pub clip: bool,
    pub chamber: bool,
    pub jammed: bool,
    pub parts: Vec<Vec<u8>>,
}
impl WeaponWireState {
    pub(in crate::packets) fn header(&self) -> Result<u32, ProtocolError> {
        require(
            self.parts.len() <= 32 && self.parts.iter().all(|b| (8..=60_000).contains(&b.len())),
            "weapon attachment list",
        )?;
        Ok((u32::from(self.clip) << 19)
            | (u32::from(self.chamber) << 20)
            | (u32::from(self.jammed) << 21)
            | (u32::from(!self.parts.is_empty()) << 10))
    }
    pub(in crate::packets) fn write_parts(
        &self,
        w: &mut PacketWriter,
    ) -> Result<(), ProtocolError> {
        if self.parts.is_empty() {
            return Ok(());
        }
        w.write_u8(self.parts.len() as u8);
        for b in &self.parts {
            w.write_bytes(b);
            require(w.len() <= 60_000, "weapon attachment budget")?;
        }
        Ok(())
    }
}
