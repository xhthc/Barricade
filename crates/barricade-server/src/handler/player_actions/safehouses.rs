//! Safehouse requests use authenticated live identities and server-derived map bounds.
use std::time::{SystemTime, UNIX_EPOCH};

use barricade_core::{PeerId, SquareCoord, WorldPos};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};

use super::{DispatchError, ProtocolHandler, ServerCommand, game, game_ordered_ch0};
use crate::auth::AccountRole;
use crate::session::{SessionManager, SessionState};
use crate::world::WorldState;
use crate::world::safehouses::{ClaimRequest, SafehouseMutation};

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn square_at(pos: WorldPos) -> Option<SquareCoord> {
    (pos.x.is_finite()
        && pos.y.is_finite()
        && pos.x.abs() <= 1_000_000.0
        && pos.y.abs() <= 1_000_000.0
        && SquareCoord::is_valid_z(pos.z))
    .then(|| SquareCoord {
        x: pos.x.floor() as i32,
        y: pos.y.floor() as i32,
        z: pos.z,
    })
}

fn broadcast(sessions: &SessionManager, frame: GamePacketFrame, out: &mut Vec<ServerCommand>) {
    out.extend(
        sessions
            .in_world()
            .map(|session| game(session.peer_id, frame.clone())),
    );
}

fn online_target<'a>(
    sessions: &'a SessionManager,
    world: &'a WorldState,
    username: &str,
) -> Option<(&'a str, PeerId)> {
    sessions.in_world().find_map(|session| {
        let entity = world.player(session.online_id)?;
        (session.peer_id == entity.peer_id
            && !session.character.dead
            && session.logout_until.is_none()
            && entity.username.eq_ignore_ascii_case(username))
        .then_some((entity.username.as_str(), session.peer_id))
    })
}

impl ProtocolHandler {
    pub(super) fn handle_safehouse_packet(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let Some(session) = sessions.get(peer).filter(|s| {
            s.state == SessionState::InWorld && !s.character.dead && s.logout_until.is_none()
        }) else {
            return Ok(Vec::new());
        };
        let Some(player) = world
            .player(session.online_id)
            .filter(|player| player.peer_id == peer)
        else {
            return Ok(Vec::new());
        };
        let actor = player.username.clone();
        let body = &frame.payload;
        let mut out = Vec::new();
        let changed = match frame.id {
            packet_id::SAFEHOUSE_CLAIM => {
                let request = SafehouseClaimPacket::decode(body)?;
                if request.player_ref != 0 {
                    return Ok(out);
                }
                let [x, y, z] = request.position;
                let Some(square) = square_at(WorldPos {
                    x,
                    y,
                    z: z.floor() as i8,
                }) else {
                    return Ok(out);
                };
                let Some(actor_square) = square_at(player.pos) else {
                    return Ok(out);
                };
                let Some(building) = self.chunks.safehouse_building(square) else {
                    return Ok(out);
                };
                if self.chunks.safehouse_building(actor_square).as_ref() != Some(&building) {
                    return Ok(out);
                }
                let Some(bounds) = building.bounds.expanded() else {
                    return Ok(out);
                };
                let zombie_inside = self
                    .zombies
                    .as_ref()
                    .is_some_and(|zombies| zombies.overlaps_safehouse(bounds));
                world.claim_safehouse(ClaimRequest {
                    actor: session.online_id,
                    title: request.title,
                    building: &building,
                    square,
                    server_spawn: self.spawn,
                    zombie_inside,
                    admin: session.account_verified && session.account_role == AccountRole::Admin,
                    now_ms: unix_ms(),
                })
            }
            packet_id::SAFEHOUSE_INVITE => {
                let mut invite = SafehouseInvitePacket::decode(body)?;
                let Some((username, destination)) =
                    online_target(sessions, world, &invite.username)
                else {
                    return Ok(out);
                };
                invite.username = username.to_owned();
                if world.safehouse_invite(
                    invite.safehouse_id,
                    &actor,
                    &invite.owner,
                    &invite.username,
                ) {
                    invite.owner = actor;
                    out.push(game(destination, invite.encode()?));
                }
                None
            }
            packet_id::SAFEHOUSE_ACCEPT => {
                let mut request = SafehouseAcceptPacket::decode(body)?;
                if !actor.eq_ignore_ascii_case(&request.invite.username) {
                    return Ok(out);
                }
                request.invite.username = actor.clone();
                let Some(change) = world.safehouse_accept(
                    request.invite.safehouse_id,
                    &actor,
                    &request.invite.owner,
                    request.accepted,
                ) else {
                    return Ok(out);
                };
                request.invite.owner.clone_from(&change.owner);
                broadcast(sessions, change.encode()?, &mut out);
                broadcast(sessions, request.encode()?, &mut out);
                None
            }
            packet_id::SAFEHOUSE_CHANGE_MEMBER => {
                let packet = SafehouseChangeMemberPacket::decode(body)?;
                world.mutate_safehouse(
                    packet.safehouse_id,
                    &actor,
                    SafehouseMutation::RemoveMember(packet.username),
                )
            }
            packet_id::SAFEHOUSE_CHANGE_OWNER => {
                let packet = SafehouseChangeOwnerPacket::decode(body)?;
                if online_target(sessions, world, &packet.username).is_none() {
                    return Ok(out);
                }
                world.mutate_safehouse(
                    packet.safehouse_id,
                    &actor,
                    SafehouseMutation::TransferOwner(packet.username),
                )
            }
            packet_id::SAFEHOUSE_CHANGE_RESPAWN => {
                let packet = SafehouseChangeRespawnPacket::decode(body)?;
                world.mutate_safehouse(
                    packet.safehouse_id,
                    &actor,
                    SafehouseMutation::SetRespawn {
                        username: packet.username,
                        enabled: packet.enabled,
                    },
                )
            }
            packet_id::SAFEHOUSE_CHANGE_TITLE => {
                let packet = SafehouseChangeTitlePacket::decode(body)?;
                world.mutate_safehouse(
                    packet.safehouse_id,
                    &actor,
                    SafehouseMutation::Rename(packet.title),
                )
            }
            packet_id::SAFEHOUSE_RELEASE => {
                let packet = SafehouseReleasePacket::decode(body)?;
                if world.release_safehouse(packet.safehouse_id, &actor) {
                    broadcast(sessions, packet.encode()?, &mut out);
                }
                None
            }
            _ => None,
        };
        if let Some(packet) = changed {
            broadcast(sessions, packet.encode()?, &mut out);
        }
        Ok(out)
    }

    pub(super) fn sync_safehouses(
        &self,
        peer: PeerId,
        world: &WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        for packet in world.safehouse_syncs() {
            out.push(game_ordered_ch0(peer, packet.encode()?));
        }
        Ok(())
    }

    pub(super) fn poll_safehouses(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        for id in world.expire_safehouses(unix_ms()) {
            broadcast(
                sessions,
                SafehouseReleasePacket { safehouse_id: id }.encode()?,
                out,
            );
        }
        // Also cover non-walk movement, a join into protected territory, and membership
        // changes while an actor is physically inside the safehouse.
        let intruders: Vec<_> = sessions
            .in_world()
            .filter_map(|s| {
                let player = world.player(s.online_id)?;
                if s.character.dead || s.logout_until.is_some() {
                    return None;
                }
                world
                    .safehouse_trespass_destination(s.online_id, player.pos)
                    .map(|to| (s.peer_id, s.online_id, to))
            })
            .collect();

        for (peer, id, to) in intruders {
            if let Some((vehicle_id, seat)) = world.vehicle_seat(id) {
                out.extend(self.release_peer_vehicle(sessions, world, peer)?);
                out.push(game(
                    peer,
                    VehicleSeatPacket::Exit {
                        vehicle_id,
                        player: id.0,
                        from: seat,
                    }
                    .encode()?,
                ));
            }
            if !world.update_player_pos(id, to) {
                continue;
            }
            world.refresh_chunk_interest(id);
            if let Some(player) = world.player(id) {
                self.corpse_views.retain(peer, &player.loaded_chunks);
            }
            if let Some(s) = sessions.get_mut(peer) {
                s.last_movement_tx = None;
                s.last_movement_packet = None;
                out.push(game(
                    peer,
                    TeleportPacket {
                        online_id: id,
                        position: [to.x, to.y, f32::from(to.z)],
                    }
                    .encode()?,
                ));
                out.push(game(
                    peer,
                    ServerMapPacket::for_grid(0, to, s.chunk_grid_width)?.encode()?,
                ));
            }
        }
        Ok(())
    }
}
