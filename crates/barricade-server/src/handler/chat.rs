use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::*;
use std::time::{Duration, Instant};

use super::{DispatchError, PmChatRoom, ProtocolHandler, ServerCommand, game, game_ordered_ch0};
use crate::session::{SessionManager, SessionState};
use crate::world::{WorldState, factions::FIRST_FACTION_CHAT};

const CHAT_SAY_RANGE: f64 = 30.0;
const CHAT_SHOUT_RANGE: f64 = 60.0;
const CHAT_RATE_WINDOW: Duration = Duration::from_secs(2);
const CHAT_RATE_MAX_MESSAGES: u8 = 5;

const CHAT_ID_GENERAL: i32 = 0;
const CHAT_ID_SAY: i32 = 1;
const CHAT_ID_SHOUT: i32 = 2;
const CHAT_ID_RADIO: i32 = 3;

impl ProtocolHandler {
    pub(super) fn close_chats(
        &mut self,
        peer: PeerId,
        sessions: &SessionManager,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();
        for (chat_id, room) in self
            .pm_chats
            .extract_if(|_, room| room.peer_a == peer || room.peer_b == peer)
        {
            let partner = if room.peer_a == peer {
                room.peer_b
            } else {
                room.peer_a
            };
            if sessions
                .get(partner)
                .is_some_and(|s| s.state == SessionState::InWorld)
                && let Ok(frame) = (PlayerLeaveChatPacket {
                    chat_id,
                    chat_type: CHAT_TYPE_WHISPER,
                })
                .encode()
            {
                out.push(game(partner, frame));
            }
        }
        out
    }

    pub(super) fn handle_start_pm_chat(
        &mut self,
        sessions: &SessionManager,
        peer: PeerId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let req = PlayerStartPmChatPacket::decode(body)?;
        let Some(sender_name) = sessions.get(peer).and_then(|s| s.username.as_deref()) else {
            return Err(ProtocolError::InvalidField("PM sender").into());
        };
        // Reject spoofed author != authenticated session username.
        if req.author != sender_name {
            return Err(ProtocolError::InvalidField("spoofed PM author").into());
        }
        let target = sessions.in_world().find(|s| {
            s.peer_id != peer
                && s.username
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&req.destination))
        });
        let Some(target) = target else {
            return Ok(vec![game(
                peer,
                PlayerNotFoundPacket {
                    destination: req.destination,
                }
                .encode()?,
            )]);
        };
        let target_peer = target.peer_id;
        let target_name = target
            .username
            .as_deref()
            .unwrap_or(&req.destination)
            .to_owned();

        // Reuse existing PM room if one already exists between these two peers.
        let chat_id = if let Some(existing) = self.pm_chats.values().find(|r| {
            (r.peer_a == peer && r.peer_b == target_peer)
                || (r.peer_a == target_peer && r.peer_b == peer)
        }) {
            existing.chat_id
        } else {
            let id = self.next_pm_chat_id;
            if id >= FIRST_FACTION_CHAT {
                return Err(ProtocolError::InvalidField("PM chat capacity").into());
            }
            self.next_pm_chat_id = id + 1;
            self.pm_chats.insert(
                id,
                PmChatRoom {
                    chat_id: id,
                    peer_a: peer,
                    peer_b: target_peer,
                },
            );
            id
        };

        let join = PlayerJoinChatPacket::whisper(chat_id, 0, sender_name, target_name).encode()?;
        Ok(vec![game(peer, join.clone()), game(target_peer, join)])
    }

    pub(super) fn handle_chat_message(
        &mut self,
        sessions: &mut SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let chat_id = ChatMessagePacket::peek_chat_id(body)?;
        let (chat_type, pm_partner) = match chat_id {
            CHAT_ID_GENERAL => (CHAT_TYPE_GENERAL, None),
            CHAT_ID_SAY => (CHAT_TYPE_SAY, None),
            CHAT_ID_SHOUT => (CHAT_TYPE_SHOUT, None),
            CHAT_ID_RADIO => (CHAT_TYPE_RADIO, None),
            other
                if world
                    .factions()
                    .for_player(
                        sessions
                            .get(peer)
                            .and_then(|s| s.username.as_deref())
                            .unwrap_or_default(),
                    )
                    .is_some_and(|faction| faction.chat_id == other) =>
            {
                (CHAT_TYPE_FACTION, None)
            }
            other => match self.pm_chats.get(&other) {
                Some(room) if room.peer_a == peer => (CHAT_TYPE_WHISPER, Some(room.peer_b)),
                Some(room) if room.peer_b == peer => (CHAT_TYPE_WHISPER, Some(room.peer_a)),
                _ => return Err(ProtocolError::InvalidField("unknown chat ID").into()),
            },
        };

        let msg = ChatMessagePacket::decode_for_type(body, chat_type)?;
        let Some(sender_session) = sessions.get_mut(peer) else {
            return Err(ProtocolError::InvalidField("chat sender").into());
        };
        let Some(sender_name) = sender_session.username.as_deref() else {
            return Err(ProtocolError::InvalidField("chat sender").into());
        };
        // Enforce server-side author binding (reject spoofed author).
        if msg.author != sender_name {
            return Err(ProtocolError::InvalidField("spoofed chat author").into());
        }

        // Per-peer sliding-window chat rate limit.
        let now = Instant::now();
        let reset = sender_session
            .chat_window_start
            .is_none_or(|start| now.duration_since(start) >= CHAT_RATE_WINDOW);
        if reset {
            sender_session.chat_window_start = Some(now);
            sender_session.chat_window_count = 0;
        }
        if sender_session.chat_window_count >= CHAT_RATE_MAX_MESSAGES {
            return Ok(Vec::new());
        }
        sender_session.chat_window_count += 1;

        let out_frame = msg.encode_to_player()?;
        let mut out = Vec::new();
        match chat_type {
            CHAT_TYPE_GENERAL | CHAT_TYPE_RADIO => {
                for s in sessions.in_world() {
                    if s.peer_id != peer {
                        out.push(game(s.peer_id, out_frame.clone()));
                    }
                }
            }
            CHAT_TYPE_SAY | CHAT_TYPE_SHOUT => {
                let max_range = if chat_type == CHAT_TYPE_SAY {
                    CHAT_SAY_RANGE
                } else {
                    CHAT_SHOUT_RANGE
                };
                let Some(sender_pos) = world.player(actor).map(|p| p.pos) else {
                    return Ok(Vec::new());
                };
                for s in sessions.in_world() {
                    if s.peer_id == peer {
                        continue;
                    }
                    if let Some(other) = world.player(s.online_id) {
                        let dist = xy_distance(sender_pos, other.pos);
                        if dist < max_range {
                            out.push(game(s.peer_id, out_frame.clone()));
                        }
                    }
                }
            }
            CHAT_TYPE_FACTION => {
                if let Some(faction) = world.factions().for_player(&msg.author) {
                    for s in sessions.in_world().filter(|s| s.peer_id != peer) {
                        if s.username
                            .as_deref()
                            .is_some_and(|name| faction.contains(name))
                        {
                            out.push(game_ordered_ch0(s.peer_id, out_frame.clone()));
                        }
                    }
                }
            }
            CHAT_TYPE_WHISPER => {
                if let Some(partner) = pm_partner
                    && sessions
                        .get(partner)
                        .is_some_and(|s| s.state == SessionState::InWorld)
                {
                    out.push(game(partner, out_frame));
                }
            }
            _ => {}
        }
        Ok(out)
    }
}
fn xy_distance(a: WorldPos, b: WorldPos) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    dx.hypot(dy)
}
