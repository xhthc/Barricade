use std::collections::BTreeMap;
use std::time::Duration;

use super::{
    AuthConnection, AuthProof, AuthProvider, AuthResult, SESSION_CAP, SteamAuthError, SteamBanList,
    SteamIdentity,
};

/// Application resource limit, not a length field in the game protocol.
pub const MAX_STEAM_TICKET_BYTES: usize = 4096;
const PENDING_TIMEOUT: Duration = Duration::from_secs(15);

/// Implement only on the trusted server side. `begin` returning OK means pending, never verified.
/// `poll` returns None for no change, Some only on positive verification and Err on any denial,
/// cancellation, revocation or loss of the verifier. Events must match the entire connection key.
pub trait SteamTicketVerifier: Send {
    /// Open the verifier and check that its authority and revocation path are available.
    fn initialize(&mut self) -> Result<(), SteamAuthError>;
    fn begin(
        &mut self,
        conn: AuthConnection,
        claimed_steam_id: u64,
        bytes: &[u8],
    ) -> Result<(), SteamAuthError>;
    fn poll(&mut self, conn: AuthConnection) -> Result<Option<SteamIdentity>, SteamAuthError>;
    fn end(&mut self, conn: AuthConnection);
}

/// No SDK linked. This adapter cannot accept a ticket.
#[derive(Default)]
pub struct NoSteamBackend;

impl SteamTicketVerifier for NoSteamBackend {
    fn initialize(&mut self) -> Result<(), SteamAuthError> {
        Err(SteamAuthError::NotConfigured)
    }
    fn begin(&mut self, _: AuthConnection, _: u64, _: &[u8]) -> Result<(), SteamAuthError> {
        Err(SteamAuthError::NotConfigured)
    }
    fn poll(&mut self, _: AuthConnection) -> Result<Option<SteamIdentity>, SteamAuthError> {
        Err(SteamAuthError::NotConfigured)
    }
    fn end(&mut self, _: AuthConnection) {}
}

#[derive(Clone, Copy)]
struct ActiveTicket {
    expected: u64,
    started: Duration,
    verified: Option<SteamIdentity>,
}

pub struct SteamTicketAuth<V: SteamTicketVerifier = NoSteamBackend> {
    verifier: V,
    active: BTreeMap<AuthConnection, ActiveTicket>,
}

// Steam's public universe (bits 63..56), individual account type (55..52) and nonzero account number.
// This cheap input check does not authenticate a Steam ID. Only the backend can do that.
fn individual(id: u64) -> bool {
    id >> 56 == 1 && (id >> 52) & 0x0f == 1 && id & 0xffff_ffff != 0
}

impl Default for SteamTicketAuth<NoSteamBackend> {
    fn default() -> Self {
        Self {
            verifier: NoSteamBackend,
            active: BTreeMap::new(),
        }
    }
}

impl<V: SteamTicketVerifier> SteamTicketAuth<V> {
    pub fn new(mut verifier: V) -> Result<Self, SteamAuthError> {
        verifier.initialize()?;
        Ok(Self {
            verifier,
            active: BTreeMap::new(),
        })
    }

    fn checked_identity(
        &mut self,
        conn: AuthConnection,
        active: ActiveTicket,
        now: Duration,
        bans: &dyn SteamBanList,
    ) -> Result<Option<SteamIdentity>, SteamAuthError> {
        if active.verified.is_none() && now.saturating_sub(active.started) >= PENDING_TIMEOUT {
            return Err(SteamAuthError::TimedOut);
        }
        let Some(id) = self.verifier.poll(conn)?.or(active.verified) else {
            return Ok(None);
        };
        if id.steam_id != active.expected
            || !individual(id.owner_steam_id)
            || active.verified.is_some_and(|previous| previous != id)
        {
            return Err(SteamAuthError::InvalidIdentity);
        }
        if self.is_steam_banned(id, bans)? {
            return Err(SteamAuthError::Banned);
        }
        Ok(Some(id))
    }
}

impl<V: SteamTicketVerifier> AuthProvider for SteamTicketAuth<V> {
    fn begin_auth_session(
        &mut self,
        conn: AuthConnection,
        proof: AuthProof<'_>,
        now: Duration,
    ) -> Result<(), SteamAuthError> {
        let AuthProof::Ticket {
            claimed_steam_id,
            bytes,
        } = proof
        else {
            return Err(SteamAuthError::WrongProof);
        };
        if bytes.is_empty() || bytes.len() > MAX_STEAM_TICKET_BYTES {
            return Err(SteamAuthError::InvalidTicket);
        }
        if !individual(claimed_steam_id) {
            return Err(SteamAuthError::InvalidIdentity);
        }
        if self
            .active
            .iter()
            .any(|(peer, active)| peer.peer == conn.peer || active.expected == claimed_steam_id)
        {
            return Err(SteamAuthError::Duplicate);
        }
        if self.active.len() >= SESSION_CAP {
            return Err(SteamAuthError::Capacity);
        }
        self.verifier.begin(conn, claimed_steam_id, bytes)?;
        self.active.insert(
            conn,
            ActiveTicket {
                expected: claimed_steam_id,
                started: now,
                verified: None,
            },
        );
        Ok(())
    }

    fn poll_auth_result(
        &mut self,
        conn: AuthConnection,
        now: Duration,
        bans: &dyn SteamBanList,
    ) -> AuthResult {
        let Some(active) = self.active.get(&conn).copied() else {
            return AuthResult::Denied(SteamAuthError::MissingSession);
        };
        match self.checked_identity(conn, active, now, bans) {
            Ok(None) => AuthResult::Pending,
            Ok(Some(id)) => {
                if let Some(entry) = self.active.get_mut(&conn) {
                    entry.verified = Some(id);
                }
                AuthResult::Verified(id)
            }
            Err(error) => {
                self.end_auth_session(conn);
                if active.verified.is_some() {
                    AuthResult::Revoked(error)
                } else {
                    AuthResult::Denied(error)
                }
            }
        }
    }

    fn end_auth_session(&mut self, conn: AuthConnection) {
        if self.active.remove(&conn).is_some() {
            self.verifier.end(conn);
        }
    }
}

impl<V: SteamTicketVerifier> Drop for SteamTicketAuth<V> {
    fn drop(&mut self) {
        while let Some((conn, _ticket)) = self.active.pop_first() {
            self.verifier.end(conn);
        }
    }
}
