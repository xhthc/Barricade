use super::forage_zones::{Zone, Zones};
use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::item_factory::ItemFactory;
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::{ContainerKey, WorldState, forage_ledger::ForageSlot};
use barricade_core::{OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_formats::{FormatError, loot::mix64};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketReader, ProtocolError, packet_id};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

const RADIUS: f32 = 20.0;
const PICKUP_DISTANCE: f32 = 30.0;
const POOL_GRACE: Duration = Duration::from_secs(60);
const REQUEST_INTERVAL: Duration = Duration::from_millis(250);
const TAG: &str = "forageData";

#[derive(Clone, Copy)]
struct Choice {
    ty: &'static str,
    category: &'static str,
    skill: u8,
    min: u8,
    max: u8,
    weights: [u32; 3],
}
// Stock authored forage definitions; grouped into woodland, vegetation/farm, and roadside
// tables. Every selected item must be present in the installed world dictionary.
const CHOICES: &[Choice] = &[
    Choice {
        ty: "Base.TreeBranch2",
        category: "Firewood",
        skill: 0,
        min: 1,
        max: 2,
        weights: [30, 20, 8],
    },
    Choice {
        ty: "Base.Twigs",
        category: "Firewood",
        skill: 0,
        min: 1,
        max: 3,
        weights: [35, 30, 12],
    },
    Choice {
        ty: "Base.Stone2",
        category: "Stones",
        skill: 0,
        min: 1,
        max: 1,
        weights: [20, 24, 24],
    },
    Choice {
        ty: "Base.SharpedStone",
        category: "Stones",
        skill: 0,
        min: 1,
        max: 1,
        weights: [7, 7, 9],
    },
    Choice {
        ty: "Base.FlintNodule",
        category: "Stones",
        skill: 0,
        min: 1,
        max: 1,
        weights: [7, 9, 7],
    },
    Choice {
        ty: "Base.BerryBlack",
        category: "Berries",
        skill: 0,
        min: 1,
        max: 4,
        weights: [14, 8, 2],
    },
    Choice {
        ty: "Base.BerryBlue",
        category: "Berries",
        skill: 0,
        min: 1,
        max: 4,
        weights: [14, 8, 2],
    },
    Choice {
        ty: "Base.MushroomGeneric1",
        category: "Mushrooms",
        skill: 0,
        min: 1,
        max: 3,
        weights: [13, 7, 1],
    },
    Choice {
        ty: "Base.MushroomGeneric2",
        category: "Mushrooms",
        skill: 0,
        min: 1,
        max: 3,
        weights: [13, 7, 1],
    },
    Choice {
        ty: "Base.MintHerb",
        category: "WildHerbs",
        skill: 0,
        min: 1,
        max: 3,
        weights: [4, 8, 1],
    },
    Choice {
        ty: "Base.Cricket",
        category: "Insects",
        skill: 0,
        min: 1,
        max: 1,
        weights: [9, 17, 8],
    },
    Choice {
        ty: "Base.Grasshopper",
        category: "Insects",
        skill: 0,
        min: 1,
        max: 1,
        weights: [9, 17, 8],
    },
    Choice {
        ty: "Base.Nails",
        category: "Junk",
        skill: 0,
        min: 1,
        max: 1,
        weights: [1, 4, 22],
    },
    Choice {
        ty: "Base.Garbagebag",
        category: "Junk",
        skill: 0,
        min: 1,
        max: 1,
        weights: [1, 4, 22],
    },
    Choice {
        ty: "Base.ScrapMetal",
        category: "Trash",
        skill: 0,
        min: 1,
        max: 1,
        weights: [1, 3, 18],
    },
    Choice {
        ty: "Base.IronOre",
        category: "ForestRarities",
        skill: 7,
        min: 1,
        max: 1,
        weights: [2, 0, 0],
    },
];
fn unit(seed: u64) -> f64 {
    (mix64(seed) >> 11) as f64 / (1_u64 << 53) as f64
}
fn distance(pos: WorldPos, icon: &ForageIcon) -> f32 {
    (pos.x - icon.x as f32 - 0.5).hypot(pos.y - icon.y as f32 - 0.5)
}
fn biome_weight(name: &str, choice: &Choice) -> u32 {
    let [forest, field, town] = choice.weights;
    match name {
        "Nav" | "ForagingNav" | "TownZone" | "TrailerPark" => town,
        "FarmLand" | "Farm" | "Vegitation" | "FarmMixForest" => field,
        _ => forest,
    }
}
fn focus_chance(category: &str, level: u8) -> f64 {
    let (min, max, required) = match category {
        "Firewood" | "Stones" => (25.0_f64, 40.0, 0),
        "Berries" => (20.0, 33.3, 3),
        "Mushrooms" => (10.0, 33.3, 3),
        "WildHerbs" | "Insects" => (10.0, 33.3, 4),
        "Junk" | "Trash" => (5.0, 10.0, 4),
        _ => return 0.0,
    };
    if level < required {
        0.0
    } else {
        min + (max - min).abs() / f64::from(10_u8.saturating_sub(level).max(1))
    }
}
fn choice(
    items: &ItemFactory,
    zone: &Zone,
    seed: u64,
    level: u8,
    focus: &str,
    month: u8,
) -> Option<Choice> {
    let weight = |c: &Choice| biome_weight(zone.name, c);
    let focus_roll = unit(seed ^ 0x9acd) * 100.0 < focus_chance(focus, level);
    let pick = |focused: bool| {
        let candidates = CHOICES.iter().filter(|c| {
            c.skill <= level
                && (!matches!(
                    c.category,
                    "Berries" | "Mushrooms" | "WildHerbs" | "Insects"
                ) || (3..=11).contains(&month))
                && weight(c) > 0
                && items.is_mintable(c.ty)
                && (!focused || c.category == focus)
        });
        let total = candidates.clone().map(&weight).sum::<u32>();
        if total == 0 {
            return None;
        }
        let mut roll = (mix64(seed) % u64::from(total)) as u32;
        for c in candidates {
            if roll < weight(c) {
                return Some(*c);
            }
            roll -= weight(c);
        }
        None
    };
    pick(focus_roll).or_else(|| pick(false))
}

#[derive(Clone)]
struct Offer {
    icon: ForageIcon,
    slot: ForageSlot,
    skill: u8,
    spotted: Option<f32>,
}
#[derive(Clone)]
pub(super) struct ForageClaim {
    offer: Offer,
    target: Option<ContainerId>,
}
impl ForageClaim {
    pub(super) fn same_resource(&self, other: &Self) -> bool {
        self.offer.slot.zone == other.offer.slot.zone
            && self.offer.slot.slot == other.offer.slot.slot
    }
}
struct Pool {
    generation: u64,
    zone: Zone,
    offers: BTreeMap<String, Offer>,
    last_request: Instant,
    last_find: Option<WorldPos>,
}
pub(super) struct ForageState {
    zones: Zones,
    pools: RefCell<HashMap<OnlineId, Pool>>,
}
impl ForageState {
    pub fn load(game: Option<&Path>) -> Result<Self, FormatError> {
        Ok(Self {
            zones: Zones::load(game)?,
            pools: RefCell::new(HashMap::new()),
        })
    }
    pub fn disconnect(&self, actor: OnlineId) {
        if let Ok(mut pools) = self.pools.try_borrow_mut() {
            pools.remove(&actor);
        } else {
            tracing::warn!(?actor, "forage pool busy on disconnect");
        }
    }
}
fn forage_month(world: &WorldState) -> u8 {
    // Stock forage definition month sets use Jan=1..Dec=12.
    let months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let start_month = world
        .sandbox_f32("StartMonth")
        .unwrap_or(7.0)
        .clamp(1.0, 12.0) as usize;
    let start_day = world
        .sandbox_f32("StartDay")
        .unwrap_or(9.0)
        .clamp(1.0, 31.0) as i64;
    let before = months
        .iter()
        .take(start_month.saturating_sub(1))
        .sum::<i64>();
    let mut day = (before + start_day - 1 + i64::from(world.forage_day())).rem_euclid(365);
    for (month, days) in months.into_iter().enumerate() {
        if day < days {
            return (month + 1) as u8;
        }
        day -= days;
    }
    12
}
fn density(world: &WorldState, zone: &Zone) -> (u32, u32, i32) {
    let (min, max, refill) = zone.density();
    let abundance = match world.sandbox_f32("NatureAbundance").unwrap_or(3.0) as i32 {
        1 => 0.25,
        2 => 0.5,
        4 => 1.5,
        5 => 2.0,
        _ => 1.0,
    };
    let random = unit(world.world_seed() ^ zone.id);
    let d = min + (max * abundance - min) * random;
    let mut total = (zone.area() * d / 2000.0).floor() as u32;
    if total == 0 && random <= 0.1 {
        total = 1 + (mix64(zone.id) % 3) as u32;
    }
    (
        total.min(2000),
        refill,
        (2000.0 / d.max(0.1)).sqrt().round().clamp(8.0, 40.0) as i32,
    )
}
fn zone_table(zone: &Zone, total: u32, left: u32, day: i32) -> LuaTable {
    use LuaValue as L;
    let n = |s: &str, v: f64| (L::String(s.into()), L::Number(v));
    let s = |k: &str, v: &str| (L::String(k.into()), L::String(v.into()));
    let [x, y, x2, y2] = zone.bounds;
    vec![
        s("id", &format!("{:016x}", zone.id)),
        s("name", zone.name),
        n("x", f64::from(x)),
        n("y", f64::from(y)),
        n("size", zone.area()),
        (
            L::String("bounds".into()),
            L::Table(vec![
                n("x1", f64::from(x)),
                n("y1", f64::from(y)),
                n("x2", f64::from(x2)),
                n("y2", f64::from(y2)),
            ]),
        ),
        n("itemsTotal", f64::from(total)),
        n("itemsLeft", f64::from(left)),
        n("lastRefill", f64::from(day) * 24.0),
        n("lastAction", f64::from(day) * 24.0),
        (L::String("forageIcons".into()), L::Table(Vec::new())),
    ]
}
fn pool_frame(actor: OnlineId, pool: &Pool) -> Result<GamePacketFrame, ProtocolError> {
    ForagePoolPacket {
        player_id: actor.0,
        zone_id: format!("{:016x}", pool.zone.id),
        icons: pool
            .offers
            .values()
            .map(|offer| offer.icon.clone())
            .collect(),
    }
    .encode()
}

impl ProtocolHandler {
    fn forage_zone_data(&self, world: &mut WorldState, actor: OnlineId) -> LuaTable {
        let Some(pos) = world.player(actor).map(|p| p.pos) else {
            return Vec::new();
        };
        let Some(zone) = self
            .foraging
            .zones
            .at(pos.x.floor() as i32, pos.y.floor() as i32)
        else {
            return Vec::new();
        };
        let (total, percent, _) = density(world, &zone);
        let left = world.prepare_forage(zone.id, total, percent);
        vec![(
            LuaValue::String(format!("{:016x}", zone.id)),
            LuaValue::Table(zone_table(&zone, total, left, world.forage_day())),
        )]
    }

    pub(super) fn handle_forage_packet(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let Some(session) = sessions.get(peer) else {
            return Ok(Vec::new());
        };
        let actor = session.online_id;
        if frame.id == packet_id::GLOBAL_MOD_DATA_REQUEST {
            let req = GlobalModDataRequestPacket::decode(&frame.payload)?;
            let data = (req.tag == TAG).then(|| self.forage_zone_data(world, actor));
            return Ok(vec![game(
                peer,
                GlobalModDataPacket { tag: req.tag, data }.encode()?,
            )]);
        }
        if frame.id == packet_id::GLOBAL_MOD_DATA {
            // Access to server-owned tables is read-only. Never replay a client-supplied zone.
            GlobalModDataPacket::decode(&frame.payload)?;
            return Ok(Vec::new());
        }
        if session.state != SessionState::InWorld || session.character.dead {
            return Ok(Vec::new());
        }
        match frame.id {
            packet_id::FORAGE_REQUEST_ZONE => {
                let req = ForageRequestZonePacket::decode(&frame.payload)?;
                if req.player_slot != 0 {
                    return Ok(Vec::new());
                }
                self.request_forage(world, session, &req.focus)
            }
            packet_id::FORAGE_SPOT => {
                let req = ForageSpotPacket::decode(&frame.payload)?;
                if req.player_slot == 0 {
                    self.spot_forage(world, actor, session.session_generation, &req.icon_id);
                }
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    pub(super) fn handle_forage_command(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        module: &str,
        r: PacketReader<'_>,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let req = ForageLuaCommandPacket::decode_args(module, r)?;
        let Some(s) = sessions
            .in_world()
            .find(|s| s.online_id == actor && !s.character.dead)
        else {
            return Ok(Vec::new());
        };
        // Legacy sync/zone commands are read-only; client cannot add or overwrite icons.
        if matches!(
            req.command.as_str(),
            "syncForageData"
                | "updateData"
                | "addZone"
                | "updateZone"
                | "removeZone"
                | "addIcon"
                | "removeIcon"
                | "updateIcon"
        ) {
            Ok(vec![game(
                s.peer_id,
                GlobalModDataPacket {
                    tag: TAG.into(),
                    data: Some(self.forage_zone_data(world, actor)),
                }
                .encode()?,
            )])
        } else {
            Ok(Vec::new())
        }
    }

    fn request_forage(
        &self,
        world: &mut WorldState,
        session: &PeerSession,
        focus: &str,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let peer = session.peer_id;
        let actor = session.online_id;
        let generation = session.session_generation;
        let level = session
            .appearance
            .as_ref()
            .and_then(|p| p.perk_level("PlantScavenging").ok())
            .unwrap_or(0);
        let now = Instant::now();
        let mut pools = self
            .foraging
            .pools
            .try_borrow_mut()
            .map_err(|_| ProtocolError::InvalidField("forage pool busy"))?;
        pools.retain(|_, p| now.saturating_duration_since(p.last_request) <= POOL_GRACE);
        if pools.get(&actor).is_some_and(|p| {
            p.generation == generation
                && now.saturating_duration_since(p.last_request) < REQUEST_INTERVAL
        }) {
            return Ok(Vec::new());
        }
        let Some(player) = world.player(actor) else {
            return Ok(Vec::new());
        };
        let pos = player.pos;
        if pos.z != 0
            || !(-1_000_000.0..1_000_000.0).contains(&pos.x)
            || !(-1_000_000.0..1_000_000.0).contains(&pos.y)
        {
            return Ok(Vec::new());
        }
        let Some(zone) = self
            .foraging
            .zones
            .at(pos.x.floor() as i32, pos.y.floor() as i32)
        else {
            return Ok(Vec::new());
        };
        let (total, percent, spacing) = density(world, &zone);
        let left = world.prepare_forage(zone.id, total, percent);
        let day = world.forage_day();
        let month = forage_month(world);
        let old = pools.remove(&actor).filter(|p| p.generation == generation);
        let mut pool = Pool {
            generation,
            zone: zone.clone(),
            offers: BTreeMap::new(),
            last_request: now,
            last_find: old.as_ref().and_then(|p| p.last_find),
        };
        let [x1, y1, x2, y2] = zone.bounds;
        let px = pos.x.floor() as i32;
        let py = pos.y.floor() as i32;
        let cells_x = (x2 - x1 + spacing - 1) / spacing;
        let cells_y = (y2 - y1 + spacing - 1) / spacing;
        for gy in ((py - y1 - 21).div_euclid(spacing)).max(0)
            ..=((py - y1 + 21).div_euclid(spacing)).min(cells_y - 1)
        {
            for gx in ((px - x1 - 21).div_euclid(spacing)).max(0)
                ..=((px - x1 + 21).div_euclid(spacing)).min(cells_x - 1)
            {
                if pool.offers.len() >= left.min(64) as usize {
                    break;
                }
                let slot = mix64(zone.id ^ ((gx as u64) << 32) ^ gy as u64);
                let claim = ForageSlot {
                    zone: zone.id,
                    slot,
                    day,
                    total,
                    refill_percent: percent,
                };
                if !world.forage_available(claim) {
                    continue;
                }
                let seed =
                    world.world_seed() ^ slot ^ (day as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                let width = spacing.min(x2 - x1 - gx * spacing) as u64;
                let height = spacing.min(y2 - y1 - gy * spacing) as u64;
                let sq = (0..8).find_map(|attempt| {
                    let x = x1 + gx * spacing + (mix64(seed ^ attempt) % width) as i32;
                    let y = y1 + gy * spacing + (mix64(seed ^ attempt ^ 0xc00d) % height) as i32;
                    let sq = SquareCoord { x, y, z: 0 };
                    zone.all(x, y).then_some(sq)
                });
                let Some(sq) = sq else { continue };
                let Some(c) = choice(&self.items, &zone, seed, level, focus, month) else {
                    continue;
                };
                let count = c.min + (mix64(seed ^ 0xc0a1) % u64::from(c.max - c.min + 1)) as u8;
                let icon = ForageIcon {
                    id: format!("{:016x}-{:016x}-{day}", zone.id, slot),
                    x: sq.x,
                    y: sq.y,
                    z: 0,
                    item_type: c.ty.into(),
                    category: c.category.into(),
                    count,
                };
                if distance(pos, &icon) > RADIUS || self.chunks.building_at(sq).is_some() {
                    continue;
                }
                // Reject missing floors in a native terrain plane; flat fixture providers intentionally
                // have no region metadata. Never place a discoverable icon inside a building.
                if self
                    .chunks
                    .region_flags(sq.chunk_coord())
                    .is_some_and(|flags| {
                        let index = (sq.y.rem_euclid(8) * 8 + sq.x.rem_euclid(8)) as usize;
                        flags.get(index).is_none_or(|f| f & 0x10 == 0)
                    })
                {
                    continue;
                }
                let spotted = old
                    .as_ref()
                    .and_then(|p| p.offers.get(&icon.id))
                    .filter(|offer| offer.icon == icon)
                    .and_then(|o| o.spotted);
                pool.offers.insert(
                    icon.id.clone(),
                    Offer {
                        icon,
                        slot: claim,
                        skill: c.skill,
                        spotted,
                    },
                );
            }
        }
        let frame = pool_frame(actor, &pool)?;
        pools.insert(actor, pool);
        Ok(vec![game(peer, frame)])
    }

    fn spot_forage(&self, world: &WorldState, actor: OnlineId, generation: u64, id: &str) {
        let Some(pos) = world.player(actor).map(|p| p.pos) else {
            return;
        };
        let Ok(mut pools) = self.foraging.pools.try_borrow_mut() else {
            return;
        };
        let Some(pool) = pools
            .get_mut(&actor)
            .filter(|p| p.generation == generation && p.last_request.elapsed() <= POOL_GRACE)
        else {
            return;
        };
        let Some(offer) = pool.offers.get_mut(id).filter(|offer| {
            offer.spotted.is_none()
                && distance(pos, &offer.icon) <= RADIUS
                && pos.z == 0
                && world.forage_available(offer.slot)
        }) else {
            return;
        };
        let travel = pool.last_find.map_or(1.0, |previous| {
            (pos.x - previous.x)
                .hypot(pos.y - previous.y)
                .clamp(1.0, RADIUS)
        });
        offer.spotted = Some(travel);
        pool.last_find = Some(pos);
    }

    pub(super) fn plan_forage(
        &self,
        world: &WorldState,
        actor: OnlineId,
        generation: u64,
        action: &ForageAction,
    ) -> Option<ForageClaim> {
        if action.character_id != actor.0 {
            return None;
        }
        let pos = world.player(actor)?.pos;
        let pools = self.foraging.pools.try_borrow().ok()?;
        let pool = pools
            .get(&actor)
            .filter(|p| p.generation == generation && p.last_request.elapsed() <= POOL_GRACE)?;
        let offer = pool.offers.get(&action.icon_id)?;
        if !world.forage_available(offer.slot)
            || pos.z != 0
            || distance(pos, &offer.icon) > PICKUP_DISTANCE
            || action.item_type != offer.icon.item_type
        {
            return None;
        }
        self.forage_target(world, actor, action.target_container.as_ref())?;
        Some(ForageClaim {
            offer: offer.clone(),
            target: action.target_container.clone(),
        })
    }

    fn forage_target(
        &self,
        world: &WorldState,
        actor: OnlineId,
        target: Option<&ContainerId>,
    ) -> Option<ContainerKey> {
        let own = ContainerKey::PlayerInventory(actor);
        match target {
            None => Some(own),
            Some(ContainerId::Floor {
                square,
                extra_squares,
            }) if extra_squares.is_empty() => {
                let pos = world.player(actor)?.pos;
                if pos.z == square.z
                    && (pos.x - square.x as f32 - 0.5).hypot(pos.y - square.y as f32 - 0.5) <= 2.0
                {
                    Some(ContainerKey::GroundSquare(*square))
                } else {
                    None
                }
            }
            Some(
                target @ (ContainerId::PlayerInventory(_) | ContainerId::InventoryContainer { .. }),
            ) => {
                let key = self.container_key(world, target, actor)?;
                (world.container_root(key) == Some(own)).then_some(key)
            }
            _ => None,
        }
    }

    fn forage_destination(
        &self,
        world: &WorldState,
        actor: OnlineId,
        selected: ContainerKey,
        appearance: &CreatePlayerResponse,
        character: &crate::world::CharacterSnapshot,
        icon: &ForageIcon,
    ) -> Option<ContainerKey> {
        if matches!(selected, ContainerKey::GroundSquare(_)) {
            return Some(selected);
        }
        let own = ContainerKey::PlayerInventory(actor);
        let weight = self.items.item_weight(&icon.item_type) * f32::from(icon.count);
        let weight_now = |key| {
            world
                .container_items(key)
                .map(|i| self.items.item_weight(&i.full_type))
                .sum::<f32>()
        };
        if let ContainerKey::Bag(id) = selected {
            let cap = self
                .items
                .typed_stats(&world.get_item(id)?.full_type)?
                .capacity;
            if weight_now(selected) + weight <= character.container_capacity(cap as f32) {
                return Some(selected);
            }
        }
        let strength = appearance.perk_level("Strength").ok().unwrap_or(5) as usize;
        let base = *[6.0, 7.0, 8.0, 9.0, 11.0, 12.0, 14.0, 15.0, 16.0, 18.0, 20.0].get(strength)?;
        if weight_now(own) + weight <= character.carry_capacity(base).floor() {
            return Some(own);
        }
        let pos = world.player(actor)?.pos;
        Some(ContainerKey::GroundSquare(SquareCoord {
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            z: pos.z,
        }))
    }

    pub(super) fn commit_forage(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        claim: ForageClaim,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some(player) = world.player(actor) else {
            return Ok(false);
        };
        let peer = player.peer_id;
        let pos = player.pos;
        let icon = claim.offer.icon;
        if pos.z != 0
            || distance(pos, &icon) > PICKUP_DISTANCE
            || !world.forage_available(claim.offer.slot)
        {
            return Ok(false);
        }
        let Some(selected) = self.forage_target(world, actor, claim.target.as_ref()) else {
            return Ok(false);
        };
        let Some(mut appearance) = sessions.get(peer).and_then(|s| s.appearance.clone()) else {
            return Ok(false);
        };
        let Some(character) = sessions.get(peer).map(|s| &s.character) else {
            return Ok(false);
        };
        let Some(destination) =
            self.forage_destination(world, actor, selected, &appearance, character, &icon)
        else {
            return Ok(false);
        };
        let level = appearance.perk_level("PlantScavenging")?;
        let amount = (4.0
            * claim.offer.spotted.unwrap_or(1.0)
            * (1.0 - (f32::from(level) - f32::from(claim.offer.skill)) * 0.05))
            .max(1.0);
        appearance.award_perk_xp(
            "PlantScavenging",
            amount
                * world.perk_xp_multiplier("PlantScavenging")
                * sessions
                    .get(peer)
                    .map_or(1.0, |s| s.character.xp_multiplier("PlantScavenging")),
        )?;
        let xp = appearance.player_xp_frame(actor)?;
        let condition = self.items.default_condition(&icon.item_type);
        let mut pools = self
            .foraging
            .pools
            .try_borrow_mut()
            .map_err(|_| ProtocolError::InvalidField("forage pool busy"))?;
        let Some(ids) = world.take_forage(
            claim.offer.slot,
            actor,
            &icon.item_type,
            condition,
            icon.count,
            destination,
        ) else {
            return Ok(false);
        };
        if let Some(s) = sessions.get_mut(peer) {
            s.appearance = Some(appearance);
            s.character.survival.endurance = (s.character.survival.endurance - 0.015).max(0.0);
            s.character.survival.fatigue = (s.character.survival.fatigue - 0.001).max(0.0);
            out.push(game(peer, s.player_stats_packet().encode()?));
        }
        if let ContainerKey::GroundSquare(square) = destination {
            for id in ids {
                let Some(record) = world.get_item(id) else {
                    continue;
                };
                let Some(meta) = world.ground_object(id) else {
                    continue;
                };
                let Some(blob) = self.items.encode_wire_item_blob(record, world)? else {
                    continue;
                };
                let f = AddItemToMapPacket::ground_item(
                    square,
                    meta.object_index,
                    blob,
                    meta.xoff,
                    meta.yoff,
                    meta.zoff,
                )
                .encode()?;
                super::broadcast(sessions, world, square, f, out);
            }
        } else {
            let container = match destination {
                ContainerKey::Bag(id) => ContainerId::InventoryContainer {
                    player_id: actor.0,
                    container_item_id: i32::try_from(id.0)
                        .map_err(|_| ProtocolError::InvalidField("forage bag"))?,
                },
                _ => ContainerId::PlayerInventory(actor.0),
            };
            let mut items = Vec::new();
            for id in ids {
                let Some(record) = world.get_item(id) else {
                    continue;
                };
                let Some(item) = self.items.encode_wire_item(record, world)? else {
                    continue;
                };
                items.push(item);
            }
            out.push(game(
                peer,
                AddInventoryItemToContainerPacket {
                    container: Some(container),
                    items,
                }
                .encode()?,
            ));
        }
        out.push(game(peer, xp));
        for (viewer, pool) in pools.iter_mut() {
            if pool.offers.remove(&icon.id).is_none() {
                continue;
            }
            if let Some(s) = sessions.in_world().find(|s| s.online_id == *viewer) {
                let args = vec![
                    (
                        LuaValue::String("zoneId".into()),
                        LuaValue::String(format!("{:016x}", claim.offer.slot.zone)),
                    ),
                    (
                        LuaValue::String("iconID".into()),
                        LuaValue::String(icon.id.clone()),
                    ),
                ];
                let remove = ForageLuaCommandPacket {
                    module: TAG.into(),
                    command: "removeIcon".into(),
                    args: Some(args),
                }
                .encode()?;
                out.push(game(s.peer_id, remove));
                out.push(game(s.peer_id, pool_frame(*viewer, pool)?));
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chunks::NativeMapChunkProvider, config::ServerConfig};
    use barricade_protocol::WireEnvelope;

    #[test]
    #[ignore = "requires local stock Project Zomboid 42.23.0"]
    fn native_deep_forest_request_returns_materialisable_catalogue_icons() {
        let game_dir = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
        let provider = NativeMapChunkProvider::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();
        // Authored 300×300 DeepForest meta rectangle (14100,1500).
        let spawn = WorldPos {
            x: 14250.5,
            y: 1650.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let mut handler = ProtocolHandler::new(
            &ServerConfig {
                game_dir: Some(game_dir),
                ..Default::default()
            },
            Box::new(provider),
            spawn,
            &mut world,
        )
        .unwrap();
        let zone = handler
            .foraging
            .zones
            .at(spawn.x as i32, spawn.y as i32)
            .unwrap();
        assert_eq!(zone.name, "DeepForest");
        let mut sessions = SessionManager::new(1).unwrap();
        let peer = PeerId(1);
        let id = sessions
            .admit_peer(
                peer,
                "127.0.0.1:42".parse().unwrap(),
                1,
                1400,
                world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        sessions.get_mut(peer).unwrap().state = SessionState::InWorld;
        assert!(world.spawn_player(id, peer, "native-forager".into(), spawn));
        world.refresh_chunk_interest(id);
        let request = ForageRequestZonePacket {
            player_slot: 0,
            focus: "Firewood".into(),
        }
        .encode()
        .unwrap();
        let replies = handler
            .dispatch(&mut sessions, &mut world, peer, WireEnvelope::Game(request))
            .unwrap();
        assert_eq!(replies.len(), 1);
        let ServerCommand::Send(packet) = &replies[0] else {
            panic!("expected forage pool")
        };
        let frame = GamePacketFrame::decode(packet.payload.clone()).unwrap();
        assert_eq!(frame.id, packet_id::FORAGE_POOL);
        let pool = ForagePoolPacket::decode(&frame.payload).unwrap();
        assert_eq!(pool.player_id, id.0);
        assert!(
            !pool.icons.is_empty(),
            "the stock forest must have visible forage offers"
        );
        for icon in &pool.icons {
            assert!(handler.items.is_mintable(&icon.item_type));
            assert!(distance(spawn, icon) <= RADIUS);
            assert!(zone.all(icon.x, icon.y));
        }
    }
}
