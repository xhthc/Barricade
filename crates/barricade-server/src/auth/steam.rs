//! Steam proof belongs to the transport session, not the application Login packet.
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use barricade_core::PeerId;
use thiserror::Error;

mod ticket;
pub use ticket::{MAX_STEAM_TICKET_BYTES, NoSteamBackend, SteamTicketAuth, SteamTicketVerifier};

// The protocol reserves at most 254 player slots. A verifier must not become an unbounded queue.
const SESSION_CAP: usize = 254;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct AuthConnection {
    pub peer: PeerId,
    pub generation: u64,
    pub guid: u64,
    pub addr: SocketAddr,
}

/// The two IDs in a successful backend callback. Only individual public-universe users are supported.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SteamIdentity {
    pub steam_id: u64,
    pub owner_steam_id: u64,
}

pub enum AuthProof<'a> {
    NoSteam,
    /// A native transport claim. It remains untrusted until the verifier confirms it.
    Ticket {
        claimed_steam_id: u64,
        bytes: &'a [u8],
    },
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SteamAuthError {
    #[error("SteamAuthNotConfigured")]
    NotConfigured,
    #[error("NoSteam is restricted to loopback")]
    NonLoopback,
    #[error("unexpected authentication proof")]
    WrongProof,
    #[error("invalid Steam ticket")]
    InvalidTicket,
    #[error("invalid or mismatched Steam identity")]
    InvalidIdentity,
    #[error("auth session missing")]
    MissingSession,
    #[error("auth session already active")]
    Duplicate,
    #[error("auth session limit reached")]
    Capacity,
    #[error("ticket validation timed out")]
    TimedOut,
    #[error("Steam user or license owner banned")]
    Banned,
    #[error("Steam ticket revoked")]
    Revoked,
    #[error("Steam verifier or policy store unavailable")]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthResult {
    Pending,
    NoSteam,
    Verified(SteamIdentity),
    Denied(SteamAuthError),
    Revoked(SteamAuthError),
}

pub trait SteamBanList {
    fn banned(&self, id: u64) -> Result<bool, SteamAuthError>;
}

impl SteamBanList for super::AccountStore {
    fn banned(&self, id: u64) -> Result<bool, SteamAuthError> {
        Ok(self.is_steam_banned(id))
    }
}

/// `now` is monotonic elapsed time since the host started (not wall-clock time).
pub trait AuthProvider: Send {
    fn begin_auth_session(
        &mut self,
        conn: AuthConnection,
        proof: AuthProof<'_>,
        now: Duration,
    ) -> Result<(), SteamAuthError>;
    fn poll_auth_result(
        &mut self,
        conn: AuthConnection,
        now: Duration,
        bans: &dyn SteamBanList,
    ) -> AuthResult;
    fn end_auth_session(&mut self, conn: AuthConnection);
    fn is_steam_banned(
        &self,
        identity: SteamIdentity,
        bans: &dyn SteamBanList,
    ) -> Result<bool, SteamAuthError> {
        if bans.banned(identity.steam_id)? {
            return Ok(true);
        }
        if identity.owner_steam_id == identity.steam_id {
            return Ok(false);
        }
        bans.banned(identity.owner_steam_id)
    }
}

/// Development transport only. NoSteam never produces a Steam identity.
#[derive(Default)]
pub struct NoSteamLoopbackAuth {
    allow_remote: bool,
    peers: BTreeSet<AuthConnection>,
}

impl NoSteamLoopbackAuth {
    pub fn for_bind(bind: SocketAddr, allow_remote: bool) -> Result<Self, SteamAuthError> {
        if !bind.ip().is_loopback() && !allow_remote {
            return Err(SteamAuthError::NonLoopback);
        }
        Ok(Self {
            allow_remote,
            ..Self::default()
        })
    }
}

impl AuthProvider for NoSteamLoopbackAuth {
    fn begin_auth_session(
        &mut self,
        conn: AuthConnection,
        proof: AuthProof<'_>,
        _now: Duration,
    ) -> Result<(), SteamAuthError> {
        if !matches!(proof, AuthProof::NoSteam) {
            return Err(SteamAuthError::WrongProof);
        }
        if !conn.addr.ip().is_loopback() && !self.allow_remote {
            return Err(SteamAuthError::NonLoopback);
        }
        if self.peers.iter().any(|c| c.peer == conn.peer) {
            return Err(SteamAuthError::Duplicate);
        }
        if self.peers.len() >= SESSION_CAP {
            return Err(SteamAuthError::Capacity);
        }
        self.peers.insert(conn);
        Ok(())
    }

    fn poll_auth_result(
        &mut self,
        conn: AuthConnection,
        _now: Duration,
        _bans: &dyn SteamBanList,
    ) -> AuthResult {
        if self.peers.contains(&conn) {
            AuthResult::NoSteam
        } else {
            AuthResult::Denied(SteamAuthError::MissingSession)
        }
    }

    fn end_auth_session(&mut self, conn: AuthConnection) {
        self.peers.remove(&conn);
    }
}

#[cfg(test)]
mod tests;
