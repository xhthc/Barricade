use super::password;
use std::collections::BTreeMap;
use std::io;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccountRole {
    #[default]
    User,
    Moderator,
    Admin,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Verifier {
    pub(super) salt: password::Salt,
    pub(super) hash: password::Digest,
}
impl Verifier {
    pub(super) fn new(credential: &str) -> io::Result<Self> {
        let salt = password::new_salt()?;
        Ok(Self {
            salt,
            hash: password::hash(credential, &salt),
        })
    }
    pub(super) fn matches(&self, credential: &str) -> bool {
        password::equal(&self.hash, &password::hash(credential, &self.salt))
    }
}

#[derive(Clone)]
pub(super) struct Account {
    pub(super) display_name: String,
    pub(super) verifier: Option<Verifier>,
    pub(super) role: AccountRole,
    pub(super) banned: bool,
    pub(super) ban_reason: Option<String>,
    pub(super) whitelisted: bool,
    pub(super) steam_id: Option<u64>,
}
impl Account {
    pub(super) fn new(name: &str, verifier: Option<Verifier>) -> Self {
        Self {
            display_name: name.to_owned(),
            verifier,
            role: AccountRole::User,
            banned: false,
            ban_reason: None,
            whitelisted: false,
            steam_id: None,
        }
    }
}

pub(super) const MAX_ACCOUNTS: usize = 16_384;
pub(super) const MAX_REASON: usize = 256;
pub(super) type Records = BTreeMap<String, Account>;

pub(super) fn valid_name(name: &str) -> bool {
    (2..=32).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
pub(super) fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
