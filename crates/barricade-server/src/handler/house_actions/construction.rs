//! Server-authoritative building and moveable transactions.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use barricade_core::{OnlineId, PeerId, SquareCoord};
use barricade_formats::{EntityBuildCatalog, EntityBuildDef, FormatError, ScriptBlock};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};

use super::{DispatchError, ProtocolHandler, ServerCommand, broadcast, can_access, game, tagged};
use crate::ServerError;
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::construction::{BuiltObject, adjacent};
use crate::world::{ContainerKey, ItemId, ObjectKey, WorldState};

const MAX_INPUTS: usize = 96;
const MOVEABLE: &str = "Base.Moveable";

#[derive(Debug, Default)]
struct SpriteMeta {
    health: i32,
    bonus: i32,
    skill_hp: i32,
    thumpable: bool,
    previous: Vec<String>,
    single_faces: BTreeMap<String, String>,
}

impl SpriteMeta {
    fn from_script(s: &ScriptBlock) -> Self {
        let p = |key| s.properties.get(key).map(String::as_str);
        let number = |key, default| {
            p(key)
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(default)
        };
        let mut single_faces = BTreeMap::new();
        for f in s.children.iter().filter(|b| b.kind == "face") {
            let layers: Vec<_> = f.children.iter().filter(|b| b.kind == "layer").collect();
            let [layer] = layers.as_slice() else { continue };
            if let Some(row) = layer.properties.get("row")
                && !row.is_empty()
                && row.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                single_faces.insert(row.clone(), f.name.clone());
            }
        }
        Self {
            health: number("health", -1),
            bonus: number("bonusHealth", 0),
            skill_hp: number("skillBaseHealth", 20),
            thumpable: p("isThumpable").is_none_or(|v| v != "false"),
            previous: p("previousStage").map_or_else(Vec::new, |v| {
                v.split(';').map(str::trim).map(str::to_owned).collect()
            }),
            single_faces,
        }
    }

    fn matches_face(&self, request: &BuildRequest) -> bool {
        self.single_faces
            .get(&request.sprite)
            .is_some_and(|face| (face != "N" || request.north) && (face != "W" || !request.north))
    }

    fn max_health(&self, level: i32, sandbox: i32) -> i32 {
        let factor = match sandbox {
            1 => 0.5,
            2 => 0.7,
            4 => 1.3,
            5 => 1.5,
            _ => 1.0,
        };
        (self
            .health
            .max(0)
            .saturating_add((self.bonus as f32 * factor) as i32)
            .saturating_add(level.saturating_mul(self.skill_hp)))
        .max(1)
    }
}

fn metadata(root: &Path) -> Result<BTreeMap<String, SpriteMeta>, FormatError> {
    let mut result = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut scanned = 0;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 32 {
            continue;
        }
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let m = std::fs::metadata(&path)?;
            if m.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            if !m.is_file()
                || m.len() > barricade_formats::MAX_SCRIPT_BYTES as u64
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
            {
                continue;
            }
            scanned += 1;
            if scanned > 16_384 {
                return Err(FormatError::LimitExceeded {
                    kind: "construction metadata",
                    len: scanned,
                    max: 16_384,
                });
            }
            let input = std::fs::read_to_string(path)?;
            for module in barricade_formats::parse_script(&input)?.modules {
                for entity in module.blocks.iter().filter(|b| b.kind == "entity") {
                    if let Some(sprite) = entity
                        .children
                        .iter()
                        .find(|b| b.kind == "component" && b.name == "SpriteConfig")
                    {
                        result.insert(entity.name.clone(), SpriteMeta::from_script(sprite));
                    }
                }
            }
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct ConstructionState {
    catalog: EntityBuildCatalog,
    meta: BTreeMap<String, SpriteMeta>,
    pending: BTreeMap<PeerId, Pending>,
}

impl ConstructionState {
    pub(super) fn load(root: Option<&Path>) -> Result<Self, ServerError> {
        let Some(root) = root else {
            return Ok(Self::default());
        };
        let scripts = root.join("media").join("scripts");
        let generated = scripts.join("generated").join("entities");
        let entities = if generated.is_dir() {
            generated
        } else {
            scripts.join("entities")
        };
        // Isolated fixture installations can supply only unrelated script data.
        if !entities.is_dir() {
            return Ok(Self::default());
        }
        let catalog = EntityBuildCatalog::load_from_game_dir(root)?;
        let meta = metadata(&entities)?;
        tracing::info!(
            entities = catalog.len(),
            "loaded construction entity catalog"
        );
        Ok(Self {
            catalog,
            meta,
            pending: BTreeMap::new(),
        })
    }

    fn is_pending(&self, peer: PeerId) -> bool {
        self.pending.contains_key(&peer)
    }

    fn cancel(&mut self, peer: PeerId, transaction: Option<u8>) -> Vec<ItemId> {
        if self
            .pending
            .get(&peer)
            .is_some_and(|p| transaction.is_none_or(|tx| tx == p.transaction_id))
            && let Some(p) = self.pending.remove(&peer)
        {
            p.plan.locked_items()
        } else {
            Vec::new()
        }
    }

    /// Check both peer and target reservations before storing a new action.
    fn try_schedule(&mut self, peer: PeerId, p: Pending) -> Option<Vec<ItemId>> {
        if self.is_pending(peer)
            || self
                .pending
                .values()
                .any(|other| other.plan.square() == p.plan.square())
        {
            return None;
        }
        let locked = p.plan.locked_items();
        self.pending.insert(peer, p);
        Some(locked)
    }

    fn collect_due(&mut self, now: Instant) -> Vec<(PeerId, Pending)> {
        let peers: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&peer, p)| (p.due <= now).then_some(peer))
            .collect();
        peers
            .into_iter()
            .filter_map(|peer| self.pending.remove(&peer).map(|p| (peer, p)))
            .collect()
    }

    fn xp_awards(&self, entity: &str) -> Option<&[(String, i32)]> {
        self.catalog.get(entity).map(|def| def.xp_award.as_slice())
    }

    fn entity(&self, a: &BuildRequest) -> Option<(&EntityBuildDef, &SpriteMeta)> {
        let def = if a.object_type == "ISBuildIsoEntity" {
            let name = a.entity.as_deref()?;
            self.catalog.get(name).or_else(|| {
                name.split_once('.').and_then(|(module, key)| {
                    let d = self.catalog.get(key)?;
                    (d.module == module).then_some(d)
                })
            })?
        } else {
            // Legacy single-tile constructors still use the same transaction. Map an
            // exact installed sprite to an unambiguous authoritative recipe.
            if !matches!(
                a.object_type.as_str(),
                "ISWoodenWall"
                    | "ISWoodenContainer"
                    | "ISWoodenDoor"
                    | "ISWoodenDoorFrame"
                    | "ISWoodenFloor"
                    | "ISSimpleFurniture"
                    | "ISNaturalFloor"
            ) {
                return None;
            }
            let mut candidates = self
                .catalog
                .iter()
                .filter(|(_, def)| def.sprites.contains(&a.sprite));
            let (_, def) = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            def
        };
        let meta = self.meta.get(&def.name)?;
        if !def.sprites.contains(&a.sprite) || def.inputs.is_empty() || !can_encode_entity(def) {
            return None;
        }
        // Reject faces whose geometry was not independently reconstructed as
        // a single tile (multi-tile placement must be atomic, not partial).
        if !meta.matches_face(a) {
            return None;
        }
        Some((def, meta))
    }
}

// A class-18 object without a hydrated FluidContainer is not a functional rain
// collector. Do not spend materials until native component support is present.
fn can_encode_entity(def: &EntityBuildDef) -> bool {
    def.fluid_capacity.is_none_or(|capacity| capacity <= 0.0)
}

#[derive(Clone, Debug, PartialEq)]
enum Request {
    Build(BuildRequest),
    Moveable(MoveableActionRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Native(ObjectKey),
    Built(u64),
}

#[derive(Clone, Debug, PartialEq)]
enum Plan {
    Build {
        object: BuiltObject,
        previous: Option<u64>,
        items: Vec<(ItemId, bool)>,
    },
    Pickup {
        object: BuiltObject,
        target: Target,
        item_type: String,
    },
    Place {
        object: BuiltObject,
        item: ItemId,
    },
}

impl Plan {
    fn square(&self) -> SquareCoord {
        match self {
            Self::Build { object, .. }
            | Self::Pickup { object, .. }
            | Self::Place { object, .. } => object.square,
        }
    }

    fn locked_items(&self) -> Vec<ItemId> {
        match self {
            Self::Build { items, .. } => items.iter().map(|(id, _)| *id).collect(),
            Self::Place { item, .. } => vec![*item],
            Self::Pickup { .. } => Vec::new(),
        }
    }

    fn consumed_items(&self) -> Vec<ItemId> {
        match self {
            Self::Build { items, .. } => items
                .iter()
                .filter_map(|(id, keep)| (!keep).then_some(*id))
                .collect(),
            Self::Place { item, .. } => vec![*item],
            Self::Pickup { .. } => Vec::new(),
        }
    }
}

#[derive(Debug)]
struct Pending {
    actor: OnlineId,
    generation: u64,
    transaction_id: u8,
    request: Request,
    plan: Plan,
    due: Instant,
}

fn failed() -> ProtocolError {
    ProtocolError::InvalidField("construction state changed")
}

fn response(
    request: &Request,
    transaction_id: u8,
    actor: OnlineId,
    state: BuildActionState,
) -> Result<GamePacketFrame, ProtocolError> {
    if matches!(request, Request::Build(_)) {
        return BuildActionPacket {
            transaction_id,
            player_ref: actor.0,
            action: state,
        }
        .encode();
    }
    let action = match state {
        BuildActionState::Reject => TimedAction::Reject,
        BuildActionState::Accept { duration_ms } => TimedAction::Accept { duration_ms },
        BuildActionState::Done => TimedAction::Done,
        BuildActionState::Request(_) => return Err(failed()),
    };
    NetTimedActionPacket {
        transaction_id,
        player_ref: actor.0,
        action,
    }
    .encode()
}

fn level(s: &PeerSession, perk: &str) -> i32 {
    s.appearance
        .as_ref()
        .and_then(|a| a.perk_level(perk).ok())
        .map_or(0, i32::from)
}

fn duration(s: &PeerSession, request: &Request) -> i64 {
    match request {
        Request::Build(_) => {
            let handy = if s.character.has_trait("handy") {
                50
            } else {
                0
            };
            i64::from((200 - level(s, "Woodwork") * 5 - handy).max(1)) * 20
        }
        Request::Moveable(_) => s.character.transfer_duration_ms(2000),
    }
}

fn normal_actor(world: &WorldState, session: &PeerSession) -> bool {
    session.state == SessionState::InWorld
        && !session.character.dead
        && world
            .player_health(session.online_id)
            .is_some_and(|hp| hp > 0.0)
}

fn location(world: &WorldState, session: &PeerSession, square: SquareCoord) -> bool {
    normal_actor(world, session)
        && world.safehouse_can_build(session.online_id, square)
        && can_access(world, session.online_id, ContainerKey::GroundSquare(square))
        && world
            .player(session.online_id)
            .is_some_and(|p| adjacent(p.pos, square))
}

fn eligible(world: &WorldState, session: &PeerSession, id: ItemId) -> bool {
    let own = ContainerKey::PlayerInventory(session.online_id);
    world.craft_source_valid(id, own, session.online_id)
        && world.get_item(id).is_some_and(|r| r.condition > 0)
        && !session.character.worn_items.values().any(|(i, _)| *i == id)
        && !session.character.hotbar.values().any(|h| h.item == id)
}

impl ProtocolHandler {
    pub(super) fn construction_pending(&self, peer: PeerId) -> bool {
        self.construction.is_pending(peer)
    }

    pub(super) fn cancel_construction(&mut self, peer: PeerId, transaction: Option<u8>) {
        for id in self.construction.cancel(peer, transaction) {
            self.reserved_items.remove(&id);
        }
    }

    fn construction_inputs(
        &self,
        w: &WorldState,
        s: &PeerSession,
        def: &EntityBuildDef,
    ) -> Option<Vec<(ItemId, bool)>> {
        let mut selected = BTreeSet::new();
        let mut result = Vec::new();
        let own = ContainerKey::PlayerInventory(s.online_id);
        for input in &def.inputs {
            // Fractional/drainable requirements need their own use-count semantics.
            // Never silently substitute one complete item for an unsupported resource.
            if !input.count.is_finite()
                || input.count.fract() != 0.0
                || !(1.0..=96.0).contains(&input.count)
                || (input.items.is_empty() && input.tags.is_empty())
            {
                return None;
            }
            let candidates: Vec<_> = w
                .container_items(own)
                .filter(|r| {
                    !selected.contains(&r.id)
                        && !self.reserved_items.contains(&r.id)
                        && eligible(w, s, r.id)
                        && (input.items.iter().any(|ty| ty == &r.full_type)
                            || self.items.catalog().get(&r.full_type).is_some_and(|d| {
                                input
                                    .tags
                                    .iter()
                                    .any(|t| tagged(d, t.rsplit(':').next().unwrap_or(t)))
                            }))
                        && (input.mode_keep
                            || self.items.typed_stats(&r.full_type).is_some_and(|stats| {
                                !matches!(stats.class, barricade_formats::ItemClass::Drainable)
                            }))
                })
                .map(|i| i.id)
                .take(input.count as usize)
                .collect();
            if candidates.len() != input.count as usize {
                return None;
            }
            for id in candidates {
                selected.insert(id);
                result.push((id, input.mode_keep));
            }
            if result.len() > MAX_INPUTS {
                return None;
            }
        }
        Some(result)
    }

    fn construction_sprite_flags(
        &self,
        def: &EntityBuildDef,
        meta: &SpriteMeta,
        sprite: &str,
    ) -> u64 {
        use ConstructedObjectPacket as P;
        let has = |name| self.chunks.house_tile_property(sprite, name).is_some();
        let mut flags = P::DISMANTLABLE;
        if meta.thumpable {
            flags |= P::THUMPABLE;
        }
        if has("doorN") || has("doorW") {
            flags |= P::DOOR;
        }
        if def.name.contains("DoorFrame") {
            flags |= P::DOOR_FRAME;
        }
        if def.name.contains("Floor") {
            flags |= P::FLOOR;
        }
        if has("BlocksPlacement") {
            flags |= P::BLOCK_ALL;
        }
        if has("HoppableN") || has("HoppableW") {
            flags |= P::HOPPABLE;
        }
        if !(has("solid")
            || has("solidtrans")
            || has("WallN")
            || has("WallW")
            || has("doorN")
            || has("doorW"))
        {
            flags |= P::CAN_PASS_THROUGH;
        }
        flags
    }

    fn construction_placement(&self, world: &WorldState, square: SquareCoord, north: bool) -> bool {
        if world.construction_next_index(square).is_none() {
            return false;
        }
        if self
            .chunks
            .rope_tile(square)
            .is_some_and(|tile| !tile.solid_floor)
        {
            return false;
        }
        // Test the native square's actual objects rather than a client-supplied
        // object list. Floors/ground are allowed; solid objects, trees and an
        // existing matching wall edge are not.
        for index in 0..=127 {
            let key = ObjectKey {
                square,
                object_index: index,
            };
            let Some(object) = self.chunks.map_object_at(key) else {
                break;
            };
            if world.construction_native_removed(key) || world.tree_removed(key) {
                continue;
            }
            let has = |name| {
                self.chunks
                    .house_tile_property(&object.sprite_name, name)
                    .is_some()
            };
            if object.tree.is_some()
                || has("solid")
                || has("solidtrans")
                || has(if north { "WallN" } else { "WallW" })
            {
                return false;
            }
        }
        true
    }

    fn plan_build(
        &self,
        world: &WorldState,
        s: &PeerSession,
        request: &BuildRequest,
    ) -> Option<Plan> {
        if !location(world, s, request.square)
            || request.character_id.is_some_and(|id| id != s.online_id.0)
        {
            return None;
        }
        let (def, meta) = self.construction.entity(request)?;
        if def
            .skill_required
            .iter()
            .any(|(perk, wanted)| level(s, perk) < *wanted)
        {
            return None;
        }
        if !self.construction_placement(world, request.square, request.north) {
            return None;
        }
        let previous = match world.construction_at(request.square) {
            None if meta.previous.is_empty() => None,
            Some((id, existing))
                if !existing.furniture
                    && existing.north == request.north
                    && meta.previous.contains(&existing.entity) =>
            {
                Some(id)
            }
            _ => return None,
        };
        let hp = meta.max_health(
            def.skill_required
                .iter()
                .map(|(perk, _)| level(s, perk))
                .max()
                .unwrap_or(0),
            world.sandbox_i32("ConstructionBonusPoints").unwrap_or(3),
        );
        let object = BuiltObject {
            square: request.square,
            entity: def.name.clone(),
            sprite: request.sprite.clone(),
            sprite_id: self.chunks.house_sprite(&request.sprite)?,
            north: request.north,
            flags: self.construction_sprite_flags(def, meta, &request.sprite),
            open_sprite: None,
            max_health: hp,
            health: hp,
            furniture: false,
            capacity: def.fluid_capacity.unwrap_or(0.0),
            rain_factor: def.rain_factor.unwrap_or(0.0),
        };
        Some(Plan::Build {
            object,
            previous,
            items: self.construction_inputs(world, s, def)?,
        })
    }

    fn moveable_tool(
        &self,
        world: &WorldState,
        s: &PeerSession,
        sprite: &str,
        mode: MoveableMode,
    ) -> bool {
        let key = match mode {
            MoveableMode::Pickup => "PickUpTool",
            MoveableMode::Place => "PlaceTool",
        };
        let Some(tool) = self
            .chunks
            .house_tile_property(sprite, key)
            .filter(|t| !t.is_empty() && *t != "None")
        else {
            return true;
        };
        // Unknown scripted tool groups are rejected rather than being ignored.
        world
            .container_items(ContainerKey::PlayerInventory(s.online_id))
            .any(|item| {
                eligible(world, s, item.id)
                    && !self.reserved_items.contains(&item.id)
                    && (item
                        .full_type
                        .rsplit('.')
                        .next()
                        .is_some_and(|name| name.eq_ignore_ascii_case(tool))
                        || self
                            .items
                            .catalog()
                            .get(&item.full_type)
                            .is_some_and(|d| tagged(d, tool)))
            })
    }

    fn single_moveable(&self, sprite: &str) -> bool {
        self.chunks
            .house_tile_property(sprite, "IsMoveAble")
            .is_some()
            && self
                .chunks
                .house_tile_property(sprite, "IsGridExtensionTile")
                .is_none()
            && self
                .chunks
                .house_tile_property(sprite, "SpriteGridPos")
                .is_none_or(|v| v == "None")
    }

    fn pickup_plan(
        &self,
        world: &WorldState,
        s: &PeerSession,
        request: &MoveableActionRequest,
    ) -> Option<Plan> {
        let idx = request.object_index?;
        let square = request.square;
        let (object, target) = if let Some((id, object)) = world.construction_lookup(square, idx) {
            (object.clone(), Target::Built(id))
        } else {
            let base = world.base_object_index(square, u8::try_from(idx).ok()?)?;
            let key = ObjectKey {
                square,
                object_index: base,
            };
            if world.construction_native_removed(key) {
                return None;
            }
            let spec = self.chunks.map_object_at(key)?;
            // Complex native classes (devices, lights with state, opening
            // assemblies and world inventory objects) cannot be reduced to a
            // single generic sprite without losing state.
            if spec.class != 0 || spec.tree.is_some()
                || world.occupied_containers().any(|c| matches!(c, ContainerKey::WorldContainer {square: sq, index} if sq == square && index as u8 == base))
            {
                return None;
            }
            (
                BuiltObject {
                    square,
                    entity: "Moveable".into(),
                    sprite: spec.sprite_name,
                    sprite_id: spec.sprite_id,
                    north: false,
                    flags: 0,
                    open_sprite: None,
                    max_health: 1,
                    health: 1,
                    furniture: true,
                    capacity: 0.,
                    rain_factor: 0.,
                },
                Target::Native(key),
            )
        };
        if object.sprite != request.sprite
            || object.capacity > 0.
            || !self.single_moveable(&object.sprite)
            || !self.moveable_tool(world, s, &object.sprite, MoveableMode::Pickup)
            || !world.outputs_fit(s.online_id, 1)
        {
            return None;
        }
        let item_type = self
            .chunks
            .house_tile_property(&object.sprite, "CustomItem")
            .filter(|v| !v.is_empty())
            .unwrap_or(MOVEABLE)
            .to_owned();
        if !self.items.is_mintable(&item_type) {
            return None;
        }
        Some(Plan::Pickup {
            object,
            target,
            item_type,
        })
    }

    fn place_plan(
        &self,
        world: &WorldState,
        s: &PeerSession,
        request: &MoveableActionRequest,
    ) -> Option<Plan> {
        let (container, raw) = request.item.as_ref()?;
        if !matches!(container, ContainerId::PlayerInventory(id) if *id == 0 || *id == s.online_id.0)
        {
            return None;
        }
        let item = ItemId(u64::try_from(*raw).ok()?);
        if self.reserved_items.contains(&item)
            || !eligible(world, s, item)
            || world.construction_at(request.square).is_some()
        {
            return None;
        }
        let mut object = if let Some(o) = world.construction_carried(item) {
            o.clone()
        } else {
            let record = world.get_item(item)?;
            let def = self.items.catalog().get(&record.full_type)?;
            if def.typed_stats().class != barricade_formats::ItemClass::Moveable {
                return None;
            }
            let sprite = def.property("WorldObjectSprite")?.to_owned();
            BuiltObject {
                square: request.square,
                entity: "Moveable".into(),
                sprite_id: self.chunks.house_sprite(&sprite)?,
                sprite,
                north: false,
                flags: 0,
                open_sprite: None,
                max_health: 1,
                health: 1,
                furniture: true,
                capacity: 0.,
                rain_factor: 0.,
            }
        };
        object.square = request.square;
        if object.sprite != request.sprite
            || !self.single_moveable(&object.sprite)
            || !self.moveable_tool(world, s, &object.sprite, MoveableMode::Place)
            || !self.construction_placement(world, object.square, object.north)
        {
            return None;
        }
        Some(Plan::Place { object, item })
    }

    fn plan_construction(
        &self,
        world: &WorldState,
        s: &PeerSession,
        request: &Request,
    ) -> Option<Plan> {
        match request {
            Request::Build(r) => self.plan_build(world, s, r),
            Request::Moveable(r) => {
                if r.player_ref != 0
                    || r.character_id != s.online_id.0
                    || !location(world, s, r.square)
                {
                    return None;
                }
                match r.mode {
                    MoveableMode::Pickup => self.pickup_plan(world, s, r),
                    MoveableMode::Place => self.place_plan(world, s, r),
                }
            }
        }
    }

    fn start_construction(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        tx: u8,
        request: Request,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let Some(s) = sessions.get(peer) else {
            return Ok(Vec::new());
        };
        let reject = || -> Result<Vec<ServerCommand>, DispatchError> {
            Ok(vec![game(
                peer,
                response(&request, tx, s.online_id, BuildActionState::Reject)?,
            )])
        };
        if !normal_actor(world, s)
            || self.construction_pending(peer)
            || self.craft_pending(peer)
            || self.house_pending_count(peer) > 0
            || self.pending_actions.iter().any(|p| p.peer == peer)
        {
            return reject();
        }
        let Some(plan) = self.plan_construction(world, s, &request) else {
            return reject();
        };

        let ms = duration(s, &request);
        let reply = response(
            &request,
            tx,
            s.online_id,
            BuildActionState::Accept { duration_ms: ms },
        )?;
        let Some(locked) = self.construction.try_schedule(
            peer,
            Pending {
                actor: s.online_id,
                generation: s.session_generation,
                transaction_id: tx,
                request: request.clone(),
                plan,
                due: Instant::now() + Duration::from_millis(ms as u64),
            },
        ) else {
            return reject();
        };
        self.reserved_items.extend(locked);
        Ok(vec![game(peer, reply)])
    }

    pub(super) fn handle_build_action(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let packet = BuildActionPacket::decode(body)?;
        match packet.action {
            BuildActionState::Request(r) if packet.player_ref == 0 => self.start_construction(
                sessions,
                world,
                peer,
                packet.transaction_id,
                Request::Build(r),
            ),
            BuildActionState::Reject => {
                self.cancel_construction(peer, Some(packet.transaction_id));
                Ok(Vec::new())
            }
            _ => Err(ProtocolError::InvalidField("client build action state").into()),
        }
    }

    pub(super) fn handle_moveable_action(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        request: MoveableActionRequest,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        self.start_construction(
            sessions,
            world,
            peer,
            request.transaction_id,
            Request::Moveable(request),
        )
    }

    fn finish_construction(
        &self,
        p: &Pending,
        world: &mut WorldState,
        sessions: &mut SessionManager,
        peer: PeerId,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let own = ContainerKey::PlayerInventory(p.actor);
        match &p.plan {
            Plan::Pickup {
                object,
                target,
                item_type,
            } => {
                let index = match *target {
                    Target::Native(key) => world.wire_object_index(key.square, key.object_index),
                    Target::Built(id) => {
                        let Some(i) = world.house_wire(
                            object.square,
                            crate::world::HouseObjectKey::Construction(id),
                        ) else {
                            return Ok(false);
                        };
                        i
                    }
                };
                let remove = RemoveItemFromSquarePacket {
                    square: object.square,
                    object_index: index,
                }
                .encode()?;
                let item_id = i32::try_from(world.next_item_id()).map_err(|_| failed())?;
                let condition = self.items.default_condition(item_type);
                let Some(mut wire) = self.items.build_wire_spec(item_type, item_id, condition)
                else {
                    return Ok(false);
                };
                wire.world_sprite = Some(object.sprite.clone());
                let add = AddInventoryItemToContainerPacket {
                    container: Some(ContainerId::PlayerInventory(p.actor.0)),
                    items: vec![InventoryItem::from_wire_spec(&wire)?],
                }
                .encode()?;
                // All fallible network encoding and immutable authorization checks
                // precede the mutation. The single world thread excludes races.
                let id = world
                    .mint_item(item_type, condition, own)
                    .map_err(|_| failed())?;
                let removed = match *target {
                    Target::Native(key) => world.construction_mark_native_removed(key),
                    Target::Built(id) => world.construction_remove(object.square, id).is_some(),
                };
                if !removed {
                    world.delete_item(id, own, p.actor).map_err(|_| failed())?;
                    return Ok(false);
                }
                world.construction_carry(id, object.clone());
                broadcast(sessions, world, object.square, remove, out);
                out.push(game(peer, add));
            }
            Plan::Build { object, .. } | Plan::Place { object, .. } => {
                if !object.valid() {
                    return Ok(false);
                }
                let previous = match &p.plan {
                    Plan::Build { previous, .. } => *previous,
                    _ => None,
                };
                let Some(mut index) = world.construction_next_index(object.square) else {
                    return Ok(false);
                };
                let remove = if let Some(id) = previous {
                    let Some(old) = world.house_wire(
                        object.square,
                        crate::world::HouseObjectKey::Construction(id),
                    ) else {
                        return Ok(false);
                    };
                    index -= 1;
                    Some((
                        id,
                        RemoveItemFromSquarePacket {
                            square: object.square,
                            object_index: old,
                        }
                        .encode()?,
                    ))
                } else {
                    None
                };
                let append = object.packet(index).encode()?;
                let consumed = p.plan.consumed_items();
                if consumed
                    .iter()
                    .any(|id| !world.craft_source_valid(*id, own, p.actor))
                {
                    return Ok(false);
                }
                let inventory = if consumed.is_empty() {
                    None
                } else {
                    Some(
                        RemoveInventoryItemFromContainerPacket {
                            container: ContainerId::PlayerInventory(p.actor.0),
                            item_ids: consumed
                                .iter()
                                .map(|id| i32::try_from(id.0).map_err(|_| failed()))
                                .collect::<Result<Vec<_>, _>>()?,
                        }
                        .encode()?,
                    )
                };
                // Every inventory source, destination index, and outgoing frame
                // is checked before any deletion; no other mutation can occur
                // on the engine while this synchronous commit executes.
                for id in consumed {
                    world.delete_item(id, own, p.actor).map_err(|_| failed())?;
                    world.construction_forget_item(id);
                    if let Some(s) = sessions.get_mut(peer) {
                        s.character.detach_item(id);
                    }
                }
                if let Some((id, frame)) = remove {
                    world
                        .construction_remove(object.square, id)
                        .ok_or_else(failed)?;
                    broadcast(sessions, world, object.square, frame, out);
                }
                let (_, placed_index) = world
                    .construction_append(object.clone())
                    .ok_or_else(failed)?;
                if placed_index != index {
                    return Err(failed());
                }
                if let Some(frame) = inventory {
                    out.push(game(peer, frame));
                }
                broadcast(sessions, world, object.square, append, out);
                if matches!(p.plan, Plan::Build { .. })
                    && let Some(s) = sessions.get_mut(peer)
                    && let Some(awards) = self.construction.xp_awards(&object.entity)
                {
                    for (perk, xp) in awards {
                        let amount = *xp as f32
                            * world.perk_xp_multiplier(perk)
                            * s.character.xp_multiplier(perk);
                        if let Some(appearance) = &mut s.appearance
                            && appearance.award_perk_xp(perk, amount).is_err()
                        {
                            tracing::warn!(perk, "construction XP unavailable");
                        }
                    }
                    if let Some(appearance) = &s.appearance
                        && let Ok(frame) = appearance.player_xp_frame(s.online_id)
                    {
                        out.push(game(peer, frame));
                    }
                }
            }
        }
        Ok(true)
    }

    pub(super) fn poll_construction(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        for (peer, p) in self.construction.collect_due(now) {
            for id in p.plan.locked_items() {
                self.reserved_items.remove(&id);
            }
            let Some(s) = sessions.get(peer) else {
                continue;
            };
            if s.session_generation != p.generation || s.online_id != p.actor {
                continue;
            }
            let valid = normal_actor(world, s)
                && self.plan_construction(world, s, &p.request).as_ref() == Some(&p.plan);
            let done = valid
                && match self.finish_construction(&p, world, sessions, peer, out) {
                    Ok(done) => done,
                    Err(error) => {
                        tracing::warn!(%error, "construction commit failed");
                        false
                    }
                };
            let state = if done {
                BuildActionState::Done
            } else {
                BuildActionState::Reject
            };
            if let Ok(frame) = response(&p.request, p.transaction_id, p.actor, state) {
                out.push(game(peer, frame));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fluid_collector_requires_component_support_before_build() {
        let catalog = EntityBuildCatalog::parse_entities_str(
            "module Base { entity Collector { component FluidContainer { Capacity = 400.0, RainFactor = 0.4, } } }",
        ).unwrap();
        let def = catalog.get("Collector").unwrap();
        assert_eq!(def.fluid_capacity, Some(400.0));
        assert!(!can_encode_entity(def));
    }

    #[test]
    fn metadata_health_and_face_recipe() {
        let defs = barricade_formats::parse_script("module Base { entity Wall { component SpriteConfig { health = 450, skillBaseHealth = 20, bonusHealth = 100, face N { layer { row = wall_1, } } } } }").unwrap();
        let meta = SpriteMeta::from_script(&defs.modules[0].blocks[0].children[0]);
        assert_eq!(meta.max_health(2, 3), 590);
        assert_eq!(meta.max_health(2, 1), 540);
        assert_eq!(
            meta.single_faces.get("wall_1").map(String::as_str),
            Some("N")
        );
    }
}
