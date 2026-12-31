//! Optional, bounded v5 extension. Old worlds without it retain their original initial conditions.
use super::{Generator, GunState, Infection, ItemId, SavedPart, WorldLife, WorldState};
use crate::world::storage_codec::{read_key, write_key};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

const MAX_RECORDS: u32 = 100_000;
fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("world-life snapshot")
}
fn count(n: usize) -> Result<u32, ProtocolError> {
    u32::try_from(n)
        .ok()
        .filter(|n| *n <= MAX_RECORDS)
        .ok_or_else(invalid)
}
fn read_count(r: &mut PacketReader<'_>) -> Result<u32, ProtocolError> {
    let n = r.read_u32_be()?;
    if n > MAX_RECORDS {
        return Err(invalid());
    }
    Ok(n)
}
impl WorldState {
    pub(crate) fn write_life(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        let life = &self.life;
        if life.hours == 2.0
            && life.generators.is_empty()
            && life.petrol_left.is_empty()
            && life.guns.is_empty()
            && life.infections.is_empty()
            && life.risen.is_empty()
        {
            return Ok(());
        }
        w.write_bytes(b"W3LF");
        w.write_f64_be(life.hours);
        w.write_u32_be(count(life.generators.len())?);
        for (&k, g) in &life.generators {
            write_key(w, k);
            w.write_f32_be(g.fuel);
            w.write_i32_be(g.condition);
            w.write_bool(g.active);
            w.write_bool(g.connected);
            w.write_i32_be(g.last_hour);
        }
        w.write_u32_be(count(life.petrol_left.len())?);
        for (id, amt) in &life.petrol_left {
            w.write_u64_be(id.0);
            w.write_f32_be(*amt);
        }
        w.write_u32_be(count(life.guns.len())?);
        for (id, g) in &life.guns {
            w.write_u64_be(id.0);
            w.write_bool(g.clip);
            w.write_bool(g.chamber);
            w.write_bool(g.jammed);
            w.write_u8(u8::try_from(g.parts.len()).map_err(|_| invalid())?);
            for (slot, p) in &g.parts {
                w.write_pz_string_i16(slot)?;
                w.write_i32_be(p.id);
                w.write_pz_string_i16(&p.ty)?;
                w.write_u16_be(p.condition);
            }
        }
        w.write_u32_be(count(life.infections.len())?);
        for (user, i) in &life.infections {
            w.write_pz_string_i16(user)?;
            w.write_f64_be(i.onset);
            w.write_f64_be(i.duration);
        }
        w.write_u32_be(count(life.risen.len())?);
        for (&body, &due) in &life.risen {
            w.write_i16_be(body);
            w.write_f64_be(due);
        }
        Ok(())
    }
    // Caller has consumed W3LF; reject malformed tails without reusing partially decoded state.
    pub(crate) fn read_life(&mut self, r: &mut PacketReader<'_>) -> Result<(), ProtocolError> {
        let mut next = WorldLife {
            hours: r.read_f64_be()?,
            ..Default::default()
        };
        if !(0.0..=f64::from(i32::MAX - 1) * 24.0).contains(&next.hours) {
            return Err(invalid());
        }
        for _ in 0..read_count(r)? {
            let k = read_key(r)?;
            let g = Generator {
                fuel: r.read_f32_be()?,
                condition: r.read_i32_be()?,
                active: r.read_bool()?,
                connected: r.read_bool()?,
                last_hour: r.read_i32_be()?,
            };
            if !g.valid() || next.generators.insert(k, g).is_some() {
                return Err(invalid());
            }
        }
        for _ in 0..read_count(r)? {
            let id = ItemId(r.read_u64_be()?);
            let amt = r.read_f32_be()?;
            if id.0 == 0
                || !(0.0..=10.0).contains(&amt)
                || next.petrol_left.insert(id, amt).is_some()
            {
                return Err(invalid());
            }
        }
        for _ in 0..read_count(r)? {
            let id = ItemId(r.read_u64_be()?);
            let mut g = GunState {
                clip: r.read_bool()?,
                chamber: r.read_bool()?,
                jammed: r.read_bool()?,
                ..Default::default()
            };
            let n = r.read_u8()?;
            if n > 32 {
                return Err(invalid());
            }
            for _ in 0..n {
                let slot = r.read_pz_string_i16()?;
                let p = SavedPart {
                    id: r.read_i32_be()?,
                    ty: r.read_pz_string_i16()?,
                    condition: r.read_u16_be()?,
                };
                if slot.len() > 128
                    || p.ty.len() > 256
                    || slot.is_empty()
                    || p.id <= 0
                    || p.ty.is_empty()
                    || g.parts.insert(slot, p).is_some()
                {
                    return Err(invalid());
                }
            }
            if id.0 == 0 || next.guns.insert(id, g).is_some() {
                return Err(invalid());
            }
        }
        for _ in 0..read_count(r)? {
            let u = r.read_pz_string_i16()?;
            let i = Infection {
                onset: r.read_f64_be()?,
                duration: r.read_f64_be()?,
            };
            if u.len() > 128
                || u.is_empty()
                || !(0.0..=next.hours).contains(&i.onset)
                || !(-1.0..=420.0).contains(&i.duration)
                || next.infections.insert(u, i).is_some()
            {
                return Err(invalid());
            }
        }
        for _ in 0..read_count(r)? {
            let id = r.read_i16_be()?;
            let due = r.read_f64_be()?;
            if id < 0 || !due.is_finite() || due < 0.0 || next.risen.insert(id, due).is_some() {
                return Err(invalid());
            }
        }
        if next.risen.keys().any(|id| !self.is_player_body(*id)) {
            return Err(invalid());
        }
        self.life = next;
        Ok(())
    }
}
impl WorldState {
    pub(crate) fn validate_life(&self) -> Result<(), ProtocolError> {
        let mut parts = std::collections::BTreeSet::new();
        if self.life.petrol_left.keys().any(|id| {
            self.get_item(*id)
                .is_none_or(|r| r.full_type != "Base.PetrolCan")
        }) {
            return Err(invalid());
        }
        for (id, g) in &self.life.guns {
            if self.get_item(*id).is_none() {
                return Err(invalid());
            }
            for part in g.parts.values() {
                let id = ItemId(part.id as u64);
                if self.get_item(id).is_some() || id.0 >= self.next_item_id() || !parts.insert(id) {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}
