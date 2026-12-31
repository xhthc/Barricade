mod command;
#[path = "admin/world_actions.rs"]
mod world_actions;

use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::{
    AdminUserAction, CapabilityId as Cap, ChatMessagePacket, ChatMessageTail, PacketDecode,
    PlayerRolePacket, ReceiveCommandPacket, ServerMapPacket, TeleportPacket, WireRole,
};
use barricade_protocol::{GamePacketFrame, PacketId, ProtocolError, packet_id};
use barricade_raknet::DisconnectReason;
use command::{Operation, Request};
use tracing::info;

use super::kick;
use super::{DispatchError, ProtocolHandler, ServerCommand, game, player_relevant};
use crate::auth::{AccountRole, AccountStore};
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::WorldState;

fn capabilities(role: AccountRole) -> &'static [Cap] {
    match role {
        AccountRole::User => &[Cap::LOGIN],
        AccountRole::Moderator => &[
            Cap::LOGIN,
            Cap::TELEPORT_TO_PLAYER,
            Cap::TELEPORT_OTHER,
            Cap::KICK_USER,
        ],
        AccountRole::Admin => &[
            Cap::LOGIN,
            Cap::TELEPORT_TO_PLAYER,
            Cap::TELEPORT_OTHER,
            Cap::KICK_USER,
            Cap::BAN_UNBAN_USER,
            Cap::MANIPULATE_WHITELIST,
            Cap::CHANGE_ACCESS_LEVEL,
            Cap::MODIFY_NETWORK_USERS,
            Cap::ADD_ITEM,
            Cap::HORDE,
            Cap::VEHICLES,
            Cap::MEDICAL,
            Cap::TELEPORT_COORDS,
            Cap::CLIMATE,
        ],
    }
}

fn position(role: AccountRole) -> i32 {
    match role {
        AccountRole::User => 2000,
        AccountRole::Moderator => 6000,
        AccountRole::Admin => 7000,
    }
}

/// Do not advertise unimplemented stock permissions. The same allowlist guards
/// execution; the role transmitted for UI purposes is never an authority input.
pub(super) fn wire_role(role: AccountRole) -> WireRole {
    let (name, description, color) = match role {
        AccountRole::User => return WireRole::user(),
        AccountRole::Moderator => (
            "moderator",
            "Can kick and teleport players.",
            [0.2, 1.0, 0.2, 1.0],
        ),
        AccountRole::Admin => (
            "admin",
            "Manages players, roles and the whitelist.",
            [1.0, 0.2, 0.2, 1.0],
        ),
    };
    WireRole {
        name: name.into(),
        description: description.into(),
        color,
        position: position(role),
        capabilities: if role == AccountRole::Admin {
            Cap::all()
        } else {
            capabilities(role).to_vec()
        },
        read_only: true,
    }
}

fn allowed(role: AccountRole, id: PacketId, action: &Operation) -> bool {
    use packet_id::{
        BAN_UNBAN_USER_ACTION, NETWORK_USER_ACTION, RECEIVE_COMMAND, TELEPORT_TO_HIM_USER_ACTION,
        TELEPORT_USER_ACTION,
    };
    let packet_gate = match id {
        RECEIVE_COMMAND => Cap::LOGIN,
        NETWORK_USER_ACTION => Cap::MODIFY_NETWORK_USERS,
        BAN_UNBAN_USER_ACTION => Cap::BAN_UNBAN_USER,
        TELEPORT_USER_ACTION => Cap::TELEPORT_OTHER,
        TELEPORT_TO_HIM_USER_ACTION => Cap::TELEPORT_TO_PLAYER,
        _ => return false,
    };
    let caps = capabilities(role);
    caps.contains(&packet_gate) && caps.contains(&action.capability())
}

fn find_peer(sessions: &SessionManager, name: &str) -> Option<PeerId> {
    sessions
        .iter()
        .find(|s| {
            s.state != SessionState::Disconnecting
                && s.username
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .map(|s| s.peer_id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Applied,
    Denied,
    Unavailable,
    Unsupported,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Denied => "denied",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
        }
    }
    fn text(self) -> &'static str {
        match self {
            Self::Applied => "Command completed.",
            Self::Denied => "Permission denied.",
            Self::Unavailable => "Action unavailable.",
            Self::Unsupported => "Unsupported command.",
        }
    }
}

fn audit(
    actor: PeerId,
    subject: Option<OnlineId>,
    id: PacketId,
    action: &'static str,
    outcome: &'static str,
) {
    // Only IDs and closed vocabulary. In particular never log raw commands, reasons or unverified strings.
    info!(target: "barricade::admin_audit", actor_peer = actor.0, target_online_id = subject.map(|x| x.0),
        packet_id = id.0, action, outcome, "administrative action");
}

fn feedback(peer: PeerId, outcome: Outcome) -> Result<ServerCommand, ProtocolError> {
    let packet = ChatMessagePacket {
        chat_id: 5,
        author: "Server".into(),
        text: outcome.text().into(),
        tail: ChatMessageTail::Server {
            server_alert: false,
            server_author: true,
        },
    };
    Ok(game(peer, packet.encode_to_player()?))
}

impl ProtocolHandler {
    pub(super) fn handle_admin(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        if frame.id == packet_id::RECEIVE_COMMAND {
            let command = ReceiveCommandPacket::decode(&frame.payload)?;
            if let Some(action) = world_actions::Request::parse(&command.0) {
                return self.admin_world_action(sessions, world, peer, action);
            }
        }
        Administration {
            accounts: &mut self.accounts,
            sessions,
            world,
            actor: peer,
        }
        .execute(frame)
    }
}

/// The effects of one authenticated peer's request on the current world and account store.
struct Administration<'a> {
    accounts: &'a mut AccountStore,
    sessions: &'a mut SessionManager,
    world: &'a mut WorldState,
    actor: PeerId,
}

impl Administration<'_> {
    fn execute(&mut self, frame: GamePacketFrame) -> Result<Vec<ServerCommand>, DispatchError> {
        let peer = self.actor;
        let sessions = &*self.sessions;
        let slash = frame.id == packet_id::RECEIVE_COMMAND;
        let parsed = if slash {
            ReceiveCommandPacket::decode(&frame.payload).map(|p| Request::from_slash(&p.0))
        } else {
            AdminUserAction::decode(frame.id, &frame.payload).map(Request::from_action)
        };
        let request = match parsed {
            Err(e) => {
                audit(peer, None, frame.id, "unrecognized", "invalid");
                return Err(e.into());
            }
            Ok(None) => {
                audit(peer, None, frame.id, "unrecognized", "unsupported");
                return if slash {
                    Ok(vec![feedback(peer, Outcome::Unsupported)?])
                } else {
                    Ok(Vec::new())
                };
            }
            Ok(Some(request)) => request,
        };
        let actor = sessions
            .get(peer)
            .filter(|s| s.state == SessionState::InWorld);
        let role = actor
            .filter(|s| s.account_verified)
            .and_then(|s| Some((s, self.accounts.role(s.username.as_deref()?)?)))
            .filter(|(s, role)| s.account_role == *role)
            .map(|(_, role)| role)
            .unwrap_or(AccountRole::User);
        let label = request.operation.label();
        let mut out = Vec::new();
        // Check the sender before any target lookup or change.
        let (outcome, subject) = if !allowed(role, frame.id, &request.operation) {
            (Outcome::Denied, None)
        } else {
            let target_peer = find_peer(sessions, &request.target);
            let subject = target_peer
                .and_then(|p| sessions.get(p))
                .map(|s| s.online_id);
            let target_role = self
                .accounts
                .role(&request.target)
                .unwrap_or(AccountRole::User);
            let blocked = !matches!(request.operation, Operation::GoTo)
                && (target_peer == Some(peer) || position(target_role) >= position(role));
            // ConnectionDetails can span multiple reliable windows. A live role
            // change mid-join must not mix two different bootstrap records.
            let joining = matches!(request.operation, Operation::SetRole(_))
                && target_peer
                    .and_then(|p| sessions.get(p))
                    .is_some_and(|s| s.state != SessionState::InWorld);
            let result = if blocked {
                Outcome::Denied
            } else if joining {
                Outcome::Unavailable
            } else {
                self.apply(target_peer, request, &mut out)?
            };
            (result, subject)
        };
        audit(peer, subject, frame.id, label, outcome.label());
        if slash || outcome == Outcome::Denied {
            out.push(feedback(peer, outcome)?);
        }
        Ok(out)
    }

    fn apply(
        &mut self,
        target_peer: Option<PeerId>,
        request: Request,
        out: &mut Vec<ServerCommand>,
    ) -> Result<Outcome, DispatchError> {
        let actor = self.actor;
        let sessions = &mut *self.sessions;
        let world = &mut *self.world;
        let name = &request.target;
        let success = match request.operation {
            Operation::Kick(reason) => disconnect_target(sessions, target_peer, &reason, out),
            Operation::Ban(reason) => {
                if self
                    .accounts
                    .set_banned(name, true, (!reason.is_empty()).then_some(reason.as_str()))
                    .is_err()
                {
                    false
                } else {
                    disconnect_target(sessions, target_peer, &reason, out);
                    true
                }
            }
            Operation::Unban => self.accounts.set_banned(name, false, None).is_ok(),
            Operation::Whitelist(value) => self.accounts.set_whitelisted(name, value).is_ok(),
            Operation::SetRole(role) => {
                if self.accounts.set_role(name, role).is_err() {
                    false
                } else {
                    if let Some(target) = target_peer
                        .and_then(|p| sessions.get_mut(p))
                        .filter(|s| s.account_verified)
                    {
                        target.account_role = role;
                        if role != AccountRole::Admin {
                            target.cheats.clear();
                        }
                        if target.state == SessionState::InWorld {
                            let id = target.online_id;
                            let packet = PlayerRolePacket {
                                online_id: id,
                                role: wire_role(role),
                            }
                            .encode()?;
                            out.extend(
                                sessions
                                    .in_world()
                                    .filter(|s| {
                                        s.online_id == id || player_relevant(world, s.online_id, id)
                                    })
                                    .map(|s| game(s.peer_id, packet.clone())),
                            );
                        }
                    }
                    true
                }
            }
            Operation::Bring => relocate(sessions, world, target_peer, Some(actor), out)?,
            Operation::GoTo => relocate(sessions, world, Some(actor), target_peer, out)?,
            Operation::MoveTo(destination) => {
                let destination = find_peer(sessions, &destination);
                relocate(sessions, world, target_peer, destination, out)?
            }
        };
        Ok(if success {
            Outcome::Applied
        } else {
            Outcome::Unavailable
        })
    }
}

fn disconnect_target(
    sessions: &mut SessionManager,
    peer: Option<PeerId>,
    reason: &str,
    out: &mut Vec<ServerCommand>,
) -> bool {
    let Some(s) = peer.and_then(|p| sessions.get_mut(p)) else {
        return false;
    };
    let reason = if reason.is_empty() {
        "Removed by server administrator."
    } else {
        reason
    };
    out.extend(kick(s, DisconnectReason::Kicked, reason));
    true
}

fn live(s: &PeerSession) -> bool {
    s.state == SessionState::InWorld && !s.character.dead
}

fn relocate(
    sessions: &mut SessionManager,
    world: &mut WorldState,
    moving: Option<PeerId>,
    destination: Option<PeerId>,
    out: &mut Vec<ServerCommand>,
) -> Result<bool, ProtocolError> {
    let Some(to) = destination
        .and_then(|p| sessions.get(p))
        .filter(|s| live(s))
        .and_then(|s| world.player(s.online_id).filter(|p| p.peer_id == s.peer_id))
        .map(|p| p.pos)
    else {
        return Ok(false);
    };
    let Some(peer) = moving else {
        return Ok(false);
    };
    relocate_to(sessions, world, peer, to, out)
}

fn relocate_to(
    sessions: &mut SessionManager,
    world: &mut WorldState,
    peer: PeerId,
    to: barricade_core::WorldPos,
    out: &mut Vec<ServerCommand>,
) -> Result<bool, ProtocolError> {
    let Some(s) = sessions.get_mut(peer).filter(|s| live(s)) else {
        return Ok(false);
    };
    let id = s.online_id;
    let Some(before) = world
        .player(id)
        .filter(|p| p.peer_id == s.peer_id)
        .map(|p| p.chunk())
    else {
        return Ok(false);
    };
    let packet = TeleportPacket {
        online_id: id,
        position: [to.x, to.y, f32::from(to.z)],
    }
    .encode()?;
    if !world.update_player_pos(id, to) {
        return Ok(false);
    }
    s.last_movement_tx = None;
    s.last_movement_packet = None;
    out.push(game(s.peer_id, packet));
    if world.player(id).is_some_and(|p| p.chunk() != before) {
        world.refresh_chunk_interest(id);
        out.push(game(
            s.peer_id,
            ServerMapPacket::for_grid(0, to, s.chunk_grid_width)?.encode()?,
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
