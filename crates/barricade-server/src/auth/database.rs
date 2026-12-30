use super::records::{
    Account, AccountRole, MAX_ACCOUNTS, MAX_REASON, Records, Verifier, invalid, valid_name,
};
use barricade_formats::crc32_ieee;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

const NAME: &str = "accounts.barricadedb";
const MAGIC: &[u8; 8] = b"BRACCT01";
const VERSION: u16 = 1;
const HEADER: usize = 18;
const MAX_BYTES: usize = 8 * 1024 * 1024;

fn wire<T>(r: Result<T, ProtocolError>) -> io::Result<T> {
    r.map_err(|_| invalid("invalid account database encoding"))
}
fn short_string(r: &mut PacketReader<'_>, max: usize) -> io::Result<String> {
    let n = usize::from(wire(r.read_u16_be())?);
    if n > max {
        return Err(invalid("account field exceeds size limit"));
    }
    std::str::from_utf8(wire(r.read_bytes_exact(n))?)
        .map(str::to_owned)
        .map_err(|_| invalid("invalid account field text"))
}
fn read_row(r: &mut PacketReader<'_>) -> io::Result<(String, Account)> {
    let key = short_string(r, 32)?;
    let display = short_string(r, 32)?;
    if !valid_name(&display) || key != display.to_ascii_lowercase() {
        return Err(invalid("invalid account name"));
    }
    let verifier = if wire(r.read_bool())? {
        Some(Verifier {
            salt: wire(r.read_bytes_exact(16))?
                .try_into()
                .map_err(|_| invalid("invalid salt"))?,
            hash: wire(r.read_bytes_exact(32))?
                .try_into()
                .map_err(|_| invalid("invalid verifier"))?,
        })
    } else {
        None
    };
    let role = match wire(r.read_u8())? {
        0 => AccountRole::User,
        1 => AccountRole::Moderator,
        2 => AccountRole::Admin,
        _ => return Err(invalid("invalid account role")),
    };
    let banned = wire(r.read_bool())?;
    let ban_reason = wire(r.read_bool())?
        .then(|| short_string(r, MAX_REASON))
        .transpose()?;
    let whitelisted = wire(r.read_bool())?;
    let steam_id = wire(r.read_bool())?
        .then(|| wire(r.read_u64_be()))
        .transpose()?;
    if steam_id == Some(0)
        || ban_reason
            .as_ref()
            .is_some_and(|s| !banned || s.chars().any(char::is_control))
        || (verifier.is_none()
            && (!banned || whitelisted || role != AccountRole::User || steam_id.is_some()))
    {
        return Err(invalid("inconsistent account record"));
    }
    Ok((
        key,
        Account {
            display_name: display,
            verifier,
            role,
            banned,
            ban_reason,
            whitelisted,
            steam_id,
        },
    ))
}

fn write_row(w: &mut PacketWriter, key: &str, row: &Account) -> io::Result<()> {
    wire(w.write_pz_string_i16(key))?;
    wire(w.write_pz_string_i16(&row.display_name))?;
    w.write_bool(row.verifier.is_some());
    if let Some(v) = &row.verifier {
        w.write_bytes(&v.salt);
        w.write_bytes(&v.hash);
    }
    w.write_u8(match row.role {
        AccountRole::User => 0,
        AccountRole::Moderator => 1,
        AccountRole::Admin => 2,
    });
    w.write_bool(row.banned);
    w.write_bool(row.ban_reason.is_some());
    if let Some(s) = &row.ban_reason {
        wire(w.write_pz_string_i16(s))?;
    }
    w.write_bool(row.whitelisted);
    w.write_bool(row.steam_id.is_some());
    if let Some(id) = row.steam_id {
        w.write_u64_be(id);
    }
    Ok(())
}

pub(super) fn load(dir: &Path) -> io::Result<Records> {
    let file = match File::open(dir.join(NAME)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Records::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + HEADER + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES + HEADER {
        return Err(invalid("account database exceeds size limit"));
    }
    let mut input = PacketReader::new(&bytes);
    if wire(input.read_bytes_exact(8))? != MAGIC || wire(input.read_u16_be())? != VERSION {
        return Err(invalid("unsupported account database header"));
    }
    let size = wire(input.read_u32_be())? as usize;
    let crc = wire(input.read_u32_be())?;
    let body = input.read_remaining();
    if body.len() != size || crc32_ieee(body) != crc {
        return Err(invalid("account database length or CRC mismatch"));
    }
    let mut r = PacketReader::new(body);
    let count = wire(r.read_u32_be())? as usize;
    if count > MAX_ACCOUNTS {
        return Err(invalid("account limit exceeded"));
    }
    let mut rows = Records::new();
    let mut steam_ids = std::collections::BTreeSet::new();
    for _ in 0..count {
        let (key, row) = read_row(&mut r)?;
        if row.steam_id.is_some_and(|id| !steam_ids.insert(id)) || rows.insert(key, row).is_some() {
            return Err(invalid("duplicate account or Steam identity"));
        }
    }
    wire(r.ensure_eof())?;
    Ok(rows)
}

enum FilePurpose {
    Lock,
    NewSnapshot,
}
fn private_file(path: &Path, purpose: FilePurpose) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true);
    if matches!(purpose, FilePurpose::NewSnapshot) {
        opts.create_new(true);
    } else {
        opts.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

pub(super) fn service_lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let file = private_file(
        &dir.join("accounts.barricadedb.service.lock"),
        FilePurpose::Lock,
    )?;
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "account database is in use; stop the server before offline administration",
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;
    Ok(file)
}

pub(super) fn transaction(
    dir: &Path,
    change: impl FnOnce(&mut Records) -> io::Result<()>,
) -> io::Result<Records> {
    fs::create_dir_all(dir)?;
    let lock = private_file(&dir.join("accounts.barricadedb.lock"), FilePurpose::Lock)?;
    lock.try_lock().map_err(io::Error::from)?;
    let mut rows = load(dir)?;
    change(&mut rows)?;
    let mut payload = PacketWriter::new();
    payload.write_u32_be(rows.len() as u32);
    for (key, row) in &rows {
        write_row(&mut payload, key, row)?;
    }
    let bytes = payload.as_slice();
    if bytes.len() > MAX_BYTES {
        return Err(invalid("account database exceeds size limit"));
    }
    let tmp = dir.join("accounts.barricadedb.tmp");
    if let Err(e) = fs::remove_file(&tmp)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    let mut output = private_file(&tmp, FilePurpose::NewSnapshot)?;
    output.write_all(MAGIC)?;
    output.write_all(&VERSION.to_be_bytes())?;
    output.write_all(&(bytes.len() as u32).to_be_bytes())?;
    output.write_all(&crc32_ieee(bytes).to_be_bytes())?;
    output.write_all(bytes)?;
    output.sync_all()?;
    drop(output);
    fs::rename(&tmp, dir.join(NAME))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(rows)
}
