//! Snapshot file headers, checksums and atomic replacement.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;

use barricade_core::{BuildVersion, ServerTick};
use barricade_protocol::{PacketReader, PacketWriter, TARGET_BUILD};

use crate::world::WorldState;
use crate::world::snapshot::{LIMITS, decode, encode};
pub use crate::world::snapshot::{LoadedWorld, StorageError};

#[cfg(test)]
mod tests;

const MAGIC: &[u8; 8] = b"BARRDB01";
const VERSION: u16 = 5;
const HEADER_SIZE: usize = 24;

#[derive(Debug)]
pub struct SaveStats {
    pub tick: ServerTick,
    pub doors: usize,
    pub profiles: usize,
    pub items: usize,
    pub bytes: usize,
}

pub struct WorldStore {
    save_dir: PathBuf,
}

impl WorldStore {
    pub fn new(save_dir: impl Into<PathBuf>) -> Self {
        Self {
            save_dir: save_dir.into(),
        }
    }

    pub fn snapshot_path(&self) -> PathBuf {
        self.save_dir.join("world.barricadedb")
    }

    pub fn save(&self, world: &WorldState, world_name: &str) -> Result<SaveStats, StorageError> {
        let payload = encode(world, world_name)?;
        self.write_snapshot(payload.as_slice())?;
        Ok(SaveStats {
            tick: world.tick(),
            doors: world.doors().len(),
            profiles: world.profiles().len(),
            items: world.items().len(),
            bytes: HEADER_SIZE + payload.len(),
        })
    }

    pub(crate) fn write_snapshot(&self, payload: &[u8]) -> Result<(), StorageError> {
        let mut header = PacketWriter::with_capacity(HEADER_SIZE);
        header.write_bytes(MAGIC);
        header.write_u16_be(VERSION);
        header.write_u16_be(TARGET_BUILD.major);
        header.write_u16_be(TARGET_BUILD.minor);
        header.write_u16_be(TARGET_BUILD.patch);
        header.write_u32_be(payload.len() as u32);
        header.write_u32_be(crc32(payload));

        fs::create_dir_all(&self.save_dir)?;
        // Only the writer holding this OS lock may discard an interrupted write.
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.save_dir.join("world.barricadedb.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        let tmp = self.save_dir.join("world.barricadedb.tmp");
        if let Err(e) = fs::remove_file(&tmp)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(header.as_slice())?;
            file.write_all(payload)?;
            file.sync_all()?;
            drop(file);
            // Same-directory rename replaces the target on Windows too. Never unlink it first.
            fs::rename(&tmp, self.snapshot_path())
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        #[cfg(unix)]
        File::open(&self.save_dir)?.sync_all()?;
        Ok(())
    }

    pub fn load(&self) -> Result<Option<LoadedWorld>, StorageError> {
        let mut file = match File::open(self.snapshot_path()) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let size = file.metadata()?.len();
        if size < HEADER_SIZE as u64 {
            return Err(StorageError::InvalidLength);
        }
        let mut header = [0; HEADER_SIZE];
        file.read_exact(&mut header)?;
        let mut r = PacketReader::new(&header);
        if r.read_bytes_exact(MAGIC.len())? != MAGIC {
            return Err(StorageError::BadMagic);
        }
        let version = r.read_u16_be()?;
        if !(1..=VERSION).contains(&version) {
            return Err(StorageError::UnsupportedVersion(version));
        }
        let build = BuildVersion::new(r.read_u16_be()?, r.read_u16_be()?, r.read_u16_be()?);
        if build != TARGET_BUILD {
            return Err(StorageError::UnsupportedBuild(build));
        }
        let len = r.read_u32_be()? as usize;
        if len > LIMITS.max_bytes_len || size != (HEADER_SIZE + len) as u64 {
            return Err(StorageError::InvalidLength);
        }
        let checksum = r.read_u32_be()?;
        let mut payload = vec![0; len];
        file.read_exact(&mut payload)?;
        if crc32(&payload) != checksum {
            return Err(StorageError::ChecksumMismatch);
        }
        Ok(Some(decode(&payload, version)?))
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bits = 8;
            while bits > 0 {
                crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
                bits -= 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc = (crc >> 8) ^ TABLE[usize::from(crc as u8 ^ byte)];
    }
    !crc
}
