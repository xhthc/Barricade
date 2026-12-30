use barricade_core::{CHUNK_SIZE_SQUARES, ChunkCoord, MAX_Z_LEVEL, SquareCoord};
use bytes::Bytes;

use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_CHUNKS: usize = 20 * 20;
const PART: usize = 1000;
const MAX_COMPRESSED: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipRequest {
    pub req_id: i32,
    pub coord: ChunkCoord,
    pub client_crc: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestZipList {
    pub entries: Vec<ZipRequest>,
}

impl RequestZipList {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let n = r.read_u32_be()? as usize;
        require(
            (1..=MAX_CHUNKS).contains(&n) && r.remaining() == 20 * n,
            "zip request count",
        )?;
        let mut entries = Vec::with_capacity(n);
        for _ in 0..n {
            entries.push(ZipRequest {
                req_id: r.read_i32_be()?,
                coord: ChunkCoord {
                    x: r.read_i32_be()?,
                    y: r.read_i32_be()?,
                },
                client_crc: r.read_i64_be()?,
            });
        }
        Ok(Self { entries })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let n = self.entries.len();
        require((1..=MAX_CHUNKS).contains(&n), "zip request count")?;
        let mut w = PacketWriter::with_capacity(4 + 20 * n);
        w.write_u32_be(n as u32);
        for entry in &self.entries {
            w.write_i32_be(entry.req_id);
            w.write_i32_be(entry.coord.x);
            w.write_i32_be(entry.coord.y);
            w.write_i64_be(entry.client_crc);
        }
        Ok(frame(packet_id::REQUEST_ZIP_LIST, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkObjectStateRequest {
    pub chunks: Vec<ChunkCoord>,
}

impl ChunkObjectStateRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let n = r.read_u32_be()? as usize;
        require(
            (2..=2 * MAX_CHUNKS).contains(&n) && n.is_multiple_of(2) && r.remaining() == 2 * n,
            "chunk coordinate count",
        )?;
        let mut chunks = Vec::with_capacity(n / 2);
        for _ in 0..n / 2 {
            chunks.push(ChunkCoord {
                x: r.read_i16_be()?.into(),
                y: r.read_i16_be()?.into(),
            });
        }
        Ok(Self { chunks })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let n = self.chunks.len();
        require((1..=MAX_CHUNKS).contains(&n), "chunk coordinate count")?;
        let mut w = PacketWriter::with_capacity(4 + 4 * n);
        w.write_u32_be((n * 2) as u32);
        for coord in &self.chunks {
            for value in [coord.x, coord.y] {
                w.write_i16_be(
                    i16::try_from(value)
                        .map_err(|_| ProtocolError::InvalidField("chunk coordinate"))?,
                );
            }
        }
        Ok(frame(packet_id::CHUNK_OBJECT_STATE_REQUEST, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentChunk {
    pub req_id: i32,
    pub total_bytes: usize,
    pub offset: usize,
    pub data: Bytes,
}

impl SentChunk {
    pub fn split(
        req_id: i32,
        data: impl AsRef<[u8]> + Send + 'static,
    ) -> Result<Vec<Self>, ProtocolError> {
        let data = Bytes::from_owner(data);
        let total_bytes = data.len();
        require(
            (1..=MAX_COMPRESSED).contains(&total_bytes),
            "compressed chunk size",
        )?;
        Ok((0..total_bytes)
            .step_by(PART)
            .map(|offset| Self {
                req_id,
                total_bytes,
                offset,
                data: data.slice(offset..(offset + PART).min(total_bytes)),
            })
            .collect())
    }

    fn validate(total: usize, offset: usize, len: usize) -> Result<(), ProtocolError> {
        require(
            total <= MAX_COMPRESSED
                && offset < total
                && offset.is_multiple_of(PART)
                && len == PART.min(total - offset),
            "SentChunk range",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let req_id = r.read_i32_be()?;
        let parts = r.read_u32_be()? as usize;
        let index = r.read_u32_be()? as usize;
        let total_bytes = r.read_u32_be()? as usize;
        let offset = r.read_u32_be()? as usize;
        let len = r.read_u32_be()? as usize;
        Self::validate(total_bytes, offset, len)?;
        require(
            parts == total_bytes.div_ceil(PART) && index == offset / PART && r.remaining() == len,
            "SentChunk part",
        )?;
        Ok(Self {
            req_id,
            total_bytes,
            offset,
            data: Bytes::copy_from_slice(r.read_remaining()),
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Self::validate(self.total_bytes, self.offset, self.data.len())?;
        let mut w = PacketWriter::with_capacity(24 + self.data.len());
        w.write_i32_be(self.req_id);
        for n in [
            self.total_bytes.div_ceil(PART),
            self.offset / PART,
            self.total_bytes,
            self.offset,
            self.data.len(),
        ] {
            w.write_u32_be(n as u32);
        }
        w.write_bytes(&self.data);
        Ok(frame(packet_id::SENT_CHUNK, w))
    }
}

const PLANE: usize = (CHUNK_SIZE_SQUARES * CHUNK_SIZE_SQUARES) as usize;
const MAX_REGION: usize = 65536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoRegionServerPacket {
    pub timestamp: i64,
    /// One flag per square, in ascending 8x8 planes from z = 0.
    pub chunks: Vec<(ChunkCoord, Vec<u8>)>,
}

impl IsoRegionServerPacket {
    pub fn minimal(timestamp: i64, coord: ChunkCoord) -> Self {
        Self {
            timestamp,
            chunks: vec![(coord, vec![0x10; PLANE])],
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("IsoRegion", payload.len(), MAX_REGION)?;
        let mut r = PacketReader::new(payload);
        let timestamp = r.read_i64_be()?;
        let len = r.read_u32_be()? as usize;
        require(len == r.remaining() + 4, "region length")?;
        let n = r.read_u32_be()? as usize;
        require(
            (1..=MAX_CHUNKS).contains(&n) && n * (28 + PLANE) <= r.remaining(),
            "region chunk count",
        )?;
        let mut chunks = Vec::with_capacity(n);
        for _ in 0..n {
            let outer = r.read_u32_be()? as usize;
            require(r.read_u32_be()? == 253, "region world version")?;
            let coord = ChunkCoord {
                x: r.read_i32_be()?,
                y: r.read_i32_be()?,
            };
            let inner = r.read_u32_be()? as usize;
            let max_z = r.read_u32_be()? as usize;
            let size = r.read_u32_be()? as usize;
            require(
                max_z <= MAX_Z_LEVEL as usize
                    && size == (max_z + 1) * PLANE
                    && inner == size + 12
                    && outer == size + 28,
                "region plane length",
            )?;
            chunks.push((coord, r.read_bytes_exact(size)?.to_vec()));
        }
        r.ensure_eof()?;
        Ok(Self { timestamp, chunks })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            (1..=MAX_CHUNKS).contains(&self.chunks.len()),
            "region chunk count",
        )?;
        let mut len = 16;
        for (_, data) in &self.chunks {
            let n = data.len();
            require(
                n.is_multiple_of(PLANE) && (1..=MAX_Z_LEVEL as usize + 1).contains(&(n / PLANE)),
                "region planes",
            )?;
            len += 28 + n;
            check_limit("IsoRegion", len, MAX_REGION)?;
        }
        let mut w = PacketWriter::with_capacity(len);
        w.write_i64_be(self.timestamp);
        w.write_u32_be((len - 8) as u32);
        w.write_u32_be(self.chunks.len() as u32);
        for (coord, data) in &self.chunks {
            let n = data.len() as u32;
            w.write_u32_be(28 + n);
            w.write_u32_be(253);
            w.write_i32_be(coord.x);
            w.write_i32_be(coord.y);
            w.write_u32_be(12 + n);
            w.write_u32_be(n / PLANE as u32 - 1);
            w.write_u32_be(n);
            w.write_bytes(data);
        }
        Ok(frame(packet_id::ISO_REGION_SERVER, w))
    }
}

/// Ordered Kahlua entries: numeric keys and nested tables occur in GameTime.
pub type LuaTable = Vec<(LuaValue, LuaValue)>;

#[derive(Debug, Clone, PartialEq)]
pub enum LuaValue {
    String(String),
    Number(f64),
    Table(LuaTable),
    Bool(bool),
}

impl LuaValue {
    fn read(r: &mut PacketReader<'_>, depth: usize) -> Result<Self, ProtocolError> {
        match r.read_u8()? {
            0 => Ok(Self::String(r.read_string_limited(1024)?)),
            1 => {
                let n = r.read_f64_be()?;
                require(n.is_finite(), "Lua number")?;
                Ok(Self::Number(n))
            }
            2 => Ok(Self::Table(read_table(r, depth + 1)?)),
            3 => Ok(Self::Bool(r.read_bool()?)),
            _ => Err(ProtocolError::InvalidField("Lua type")),
        }
    }

    fn write(&self, w: &mut PacketWriter, depth: usize) -> Result<(), ProtocolError> {
        match self {
            Self::String(s) => {
                check_limit("Lua string", s.len(), 1024)?;
                w.write_u8(0);
                w.write_pz_string_i16(s)?;
            }
            Self::Number(n) => {
                require(n.is_finite(), "Lua number")?;
                w.write_u8(1);
                w.write_f64_be(*n);
            }
            Self::Table(t) => {
                w.write_u8(2);
                write_table(w, t, depth + 1)?;
            }
            Self::Bool(b) => {
                w.write_u8(3);
                w.write_bool(*b);
            }
        }
        Ok(())
    }
}

pub(super) fn read_table(
    r: &mut PacketReader<'_>,
    depth: usize,
) -> Result<LuaTable, ProtocolError> {
    check_limit("Lua depth", depth, 8)?;
    let n = r.read_u32_be()? as usize;
    check_limit("Lua entries", n, 512)?;
    require(n * 4 <= r.remaining(), "Lua table length")?;
    let mut entries = Vec::new();
    for _ in 0..n {
        entries.push((LuaValue::read(r, depth)?, LuaValue::read(r, depth)?));
    }
    Ok(entries)
}

pub(super) fn write_table(
    w: &mut PacketWriter,
    t: &LuaTable,
    depth: usize,
) -> Result<(), ProtocolError> {
    check_limit("Lua depth", depth, 8)?;
    check_limit("Lua entries", t.len(), 512)?;
    w.write_u32_be(t.len() as u32);
    for (key, value) in t {
        key.write(w, depth)?;
        value.write(w, depth)?;
        check_limit("Lua payload", w.len(), 65536)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum GlobalObjectsPacket {
    Initial {
        system: String,
        square: SquareCoord,
        data: LuaTable,
    },
    Command {
        slot: Option<u8>,
        system: String,
        command: String,
        args: Option<LuaTable>,
    },
}

impl GlobalObjectsPacket {
    pub fn initial(system: &str, square: SquareCoord) -> Self {
        Self::Initial {
            system: system.into(),
            square,
            data: Vec::new(),
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("GlobalObjects", payload.len(), 8192)?;
        let mut r = PacketReader::new(payload);
        // Client commands prefix the subtype with a local player slot.
        let kind = r.read_u8()?;
        let slot = if kind < 4 && payload.get(1) == Some(&2) {
            r.read_u8()?;
            Some(kind)
        } else {
            None
        };
        let system = r.read_string_limited(128)?;
        require(!system.is_empty(), "global system")?;
        let packet = match (slot, kind) {
            (None, 3) => {
                let square = SquareCoord {
                    x: r.read_i32_be()?,
                    y: r.read_i32_be()?,
                    z: r.read_i8()?,
                };
                require(SquareCoord::is_valid_z(square.z), "object floor")?;
                Self::Initial {
                    system,
                    square,
                    data: read_table(&mut r, 0)?,
                }
            }
            (Some(_), _) | (None, 1) => {
                let command = r.read_string_limited(128)?;
                let args = r.read_bool()?.then(|| read_table(&mut r, 0)).transpose()?;
                Self::Command {
                    slot,
                    system,
                    command,
                    args,
                }
            }
            _ => return Err(ProtocolError::InvalidField("global object subtype")),
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        let system = match self {
            Self::Initial { system, .. } => {
                w.write_u8(3);
                system
            }
            Self::Command { slot, system, .. } => {
                if let Some(slot) = slot {
                    require(*slot < 4, "global player slot")?;
                    w.write_bytes(&[*slot, 2]);
                } else {
                    w.write_u8(1);
                }
                system
            }
        };
        require((1..=128).contains(&system.len()), "global system")?;
        w.write_pz_string_i16(system)?;
        match self {
            Self::Initial { square, data, .. } => {
                require(SquareCoord::is_valid_z(square.z), "object floor")?;
                w.write_i32_be(square.x);
                w.write_i32_be(square.y);
                w.write_i8(square.z);
                write_table(&mut w, data, 0)?;
            }
            Self::Command { command, args, .. } => {
                check_limit("global command", command.len(), 128)?;
                w.write_pz_string_i16(command)?;
                w.write_bool(args.is_some());
                if let Some(t) = args {
                    write_table(&mut w, t, 0)?;
                }
            }
        }
        check_limit("GlobalObjects", w.len(), 8192)?;
        Ok(frame(packet_id::GLOBAL_OBJECTS, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_batch_formats_bound_the_grid_before_reading_entries() {
        let chunks: Vec<_> = (-10..10)
            .flat_map(|x| (-10..10).map(move |y| ChunkCoord { x, y }))
            .collect();
        let states = ChunkObjectStateRequest {
            chunks: chunks.clone(),
        };
        let zip = RequestZipList {
            entries: chunks
                .iter()
                .enumerate()
                .map(|(i, &coord)| ZipRequest {
                    req_id: i as i32,
                    coord,
                    client_crc: 9,
                })
                .collect(),
        };
        let s = states.encode().unwrap().payload;
        let z = zip.encode().unwrap().payload;
        assert_eq!(&s[..4], &800i32.to_be_bytes());
        assert_eq!(s.len(), 1604);
        assert_eq!(z.len(), 8004);
        assert_eq!(ChunkObjectStateRequest::decode(&s).unwrap(), states);
        assert!(ChunkObjectStateRequest::decode(&s[..s.len() - 1]).is_err());
        assert_eq!(RequestZipList::decode(&z).unwrap(), zip);
        for count in [-1i32, 0, 1, 801, 802, i32::MAX] {
            let mut bad = s.to_vec();
            bad[..4].copy_from_slice(&count.to_be_bytes());
            assert!(ChunkObjectStateRequest::decode(&bad).is_err());
        }
        assert!(RequestZipList::decode(&z[..z.len() - 1]).is_err());
        let mut bad = z.to_vec();
        bad.extend([0; 20]);
        bad[..4].copy_from_slice(&401i32.to_be_bytes());
        assert!(RequestZipList::decode(&bad).is_err());
    }

    #[test]
    fn chunk_parts_enforce_offsets_and_final_length() {
        for len in [1, 999, 1000, 1001, 2000, 2001] {
            let data = vec![3; len];
            let parts = SentChunk::split(7, data.clone()).unwrap();
            assert_eq!(parts.len(), len.div_ceil(1000));
            for part in parts {
                let bytes = part.encode().unwrap().payload;
                assert_eq!(SentChunk::decode(&bytes).unwrap(), part);
                assert!(SentChunk::decode(&bytes[..bytes.len() - 1]).is_err());
                for off in [4, 8, 12, 16, 20] {
                    let mut bad = bytes.to_vec();
                    bad[off..off + 4].copy_from_slice(&u32::MAX.to_be_bytes());
                    assert!(SentChunk::decode(&bad).is_err());
                }
            }
        }
        assert!(SentChunk::split(7, vec![]).is_err());
    }

    #[test]
    fn region_validates_nested_byte_counts_version_and_planes() {
        let packet = IsoRegionServerPacket::minimal(5, ChunkCoord { x: -7, y: 4 });
        let frame = packet.encode().unwrap();
        assert_eq!(frame.payload.len(), 108);
        assert!(IsoRegionServerPacket::decode(&frame.payload[..107]).is_err());
        assert_eq!(
            IsoRegionServerPacket::decode(&frame.payload).unwrap(),
            packet
        );
        for off in [8, 12, 16, 20, 32, 36, 40] {
            let mut bad = frame.payload.to_vec();
            bad[off..off + 4].copy_from_slice(&u32::MAX.to_be_bytes());
            assert!(IsoRegionServerPacket::decode(&bad).is_err());
        }
    }

    #[test]
    fn initial_global_object_and_bounded_table() {
        let packet = GlobalObjectsPacket::initial("test", SquareCoord { x: 7, y: 8, z: 0 });
        let mut bytes = packet.encode().unwrap().payload.to_vec();
        assert_eq!(bytes[0], 3);
        assert_eq!(GlobalObjectsPacket::decode(&bytes).unwrap(), packet);
        let n = bytes.len();
        assert!(GlobalObjectsPacket::decode(&bytes[..n - 1]).is_err());
        bytes[n - 4..].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(GlobalObjectsPacket::decode(&bytes).is_err());
    }
}
