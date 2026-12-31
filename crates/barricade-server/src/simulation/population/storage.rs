use barricade_core::SquareCoord;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

use super::*;

const TAG: &[u8; 4] = b"ZPOP";
fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("invalid zombie population")
}

fn read_time(r: &mut PacketReader<'_>, minimum: f32) -> Result<f32, ProtocolError> {
    let v = r.read_f32_be()?;
    if v.is_finite() && v >= minimum {
        Ok(v)
    } else {
        Err(invalid())
    }
}

impl WorldState {
    /// Counts for an observed chunk, including currently materialized survivors.
    pub fn saved_zombie_count(&self, c: ChunkCoord) -> Option<u32> {
        self.zombie_population.saved_count(c)
    }

    pub(in crate::world) fn write_zombie_population(
        &self,
        w: &mut PacketWriter,
        max: usize,
    ) -> Result<(), ProtocolError> {
        self.zombie_population.write(w, max)
    }

    pub(in crate::world) fn read_zombie_population(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        self.zombie_population = ZombiePopulationDirector::read(r)?;
        Ok(())
    }
}

impl ZombiePopulationDirector {
    fn saved_count(&self, c: ChunkCoord) -> Option<u32> {
        let p = self;
        let outside = p
            .cells
            .get(&cell_key(c))
            .and_then(|cell| cell.patches.get(&index(c)));
        let lo = PopulationKey {
            x: c.x,
            y: c.y,
            z: i8::MIN,
            room: i32::MIN,
        };
        let hi = PopulationKey {
            x: c.x,
            y: c.y,
            z: i8::MAX,
            room: i32::MAX,
        };
        let mut indoors = p.indoor.range(lo..=hi).peekable();
        if outside.is_none() && indoors.peek().is_none() {
            return None;
        }
        Some(
            outside.map_or(0, |p| u32::from(p.count))
                + indoors.map(|(_, n)| u32::from(*n)).sum::<u32>(),
        )
    }

    fn write(&self, w: &mut PacketWriter, max: usize) -> Result<(), ProtocolError> {
        let p = self;
        if p.cells.is_empty() && p.indoor.is_empty() && p.buildings.is_empty() {
            return Ok(());
        }
        w.write_bytes(TAG);
        w.write_u32_be(p.cells.len() as u32);
        for (&(x, y), cell) in &p.cells {
            w.write_i32_be(x);
            w.write_i32_be(y);
            w.write_bool(cell.native());
            w.write_f32_be(cell.created_at);
            w.write_f32_be(cell.last_repop);
            w.write_f32_be(cell.last_redistribute);
            if cell.native() {
                for &n in &cell.bases {
                    w.write_u16_be(n);
                }
            }
            w.write_u16_be(cell.patches.len() as u16);
            for (&i, p) in &cell.patches {
                w.write_u16_be(i);
                w.write_u16_be(p.base);
                w.write_u16_be(p.count);
                w.write_f32_be(p.last_seen);
                w.write_f32_be(p.last_respawn);
            }
            if w.len() > max {
                return Err(ProtocolError::InvalidField("population save size"));
            }
        }
        w.write_u32_be(p.indoor.len() as u32);
        for (&k, &count) in &p.indoor {
            w.write_i32_be(k.x);
            w.write_i32_be(k.y);
            w.write_i8(k.z);
            w.write_i32_be(k.room);
            w.write_u16_be(count);
        }
        w.write_u32_be(p.buildings.len() as u32);
        for &id in &p.buildings {
            w.write_u64_be(id);
        }
        if w.len() > max {
            return Err(ProtocolError::InvalidField("population save size"));
        }
        Ok(())
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        if r.read_bytes_exact(TAG.len())? != TAG {
            return Err(invalid());
        }
        let count = r.read_u32_be()? as usize;
        if count > MAX_CELLS || count > r.remaining() / 23 {
            return Err(invalid());
        }
        let mut population = ZombiePopulationDirector::default();
        for _ in 0..count {
            let key = (r.read_i32_be()?, r.read_i32_be()?);
            if !(-4096..=4096).contains(&key.0) || !(-4096..=4096).contains(&key.1) {
                return Err(invalid());
            }
            let native = r.read_bool()?;
            let created_at = read_time(r, 0.0)?;
            let last_repop = read_time(r, 0.0)?;
            let last_redistribute = read_time(r, 0.0)?;
            let bases = if native {
                let mut values = Vec::with_capacity(CHUNKS);
                for _ in 0..CHUNKS {
                    let v = r.read_u16_be()?;
                    if v > MAX_PER_CHUNK {
                        return Err(invalid());
                    }
                    values.push(v);
                }
                values.into_boxed_slice()
            } else {
                Box::new([])
            };
            let mut cell = PopulationCell::new(bases, created_at);
            cell.last_repop = last_repop;
            cell.last_redistribute = last_redistribute;
            let n = usize::from(r.read_u16_be()?);
            if n > CHUNKS || n > r.remaining() / 14 || n > MAX_PATCHES - population.patches {
                return Err(invalid());
            }
            for _ in 0..n {
                let i = r.read_u16_be()?;
                let patch = Patch {
                    base: r.read_u16_be()?,
                    count: r.read_u16_be()?,
                    last_seen: read_time(r, UNSEEN)?,
                    last_respawn: read_time(r, 0.0)?,
                };
                if usize::from(i) >= CHUNKS
                    || patch.base > MAX_PER_CHUNK
                    || patch.count > MAX_PER_CHUNK
                    || cell.patches.insert(i, patch).is_some()
                {
                    return Err(invalid());
                }
            }
            population.patches += n;
            if population.cells.insert(key, cell).is_some() {
                return Err(invalid());
            }
        }
        let n = r.read_u32_be()? as usize;
        if n > MAX_INDOOR || n > r.remaining() / 15 {
            return Err(invalid());
        }
        for _ in 0..n {
            let key = PopulationKey {
                x: r.read_i32_be()?,
                y: r.read_i32_be()?,
                z: r.read_i8()?,
                room: r.read_i32_be()?,
            };
            let count = r.read_u16_be()?;
            if !bounded_coord(key.coord())
                || !SquareCoord::is_valid_z(key.z)
                || key.room < STRAY
                || key.room == OUTDOOR
                || count > MAX_PER_CHUNK
                || population.indoor.insert(key, count).is_some()
            {
                return Err(invalid());
            }
        }
        let n = r.read_u32_be()? as usize;
        if n > MAX_INDOOR || n > r.remaining() / 8 {
            return Err(invalid());
        }
        for _ in 0..n {
            if !population.buildings.insert(r.read_u64_be()?) {
                return Err(invalid());
            }
        }
        Ok(population)
    }
}
