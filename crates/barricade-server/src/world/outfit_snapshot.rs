use super::{LIMITS, StorageError};
use crate::world::{ItemId, WorldState, outfit_items::OutfitVisual};
use barricade_protocol::{PacketReader, PacketWriter};

pub(super) const TAG: &[u8; 4] = b"OWV1";

impl WorldState {
    pub(super) fn write_outfit_items(&self, w: &mut PacketWriter) -> Result<(), StorageError> {
        if self.outfit_items.is_empty() {
            return Ok(());
        }
        if self.outfit_items.len() > LIMITS.max_collection_len {
            return Err(StorageError::InvalidLength);
        }
        w.write_bytes(TAG);
        w.write_u32_be(self.outfit_items.len() as u32);
        for (&id, visual) in &self.outfit_items {
            w.write_u64_be(id.0);
            w.write_pz_string_i16(&visual.slot)?;
            for ix in visual.textures {
                w.write_u8(ix.unwrap_or(u8::MAX));
            }
            w.write_bool(visual.tint.is_some());
            if let Some(rgb) = visual.tint {
                w.write_bytes(&rgb);
            }
            if w.len() > LIMITS.max_bytes_len {
                return Err(StorageError::InvalidLength);
            }
        }
        Ok(())
    }

    pub(super) fn read_outfit_items(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), StorageError> {
        if r.read_bytes_exact(4)? != TAG {
            return Err(StorageError::InvalidData("outfit visual section"));
        }
        let count = r.read_u32_be()? as usize;
        if count > self.items.len()
            || count > LIMITS.max_collection_len
            || count > r.remaining() / 14
        {
            return Err(StorageError::InvalidLength);
        }
        for _ in 0..count {
            let id = ItemId(r.read_u64_be()?);
            let slot = r.read_pz_string_i16()?;
            let raw = [r.read_u8()?, r.read_u8()?];
            let textures = raw.map(|n| (n != u8::MAX).then_some(n));
            let tint = if r.read_bool()? {
                Some([r.read_u8()?, r.read_u8()?, r.read_u8()?])
            } else {
                None
            };
            if slot.is_empty()
                || slot.len() > 256
                || textures.iter().flatten().any(|ix| *ix > 127)
                || !self.items.contains_key(&id)
                || self
                    .outfit_items
                    .insert(
                        id,
                        OutfitVisual {
                            slot,
                            textures,
                            tint,
                        },
                    )
                    .is_some()
            {
                return Err(StorageError::InvalidData("invalid outfit visual"));
            }
        }
        Ok(())
    }
}
