//! Server-authoritative residential safehouses and optional SFH1 snapshot tail.
use std::collections::{BTreeMap, BTreeSet};

use crate::config::SafehouseSettings;
use barricade_core::{OnlineId, SquareCoord, WorldPos};

use barricade_protocol::packets::{PacketDecode, PacketEncode, SafehouseSyncPacket};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

use super::{WorldState, profile_key, storage_codec};

const MAX_HOUSES: usize = 4096;
const MAX_MEMBERS: usize = 128;
const MAX_AREA: i32 = 65_536;
const MAX_COORD: i32 = 1_000_000;
const MILLIS_PER_HOUR: u64 = 3_600_000;
const TAG: &[u8; 4] = b"SFH1";
const ROOMS: [&str; 15] = [
    "bathroom",
    "bedroom",
    "closet",
    "fishingstorage",
    "garage",
    "hall",
    "kidsbedroom",
    "kitchen",
    "laundry",
    "livingroom",
    "diningroom",
    "sewingroom",
    "office",
    "emptyoutside",
    "empty",
];

/// A half-open rectangle in global map squares, valid across all levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SafehouseBounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl SafehouseBounds {
    pub(crate) fn valid(self) -> bool {
        self.w > 0
            && self.h > 0
            && self
                .w
                .checked_mul(self.h)
                .is_some_and(|area| area <= MAX_AREA)
            && self.x >= -MAX_COORD
            && self.y >= -MAX_COORD
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|right| right <= MAX_COORD)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|bottom| bottom <= MAX_COORD)
    }

    pub(crate) fn expanded(self) -> Option<Self> {
        let bounds = Self {
            x: self.x.checked_sub(2)?,
            y: self.y.checked_sub(2)?,
            w: self.w.checked_add(4)?,
            h: self.h.checked_add(4)?,
        };
        bounds.valid().then_some(bounds)
    }

    fn from_sync(sync: &SafehouseSyncPacket) -> Self {
        Self {
            x: sync.x,
            y: sync.y,
            w: sync.w,
            h: sync.h,
        }
    }

    pub(crate) fn contains_square(self, square: SquareCoord) -> bool {
        square.x >= self.x
            && square.y >= self.y
            && square.x < self.x.saturating_add(self.w)
            && square.y < self.y.saturating_add(self.h)
    }

    pub(crate) fn contains_pos(self, pos: WorldPos) -> bool {
        pos.x >= self.x as f32
            && pos.y >= self.y as f32
            && pos.x < self.x.saturating_add(self.w) as f32
            && pos.y < self.y.saturating_add(self.h) as f32
    }

    fn overlaps(self, rhs: Self) -> bool {
        self.x < rhs.x.saturating_add(rhs.w)
            && rhs.x < self.x.saturating_add(self.w)
            && self.y < rhs.y.saturating_add(rhs.h)
            && rhs.y < self.y.saturating_add(self.h)
    }

    fn online_id(self) -> i32 {
        // Java i32 arithmetic wraps, including the pairing multiplication before division.
        let sum = self.x.wrapping_add(self.y);
        (sum.wrapping_mul(sum.wrapping_add(1)) / 2).wrapping_add(self.x)
    }
}

/// Building definition before the two-square safehouse margin is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafehouseBuilding {
    pub bounds: SafehouseBounds,
    pub room_names: Vec<String>,
}

impl SafehouseBuilding {
    fn residential(&self) -> bool {
        self.room_names
            .iter()
            .all(|room| ROOMS.contains(&room.as_str()))
            && self
                .room_names
                .iter()
                .any(|room| matches!(room.as_str(), "bedroom" | "livingroom"))
    }
}

#[derive(Debug, Clone)]
struct Safehouse {
    wire: SafehouseSyncPacket,
    spawn: SquareCoord,
    last_visited_ms: u64,
}

impl Safehouse {
    fn bounds(&self) -> SafehouseBounds {
        SafehouseBounds::from_sync(&self.wire)
    }

    fn member(&self, user: &str) -> bool {
        self.wire.owner.eq_ignore_ascii_case(user)
            || self
                .wire
                .members
                .iter()
                .any(|name| name.eq_ignore_ascii_case(user))
    }

    fn owner(&self, user: &str) -> bool {
        self.wire.owner.eq_ignore_ascii_case(user)
    }
}

#[derive(Debug, Default)]
pub(super) struct Safehouses {
    settings: SafehouseSettings,
    houses: BTreeMap<i32, Safehouse>,
    /// Pending consent is process-local and never confers protection before acceptance.
    invites: BTreeSet<(i32, String)>,
    last_tick_ms: Option<u64>,
}

impl Safehouses {
    pub(super) fn loot_unrestricted(&self) -> bool {
        self.settings.allow_loot
    }

    pub(super) fn permits_loot(&self, user: Option<&str>, square: SquareCoord) -> bool {
        self.loot_unrestricted() || self.permits_build(user, square)
    }

    pub(super) fn permits_build(&self, user: Option<&str>, square: SquareCoord) -> bool {
        self.houses.values().all(|house| {
            !house.bounds().contains_square(square) || user.is_some_and(|user| house.member(user))
        })
    }
}

pub(crate) struct ClaimRequest<'a> {
    pub actor: OnlineId,
    pub title: String,
    pub building: &'a SafehouseBuilding,
    pub square: SquareCoord,
    pub server_spawn: WorldPos,
    pub zombie_inside: bool,
    pub admin: bool,
    pub now_ms: u64,
}

pub(crate) enum SafehouseMutation {
    RemoveMember(String),
    TransferOwner(String),
    SetRespawn { username: String, enabled: bool },
    Rename(String),
}

impl WorldState {
    pub(crate) fn configure_safehouses(&mut self, settings: SafehouseSettings) {
        self.safehouses.settings = settings;
    }

    pub(crate) fn claim_safehouse(&mut self, req: ClaimRequest<'_>) -> Option<SafehouseSyncPacket> {
        let owner = self.player(req.actor)?;
        let settings = self.safehouses.settings;
        let bounds = req.building.bounds.expanded()?;
        let id = bounds.online_id();
        if !(settings.player_safehouse || (settings.admin_safehouse && req.admin))
            || (!settings.allow_non_residential && !req.building.residential())
            || !req.building.bounds.contains_pos(owner.pos)
            || !req.building.bounds.contains_square(req.square)
            || bounds.contains_pos(req.server_spawn)
            || req.zombie_inside
            || self.safehouses.houses.len() >= MAX_HOUSES
            || self
                .players
                .values()
                .any(|p| p.online_id != req.actor && bounds.contains_pos(p.pos))
            || self.safehouses.houses.iter().any(|(&other, house)| {
                other == id || house.member(&owner.username) || house.bounds().overlaps(bounds)
            })
        {
            return None;
        }
        let wire = SafehouseSyncPacket {
            title: req.title,
            owner: owner.username.clone(),
            members: Vec::new(),
            x: bounds.x,
            y: bounds.y,
            w: bounds.w,
            h: bounds.h,
            hit_points: i32::from(settings.hit_points.max(1)),
            respawn_members: Vec::new(),
        };
        wire.encode().ok()?;
        self.safehouses.houses.insert(
            id,
            Safehouse {
                wire: wire.clone(),
                spawn: req.square,
                last_visited_ms: req.now_ms,
            },
        );
        self.changed();
        Some(wire)
    }

    pub(crate) fn safehouse_invite(
        &mut self,
        id: i32,
        actor: &str,
        owner: &str,
        target: &str,
    ) -> bool {
        let Some(house) = self.safehouses.houses.get(&id) else {
            return false;
        };
        let pending = self
            .safehouses
            .invites
            .iter()
            .filter(|(house_id, _)| *house_id == id)
            .count();
        if !house.owner(actor)
            || !house.owner(owner)
            || house.wire.members.len() + pending >= MAX_MEMBERS - 1
            || self
                .safehouses
                .houses
                .values()
                .any(|record| record.member(target))
        {
            return false;
        }
        self.safehouses.invites.insert((id, profile_key(target)))
    }

    pub(crate) fn safehouse_accept(
        &mut self,
        id: i32,
        actor: &str,
        owner: &str,
        accepted: bool,
    ) -> Option<SafehouseSyncPacket> {
        let house = self.safehouses.houses.get(&id)?;
        if !house.owner(owner) || !self.safehouses.invites.remove(&(id, profile_key(actor))) {
            return None;
        }
        if !accepted {
            return Some(house.wire.clone());
        }
        if self
            .safehouses
            .houses
            .values()
            .any(|record| record.member(actor))
        {
            return None;
        }
        let house = self.safehouses.houses.get_mut(&id)?;
        if house.wire.members.len() >= MAX_MEMBERS - 1 {
            return None;
        }
        let mut wire = house.wire.clone();
        wire.members.push(actor.to_owned());
        wire.encode().ok()?;
        house.wire = wire.clone();
        self.safehouses
            .invites
            .retain(|(_, target)| *target != profile_key(actor));
        self.changed();
        Some(wire)
    }

    pub(crate) fn mutate_safehouse(
        &mut self,
        id: i32,
        actor: &str,
        operation: SafehouseMutation,
    ) -> Option<SafehouseSyncPacket> {
        let house = self.safehouses.houses.get_mut(&id)?;
        let mut wire = house.wire.clone();
        match operation {
            SafehouseMutation::RemoveMember(username) => {
                if house.owner(&username)
                    || !house.member(&username)
                    || !(house.owner(actor) || actor.eq_ignore_ascii_case(&username))
                {
                    return None;
                }
                wire.members
                    .retain(|name| !name.eq_ignore_ascii_case(&username));
                wire.respawn_members
                    .retain(|name| !name.eq_ignore_ascii_case(&username));
            }
            SafehouseMutation::TransferOwner(username) => {
                if !house.owner(actor) || house.owner(&username) {
                    return None;
                }
                let index = wire
                    .members
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&username))?;
                let replacement = wire.members.remove(index);
                let old = std::mem::replace(&mut wire.owner, replacement);
                wire.members.push(old);
            }
            SafehouseMutation::SetRespawn { username, enabled } => {
                if !actor.eq_ignore_ascii_case(&username) || !house.member(actor) {
                    return None;
                }
                let canonical = if house.owner(actor) {
                    wire.owner.clone()
                } else {
                    wire.members
                        .iter()
                        .find(|name| name.eq_ignore_ascii_case(actor))?
                        .clone()
                };
                wire.respawn_members.retain(|name| name != &canonical);
                if enabled {
                    wire.respawn_members.push(canonical);
                }
            }
            SafehouseMutation::Rename(title) => {
                if !house.owner(actor) {
                    return None;
                }
                wire.title = title;
            }
        }
        wire.encode().ok()?;
        if wire.owner != house.wire.owner {
            self.safehouses
                .invites
                .retain(|(house_id, _)| *house_id != id);
        }
        if wire != house.wire {
            house.wire = wire.clone();
            self.changed();
        }
        Some(wire)
    }

    pub(crate) fn release_safehouse(&mut self, id: i32, actor: &str) -> bool {
        if !self
            .safehouses
            .houses
            .get(&id)
            .is_some_and(|house| house.owner(actor))
        {
            return false;
        }
        self.safehouses.houses.remove(&id);
        self.safehouses
            .invites
            .retain(|(house_id, _)| *house_id != id);
        self.changed();
        true
    }

    pub(crate) fn safehouse_syncs(&self) -> impl Iterator<Item = &SafehouseSyncPacket> {
        self.safehouses.houses.values().map(|record| &record.wire)
    }

    pub(crate) fn expire_safehouses(&mut self, now_ms: u64) -> Vec<i32> {
        if self
            .safehouses
            .last_tick_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < 1000 && now_ms >= last)
        {
            return Vec::new();
        }
        self.safehouses.last_tick_ms = Some(now_ms);
        let limit = u64::from(self.safehouses.settings.removal_time_hours) * MILLIS_PER_HOUR;
        let mut changed = false;
        let mut expired = Vec::new();
        self.safehouses.houses.retain(|id, house| {
            let present = self
                .players
                .values()
                .any(|player| house.member(&player.username));
            if present {
                if now_ms > house.last_visited_ms {
                    house.last_visited_ms = now_ms;
                    changed = true;
                }
            } else if limit > 0 && now_ms.saturating_sub(house.last_visited_ms) > limit {
                expired.push(*id);
                changed = true;
                return false;
            }
            true
        });
        if changed {
            self.safehouses
                .invites
                .retain(|(id, _)| self.safehouses.houses.contains_key(id));
            self.changed();
        }
        expired
    }

    pub(crate) fn safehouse_trespass_destination(
        &self,
        actor: OnlineId,
        pos: WorldPos,
    ) -> Option<WorldPos> {
        if self.safehouses.settings.allow_trespass {
            return None;
        }
        let player = self.player(actor)?;
        let prohibited = |candidate| {
            self.safehouses.houses.values().find(|house| {
                house.bounds().contains_pos(candidate) && !house.member(&player.username)
            })
        };
        let bounds = prohibited(pos)?.bounds();
        // Vanilla expels to the north-west corner. If another safehouse blocks that
        // destination, continue to the remaining exterior corners.
        for distance in 1..=16 {
            let left = bounds.x - distance;
            let right = bounds.x + bounds.w - 1 + distance;
            let top = bounds.y - distance;
            let bottom = bounds.y + bounds.h - 1 + distance;
            for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                let to = WorldPos {
                    x: x as f32,
                    y: y as f32,
                    z: 0,
                };
                if prohibited(to).is_none() {
                    return Some(to);
                }
            }
        }
        // Reserve a deterministic escape outside every protected house if a cluster
        // surrounds all four nearby corners.
        let x = self
            .safehouses
            .houses
            .values()
            .map(|house| house.bounds().x)
            .min()?;
        Some(WorldPos {
            x: (x - 1) as f32,
            y: pos.y,
            z: 0,
        })
    }

    pub(crate) fn safehouse_respawn_position(&self, user: &str) -> Option<WorldPos> {
        if !self.safehouses.settings.allow_respawn {
            return None;
        }
        let house = self.safehouses.houses.values().find(|house| {
            house.member(user)
                && house
                    .wire
                    .respawn_members
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(user))
        })?;
        Some(WorldPos {
            x: house.spawn.x as f32 + 0.5,
            y: house.spawn.y as f32 + 0.5,
            z: house.spawn.z,
        })
    }

    pub(in crate::world) fn write_safehouses(
        &self,
        w: &mut PacketWriter,
    ) -> Result<(), ProtocolError> {
        if self.safehouses.houses.is_empty() {
            return Ok(());
        }
        w.write_bytes(TAG);
        w.write_u32_be(self.safehouses.houses.len() as u32);
        for house in self.safehouses.houses.values() {
            let frame = house.wire.encode()?;
            w.write_u32_be(frame.payload.len() as u32);
            w.write_bytes(&frame.payload);
            storage_codec::write_square(w, house.spawn);
            w.write_u64_be(house.last_visited_ms);
        }
        Ok(())
    }

    pub(in crate::world) fn read_safehouses(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        let invalid = || ProtocolError::InvalidField("safehouse registry");
        if r.read_bytes_exact(TAG.len())? != TAG {
            return Err(invalid());
        }
        let count = storage_codec::count(r, 22, ProtocolError::InvalidField("safehouse count"))?;
        if count > MAX_HOUSES {
            return Err(invalid());
        }
        let mut houses = BTreeMap::<i32, Safehouse>::new();
        let mut users = BTreeSet::new();
        for _ in 0..count {
            let length = r.read_u32_be()? as usize;
            if length > u16::MAX as usize {
                return Err(invalid());
            }
            let wire = SafehouseSyncPacket::decode(r.read_bytes_exact(length)?)?;
            let spawn = storage_codec::read_square(r, invalid())?;
            let last_visited_ms = r.read_u64_be()?;
            let bounds = SafehouseBounds::from_sync(&wire);
            let id = bounds.online_id();
            if !bounds.valid()
                || !bounds.contains_square(spawn)
                || houses.contains_key(&id)
                || houses.values().any(|house| house.bounds().overlaps(bounds))
                || !std::iter::once(&wire.owner)
                    .chain(&wire.members)
                    .all(|user| users.insert(profile_key(user)))
            {
                return Err(invalid());
            }
            houses.insert(
                id,
                Safehouse {
                    wire,
                    spawn,
                    last_visited_ms,
                },
            );
        }
        self.safehouses.houses = houses;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::ContainerKey;
    use barricade_core::PeerId;

    const ALICE: OnlineId = OnlineId(1);
    const BOB: OnlineId = OnlineId(2);
    const HOUSE: SquareCoord = SquareCoord {
        x: 100,
        y: 200,
        z: 0,
    };
    const HOME: WorldPos = WorldPos {
        x: 100.5,
        y: 200.5,
        z: 0,
    };
    const OUTSIDE: WorldPos = WorldPos {
        x: 95.0,
        y: 197.0,
        z: 0,
    };

    fn building(rooms: &[&str]) -> SafehouseBuilding {
        SafehouseBuilding {
            bounds: SafehouseBounds {
                x: 100,
                y: 200,
                w: 6,
                h: 8,
            },
            room_names: rooms.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn world() -> WorldState {
        let mut world = WorldState::default();
        world.configure_safehouses(SafehouseSettings {
            player_safehouse: true,
            allow_loot: false,
            allow_trespass: false,
            allow_respawn: true,
            ..Default::default()
        });
        assert!(world.spawn_player(ALICE, PeerId(1), "Alice".into(), HOME));
        assert!(world.spawn_player(BOB, PeerId(2), "Bob".into(), OUTSIDE));
        world
    }

    fn claim(
        world: &mut WorldState,
        rooms: &[&str],
        zombie_inside: bool,
    ) -> Option<SafehouseSyncPacket> {
        world.claim_safehouse(ClaimRequest {
            actor: ALICE,
            title: "Home".into(),
            building: &building(rooms),
            square: HOUSE,
            server_spawn: OUTSIDE,
            zombie_inside,
            admin: false,
            now_ms: 1000,
        })
    }

    #[test]
    fn rejects_nonresidential_occupied_or_overlapping_claims() {
        let mut world = world();
        assert!(claim(&mut world, &["bedroom", "store"], false).is_none());
        assert!(claim(&mut world, &["kitchen"], false).is_none());
        assert!(claim(&mut world, &["bedroom"], true).is_none());
        assert!(world.update_player_pos(BOB, HOME));
        assert!(claim(&mut world, &["bedroom"], false).is_none());
        assert!(world.update_player_pos(BOB, OUTSIDE));
        let sync = claim(&mut world, &["bedroom", "kitchen"], false).unwrap();
        assert_eq!((sync.x, sync.y, sync.w, sync.h), (98, 198, 10, 12));
        assert!(claim(&mut world, &["bedroom"], false).is_none());
        assert!(world.update_player_pos(BOB, HOME));
        assert!(
            world
                .claim_safehouse(ClaimRequest {
                    actor: BOB,
                    title: "Overlap".into(),
                    building: &building(&["bedroom"]),
                    square: HOUSE,
                    server_spawn: OUTSIDE,
                    zombie_inside: false,
                    admin: false,
                    now_ms: 1000,
                })
                .is_none()
        );
    }

    #[test]
    fn consent_protection_transfer_and_release() {
        let mut world = world();
        let home = claim(&mut world, &["bedroom"], false).unwrap();
        let id = SafehouseBounds::from_sync(&home).online_id();
        let container = ContainerKey::WorldContainer {
            square: HOUSE,
            index: 0,
        };
        assert!(!world.safehouse_can_access(BOB, container));
        assert!(world.safehouse_trespass_destination(BOB, HOME).is_some());
        assert!(world.safehouse_accept(id, "Bob", "Alice", true).is_none());
        assert!(world.safehouse_invite(id, "Alice", "Alice", "Bob"));
        assert!(world.safehouse_accept(id, "Bob", "Alice", true).is_some());
        assert!(world.safehouse_can_access(BOB, container));
        assert!(world.safehouse_trespass_destination(BOB, HOME).is_none());
        let sync = world
            .mutate_safehouse(id, "Alice", SafehouseMutation::TransferOwner("Bob".into()))
            .unwrap();
        assert_eq!(sync.owner, "Bob");
        assert_eq!(sync.members, vec!["Alice"]);
        assert!(!world.release_safehouse(id, "Alice"));
        assert!(world.release_safehouse(id, "Bob"));
        assert!(world.safehouse_can_access(BOB, container));
    }

    #[test]
    fn tagged_tail_saves_respawn_members_and_expires_offline_at_144_hours() {
        let mut world = world();
        let home = claim(&mut world, &["livingroom"], false).unwrap();
        let id = SafehouseBounds::from_sync(&home).online_id();
        world
            .mutate_safehouse(
                id,
                "Alice",
                SafehouseMutation::SetRespawn {
                    username: "Alice".into(),
                    enabled: true,
                },
            )
            .unwrap();
        let mut w = PacketWriter::new();
        world.write_safehouses(&mut w).unwrap();
        assert!(w.as_slice().starts_with(b"SFH1"));
        let mut restored = WorldState::default();
        restored.configure_safehouses(world.safehouses.settings);
        let mut r = PacketReader::new(w.as_slice());
        restored.read_safehouses(&mut r).unwrap();
        r.ensure_eof().unwrap();
        assert_eq!(restored.safehouse_respawn_position("Alice"), Some(HOME));
        assert!(
            restored
                .expire_safehouses(1000 + 144 * MILLIS_PER_HOUR)
                .is_empty()
        );
        assert_eq!(
            restored.expire_safehouses(2001 + 144 * MILLIS_PER_HOUR),
            vec![id]
        );
        assert!(restored.safehouse_respawn_position("Alice").is_none());
    }
}
