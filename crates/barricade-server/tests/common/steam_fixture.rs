use super::*;
use barricade_core::PeerId;
use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

pub(super) const USER: u64 = (1 << 56) | (1 << 52) | (1 << 32) | 87;
pub(super) const OWNER: u64 = USER + 10;
pub(super) const FAMILY: SteamIdentity = SteamIdentity {
    steam_id: USER,
    owner_steam_id: OWNER,
};
pub(super) type Event = Result<Option<SteamIdentity>, SteamAuthError>;

#[derive(Default)]
pub(super) struct Mock {
    calls: BTreeMap<AuthConnection, VecDeque<Event>>,
    pub(super) ended: Arc<Mutex<Vec<AuthConnection>>>,
}

impl SteamTicketVerifier for Mock {
    fn initialize(&mut self) -> Result<(), SteamAuthError> {
        Ok(())
    }
    fn begin(&mut self, _: AuthConnection, _: u64, _: &[u8]) -> Result<(), SteamAuthError> {
        Ok(())
    }
    fn poll(&mut self, key: AuthConnection) -> Event {
        self.calls
            .get_mut(&key)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Ok(None))
    }
    fn end(&mut self, key: AuthConnection) {
        self.ended
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(key);
    }
}

pub(super) struct Bans<F>(pub(super) F);
impl<F: Fn(u64) -> Result<bool, SteamAuthError>> SteamBanList for Bans<F> {
    fn banned(&self, id: u64) -> Result<bool, SteamAuthError> {
        (self.0)(id)
    }
}

pub(super) fn conn() -> AuthConnection {
    AuthConnection {
        peer: PeerId(17),
        generation: 1,
        guid: 888,
        addr: (Ipv4Addr::LOCALHOST, 4567).into(),
    }
}
pub(super) fn verifier(key: AuthConnection, events: impl IntoIterator<Item = Event>) -> Mock {
    let mut mock = Mock::default();
    mock.calls.insert(key, events.into_iter().collect());
    mock
}
pub(super) fn proof() -> AuthProof<'static> {
    AuthProof::Ticket {
        claimed_steam_id: USER,
        bytes: b"synthetic",
    }
}
pub(super) fn open() -> impl SteamBanList {
    Bans(|_| Ok(false))
}
