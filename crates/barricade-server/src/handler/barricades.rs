//! Timed construction and 1500 ms tree swings; all item and target identities are server-owned.
use super::{ProtocolHandler, ServerCommand, can_access, door_sync, game, within_reach};
use crate::session::{PeerSession, SessionManager};
use crate::world::barricades::{BarricadeSide, Layers, Material};
use crate::world::{ContainerKey, HouseObjectKey, ItemId, ObjectKey, WorldState};
use barricade_core::{PeerId, SquareCoord};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};

struct ChopTarget {
    key: ObjectKey,
    tree: crate::world::TreeSpec,
    axe: ItemId,
    damage: i32,
}
struct BuildPlan {
    side: BarricadeSide,
    next: Layers,
    materials: Vec<ItemId>,
    tool: ItemId,
    refund: Option<(Material, u16)>,
    torch_use: f32,
}
fn broadcast(
    s: &SessionManager,
    w: &WorldState,
    square: SquareCoord,
    frame: GamePacketFrame,
    out: &mut Vec<ServerCommand>,
) {
    let Some(ids) = w.subscribers_for_chunk(square.chunk_coord()) else {
        return;
    };
    for player in s.in_world().filter(|p| ids.contains(&p.online_id)) {
        out.push(game(player.peer_id, frame.clone()))
    }
}
fn skill(s: &PeerSession, name: &str) -> u8 {
    s.appearance
        .as_ref()
        .and_then(|p| p.perk_level(name).ok())
        .unwrap_or_default()
}
fn build_strength(s: &PeerSession, material: Material) -> f32 {
    let perk = if material == Material::Plank {
        "Woodwork"
    } else {
        "MetalWelding"
    };
    match skill(s, perk) {
        2 => 1.1,
        3 => 1.14,
        4 => 1.18,
        5 => 1.22,
        6 => 1.26,
        7 => 1.3,
        8 => 1.34,
        9 => 1.4,
        10 => 1.5,
        _ => 1.0,
    }
}
fn target(s: &PeerSession, w: &WorldState, t: &HouseTarget) -> Option<ObjectKey> {
    let sq = ContainerKey::GroundSquare(t.square);
    if !can_access(w, s.online_id, sq) || !within_reach(w, s.online_id, sq) {
        return None;
    }
    let object_index = w.base_object_index(t.square, u8::try_from(t.object_index).ok()?)?;
    Some(ObjectKey {
        square: t.square,
        object_index,
    })
}
fn err() -> ProtocolError {
    ProtocolError::InvalidField("house action state changed")
}
impl ProtocolHandler {
    fn tag(&self, ty: &str, name: &str) -> bool {
        self.items
            .catalog()
            .get(ty)
            .and_then(|d| d.property("Tags"))
            .is_some_and(|tags| {
                tags.split(';').any(|t| {
                    t.trim()
                        .rsplit(':')
                        .next()
                        .is_some_and(|v| v.eq_ignore_ascii_case(name))
                })
            })
    }
    fn build_plan(
        &self,
        s: &PeerSession,
        w: &WorldState,
        a: &HouseActionKind,
    ) -> Option<BuildPlan> {
        use HouseActionKind as K;
        let (t, mat) = match a {
            K::Barricade {
                target,
                is_metal,
                is_metal_bar,
            } => {
                let m = match (is_metal, is_metal_bar) {
                    (true, true) => return None,
                    (true, false) => Material::Sheet,
                    (false, true) => Material::Bars,
                    _ => Material::Plank,
                };
                (target, Some(m))
            }
            K::Unbarricade(t) => (t, None),
            _ => return None,
        };
        let k = target(s, w, t)?;
        let side = w.barricade_side(k, w.player(s.online_id)?.pos)?;
        let inv = ContainerKey::PlayerInventory(s.online_id);
        let tool = s.character.primary_hand?;
        let primary = w.get_item(tool)?;
        if primary.location != inv || primary.condition == 0 {
            return None;
        }
        let current = w.barricade_layers(side);
        let kind = mat.or_else(|| current.material())?;
        let metal = kind != Material::Plank;
        if metal && primary.full_type != "Base.BlowTorch"
            || !metal
                && !self.tag(
                    &primary.full_type,
                    if mat.is_some() {
                        "hammer"
                    } else {
                        "removebarricade"
                    },
                )
        {
            return None;
        }
        let torch_use = if metal {
            let delta = self.items.typed_stats(&primary.full_type)?.use_delta;
            if !delta.is_finite() || delta <= 0.0 || w.food_fraction(tool) + f32::EPSILON < delta {
                return None;
            }
            delta
        } else {
            0.0
        };
        let mut materials = Vec::new();
        let max = self.items.default_condition(kind.item());
        let (next, refund) = if mat.is_some() {
            let held = s.character.secondary_hand?;
            let material = w.get_item(held)?;
            if material.location != inv || material.full_type != kind.item() {
                return None;
            }
            let next =
                current.add_strength(kind, material.condition, max, build_strength(s, kind))?;
            materials.push(held);
            if kind == Material::Plank || kind == Material::Bars {
                let extra = if kind == Material::Plank {
                    "Base.Nails"
                } else {
                    "Base.MetalBar"
                };
                materials.extend(
                    w.container_items(inv)
                        .filter(|i| i.id != held && i.full_type == extra)
                        .map(|i| i.id)
                        .take(2),
                );
                if materials.len() != 3 {
                    return None;
                }
            }
            (next, None)
        } else {
            let (next, kind, hp) = current.strip()?;
            let base = match kind {
                Material::Plank => 1000,
                Material::Sheet => 5000,
                Material::Bars => 3000,
            };
            let condition = (i32::from(hp).min(base) * i32::from(max) / base).max(1) as u16;
            if !self.items.is_mintable(kind.item()) {
                return None;
            }
            (next, Some((kind, condition)))
        };
        Some(BuildPlan {
            side,
            next,
            materials,
            tool,
            refund,
            torch_use,
        })
    }
    fn axe(&self, s: &PeerSession, w: &WorldState, t: &HouseTarget) -> Option<ChopTarget> {
        let k = target(s, w, t)?;
        if w.tree_removed(k) || s.character.survival.endurance <= 0.0 {
            return None;
        }
        let tree = self.chunks.tree_at(k)?;
        let axe = s.character.primary_hand?;
        let item = w.get_item(axe)?;
        if item.location != ContainerKey::PlayerInventory(s.online_id)
            || item.condition == 0
            || !self.tag(&item.full_type, "choptree")
        {
            return None;
        }
        let def = self.items.catalog().get(&item.full_type)?;
        let mut damage = def.property("TreeDamage")?.parse::<i32>().ok()?;
        if s.appearance.as_ref().is_some_and(|p| p.has_trait("axeman"))
            && def.property("Categories").is_some_and(|c| {
                c.split(';').any(|n| {
                    n.trim()
                        .rsplit(':')
                        .next()
                        .is_some_and(|v| v.eq_ignore_ascii_case("axe"))
                })
            })
        {
            damage = damage.saturating_mul(3) / 2;
        }
        (damage > 0).then_some(ChopTarget {
            key: k,
            tree,
            axe,
            damage,
        })
    }
    pub(super) fn barricade_guard(
        &self,
        s: &PeerSession,
        w: &WorldState,
        a: &HouseActionKind,
    ) -> Option<(ObjectKey, bool)> {
        match a {
            HouseActionKind::ChopTree(t) => Some((target(s, w, t)?, false)),
            HouseActionKind::Barricade { target: t, .. } | HouseActionKind::Unbarricade(t) => {
                let k = target(s, w, t)?;
                Some((k, w.barricade_side(k, w.player(s.online_id)?.pos)?.opposite))
            }
            _ => None,
        }
    }
    pub(super) fn barricade_materials(
        &self,
        s: &PeerSession,
        w: &WorldState,
        a: &HouseActionKind,
    ) -> Option<Vec<ItemId>> {
        if let HouseActionKind::ChopTree(t) = a {
            return Some(vec![self.axe(s, w, t)?.axe]);
        }
        let mut plan = self.build_plan(s, w, a)?;
        plan.materials.push(plan.tool);
        Some(plan.materials)
    }
    pub(super) fn barricade_duration(
        &self,
        s: &PeerSession,
        w: &WorldState,
        a: &HouseActionKind,
    ) -> Option<i64> {
        if let HouseActionKind::ChopTree(t) = a {
            return self.axe(s, w, t).map(|_| -1);
        }
        self.build_plan(s, w, a)?;
        let ms = match a {
            HouseActionKind::Unbarricade(_) => 4000,
            HouseActionKind::Barricade {
                is_metal: false,
                is_metal_bar: false,
                ..
            } => 2000,
            _ => 3400,
        };
        let perk = if ms == 3400 {
            "MetalWelding"
        } else {
            "Woodwork"
        };
        Some(
            ms - 100 * i64::from(skill(s, perk))
                - if s.appearance.as_ref().is_some_and(|p| p.has_trait("handy")) {
                    400
                } else {
                    0
                },
        )
    }
    pub(super) fn apply_barricade(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        a: &HouseActionKind,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some(s) = sessions.get(peer) else {
            return Ok(false);
        };
        let actor = s.online_id;
        let inv = ContainerKey::PlayerInventory(actor);
        let cid = ContainerId::PlayerInventory(actor.0);
        let Some(plan) = self.build_plan(s, world, a) else {
            return Ok(false);
        };
        let mut inventory = Vec::new();
        let mut equip = None;
        let mut fuel = None;
        let mut closing = None;
        if !plan.materials.is_empty() {
            if !plan
                .materials
                .iter()
                .all(|&id| world.removable_material(id, actor))
            {
                return Ok(false);
            }
            let ids = plan
                .materials
                .iter()
                .map(|id| i32::try_from(id.0).map_err(|_| err()))
                .collect::<Result<Vec<_>, _>>()?;
            inventory.push(
                RemoveInventoryItemFromContainerPacket {
                    container: cid.clone(),
                    item_ids: ids,
                }
                .encode()?,
            );
            let held = |id: Option<ItemId>| id.filter(|i| !plan.materials.contains(i));
            equip = Some(
                self.build_equip_sync(
                    actor,
                    held(s.character.primary_hand),
                    held(s.character.secondary_hand),
                    world,
                )?
                .encode()?,
            );
            if let Some(k) =
                world.door_for_object(plan.side.owner.square, plan.side.owner.object_index)
                && let Some(d) = world.door_state(k)
                && d.is_open
            {
                if d.is_locked || d.revision == u64::MAX {
                    return Ok(false);
                }
                closing = Some(k);
            }
        }
        if let Some((kind, condition)) = plan.refund {
            if !world.can_mint_house(kind.count()) {
                return Ok(false);
            }
            let mut items = Vec::new();
            for n in 0..kind.count() {
                let Some(rec) = world.preview_house_item(n, kind.item(), condition, inv) else {
                    return Ok(false);
                };
                let Some(wire) = self.items.encode_wire_item(&rec, world)? else {
                    return Ok(false);
                };
                items.push(wire);
            }
            inventory.push(
                AddInventoryItemToContainerPacket {
                    container: Some(cid.clone()),
                    items,
                }
                .encode()?,
            );
        }
        if plan.torch_use > 0.0 {
            let fraction = (world.food_fraction(plan.tool) - plan.torch_use).max(0.0);
            let tool = world.get_item(plan.tool).ok_or_else(err)?;
            inventory.push(
                ItemStatsPacket {
                    container: cid,
                    item_id: i32::try_from(tool.id.0).map_err(|_| err())?,
                    condition: i32::from(tool.condition),
                    uses: 1,
                    used_delta: fraction,
                    heat: 1.0,
                    food: None,
                    wet_cooldown: None,
                }
                .encode()?,
            );
            fuel = Some(fraction);
        }
        if plan.refund.is_none()
            && let Some(chunk) = self.chunks.load_chunk(plan.side.square.chunk_coord())
            && let Some(&count) = chunk.square_object_counts.get(&plan.side.square)
        {
            world.register_house_square_count(plan.side.square, count)
        }
        let Some(update) = world.set_layers(plan.side, plan.next) else {
            return Ok(false);
        };
        // All materials, item IDs, container deltas and hand encodings were checked before the first mutation.
        if let Some(k) = closing {
            world.toggle_door(k, actor).map_err(|_| err())?;
            let d = world.door_state(k).ok_or_else(err)?;
            broadcast(
                sessions,
                world,
                k.square,
                door_sync(world, k, d, Vec::new()).encode()?,
                out,
            );
        }
        for id in plan.materials {
            world.delete_item(id, inv, actor).map_err(|_| err())?;
            if let Some(s) = sessions.get_mut(peer) {
                s.character.detach_item(id)
            }
        }
        if let Some((kind, condition)) = plan.refund {
            for _ in 0..kind.count() {
                world
                    .mint_item(kind.item(), condition, inv)
                    .map_err(|_| err())?;
            }
        }
        if let Some(f) = fuel {
            world.set_food_fraction(plan.tool, f)
        }
        out.extend(inventory.into_iter().map(|f| game(peer, f)));
        if let Some(f) = equip {
            for v in sessions
                .in_world()
                .filter(|p| super::player_sync::player_relevant(world, p.online_id, actor))
            {
                out.push(game(v.peer_id, f.clone()))
            }
        }
        broadcast(sessions, world, update.square(), update.frame()?, out);
        Ok(true)
    }
    pub(super) fn chop_tick(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        a: &HouseActionKind,
        out: &mut Vec<ServerCommand>,
    ) -> Result<Option<bool>, ProtocolError> {
        let HouseActionKind::ChopTree(t) = a else {
            return Ok(None);
        };
        let Some(s) = sessions.get(peer) else {
            return Ok(None);
        };
        let Some(ChopTarget {
            key,
            tree,
            axe: id,
            damage,
        }) = self.axe(s, world, t)
        else {
            return Ok(None);
        };
        let actor = s.online_id;
        let axe = world.get_item(id).ok_or_else(err)?;
        let ty = axe.full_type.as_str();
        let def = self.items.catalog().get(ty).ok_or_else(err)?;
        let weight = self.items.item_weight(ty);
        let float = |name: &str| {
            def.property(name)
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(1.0)
        };
        let one_handed = s.character.secondary_hand != Some(id)
            && def
                .property("TwoHandWeapon")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let drain = weight * float("FatigueMod") * float("EnduranceMod") * 0.0041
            + if one_handed { weight / 300.0 } else { 0.0 };
        let two_handed = def
            .property("TwoHandWeapon")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            && !one_handed;
        let sandbox = world.sandbox_f32("MuscleStrainFactor").unwrap_or(0.7);
        let role = s
            .appearance
            .as_ref()
            .is_some_and(|p| p.has_profession("lumberjack"));
        let strain = (weight * 0.15 * float("EnduranceMod") * 0.3
            + if one_handed { weight / 15.0 } else { 0.0 })
            * 8.0
            * ((15.0 - f32::from(skill(s, "Strength"))) / 10.0)
            * (1.0 - f32::from(skill(s, "Axe")) * 0.075)
            * float("StrainModifier")
            * (if role { 0.5 } else { 1.0 })
            * (if two_handed { 0.5 } else { 1.0 })
            * 0.65
            * 2.5
            * sandbox;
        let maintenance = u64::from(skill(s, "Maintenance"));
        let weapon_skill = u64::from(skill(s, "Axe"));
        let index = world.wire_object_index(key.square, key.object_index);
        let seed =
            barricade_formats::loot::mix64(world.world_seed() ^ id.0 ^ world.world_revision());
        let drops = tree_drops(tree.logs, seed);
        if !world.can_mint_house(drops.len()) || drops.iter().any(|t| !self.items.is_mintable(t)) {
            return Ok(None);
        }
        let Some(fell) = world.chop_tree(key, tree, damage) else {
            return Ok(None);
        };
        let s = sessions.get_mut(peer).ok_or_else(err)?;
        s.character.survival.endurance = (s.character.survival.endurance - drain).clamp(0.0, 1.0);
        out.push(game(peer, s.player_stats_packet().encode()?));
        if strain > 0.0 {
            for part in 0u8..6 {
                if part % 2 == 0 && !two_handed {
                    continue;
                }
                let state = &mut s.parts[usize::from(part)];
                state.stiffness = (state.stiffness + strain).clamp(0.0, 100.0);
                out.push(game(peer, state.sync_stiffness(actor, part)?));
            }
        }
        let chance = def
            .property("ConditionLowerChanceOneIn")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1)
            .max(1)
            .saturating_mul(2)
            .saturating_add(weapon_skill + maintenance / 2);
        if seed.is_multiple_of(chance)
            && let Some(condition) = world.wear_axe(id)
        {
            let mut pkt = SyncItemFieldsPacket::plain(
                actor.0,
                ContainerId::PlayerInventory(actor.0),
                i32::try_from(id.0).map_err(|_| err())?,
                i32::from(condition),
                weight,
            );
            if let Some((&slot, attachment)) = s.character.hotbar.iter().find(|(_, a)| a.item == id)
            {
                pkt.attached_slot = i32::from(slot);
                pkt.attached_slot_type = attachment.slot_type.clone();
                pkt.attached_to_model = attachment.model.clone();
            }
            pkt.current_ammo_count = i32::from(world.ammo(id));
            pkt.sharpness = def.property("Sharpness").and_then(|v| v.parse().ok());
            pkt.head_condition = def
                .property("HeadCondition")
                .and_then(|v| v.parse().ok())
                .unwrap_or_default();
            out.push(game(peer, pkt.encode()?))
        }
        if fell {
            broadcast(
                sessions,
                world,
                key.square,
                RemoveItemFromSquarePacket {
                    square: key.square,
                    object_index: index,
                }
                .encode()?,
                out,
            );
            broadcast(
                sessions,
                world,
                key.square,
                FallingTreePacket {
                    square: key.square,
                    clip_index: 0,
                }
                .encode()?,
                out,
            );
            if let Some(frame) = world.barricade_replay(key.square, HouseObjectKey::Stump(key))? {
                broadcast(sessions, world, key.square, frame, out)
            }
            for ty in drops {
                let id = world
                    .mint_item(
                        ty,
                        self.items.default_condition(ty),
                        ContainerKey::GroundSquare(key.square),
                    )
                    .map_err(|_| err())?;
                let item = world.get_item(id).ok_or_else(err)?;
                let meta = world.ground_object(id).ok_or_else(err)?;
                let blob = self
                    .items
                    .encode_wire_item_blob(item, world)?
                    .ok_or_else(err)?;
                let pkt = AddItemToMapPacket::ground_item(
                    key.square,
                    meta.object_index,
                    blob,
                    meta.xoff,
                    meta.yoff,
                    meta.zoff,
                )
                .encode()?;
                broadcast(sessions, world, key.square, pkt, out)
            }
        }
        Ok(Some(fell))
    }
}

fn tree_drops(logs: u8, mut seed: u64) -> Vec<&'static str> {
    let mut draws = |n: u64| {
        seed = barricade_formats::loot::mix64(seed);
        seed.is_multiple_of(n.max(1))
    };
    let chance = u64::from(6u8.saturating_sub(logs).min(4));
    let mut drops = Vec::new();
    if logs == 1 {
        drops.push("Base.TreeBranch2")
    } else if logs == 2 {
        drops.extend(["Base.Sapling", "Base.Log"])
    } else {
        for i in 0..logs.saturating_sub(1) {
            drops.push("Base.Log");
            if i > 2 && draws(chance) {
                drops.push("Base.LargeBranch")
            }
            if i > 2 && draws(chance / 2) {
                drops.push("Base.Sapling")
            }
        }
    }
    for _ in 0..logs {
        if draws(chance) {
            drops.push("Base.TreeBranch2")
        }
        if draws(chance) {
            drops.push("Base.Twigs")
        }
    }
    drops.push("Base.Splinters");
    drops
}
