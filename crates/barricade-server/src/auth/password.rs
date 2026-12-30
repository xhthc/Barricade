//! Enrollment stores PBKDF2 of the opaque wire credential, not the credential itself.
use super::sha256::{self, State};
use std::io;

const ROUNDS: u32 = 100_000;
pub(super) type Salt = [u8; 16];
pub(super) type Digest = [u8; 32];

struct Hmac {
    inner: State,
    outer: State,
}
impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut block = [0u8; 64];
        let long_key;
        let key = if key.len() > block.len() {
            long_key = sha256::finish(sha256::INITIAL, 0, key);
            long_key.as_slice()
        } else {
            key
        };
        for (dst, &byte) in block.iter_mut().zip(key) {
            *dst = byte;
        }
        let mut inner = sha256::INITIAL;
        let mut outer = sha256::INITIAL;
        sha256::compress(&mut inner, &block.map(|b| b ^ 0x36));
        sha256::compress(&mut outer, &block.map(|b| b ^ 0x5c));
        Self { inner, outer }
    }
    fn digest(&self, message: &[u8]) -> Digest {
        sha256::finish(self.outer, 64, &sha256::finish(self.inner, 64, message))
    }
}

fn derive(key: &[u8], salt: &[u8], rounds: u32) -> Digest {
    // The stored key is 32 bytes, so RFC 8018 section 5.2 needs exactly one block.
    let key = Hmac::new(key);
    let mut first = Vec::with_capacity(salt.len() + 4);
    first.extend_from_slice(salt);
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut u = key.digest(&first);
    let mut result = u;
    for _ in 1..rounds {
        u = key.digest(&u);
        for (byte, next) in result.iter_mut().zip(u) {
            *byte ^= next;
        }
    }
    result
}

pub(super) fn hash(credential: &str, salt: &Salt) -> Digest {
    derive(credential.as_bytes(), salt, ROUNDS)
}

pub(super) fn equal(a: &Digest, b: &Digest) -> bool {
    let mut delta = 0u8;
    for (&left, &right) in a.iter().zip(b) {
        delta |= std::hint::black_box(left ^ right);
    }
    std::hint::black_box(delta) == 0
}

#[cfg(unix)]
pub(super) fn new_salt() -> io::Result<Salt> {
    use std::io::Read;
    let mut salt = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut salt)?;
    Ok(salt)
}

#[cfg(windows)]
pub(super) fn new_salt() -> io::Result<Salt> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    // Stable std has no public OS RNG. Windows PowerShell ships with Windows;
    // invoke its .NET CSPRNG by absolute path, without passing any credential.
    let system = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::other("missing Windows system root"))?;
    let executable = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result = Command::new(executable)
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; $r=[Security.Cryptography.RandomNumberGenerator]::Create(); try { $b=New-Object byte[] 16; $r.GetBytes($b); [Console]::OpenStandardOutput().Write($b,0,16) } finally { $r.Dispose() }"])
        .stdin(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000).output()?;
    if !result.status.success() {
        return Err(io::Error::other("OS random source unavailable"));
    }
    result
        .stdout
        .try_into()
        .map_err(|_| io::Error::other("OS random source returned an invalid salt"))
}

#[cfg(not(any(windows, unix)))]
pub(super) fn new_salt() -> io::Result<Salt> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no supported OS random source",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(input: &[u8]) -> String {
        input.iter().map(|b| format!("{b:02x}")).collect()
    }
    #[test]
    fn published_vectors() {
        assert_eq!(
            hex(&sha256::finish(sha256::INITIAL, 0, b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256::finish(
                sha256::INITIAL,
                0,
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // RFC 4231 cases 1 and 6 (including a key longer than one SHA block).
        assert_eq!(
            hex(&Hmac::new(&[0x0b; 20]).digest(b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&Hmac::new(&[0xaa; 131])
                .digest(b"Test Using Larger Than Block-Size Key - Hash Key First")),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
        // First 32 bytes of RFC 7914 section 11 test 1.
        assert_eq!(
            hex(&derive(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
        // Independent, multi-round PBKDF2-HMAC-SHA256 vector.
        assert_eq!(
            hex(&derive(b"password", b"salt", 4096)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
        // Independently computed with the platform PBKDF2 implementation at production cost.
        let salt = std::array::from_fn(|i| i as u8);
        assert_eq!(
            hex(&hash("test-opaque-wire-credential", &salt)),
            "eb1538db299b7595c27ddfdbe62b5a316a405146c2b87f6e3dfc67265cc9b232"
        );
        assert!(equal(&[3; 32], &[3; 32]));
        let mut changed = [3u8; 32];
        for i in 0..32 {
            changed[i] ^= 1;
            assert!(!equal(&[3; 32], &changed));
            changed[i] ^= 1;
        }
    }
}
