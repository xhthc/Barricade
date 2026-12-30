use bytes::Bytes;

use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const PART: usize = 1024;
const TRANSFER_WINDOW_BYTES: usize = 200 * PART;
/// RequestDataPacket.allocateLargeFileBB's stock buffer size.
pub const TRANSFER_LIMIT: usize = 50 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DataSection {
    ConnectionDetails = 0,
    ZombieOutfitDescriptors = 1,
    PlayerZombieDescriptors = 2,
    RadioData = 3,
    WorldMap = 4,
    PlayerVisited = 5,
}

impl TryFrom<u8> for DataSection {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::ConnectionDetails),
            1 => Ok(Self::ZombieOutfitDescriptors),
            2 => Ok(Self::PlayerZombieDescriptors),
            3 => Ok(Self::RadioData),
            4 => Ok(Self::WorldMap),
            5 => Ok(Self::PlayerVisited),
            _ => Err(ProtocolError::InvalidField("RequestData section")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldDataRequest {
    Request(DataSection),
    /// Legacy name for the five-byte section-zero echo. Never advances a transfer.
    Ack(DataSection),
    WindowAck(DataSection),
}

impl WorldDataRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        match *payload {
            [1, id @ 1..=5] => Ok(Self::Request(id.try_into()?)),
            [3, 0] => Ok(Self::Ack(DataSection::ConnectionDetails)),
            [4, id] => Ok(Self::WindowAck(id.try_into()?)),
            _ => Err(ProtocolError::InvalidField("RequestData request/ack")),
        }
    }

    pub fn is_window_ack(self, section: DataSection) -> bool {
        self == Self::WindowAck(section)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        match self {
            Self::Request(id) => {
                require(
                    *id != DataSection::ConnectionDetails,
                    "unsolicited section zero",
                )?;
                w.write_bytes(&[1, *id as u8]);
            }
            Self::Ack(DataSection::ConnectionDetails) => w.write_bytes(&[3, 0]),
            Self::Ack(_) => return Err(ProtocolError::InvalidField("RequestData echo")),
            Self::WindowAck(id) => w.write_bytes(&[4, *id as u8]),
        }
        Ok(frame(packet_id::REQUEST_DATA, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldDataChunk {
    pub section: DataSection,
    pub total_size: usize,
    pub offset: usize,
    pub data: Bytes,
}

impl WorldDataChunk {
    fn validate(total: usize, offset: usize, length: usize) -> Result<(), ProtocolError> {
        check_limit("RequestData", total, TRANSFER_LIMIT)?;
        require(
            offset < total && offset.is_multiple_of(PART) && length == PART.min(total - offset),
            "RequestData range",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let kind = r.read_u8()?;
        let section = r.read_u8()?.try_into()?;
        let (total_size, offset, length) = match kind {
            2 if r.remaining() < PART => (r.remaining(), 0, r.remaining()),
            3 => {
                let total = r.read_u32_be()? as usize;
                require(total >= PART, "PartData total")?;
                (total, r.read_u32_be()? as usize, r.read_u32_be()? as usize)
            }
            _ => return Err(ProtocolError::InvalidField("RequestData type")),
        };
        Self::validate(total_size, offset, length)?;
        let data = r.read_bytes_exact(length)?;
        r.ensure_eof()?;
        Ok(Self {
            section,
            total_size,
            offset,
            data: Bytes::copy_from_slice(data),
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Self::validate(self.total_size, self.offset, self.data.len())?;
        let mut w = PacketWriter::with_capacity(14 + self.data.len());
        if self.total_size < PART {
            w.write_bytes(&[2, self.section as u8]);
        } else {
            w.write_bytes(&[3, self.section as u8]);
            w.write_u32_be(self.total_size as u32);
            w.write_u32_be(self.offset as u32);
            w.write_u32_be(self.data.len() as u32);
        }
        w.write_bytes(&self.data);
        Ok(frame(packet_id::REQUEST_DATA, w))
    }

    pub fn split(section: DataSection, data: Bytes) -> Result<Vec<Self>, ProtocolError> {
        let mut parts = Self::split_window(section, &data, 0)?;
        for offset in (TRANSFER_WINDOW_BYTES..data.len()).step_by(TRANSFER_WINDOW_BYTES) {
            parts.extend(Self::split_window(section, &data, offset)?);
        }
        Ok(parts)
    }

    /// One send window, addressed in bytes, retaining absolute offsets and total size.
    pub(crate) fn split_window(
        section: DataSection,
        data: &Bytes,
        offset: usize,
    ) -> Result<Vec<Self>, ProtocolError> {
        require(
            offset.is_multiple_of(TRANSFER_WINDOW_BYTES),
            "RequestData window alignment",
        )?;
        let total_size = data.len();
        check_limit("RequestData", total_size, TRANSFER_LIMIT)?;
        require(offset < total_size, "empty RequestData")?;
        Ok((offset..(offset + TRANSFER_WINDOW_BYTES).min(total_size))
            .step_by(PART)
            .map(|offset| Self {
                section,
                total_size,
                offset,
                data: data.slice(offset..(offset + PART).min(total_size)),
            })
            .collect())
    }

    /// The client also sends a final ACK when the last window is exactly full.
    pub fn ends_window(&self) -> bool {
        self.data.len() == PART
            && self.offset % TRANSFER_WINDOW_BYTES == TRANSFER_WINDOW_BYTES - PART
    }

    pub fn reassemble(parts: &[Self]) -> Result<Bytes, ProtocolError> {
        let first = parts
            .first()
            .ok_or(ProtocolError::InvalidField("empty transfer"))?;
        check_limit("RequestData", first.total_size, TRANSFER_LIMIT)?;
        require(parts.len() == first.total_size.div_ceil(PART), "part count")?;
        let mut sorted: Vec<_> = parts.iter().collect();
        sorted.sort_unstable_by_key(|part| part.offset);
        let mut data = PacketWriter::with_capacity(first.total_size);
        for part in sorted {
            require(
                part.section == first.section
                    && part.total_size == first.total_size
                    && part.offset == data.len(),
                "inconsistent transfer",
            )?;
            Self::validate(part.total_size, part.offset, part.data.len())?;
            data.write_bytes(&part.data);
        }
        Ok(data.finish())
    }
}

/// Fresh-world responses to the five requests after ConnectionImmediate.
pub fn initial_resource(section: DataSection) -> Result<Bytes, ProtocolError> {
    let mut w = PacketWriter::new();
    match section {
        DataSection::ConnectionDetails => {
            return Err(ProtocolError::InvalidField("use connection_details"));
        }
        DataSection::ZombieOutfitDescriptors => {
            w.write_bytes(b"PSTZ");
            w.write_i32_be(1);
            w.write_i16_be(500);
            for seed in 1..=500 {
                w.write_i64_be(seed);
            }
        }
        DataSection::PlayerZombieDescriptors => w.write_i16_be(0),
        DataSection::RadioData => w.write_i32_be(0),
        DataSection::WorldMap => {
            w.write_i32_be(0);
            w.write_u8(0);
        }
        DataSection::PlayerVisited => write_unvisited_map(&mut w),
    }
    Ok(w.finish())
}

// Section 5 inflates to exactly 4,016,016 zero bytes on the vanilla map. Emit
// one RFC 1951 block for that run, without storing a map or a compressed blob.
fn write_unvisited_map(w: &mut PacketWriter) {
    const SIZE: u32 = 4_016_016;
    let mut z = PacketWriter::new();
    z.write_u16_be(0x789c); // RFC 1950, default compression
    let (mut buffer, mut count) = (0u32, 0);
    let mut bits = |value: u32, width: u32| {
        buffer |= value << count;
        count += width;
        while count >= 8 {
            z.write_u8(buffer as u8);
            buffer >>= 8;
            count -= 8;
        }
    };
    bits(5, 3); // final dynamic block: 286 lengths, two distances, 18 code lengths
    bits(29, 5);
    bits(1, 5);
    bits(14, 4);
    for symbol in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1] {
        bits(if matches!(symbol, 1..=3 | 18) { 2 } else { 0 }, 3);
    }
    // Code lengths for literal 0, EOB, lengths 284/285 and distances 0/1.
    bits(2, 2);
    for zeros in [138, 117, 27] {
        bits(3, 2);
        bits(zeros - 11, 7);
        if zeros != 138 {
            bits(1, 2);
        }
    }
    bits(0, 6);
    bits(0b0101, 4); // two literal zeros
    // Each zero pair encodes a length of 258 at distance 1.
    for _ in 0..(SIZE - 2) / 258 {
        bits(0, 2);
    }
    bits(7, 3);
    bits((SIZE - 2) % 258 - 227, 5);
    bits(0, 1);
    bits(3, 3); // end of block, exactly byte aligned
    z.write_u32_be(((SIZE % 65521) << 16) | 1); // Adler-32 of SIZE zeros
    w.write_u32_be(SIZE);
    w.write_u32_be(z.len() as u32);
    w.write_bytes(z.as_slice());
}
