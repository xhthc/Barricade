//! Directional forms of Build 42.23.0's loading-time Checksum packet.
use super::{frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_TEXT: usize = 1024;
const MAX_DIGEST: usize = 64;
const MAX_TOTAL: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChecksumPacket {
    Totals {
        lua: String,
        script: String,
        animation: String,
    },
    Result {
        lua: bool,
        script: bool,
        animation: bool,
    },
    Groups {
        first: i16,
        hashes: Vec<Vec<u8>>,
    },
    GroupResult {
        group: i16,
        matches: bool,
    },
    Files {
        group: i16,
        entries: Vec<(String, Vec<u8>)>,
    },
    FileMismatch {
        group: i16,
        path: String,
        reason: u8,
    },
    Error(String),
}

fn group(r: &mut PacketReader<'_>) -> Result<i16, ProtocolError> {
    let v = r.read_i16_be()?;
    require(v >= 0, "checksum group index")?;
    Ok(v)
}

fn digest(r: &mut PacketReader<'_>, len: usize) -> Result<Vec<u8>, ProtocolError> {
    require((1..=MAX_DIGEST).contains(&len), "checksum digest size")?;
    Ok(r.read_bytes_exact(len)?.to_vec())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksumSender {
    Client,
    Server,
}
impl ChecksumPacket {
    /// One packet ID carries two different grammars; direction cannot be inferred from its bytes.
    pub fn decode(data: &[u8], sender: ChecksumSender) -> Result<Self, ProtocolError> {
        match sender {
            ChecksumSender::Client => Self::decode_client(data),
            ChecksumSender::Server => Self::decode_server(data),
        }
    }
    fn decode_client(data: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(data);
        let value = match r.read_i16_be()? {
            1 => Self::Totals {
                lua: r.read_string_limited(MAX_TOTAL)?,
                script: r.read_string_limited(MAX_TOTAL)?,
                animation: r.read_string_limited(MAX_TOTAL)?,
            },
            2 => {
                let first = group(&mut r)?;
                let last = group(&mut r)?;
                require(last >= first && last - first < 10, "checksum group range")?;
                let mut hashes = Vec::new();
                for _ in first..=last {
                    let len = r.read_u16_be()?;
                    hashes.push(digest(&mut r, len.into())?);
                }
                Self::Groups { first, hashes }
            }
            3 => {
                let group = group(&mut r)?;
                let n = r.read_i16_be()?;
                require((1..=20).contains(&n), "checksum file count")?;
                let mut entries = Vec::new();
                for _ in 0..n {
                    let path = r.read_string_limited(MAX_TEXT)?;
                    let len = r.read_u8()?;
                    entries.push((path, digest(&mut r, len.into())?));
                }
                Self::Files { group, entries }
            }
            4 => Self::Error(r.read_string_limited(MAX_TEXT)?),
            _ => return Err(ProtocolError::InvalidField("checksum subtype")),
        };
        r.ensure_eof()?;
        Ok(value)
    }

    fn decode_server(data: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(data);
        let value = match r.read_i16_be()? {
            1 => Self::Result {
                lua: r.read_bool()?,
                script: r.read_bool()?,
                animation: r.read_bool()?,
            },
            2 => Self::GroupResult {
                group: group(&mut r)?,
                matches: r.read_bool()?,
            },
            3 => {
                let group = group(&mut r)?;
                let path = r.read_string_limited(MAX_TEXT)?;
                let reason = r.read_u8()?;
                require((1..=3).contains(&reason), "checksum file reason")?;
                Self::FileMismatch {
                    group,
                    path,
                    reason,
                }
            }
            4 => Self::Error(r.read_string_limited(MAX_TEXT)?),
            _ => return Err(ProtocolError::InvalidField("checksum subtype")),
        };
        r.ensure_eof()?;
        Ok(value)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        match self {
            Self::Totals {
                lua,
                script,
                animation,
            } => {
                w.write_i16_be(1);
                for s in [lua, script, animation] {
                    put_text(&mut w, s, MAX_TOTAL)?;
                }
            }
            Self::Result {
                lua,
                script,
                animation,
            } => {
                w.write_i16_be(1);
                for &ok in [lua, script, animation] {
                    w.write_bool(ok);
                }
            }
            Self::Groups { first, hashes } => {
                require(
                    (1..=10).contains(&hashes.len()) && *first >= 0,
                    "checksum group range",
                )?;
                let last = first
                    .checked_add(hashes.len() as i16 - 1)
                    .ok_or(ProtocolError::InvalidField("checksum group range"))?;
                w.write_i16_be(2);
                w.write_i16_be(*first);
                w.write_i16_be(last);
                for hash in hashes {
                    require(
                        (1..=MAX_DIGEST).contains(&hash.len()),
                        "checksum digest size",
                    )?;
                    w.write_bytes_u16_be(hash)?;
                }
            }
            Self::GroupResult { group, matches } => {
                require(*group >= 0, "checksum group index")?;
                w.write_i16_be(2);
                w.write_i16_be(*group);
                w.write_bool(*matches);
            }
            Self::Files { group, entries } => {
                require(
                    *group >= 0 && (1..=20).contains(&entries.len()),
                    "checksum files",
                )?;
                w.write_i16_be(3);
                w.write_i16_be(*group);
                w.write_i16_be(entries.len() as i16);
                for (path, hash) in entries {
                    put_text(&mut w, path, MAX_TEXT)?;
                    require(
                        (1..=MAX_DIGEST).contains(&hash.len()),
                        "checksum digest size",
                    )?;
                    w.write_u8(hash.len() as u8);
                    w.write_bytes(hash);
                }
            }
            Self::FileMismatch {
                group,
                path,
                reason,
            } => {
                require(
                    *group >= 0 && (1..=3).contains(reason),
                    "checksum file mismatch",
                )?;
                w.write_i16_be(3);
                w.write_i16_be(*group);
                put_text(&mut w, path, MAX_TEXT)?;
                w.write_u8(*reason);
            }
            Self::Error(text) => {
                w.write_i16_be(4);
                put_text(&mut w, text, MAX_TEXT)?;
            }
        }
        Ok(frame(packet_id::CHECKSUM, w))
    }
}
fn put_text(w: &mut PacketWriter, s: &str, max: usize) -> Result<(), ProtocolError> {
    require(s.len() <= max, "checksum text size")?;
    w.write_pz_string_i16(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direction_and_subtype_fixtures() -> Result<(), ProtocolError> {
        let totals = ChecksumPacket::Totals {
            lua: "A".into(),
            script: "B".into(),
            animation: "C".into(),
        };
        let raw = [0, 1, 0, 1, 65, 0, 1, 66, 0, 1, 67];
        assert_eq!(totals.encode()?.payload.as_ref(), raw);
        assert_eq!(ChecksumPacket::decode_client(&raw)?, totals);
        assert!(ChecksumPacket::decode_server(&raw).is_err());
        let reply = ChecksumPacket::Result {
            lua: true,
            script: false,
            animation: true,
        };
        assert_eq!(reply.encode()?.payload.as_ref(), [0, 1, 1, 0, 1]);
        assert_eq!(ChecksumPacket::decode_server(&[0, 1, 1, 0, 1])?, reply);
        for case in [
            ChecksumPacket::Groups {
                first: 3,
                hashes: vec![vec![1, 2], vec![3, 4]],
            },
            ChecksumPacket::Files {
                group: 1,
                entries: vec![("a.lua".into(), vec![1, 2])],
            },
            ChecksumPacket::Error("mismatch".into()),
        ] {
            assert_eq!(
                ChecksumPacket::decode_client(&case.encode()?.payload)?,
                case
            );
        }
        for case in [
            ChecksumPacket::GroupResult {
                group: 1,
                matches: false,
            },
            ChecksumPacket::FileMismatch {
                group: 2,
                path: "a.lua".into(),
                reason: 3,
            },
        ] {
            assert_eq!(
                ChecksumPacket::decode_server(&case.encode()?.payload)?,
                case
            );
        }
        for data in [
            &[0, 1, 1, 1][..],
            &[0, 2, 0, 0, 0, 10],
            &[0, 3, 0, 0, 0, 21],
            &[0, 4, 0, 0, 99],
        ] {
            assert!(ChecksumPacket::decode_client(data).is_err());
        }
        assert!(ChecksumPacket::decode_server(&[0, 1, 1, 1, 2]).is_err());
        Ok(())
    }
}
