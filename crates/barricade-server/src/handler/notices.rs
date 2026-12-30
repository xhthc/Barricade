use std::time::Duration;

use barricade_core::PeerId;
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{AccessDeniedPacket, KickedPacket};
use barricade_raknet::DisconnectReason;
use tracing::error;

use super::{ProtocolHandler, ServerCommand, game};
use crate::auth::steam::{AuthConnection, AuthProvider, AuthResult, SteamBanList};
use crate::session::{PeerSession, SessionState};

impl ProtocolHandler {
    pub(crate) fn poll_transport_auth(
        &self,
        provider: &mut dyn AuthProvider,
        session: &mut PeerSession,
        now: Duration,
    ) -> (AuthResult, Vec<ServerCommand>) {
        poll_peer_session(provider, session, now, &self.accounts)
    }
}

pub(crate) fn transport_auth_key(session: &PeerSession) -> AuthConnection {
    AuthConnection {
        peer: session.peer_id,
        generation: session.session_generation,
        guid: session.client_guid,
        addr: session.addr,
    }
}

/// Turn a terminal result for this exact connection into a stock rejection or kick, followed by disconnect.
/// The host must keep pending sessions out of the account/login handler and poll admitted peers for revocations.
pub(crate) fn poll_peer_session(
    provider: &mut dyn AuthProvider,
    session: &mut PeerSession,
    now: Duration,
    bans: &dyn SteamBanList,
) -> (AuthResult, Vec<ServerCommand>) {
    let conn = transport_auth_key(session);
    let status = provider.poll_auth_result(conn, now, bans);
    let commands = match status {
        AuthResult::Revoked(_) if session.state != SessionState::Disconnecting => kick(
            session,
            DisconnectReason::Kicked,
            "UI_OnConnectFailed_AccessDenied",
        ),
        AuthResult::Denied(_) if session.state != SessionState::Disconnecting => {
            session.state = SessionState::Disconnecting;
            deny_login(conn.peer, "AccessDenied".into())
        }
        _ => Vec::new(),
    };
    (status, commands)
}

pub(crate) fn deny_login(peer: PeerId, reason: String) -> Vec<ServerCommand> {
    close_with_notice(
        peer,
        DisconnectReason::Kicked,
        AccessDeniedPacket { reason }.encode(),
    )
}

pub(crate) fn kick(
    session: &mut PeerSession,
    reason: DisconnectReason,
    message: &str,
) -> Vec<ServerCommand> {
    session.state = SessionState::Disconnecting;
    close_with_notice(
        session.peer_id,
        reason,
        KickedPacket {
            description: "UI_Policy_Kick".into(),
            reason: message.into(),
        }
        .encode(),
    )
}

fn close_with_notice(
    peer: PeerId,
    reason: DisconnectReason,
    notice: Result<barricade_protocol::GamePacketFrame, ProtocolError>,
) -> Vec<ServerCommand> {
    let mut commands = Vec::with_capacity(2);
    match notice {
        Ok(frame) => commands.push(game(peer, frame)),
        Err(error) => error!(%error, "cannot encode disconnect notice"),
    }
    commands.push(ServerCommand::Disconnect { peer, reason });
    commands
}
