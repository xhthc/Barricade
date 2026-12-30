use super::database;
use super::jobs::{Admission, Attempt, Check, DENIED, INVALID, Proof, Work};
use super::policy::{AuthMode, AuthPolicy};
use super::records::{
    Account, AccountRole, MAX_ACCOUNTS, MAX_REASON, Records, Verifier, invalid, valid_name,
};
use std::io;
use std::path::{Path, PathBuf};

fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "account not enrolled")
}

pub struct AccountStore {
    dir: PathBuf,
    accounts: Records,
}
impl AccountStore {
    /// Held for the lifetime of a bound game server or an offline operator transaction.
    pub fn lock_server(save_dir: &Path) -> io::Result<std::fs::File> {
        database::service_lock(save_dir)
    }
    pub fn open(save_dir: &Path) -> io::Result<Self> {
        Ok(Self {
            dir: save_dir.to_owned(),
            accounts: database::load(save_dir)?,
        })
    }
    fn change(&mut self, f: impl FnOnce(&mut Records) -> io::Result<()>) -> io::Result<()> {
        self.accounts = database::transaction(&self.dir, f)?;
        Ok(())
    }
    fn insert(&mut self, name: &str, verifier: Verifier) -> io::Result<()> {
        self.change(|rows| {
            let key = name.to_ascii_lowercase();
            if rows.contains_key(&key) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "account already exists",
                ));
            }
            if rows.len() >= MAX_ACCOUNTS {
                return Err(invalid("account limit exceeded"));
            }
            rows.insert(key, Account::new(name, Some(verifier)));
            Ok(())
        })
    }

    /// Offline provisioning. Supply the opaque credential sent by the stock client,
    /// not the user's typed password. No account starts with a privileged role.
    pub fn create_account(&mut self, name: &str, credential: &str) -> io::Result<()> {
        if !valid_name(name) || credential.is_empty() || credential.len() > 256 {
            return Err(invalid("invalid enrollment"));
        }
        self.insert(name, Verifier::new(credential)?)
    }

    pub(crate) fn display_name(&self, name: &str) -> Option<&str> {
        self.accounts
            .get(&name.to_ascii_lowercase())
            .map(|r| r.display_name.as_str())
    }

    pub fn role(&self, name: &str) -> Option<AccountRole> {
        self.accounts
            .get(&name.to_ascii_lowercase())
            .filter(|row| row.verifier.is_some())
            .map(|row| row.role)
    }

    fn edit(
        &mut self,
        name: &str,
        update: impl FnOnce(&mut Account) -> io::Result<()>,
    ) -> io::Result<()> {
        let key = name.to_ascii_lowercase();
        self.change(|rows| {
            update(
                rows.get_mut(&key)
                    .filter(|r| r.verifier.is_some())
                    .ok_or_else(missing)?,
            )
        })
    }

    pub fn set_role(&mut self, name: &str, role: AccountRole) -> io::Result<()> {
        self.edit(name, |row| {
            if role != AccountRole::User && row.verifier.as_ref().is_none_or(|v| v.matches("")) {
                return Err(invalid("privileged roles require a nonempty credential"));
            }
            row.role = role;
            Ok(())
        })
    }

    pub fn set_whitelisted(&mut self, name: &str, value: bool) -> io::Result<()> {
        self.edit(name, |row| {
            row.whitelisted = value;
            Ok(())
        })
    }

    /// A ban can also reserve a transient Open guest's name without creating a login.
    pub fn set_banned(&mut self, name: &str, banned: bool, reason: Option<&str>) -> io::Result<()> {
        if !valid_name(name)
            || reason.is_some_and(|r| r.len() > MAX_REASON || r.chars().any(char::is_control))
        {
            return Err(invalid("invalid ban record"));
        }
        let key = name.to_ascii_lowercase();
        self.change(|rows| {
            if !rows.contains_key(&key) {
                if !banned {
                    return Err(missing());
                }
                if rows.len() >= MAX_ACCOUNTS {
                    return Err(invalid("account limit exceeded"));
                }
                rows.insert(key.clone(), Account::new(name, None));
            }
            let row = rows.get_mut(&key).ok_or_else(missing)?;
            if !banned && row.verifier.is_none() {
                rows.remove(&key);
            } else {
                row.banned = banned;
                row.ban_reason = reason.filter(|_| banned).map(str::to_owned);
            }
            Ok(())
        })
    }

    pub(crate) fn is_steam_banned(&self, id: u64) -> bool {
        self.accounts
            .values()
            .any(|r| r.banned && r.steam_id == Some(id))
    }

    /// For an authenticated transport adapter or trusted offline provisioning only.
    pub fn bind_steam_id(&mut self, name: &str, id: u64) -> io::Result<()> {
        if id == 0 {
            return Err(invalid("zero Steam identity"));
        }
        let key = name.to_ascii_lowercase();
        self.change(|rows| {
            if rows
                .iter()
                .any(|(other, r)| other != &key && r.steam_id == Some(id))
            {
                return Err(invalid("Steam identity already bound"));
            }
            let r = rows
                .get_mut(&key)
                .filter(|r| r.verifier.is_some())
                .ok_or_else(missing)?;
            if r.steam_id.is_some_and(|bound| bound != id) {
                return Err(invalid("account already bound"));
            }
            r.steam_id = Some(id);
            Ok(())
        })
    }
}

impl AccountStore {
    pub(crate) fn prepare(
        &self,
        policy: &AuthPolicy,
        name: &str,
        credential: String,
    ) -> Result<Attempt, &'static str> {
        if !valid_name(name) {
            return Err("InvalidUsername");
        }
        if credential.len() > 256 || (!policy.allow_empty && credential.is_empty()) {
            return Err(INVALID);
        }
        let check = match self.accounts.get(&name.to_ascii_lowercase()) {
            Some(row) => match &row.verifier {
                Some(v) => Check::Verify(v.clone()),
                None => Check::Reject("Banned"),
            },
            None => match policy.mode {
                AuthMode::Open => return Ok(Attempt::Ready(Admission(Proof::Guest))),
                AuthMode::AutoCreate => Check::Enroll,
                AuthMode::Whitelist => Check::Reject(INVALID),
            },
        };
        Ok(Attempt::Verify(Work { credential, check }))
    }

    /// Re-check current ban, whitelist and verifier after a worker returns. In-flight changes
    /// and concurrent registrations must never admit a peer using a stale role or verifier.
    pub(crate) fn complete(
        &mut self,
        policy: &AuthPolicy,
        name: &str,
        admission: Admission,
    ) -> Result<(AccountRole, bool), &'static str> {
        let row = self.accounts.get(&name.to_ascii_lowercase());
        match admission.0 {
            Proof::Rejected(reason) => Err(reason),
            Proof::Guest if policy.mode == AuthMode::Open && row.is_none() => {
                Ok((AccountRole::User, false))
            }
            Proof::New(verifier) if policy.mode == AuthMode::AutoCreate && row.is_none() => {
                self.insert(name, verifier).map_err(|_| DENIED)?;
                Ok((AccountRole::User, true))
            }
            Proof::Existing(verifier) => {
                let row = row
                    .filter(|r| r.verifier.as_ref() == Some(&verifier))
                    .ok_or(INVALID)?;
                if row.banned {
                    return Err("Banned");
                }
                if policy.mode == AuthMode::Whitelist && !row.whitelisted {
                    return Err(DENIED);
                }
                Ok((row.role, true))
            }
            _ => Err(DENIED),
        }
    }
}
