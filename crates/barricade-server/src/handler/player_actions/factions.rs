//! Faction packet handlers: authenticate identities and broadcast only server-owned state.

use barricade_core::PeerId;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, ProtocolError, packet_id};

use super::{DispatchError, ProtocolHandler, ServerCommand, game_ordered_ch0};
use crate::auth::AccountRole;
use crate::session::{SessionManager, SessionState};
use crate::world::WorldState;
use crate::world::factions::{FactionMutation, FactionOutcome, FactionPreferences, FactionRecord};

fn peer_by_name(sessions: &SessionManager, username: &str) -> Option<PeerId> {
    sessions
        .in_world()
        .find(|session| {
            session
                .username
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(username))
        })
        .map(|session| session.peer_id)
}

fn broadcast(sessions: &SessionManager, frame: GamePacketFrame, out: &mut Vec<ServerCommand>) {
    out.extend(
        sessions
            .in_world()
            .map(|session| game_ordered_ch0(session.peer_id, frame.clone())),
    );
}

fn sync_faction(
    sessions: &SessionManager,
    faction: &FactionRecord,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    broadcast(sessions, faction.sync.encode()?, out);
    Ok(())
}

fn join_chat(peer: PeerId, faction: &FactionRecord) -> Result<ServerCommand, ProtocolError> {
    let frame = PlayerJoinChatPacket {
        chat_type: CHAT_TYPE_FACTION,
        tab_id: 0,
        chat_id: faction.chat_id,
        whisper_players: None,
    }
    .encode()?;
    Ok(game_ordered_ch0(peer, frame))
}

fn leave_chat(peer: PeerId, faction: &FactionRecord) -> Result<ServerCommand, ProtocolError> {
    let frame = PlayerLeaveChatPacket {
        chat_id: faction.chat_id,
        chat_type: CHAT_TYPE_FACTION,
    }
    .encode()?;
    Ok(game_ordered_ch0(peer, frame))
}

impl ProtocolHandler {
    pub(super) fn handle_faction_packet(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        id: PacketId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let session = sessions
            .get(peer)
            .filter(|session| session.state == SessionState::InWorld)
            .ok_or(DispatchError::Denied("missing faction actor"))?;
        let actor = session
            .username
            .as_deref()
            .ok_or(DispatchError::Denied("missing faction username"))?;
        let admin = session.account_verified && session.account_role == AccountRole::Admin;
        let command = match id {
            packet_id::FACTION_CREATE => {
                FactionMutation::Create(FactionCreatePacket::decode(body)?)
            }
            packet_id::FACTION_INVITE => {
                let request = FactionInvitePacket::decode(body)?;
                if !request.host.eq_ignore_ascii_case(actor) {
                    return Err(DispatchError::Denied("spoofed faction host"));
                }
                let target = peer_by_name(sessions, &request.invited)
                    .ok_or(DispatchError::Denied("faction invitee offline"))?;
                FactionMutation::Invite(FactionInvitePacket {
                    host: actor.to_owned(),
                    invited: sessions
                        .get(target)
                        .and_then(|session| session.username.clone())
                        .ok_or(DispatchError::Denied("missing faction invitee"))?,
                    faction: request.faction,
                })
            }
            packet_id::FACTION_ACCEPT => {
                FactionMutation::Respond(FactionAcceptPacket::decode(body)?)
            }
            packet_id::FACTION_REMOVE_MEMBER => {
                FactionMutation::RemoveMember(FactionPlayerPacket::decode(body)?)
            }
            packet_id::FACTION_CHANGE_OWNER => {
                let request = FactionPlayerPacket::decode(body)?;
                if peer_by_name(sessions, &request.username).is_none() {
                    return Err(DispatchError::Denied("new faction owner offline"));
                }
                FactionMutation::ChangeOwner(request)
            }
            packet_id::FACTION_CHANGE_TAG => {
                FactionMutation::ChangeTag(FactionChangeTagPacket::decode(body)?)
            }
            packet_id::FACTION_CHANGE_TITLE => {
                FactionMutation::Rename(FactionChangeTitlePacket::decode(body)?)
            }
            packet_id::FACTION_DISBAND => {
                FactionMutation::Disband(FactionDisbandPacket::decode(body)?)
            }
            packet_id::FACTION_STATS => {
                let stats = FactionStatsPacket::decode(body)?;
                let slot = session
                    .appearance
                    .as_ref()
                    .map(|player| i16::from(player.slot))
                    .ok_or(DispatchError::Denied("missing faction stats player"))?;
                if stats.player_id != slot {
                    return Err(DispatchError::Denied("spoofed faction stats player"));
                }
                FactionMutation::SetPreferences(FactionPreferences {
                    show_tag: stats.show_tag,
                    faction_pvp: stats.faction_pvp,
                })
            }
            _ => return Err(ProtocolError::InvalidField("faction packet ID").into()),
        };
        let outcome = world
            .apply_faction(actor, admin, command)
            .map_err(DispatchError::Denied)?;
        let mut out = Vec::new();
        match outcome {
            FactionOutcome::Created(faction) => {
                sync_faction(sessions, &faction, &mut out)?;
                out.push(join_chat(peer, &faction)?);
            }
            FactionOutcome::Invited(invite) => {
                if let Some(target) = peer_by_name(sessions, &invite.invited) {
                    out.push(game_ordered_ch0(target, invite.encode()?));
                }
            }
            FactionOutcome::Responded { response, faction } => {
                if let Some(faction) = faction {
                    sync_faction(sessions, &faction, &mut out)?;
                    out.push(join_chat(peer, &faction)?);
                }
                if let Some(host) = peer_by_name(sessions, &response.invite.host) {
                    out.push(game_ordered_ch0(host, response.encode()?));
                }
            }
            FactionOutcome::MemberRemoved { faction, username } => {
                sync_faction(sessions, &faction, &mut out)?;
                if let Some(removed) = peer_by_name(sessions, &username) {
                    out.push(leave_chat(removed, &faction)?);
                }
            }
            FactionOutcome::Updated(faction) => {
                sync_faction(sessions, &faction, &mut out)?;
            }
            FactionOutcome::Renamed { faction, request } => {
                broadcast(sessions, request.encode()?, &mut out);
                sync_faction(sessions, &faction, &mut out)?;
            }
            FactionOutcome::Disbanded(faction) => {
                let request = FactionDisbandPacket {
                    faction: faction.sync.title.clone(),
                };
                broadcast(sessions, request.encode()?, &mut out);
                for session in sessions.in_world().filter(|s| {
                    s.username
                        .as_deref()
                        .is_some_and(|name| faction.contains(name))
                }) {
                    out.push(leave_chat(session.peer_id, &faction)?);
                }
            }
            FactionOutcome::PreferencesChanged(flags) => {
                let stats = FactionStatsPacket {
                    player_id: session.online_id.0,
                    show_tag: flags.show_tag,
                    faction_pvp: flags.faction_pvp,
                };
                broadcast(sessions, stats.encode()?, &mut out);
            }
        }
        Ok(out)
    }

    pub(super) fn sync_factions_on_connect(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), DispatchError> {
        let session = sessions
            .get(peer)
            .ok_or(DispatchError::Denied("faction sync session"))?;
        let username = session
            .username
            .as_deref()
            .ok_or(DispatchError::Denied("faction sync username"))?;
        let factions = world.factions();
        for faction in factions.records() {
            out.push(game_ordered_ch0(peer, faction.sync.encode()?));
        }
        if let Some(faction) = factions.for_player(username) {
            out.push(join_chat(peer, faction)?);
        }
        for invitation in factions.invitations(username) {
            out.push(game_ordered_ch0(peer, invitation.encode()?));
        }
        for other in sessions.in_world() {
            let Some(name) = other.username.as_deref() else {
                continue;
            };
            let flags = factions.preferences(name);
            if flags == FactionPreferences::default() {
                continue;
            }
            let frame = FactionStatsPacket {
                player_id: other.online_id.0,
                show_tag: flags.show_tag,
                faction_pvp: flags.faction_pvp,
            }
            .encode()?;
            if other.peer_id == peer {
                broadcast(sessions, frame, out);
            } else {
                out.push(game_ordered_ch0(peer, frame));
            }
        }
        Ok(())
    }
}
