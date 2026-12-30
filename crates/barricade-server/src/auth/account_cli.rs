//! Offline operations for the server binary. No network listener is opened.
use barricade_server::auth::{AccountRole, AccountStore};
use clap::{Subcommand, ValueEnum};
use std::io::{self, IsTerminal, Read};
use std::path::Path;

#[derive(Subcommand)]
pub(super) enum Command {
    /// Manage enrolled accounts while the server is stopped. Use the same --save-dir as the server.
    Account {
        #[command(subcommand)]
        action: Action,
    },
}

#[derive(Subcommand)]
pub(super) enum Action {
    /// Enroll with the stock client's opaque, password-equivalent wire credential on redirected stdin.
    /// For normal typed passwords, let the stock client enroll in AutoCreate first.
    Create { username: String },
    /// Show the enrolled account's role without revealing any credential.
    Show { username: String },
    /// Grant or revoke a role on an enrolled account. No default administrator exists.
    Role {
        username: String,
        #[arg(value_enum)]
        level: Level,
    },
    /// Change whitelist eligibility; this does not set a password.
    Whitelist {
        username: String,
        #[arg(value_enum)]
        state: Toggle,
    },
    /// Set or clear a name ban (including names of transient Open guests).
    Ban {
        username: String,
        #[arg(value_enum)]
        state: Toggle,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Record the operator-confirmed Steam identity on an existing account (does not verify a ticket).
    BindSteam { username: String, steam_id: u64 },
}
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Toggle {
    On,
    Off,
}
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Level {
    User,
    Moderator,
    Admin,
}
impl From<Level> for AccountRole {
    fn from(value: Level) -> Self {
        match value {
            Level::User => Self::User,
            Level::Moderator => Self::Moderator,
            Level::Admin => Self::Admin,
        }
    }
}
fn read_credential(input: impl Read) -> io::Result<String> {
    // Bound the read including one trailing CRLF. Embedded lines are not credentials.
    let mut value = String::new();
    input.take(259).read_to_string(&mut value)?;
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one opaque wire credential (1-256 bytes)",
        ));
    }
    Ok(value)
}
impl Command {
    pub(super) fn run(self, dir: &Path) -> io::Result<()> {
        let _lock = AccountStore::lock_server(dir)?;
        let mut store = AccountStore::open(dir)?;
        let Self::Account { action } = self;
        match action {
            Action::Create { username } => {
                let input = io::stdin();
                if input.is_terminal() {
                    return Err(io::Error::other(
                        "refusing to echo a credential: redirect it from a trusted source on stdin",
                    ));
                }
                let credential = read_credential(input.lock())?;
                store.create_account(&username, &credential)?;
            }
            Action::Show { username } => {
                let role = store.role(&username).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "account not enrolled")
                })?;
                println!("{username}: {role:?}");
            }
            Action::Role { username, level } => store.set_role(&username, level.into())?,
            Action::Whitelist { username, state } => {
                store.set_whitelisted(&username, matches!(state, Toggle::On))?
            }
            Action::Ban {
                username,
                state,
                reason,
            } => store.set_banned(&username, matches!(state, Toggle::On), reason.as_deref())?,
            Action::BindSteam { username, steam_id } => store.bind_steam_id(&username, steam_id)?,
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn bounded_credential_input() {
        assert_eq!(
            super::read_credential(&b"opaque\r\n"[..]).ok().as_deref(),
            Some("opaque")
        );
        assert!(super::read_credential(&b"first\nsecond\n"[..]).is_err());
        assert!(super::read_credential(&[b'x'; 259][..]).is_err());
    }
}
