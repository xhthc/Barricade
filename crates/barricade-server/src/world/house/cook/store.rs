use super::{FoodThermal, ItemId, ObjectKey, WorldState};
use crate::world::storage_codec::{count, read_square, write_square};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

impl WorldState {
    pub(in crate::world) fn write_cooking(
        &self,
        w: &mut PacketWriter,
    ) -> Result<(), ProtocolError> {
        let c = &self.cooking;
        if c.ovens.is_empty() && c.items.is_empty() {
            return Ok(());
        }
        w.write_bytes(b"COOK");
        w.write_f32_be(c.minute_remainder);
        w.write_u32_be(
            u32::try_from(c.ovens.len()).map_err(|_| ProtocolError::InvalidField("oven count"))?,
        );
        for (k, v) in &c.ovens {
            write_square(w, k.square);
            w.write_u8(k.object_index);
            w.write_f32_be(*v);
        }
        w.write_u32_be(
            u32::try_from(c.items.len())
                .map_err(|_| ProtocolError::InvalidField("cooking item count"))?,
        );
        for (id, t) in &c.items {
            w.write_u64_be(id.0);
            w.write_f32_be(t.heat);
            w.write_f32_be(t.cooking_time);
            w.write_bool(t.cooked);
            w.write_bool(t.burnt);
        }
        Ok(())
    }
    pub(in crate::world) fn read_cooking(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        if r.read_bytes_exact(4)? != b"COOK" {
            return Err(ProtocolError::InvalidField("cooking section"));
        }
        let rem = r.read_f32_be()?;
        if !(0.0..60.0).contains(&rem) {
            return Err(ProtocolError::InvalidField("cooking remainder"));
        }
        self.cooking.minute_remainder = rem;
        let ovens = count(r, 14, ProtocolError::InvalidField("oven count"))?;
        for _ in 0..ovens {
            let key = ObjectKey {
                square: read_square(r, ProtocolError::InvalidField("oven square"))?,
                object_index: r.read_u8()?,
            };
            let heat = r.read_f32_be()?;
            if !self.stoves.contains_key(&key)
                || !(0.0..=1000.).contains(&heat)
                || self.cooking.ovens.insert(key, heat).is_some()
            {
                return Err(ProtocolError::InvalidField("oven heat"));
            }
        }
        let records = count(r, 18, ProtocolError::InvalidField("cooking item count"))?;
        for _ in 0..records {
            let id = ItemId(r.read_u64_be()?);
            let t = FoodThermal {
                heat: r.read_f32_be()?,
                cooking_time: r.read_f32_be()?,
                cooked: r.read_bool()?,
                burnt: r.read_bool()?,
            };
            if !t.valid()
                || !self.items.contains_key(&id)
                || self.cooking.items.insert(id, t).is_some()
            {
                return Err(ProtocolError::InvalidField("food heat"));
            }
        }
        Ok(())
    }
}
