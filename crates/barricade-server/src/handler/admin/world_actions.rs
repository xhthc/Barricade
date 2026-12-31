use super::*;
use crate::world::{ContainerKey, HealthChange};
use barricade_core::WorldPos;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, BodyPartState, ContainerId, PacketEncode,
    PlayerCheatsPacket, PlayerHealthPacket,
};

pub(super) enum Request {
    Vehicle(String, Option<String>),
    Item(String, u8, Option<String>),
    Horde(usize, Option<String>),
    HordeAt(WorldPos, usize, f32),
    Heal(Option<String>),
    Coordinates(WorldPos),
    Toggle(u8, Option<bool>, Option<String>),
    Time(f32),
    UnsupportedPower,
}
impl Request {
    pub(super) fn parse(line: &str) -> Option<Self> {
        let line = line.strip_prefix('/')?;
        if let Some(args) = line.strip_prefix("createhorde2 ") {
            return Some(parse_horde2(args).unwrap_or(Self::UnsupportedPower));
        }
        let words = super::command::tokens(line)?;
        let target = |s: &str| Some(s.to_owned());
        let item_count = |n: &str| n.parse::<u8>().ok().filter(|&n| (1..=64).contains(&n));
        let horde_count = |n: &str| n.parse::<usize>().ok().filter(|&n| (1..=256).contains(&n));
        Some(match words.as_slice() {
            ["addvehicle", script] => Self::Vehicle((*script).into(), None),
            ["addvehicle", script, user] => Self::Vehicle((*script).into(), target(user)),
            ["additem", item] => Self::Item((*item).into(), 1, None),
            ["additem", user, item] if item.contains('.') => {
                Self::Item((*item).into(), 1, target(user))
            }
            ["additem", item, n] => Self::Item((*item).into(), item_count(n)?, None),
            ["additem", user, item, n] => Self::Item((*item).into(), item_count(n)?, target(user)),
            ["createhorde", n] => Self::Horde(horde_count(n)?, None),
            ["createhorde", n, user] => Self::Horde(horde_count(n)?, target(user)),
            ["heal"] => Self::Heal(None),
            ["heal", user] => Self::Heal(target(user)),
            ["teleportto", coords] => {
                let mut fields = coords.split(',');
                let pos = WorldPos {
                    x: fields.next()?.parse().ok()?,
                    y: fields.next()?.parse().ok()?,
                    z: fields.next()?.parse().ok()?,
                };
                if fields.next().is_some() || !crate::world::valid_pos(pos) {
                    return None;
                }
                Self::Coordinates(pos)
            }
            ["godmod" | "godmode" | "invisible" | "noclip" | "ghost"] => {
                Self::Toggle(cheat(words.first()?)?, None, None)
            }
            [
                "godmod" | "godmode" | "invisible" | "noclip" | "ghost",
                value,
            ] => match *value {
                "-true" => Self::Toggle(cheat(words.first()?)?, Some(true), None),
                "-false" => Self::Toggle(cheat(words.first()?)?, Some(false), None),
                name => Self::Toggle(cheat(words.first()?)?, None, target(name)),
            },
            ["godmodplayer" | "invisibleplayer", name] => {
                Self::Toggle(cheat(words.first()?)?, None, target(name))
            }
            ["settime", hour] => Self::Time(hour.parse().ok()?),
            ["setclimate", ..] => Self::UnsupportedPower,
            _ => return None,
        })
    }

    fn capability(&self) -> Cap {
        match self {
            Self::Vehicle(..) => Cap::VEHICLES,
            Self::Item(..) => Cap::ADD_ITEM,
            Self::Horde(..) | Self::HordeAt(..) => Cap::HORDE,
            Self::Heal(..) => Cap::MEDICAL,
            Self::Coordinates(..) => Cap::TELEPORT_COORDS,
            Self::Toggle(..) => Cap::MEDICAL,
            Self::Time(..) | Self::UnsupportedPower => Cap::CLIMATE,
        }
    }
    fn label(&self) -> &'static str {
        match self {
            Self::Vehicle(..) => "spawn_vehicle",
            Self::Item(..) => "spawn_item",
            Self::Horde(..) | Self::HordeAt(..) => "spawn_horde",
            Self::Heal(..) => "heal",
            Self::Coordinates(..) => "teleport_coords",
            Self::Toggle(..) => "toggle_cheat",
            Self::Time(..) => "set_time",
            Self::UnsupportedPower => "admin_power",
        }
    }
    fn target(&self) -> Option<&str> {
        match self {
            Self::Vehicle(_, t)
            | Self::Item(_, _, t)
            | Self::Horde(_, t)
            | Self::Heal(t)
            | Self::Toggle(_, _, t) => t.as_deref(),
            _ => None,
        }
    }
}

fn parse_horde2(args: &str) -> Option<Request> {
    let mut fields = std::collections::BTreeMap::new();
    let mut words = args.split_ascii_whitespace();
    while let Some(key) = words.next() {
        if key == "-outfit" {
            // Empty outfit delegates to the server's authentic random clothed outfit.
            if words.next().is_some() {
                return None;
            }
            break;
        }
        let value = words.next()?;
        if fields.insert(key, value).is_some() {
            return None;
        }
    }
    let pos = WorldPos {
        x: fields.remove("-x")?.parse().ok()?,
        y: fields.remove("-y")?.parse().ok()?,
        z: fields.remove("-z")?.parse().ok()?,
    };
    let count = fields.remove("-count")?.parse::<usize>().ok()?;
    let radius = fields.remove("-radius")?.parse::<f32>().ok()?;
    if !crate::world::valid_pos(pos)
        || !(1..=256).contains(&count)
        || !(0.0..=50.).contains(&radius)
    {
        return None;
    }
    for (key, value) in fields {
        match key {
            "-crawler" | "-isFallOnFront" | "-isFakeDead" | "-knockedDown" | "-isInvulnerable"
            | "-isSitting" | "-isRecordingAnims" | "-isRagdolling" | "-onFire" | "-isUseless"
                if value == "false" => {}
            "-heightOffset" if value.parse::<f32>().ok() == Some(0.) => {}
            "-health" if value.parse::<f32>().ok() == Some(1.) => {}
            _ => return None,
        }
    }
    Some(Request::HordeAt(pos, count, radius))
}

impl ProtocolHandler {
    pub(super) fn admin_world_action(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: PeerId,
        action: Request,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let mut out = Vec::new();
        let role = sessions
            .get(actor)
            .filter(|s| live(s) && s.account_verified)
            .and_then(|s| Some((s, self.accounts.role(s.username.as_deref()?)?)))
            .filter(|(s, role)| s.account_role == *role)
            .map(|(_, role)| role)
            .unwrap_or(AccountRole::User);
        let label = action.label();
        let (outcome, subject) = if !capabilities(role).contains(&action.capability()) {
            (Outcome::Denied, None)
        } else {
            let target = action
                .target()
                .map_or(Some(actor), |name| find_peer(sessions, name));
            if let Some((peer, id, pos)) = target.and_then(|peer| {
                sessions.get(peer).filter(|s| live(s)).and_then(|s| {
                    world
                        .player(s.online_id)
                        .map(|p| (peer, s.online_id, p.pos))
                })
            }) {
                let result =
                    match action {
                        Request::Item(name, n, _) => {
                            let key = ContainerKey::PlayerInventory(id);
                            if let Some(stats) = self.items.typed_stats(&name) {
                                let condition = stats.condition_max.clamp(1, 127) as u16;
                                let start = world.next_item_id();
                                let end = start
                                    .checked_add(u64::from(n))
                                    .filter(|n| {
                                        *n <= barricade_protocol::packets::STARTER_ITEM_BASE as u64
                                    })
                                    .ok_or(DispatchError::Denied("spawn item capacity"))?;
                                let mut items = Vec::new();
                                for value in start..end {
                                    let item_id = crate::world::ItemId(value);
                                    if world.get_item(item_id).is_some() {
                                        return Err(DispatchError::Denied("spawn item collision"));
                                    }
                                    let item = crate::world::ItemRecord {
                                        id: item_id,
                                        full_type: name.clone(),
                                        condition,
                                        location: key,
                                        food_fraction: 1.,
                                    };
                                    items.push(self.items.encode_wire_item(&item, world)?.ok_or(
                                        DispatchError::Denied("unsupported spawned item"),
                                    )?);
                                }
                                let frame = AddInventoryItemToContainerPacket {
                                    container: Some(ContainerId::PlayerInventory(id.0)),
                                    items,
                                }
                                .encode()?;
                                for _ in start..end {
                                    world.mint_item(&name, condition, key).map_err(|_| {
                                        DispatchError::Denied("spawn item capacity")
                                    })?;
                                }
                                out.push(game(peer, frame));
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }

                        Request::Vehicle(script, _) => {
                            if let Ok(vehicle) = world.spawn_admin_vehicle(&script, pos) {
                                let v = world
                                    .vehicle(vehicle)
                                    .ok_or(DispatchError::Denied("missing spawned vehicle"))?;
                                let frame = self.vehicle_full(world, v)?;
                                out.extend(
                                    sessions
                                        .in_world()
                                        .filter(|s| {
                                            world.player(s.online_id).is_some_and(|p| {
                                                (p.pos.x - v.motion.pos[0])
                                                    .hypot(p.pos.y - v.motion.pos[1])
                                                    <= 80.
                                            })
                                        })
                                        .map(|s| game(s.peer_id, frame.clone())),
                                );
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::Horde(n, _) => {
                            if self
                                .zombies
                                .as_mut()
                                .is_some_and(|z| z.spawn_admin_horde(world, pos, n) > 0)
                            {
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::HordeAt(pos, count, radius) => {
                            if self.zombies.as_mut().is_some_and(|z| {
                                z.spawn_admin_horde_at(world, pos, count, radius) > 0
                            }) {
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::Heal(_) => {
                            if heal_parts(sessions, world, peer, None, &mut out)? {
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::Coordinates(pos) => {
                            if relocate_to(sessions, world, peer, pos, &mut out)? {
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::Toggle(flag, on, _) => {
                            let s = sessions
                                .get_mut(peer)
                                .ok_or(DispatchError::Denied("missing cheat player"))?;
                            if !s.account_verified || s.account_role != AccountRole::Admin {
                                Outcome::Denied
                            } else {
                                let enabled = on.unwrap_or(!s.cheats.contains(&flag));
                                s.cheats.retain(|&f| f != flag);
                                if enabled {
                                    s.cheats.push(flag);
                                    s.cheats.sort_unstable();
                                }
                                let frame = PlayerCheatsPacket {
                                    player: id.0,
                                    flags: s.cheats.clone(),
                                }
                                .encode()?;
                                out.extend(
                                    sessions
                                        .in_world()
                                        .map(|viewer| game(viewer.peer_id, frame.clone())),
                                );
                                Outcome::Applied
                            }
                        }
                        Request::Time(hour) => {
                            if world.set_admin_time(hour) {
                                let packet = world.clock_packet().encode()?;
                                out.extend(
                                    sessions
                                        .in_world()
                                        .map(|viewer| game(viewer.peer_id, packet.clone())),
                                );
                                Outcome::Applied
                            } else {
                                Outcome::Unavailable
                            }
                        }
                        Request::UnsupportedPower => Outcome::Unsupported,
                    };
                (result, Some(id))
            } else {
                (Outcome::Unavailable, None)
            }
        };
        audit(
            actor,
            subject,
            packet_id::RECEIVE_COMMAND,
            label,
            outcome.label(),
        );
        out.push(feedback(actor, outcome)?);
        Ok(out)
    }
}

fn cheat(name: &str) -> Option<u8> {
    match name {
        "godmod" | "godmode" | "godmodplayer" => Some(0),
        "invisible" | "invisibleplayer" | "ghost" => Some(1),
        "noclip" => Some(15),
        _ => None,
    }
}

impl ProtocolHandler {
    pub(in crate::handler) fn handle_cheats(
        &self,
        sessions: &mut SessionManager,
        _world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let packet = PlayerCheatsPacket::decode(&frame.payload)?;
        let s = sessions
            .get_mut(peer)
            .filter(|s| live(s))
            .ok_or(DispatchError::Denied("missing cheat player"))?;
        let allowed = s.account_verified
            && s.account_role == AccountRole::Admin
            && s.username.as_deref().and_then(|n| self.accounts.role(n))
                == Some(AccountRole::Admin)
            && packet.player == 0;
        if allowed {
            // Supported authoritative flags only. The client cannot expand the allowlist.
            s.cheats = packet
                .flags
                .into_iter()
                .filter(|n| matches!(*n, 0 | 1 | 15))
                .collect();
        }
        let id = s.online_id;
        let reply = PlayerCheatsPacket {
            player: id.0,
            flags: s.cheats.clone(),
        }
        .encode()?;
        audit(
            peer,
            Some(id),
            packet_id::CHEATS,
            "toggle_cheat",
            if allowed { "applied" } else { "denied" },
        );
        Ok(if allowed {
            sessions
                .in_world()
                .map(|s| game(s.peer_id, reply.clone()))
                .collect()
        } else {
            vec![game(peer, reply), feedback(peer, Outcome::Denied)?]
        })
    }
}

impl ProtocolHandler {
    pub(in crate::handler) fn handle_admin_climate(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use barricade_protocol::packets::ClimateAdminVars;
        let s = sessions
            .get(peer)
            .filter(|s| live(s))
            .ok_or(DispatchError::Denied("missing climate player"))?;
        let allowed = s.account_verified
            && s.account_role == AccountRole::Admin
            && s.username.as_deref().and_then(|n| self.accounts.role(n))
                == Some(AccountRole::Admin);
        if !allowed {
            audit(
                peer,
                Some(s.online_id),
                packet_id::CLIMATE_MANAGER,
                "admin_climate",
                "denied",
            );
            return Ok(vec![feedback(peer, Outcome::Denied)?]);
        }
        let result = match frame.payload.as_ref() {
            [5] => vec![game(peer, world.admin_climate().encode()?)],
            [6, ..] => {
                let values = ClimateAdminVars::decode(&frame.payload)?;
                world.set_admin_climate(values.clone());
                let state = world.climate_packet().encode()?;
                sessions
                    .in_world()
                    .map(|s| game(s.peer_id, state.clone()))
                    .chain([game(peer, values.encode()?)])
                    .collect()
            }
            _ => {
                return Err(
                    ProtocolError::InvalidField("unsupported client climate subtype").into(),
                );
            }
        };
        audit(
            peer,
            Some(s.online_id),
            packet_id::CLIMATE_MANAGER,
            "admin_climate",
            "applied",
        );
        Ok(result)
    }
}

fn heal_parts(
    sessions: &mut SessionManager,
    world: &mut WorldState,
    peer: PeerId,
    part: Option<u8>,
    out: &mut Vec<ServerCommand>,
) -> Result<bool, DispatchError> {
    let Some(session) = sessions.get_mut(peer).filter(|s| live(s)) else {
        return Ok(false);
    };
    let id = session.online_id;
    let mut next = session.parts.clone();
    if let Some(index) = part {
        let Some(wound) = next.get_mut(usize::from(index)) else {
            return Ok(false);
        };
        *wound = BodyPartState::default();
    } else {
        next = std::array::from_fn(|_| BodyPartState::default());
    }
    let health = crate::combat::overall(&next);
    let hp = world
        .player_health(id)
        .ok_or(DispatchError::Denied("missing patient health"))?;
    world
        .change_player_health(id, HealthChange::HealTo(health.max(hp)))
        .map_err(|_| DispatchError::Denied("heal unavailable"))?;
    session.parts = next;
    if part.is_none() {
        session.next_bleed_ms = None;
    }
    let health = PlayerHealthPacket {
        player_ref: id.0,
        health: session.parts.each_ref().map(|p| p.health),
    }
    .encode()?;
    out.extend(
        sessions
            .in_world()
            .filter(|s| s.online_id == id || player_relevant(world, s.online_id, id))
            .map(|s| game(s.peer_id, health.clone())),
    );
    let cleared = BodyPartState::default();
    let mask = [
        2, 3, 4, 7, 8, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 28, 31, 32,
        39, 40, 41,
    ]
    .into_iter()
    .fold(0_i64, |m, n| m | (1i64 << (n - 1)));
    for index in 0..17 {
        if part.is_some_and(|p| p != index) {
            continue;
        }
        let sync = cleared.sync_treatment(id, index, mask)?;
        out.extend(
            sessions
                .in_world()
                .filter(|s| s.online_id == id || player_relevant(world, s.online_id, id))
                .map(|s| game(s.peer_id, sync.clone())),
        );
    }
    Ok(true)
}

impl ProtocolHandler {
    pub(in crate::handler) fn handle_admin_health_command(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        body: &[u8],
    ) -> Result<Option<Vec<ServerCommand>>, DispatchError> {
        let mut r = barricade_protocol::PacketReader::new(body);
        let slot = r.read_i8()?;
        let module = r.read_bytes_u16_be()?;
        if module != b"player" {
            return Ok(None);
        }
        let current = match r.read_bytes_u16_be()? {
            b"onHealthCheatCurrentPlayer" => true,
            b"onHealthCheat" => false,
            _ => return Ok(None),
        };
        let actor = sessions
            .get(peer)
            .filter(|s| live(s))
            .ok_or(DispatchError::Denied("missing health requester"))?;
        let aid = actor.online_id;
        let allowed = slot == 0
            && actor.account_verified
            && actor.account_role == AccountRole::Admin
            && actor
                .username
                .as_deref()
                .and_then(|n| self.accounts.role(n))
                == Some(AccountRole::Admin);
        if !allowed {
            audit(
                peer,
                None,
                packet_id::CLIENT_COMMAND,
                "admin_health_cheat",
                "denied",
            );
            return Ok(Some(vec![feedback(peer, Outcome::Denied)?]));
        }
        let (target, index, full) = parse_health_table(r)?;
        let mut out = Vec::new();
        let patient = sessions
            .in_world()
            .find(|s| s.online_id == target)
            .map(|s| s.peer_id);
        let result = if current && target != aid {
            Outcome::Denied
        } else if let Some(patient) = patient {
            if heal_parts(sessions, world, patient, (!full).then_some(index), &mut out)? {
                Outcome::Applied
            } else {
                Outcome::Unavailable
            }
        } else {
            Outcome::Unavailable
        };
        audit(
            peer,
            Some(target),
            packet_id::CLIENT_COMMAND,
            "admin_health_cheat",
            result.label(),
        );
        out.push(feedback(peer, result)?);
        Ok(Some(out))
    }
}
fn parse_health_table(
    mut r: barricade_protocol::PacketReader<'_>,
) -> Result<(OnlineId, u8, bool), ProtocolError> {
    let invalid = || ProtocolError::InvalidField("admin health arguments");
    if !r.read_bool()? || r.read_i32_be()? != 3 {
        return Err(invalid());
    }
    let (mut id, mut index, mut full) = (None, None, None);
    for _ in 0..3 {
        if r.read_u8()? != 0 {
            return Err(invalid());
        }
        match (r.read_bytes_u16_be()?, r.read_u8()?) {
            (b"id", 1) if id.is_none() => {
                let n = r.read_f64_be()?;
                if !(0.0..1024.0).contains(&n) || n.fract() != 0. {
                    return Err(invalid());
                }
                id = Some(OnlineId(n as i16));
            }
            (b"bodyPartIndex", 1) if index.is_none() => {
                let n = r.read_f64_be()?;
                if !(0.0..17.0).contains(&n) || n.fract() != 0. {
                    return Err(invalid());
                }
                index = Some(n as u8);
            }
            (b"action", 0) if full.is_none() => {
                full = Some(match r.read_bytes_u16_be()? {
                    b"healthFull" => false,
                    b"healthFullBody" => true,
                    _ => return Err(invalid()),
                });
            }
            _ => return Err(invalid()),
        }
    }
    r.ensure_eof()?;
    Ok((
        id.ok_or_else(invalid)?,
        index.ok_or_else(invalid)?,
        full.ok_or_else(invalid)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_horde_ui_default_flags_and_counts() {
        let text = "/createhorde2 -x 10695 -y 9383 -z 0 -count 2 -radius 4 -crawler false -isFallOnFront false -isFakeDead false -knockedDown false -isInvulnerable false -isSitting false -health 1 -isRecordingAnims false -heightOffset 0 -isRagdolling false -onFire false -isUseless false -outfit ";
        assert!(matches!(
            Request::parse(text),
            Some(Request::HordeAt(
                WorldPos {
                    x: 10695.,
                    y: 9383.,
                    z: 0
                },
                2,
                4.
            ))
        ));
        assert!(matches!(
            Request::parse(&text.replace("-count 2", "-count 999999")),
            Some(Request::UnsupportedPower)
        ));
        assert!(matches!(
            Request::parse(&text.replace("-isInvulnerable false", "-isInvulnerable true")),
            Some(Request::UnsupportedPower)
        ));
    }

    #[test]
    fn native_health_cheat_kahlua_table_and_rejections() {
        let mut w = barricade_protocol::PacketWriter::new();
        w.write_u8(1);
        w.write_u32_be(3);
        w.write_bytes(b"\0\0\x02id\x01");
        w.write_f64_be(42.);
        w.write_bytes(b"\0\0\x0dbodyPartIndex\x01");
        w.write_f64_be(16.);
        w.write_bytes(b"\0\0\x06action\0\0\x0ehealthFullBody");
        let b = w.finish();
        assert_eq!(
            parse_health_table(barricade_protocol::PacketReader::new(&b)).unwrap(),
            (OnlineId(42), 16, true)
        );
        for n in 0..b.len() {
            assert!(parse_health_table(barricade_protocol::PacketReader::new(&b[..n])).is_err());
        }
        let mut bad = b.to_vec();
        bad[10..18].copy_from_slice(&f64::NAN.to_be_bytes());
        assert!(parse_health_table(barricade_protocol::PacketReader::new(&bad)).is_err());
    }
}
