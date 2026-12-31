//! Vanilla 42.23 curtain, sheet and rope timed actions.
use barricade_core::{ChunkCoord, OnlineId, SquareCoord};
use barricade_protocol::{GamePacketFrame, ProtocolError, packets::*};

use super::{ProtocolHandler, ServerCommand, can_access, game};
use crate::{
    session::SessionManager,
    world::{
        ContainerKey, HouseObjectKey, ItemId, ObjectKey, WorldState,
        curtains::{Rope, Sheet, opposite},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    AddSheet(Sheet),
    Toggle(Sheet),
    RemoveSheet(Sheet),
    ToggleNative(bool),
    RemoveNative(bool),
    AddRope(Rope),
    RemoveRope(Rope),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CurtainPlan {
    request: HouseActionKind,
    anchor: ObjectKey,
    materials: Vec<ItemId>,
    change: Change,
}
impl CurtainPlan {
    pub(super) fn duration_ms(&self) -> i64 {
        match self.change {
            Change::AddSheet(_) | Change::RemoveSheet(_) | Change::RemoveNative(_) => 1000,
            Change::Toggle(_) | Change::ToggleNative(_) => 0,
            _ => 400,
        }
    }
    pub(super) fn materials(&self) -> &[ItemId] {
        &self.materials
    }
}

fn native_plan(request: &HouseActionKind, anchor: ObjectKey, open: bool) -> Option<CurtainPlan> {
    let change = match request {
        HouseActionKind::OpenCloseCurtain(_) => Change::ToggleNative(open),
        HouseActionKind::RemoveSheet(_) => Change::RemoveNative(open),
        _ => return None,
    };
    Some(CurtainPlan {
        request: request.clone(),
        anchor,
        materials: Vec::new(),
        change,
    })
}

fn adjacent(world: &WorldState, actor: OnlineId, sq: SquareCoord) -> bool {
    world.player(actor).is_some_and(|p| {
        p.pos.z == sq.z
            && (p.pos.x.floor() as i32).abs_diff(sq.x) <= 1
            && (p.pos.y.floor() as i32).abs_diff(sq.y) <= 1
    }) && can_access(world, actor, ContainerKey::GroundSquare(sq))
}

fn supply(world: &WorldState, actor: OnlineId, kind: &str, count: usize) -> Option<Vec<ItemId>> {
    let ids: Vec<_> = world
        .items_in_container(ContainerKey::PlayerInventory(actor))
        .into_iter()
        .filter(|i| i.full_type == kind && i32::try_from(i.id.0).is_ok())
        .map(|i| i.id)
        .take(count)
        .collect();
    (ids.len() == count).then_some(ids)
}

impl ProtocolHandler {
    // ClientCommands.lua:63-77 tests the desired state before toggling an IsoDoor.
    pub(super) fn direct_curtain(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        args: barricade_protocol::PacketReader<'_>,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let (target, desired) = direct_args(args)?;
        let mut out = Vec::new();
        if let Some(plan) =
            self.plan_curtain(world, actor, &HouseActionKind::OpenCloseCurtain(target))
            && matches!(plan.change,Change::Toggle(Sheet::Door{open,..}) if open!=desired)
        {
            self.commit_curtain(sessions, world, actor, &plan, &mut out)?;
        }
        Ok(out)
    }

    pub(super) fn sync_curtain_state(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        target: HouseTarget,
        desired: bool,
    ) -> Result<Vec<ServerCommand>, ProtocolError> {
        let mut out = Vec::new();
        if let Some(plan) =
            self.plan_curtain(world, actor, &HouseActionKind::OpenCloseCurtain(target))
        {
            let before = match plan.change {
                Change::ToggleNative(open)
                | Change::Toggle(Sheet::Window { open, .. })
                | Change::Toggle(Sheet::Door { open, .. }) => Some(open),
                _ => None,
            };
            if before.is_some_and(|open| open != desired) {
                self.commit_curtain(sessions, world, actor, &plan, &mut out)?;
            }
        }
        Ok(out)
    }

    pub(super) fn plan_curtain(
        &self,
        world: &WorldState,
        actor: OnlineId,
        request: &HouseActionKind,
    ) -> Option<CurtainPlan> {
        let target = match request {
            HouseActionKind::AddSheet(t)
            | HouseActionKind::RemoveSheet(t)
            | HouseActionKind::OpenCloseCurtain(t)
            | HouseActionKind::RemoveSheetRope(t)
            | HouseActionKind::AddSheetRope { target: t, .. } => *t,
            _ => return None,
        };
        if !adjacent(world, actor, target.square) {
            return None;
        }
        let dynamic = world.house_lookup(target.square, target.object_index);
        let anchor = match dynamic {
            Some(HouseObjectKey::Curtain(k)) => k,
            Some(_) => return None,
            None => ObjectKey {
                square: target.square,
                object_index: world
                    .base_object_index(target.square, u8::try_from(target.object_index).ok()?)?,
            },
        };
        if dynamic.is_none()
            && let Some(native) =
                crate::chunks::native_curtains::native_curtain(self.chunks.as_ref(), anchor)
            && let Some(open) = world.native_curtain_open(anchor, native.open)
        {
            return native_plan(request, anchor, open);
        }
        let door = world
            .door_for_object(anchor.square, anchor.object_index)
            .and_then(|k| {
                world
                    .door_state(k)
                    .filter(|d| !d.destroyed())
                    .map(|d| (k, *d))
            });
        let window = world.window_state(anchor);
        if dynamic.is_none()
            && let Some(win) = window
            && let Some(native_key) = crate::chunks::native_curtains::window_curtain(
                self.chunks.as_ref(),
                |square| {
                    world
                        .native_square_count(square)
                        .or_else(|| {
                            self.chunks
                                .load_chunk(square.chunk_coord())?
                                .square_object_counts
                                .get(&square)
                                .copied()
                        })
                        .unwrap_or_default()
                },
                anchor.square,
                win.north,
            )
            && let Some(native) =
                crate::chunks::native_curtains::native_curtain(self.chunks.as_ref(), native_key)
            && let Some(open) = world.native_curtain_open(native_key, native.open)
        {
            if !adjacent(world, actor, native_key.square) {
                return None;
            }
            // An existing curtain prevents adding a second sheet to the same window.
            if matches!(
                request,
                HouseActionKind::OpenCloseCurtain(_)
                    | HouseActionKind::RemoveSheet(_)
                    | HouseActionKind::AddSheet(_)
            ) {
                return native_plan(request, native_key, open);
            }
        }
        let opening = if window.is_none() && door.is_none() {
            self.chunks.rope_opening(anchor)
        } else {
            None
        };
        let north = window
            .map(|w| w.north)
            .or_else(|| door.map(|(k, _)| k.north))
            .or_else(|| opening.as_ref().map(|o| o.north))?;
        let pos = world.player(actor)?.pos;
        let outside = if north {
            pos.y < anchor.square.y as f32
        } else {
            pos.x < anchor.square.x as f32
        };
        let state = world.curtain_state();
        let sheet = state.sheets.get(&anchor).copied();
        let mut materials = Vec::new();
        let change = match request {
            HouseActionKind::AddSheet(_)
                if dynamic.is_none()
                    && sheet.is_none()
                    && (door.is_some()
                        || window.is_some()
                        || opening.as_ref().is_some_and(|o| o.accepts_sheet)) =>
            {
                let hung = if let Some((_, door)) = door {
                    let inside = if door.is_open {
                        self.chunks.open_door_sheet_inside(anchor, north, pos)?
                    } else {
                        !outside
                    };
                    Sheet::Door { inside, open: true }
                } else {
                    let square = if outside {
                        opposite(anchor.square, north)?
                    } else {
                        anchor.square
                    };
                    if !can_access(world, actor, ContainerKey::GroundSquare(square)) {
                        return None;
                    }
                    let side = u8::from(north) * 2 + u8::from(outside);
                    let sprite = |n| {
                        self.chunks
                            .house_sprite(&format!("fixtures_windows_curtains_01_{n}"))
                    };
                    Sheet::Window {
                        square,
                        north,
                        open: true,
                        sprites: [sprite(16 + side)?, sprite(20 + side)?],
                    }
                };
                materials = supply(world, actor, "Base.Sheet", 1)?;
                Change::AddSheet(hung)
            }
            HouseActionKind::OpenCloseCurtain(_) => Change::Toggle(sheet?),
            HouseActionKind::RemoveSheet(_) if dynamic.is_some() || door.is_some() => {
                Change::RemoveSheet(sheet?)
            }
            HouseActionKind::AddSheetRope { sheet_rope, .. }
                if (window.is_some() || opening.is_some())
                    && dynamic.is_none()
                    && !state.ropes.contains_key(&anchor) =>
            {
                let (mut rope, tie) =
                    Self::rope_path(self.chunks.as_ref(), world.curtain_state(), anchor, north)?;
                let levels = usize::from(rope.levels);
                let mut selected = None;
                for sheet in [*sheet_rope, !*sheet_rope] {
                    rope.sheet = sheet;
                    if let Some(items) = supply(world, actor, rope.material(), levels) {
                        selected = Some(items);
                        break;
                    }
                }
                materials = selected?;
                if !tie {
                    materials.extend(supply(world, actor, "Base.Nails", 1)?)
                }
                Change::AddRope(rope)
            }
            HouseActionKind::RemoveSheetRope(_)
                if (window.is_some() || opening.is_some()) && dynamic.is_none() =>
            {
                Change::RemoveRope(state.ropes.get(&anchor)?.clone())
            }
            _ => return None,
        };
        Some(CurtainPlan {
            request: request.clone(),
            anchor,
            change,
            materials,
        })
    }

    fn rope_path(
        chunks: &dyn crate::chunks::ChunkProvider,
        state: &crate::world::curtains::CurtainsState,
        key: ObjectKey,
        north: bool,
    ) -> Option<(Rope, bool)> {
        let at = key.square;
        if at.z < 1 {
            return None;
        }
        let origin = chunks.rope_tile(at)?;
        let over = origin.solid_floor;
        let mut drop = if over { opposite(at, north)? } else { at };
        let top = chunks.rope_tile(drop)?;
        if top.solid_floor || !top.climbable {
            return None;
        }
        let sprite = |n| chunks.house_sprite(&format!("crafted_01_{n}"));
        let mut cells = Vec::new();
        let mut levels = 0;
        if over {
            cells.push((at, sprite(if north { 4 } else { 3 })?));
        }
        loop {
            let tile = chunks.rope_tile(drop)?;
            if !tile.climbable {
                return None;
            }
            let tile_no = match (north, over, levels == 0) {
                (true, true, true) => 5,
                (false, true, true) => 2,
                (true, true, false) => 13,
                (false, true, false) => 10,
                (true, false, true) => 1,
                (false, false, true) => 0,
                (true, false, false) => 9,
                (false, false, false) => 8,
            };
            cells.push((drop, sprite(tile_no)?));
            levels += 1;
            if tile.solid_floor || drop.z == 0 {
                break;
            }
            drop.z -= 1;
        }
        if cells.iter().any(|(s, _)| {
            state
                .ropes
                .values()
                .any(|rope| rope.segments.iter().any(|(p, _)| p == s))
        }) {
            return None;
        }
        Some((
            Rope {
                sheet: true,
                levels,
                segments: cells,
            },
            top.tie,
        ))
    }

    pub(super) fn commit_curtain(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        plan: &CurtainPlan,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        if self.plan_curtain(world, actor, &plan.request).as_ref() != Some(plan) {
            return Ok(false);
        }
        let Some(peer) = world.player(actor).map(|p| p.peer_id) else {
            return Ok(false);
        };
        let inv = ContainerKey::PlayerInventory(actor);
        let (kind, n) = match &plan.change {
            Change::RemoveSheet(_) | Change::RemoveNative(_) => ("Base.Sheet", 1),
            Change::RemoveRope(rope) => (rope.material(), rope.levels),
            _ => ("", 0),
        };
        if n > 0 && !self.items.is_mintable(kind) {
            return Ok(false);
        }
        let Some(returns) = world.curtain_inventory(
            actor,
            &plan.materials,
            kind,
            self.items.default_condition(kind),
            n,
        ) else {
            return Ok(false);
        };
        // Prepare the owner's inventory message before changing a map object.
        let container = ContainerId::PlayerInventory(actor.0);
        let inventory_frame = if !returns.is_empty() {
            let mut items = Vec::with_capacity(returns.len());
            for record in &returns {
                let Some(item) = self.items.encode_wire_item(record, world)? else {
                    return Ok(false);
                };
                items.push(item);
            }
            Some(
                AddInventoryItemToContainerPacket {
                    container: Some(container),
                    items,
                }
                .encode()?,
            )
        } else if !plan.materials.is_empty() {
            Some(
                RemoveInventoryItemFromContainerPacket {
                    container,
                    item_ids: plan.materials.iter().map(|id| id.0 as i32).collect(),
                }
                .encode()?,
            )
        } else {
            None
        };
        let additions: Vec<_> = match &plan.change {
            Change::AddSheet(Sheet::Window { square, .. }) => vec![*square],
            Change::AddRope(rope) => rope.segments.iter().map(|(sq, _)| *sq).collect(),
            _ => Vec::new(),
        };
        for square in additions {
            if world.curtain_square_registered(square) {
                continue;
            }
            // Read the emitted map object count, never the number of lotpack source tile names.
            let Some(chunk) = self.chunks.load_chunk(square.chunk_coord()) else {
                return Ok(false);
            };
            let count = chunk
                .square_object_counts
                .get(&square)
                .copied()
                .or_else(|| {
                    self.chunks
                        .rope_tile(square)
                        .filter(|tile| !tile.solid_floor && tile.climbable)
                        .map(|_| 0)
                });
            let Some(count) = count else { return Ok(false) };
            world.register_house_square_count(square, count);
        }
        let Some(events) = self.curtain_change(world, plan)? else {
            return Ok(false);
        };
        for &id in &plan.materials {
            world
                .delete_item(id, inv, actor)
                .map_err(|_| ProtocolError::InvalidField("sheet material"))?;
        }
        for record in returns {
            world
                .mint_item(record.full_type, record.condition, inv)
                .map_err(|_| ProtocolError::InvalidField("sheet return"))?;
        }
        if let Some(frame) = inventory_frame {
            out.push(game(peer, frame));
        }
        for (sq, frame) in events {
            for s in sessions.in_world() {
                if world
                    .subscribers_for_chunk(sq.chunk_coord())
                    .is_some_and(|ids| ids.contains(&s.online_id))
                {
                    out.push(game(s.peer_id, frame.clone()))
                }
            }
        }
        Ok(true)
    }

    fn curtain_change(
        &self,
        world: &mut WorldState,
        plan: &CurtainPlan,
    ) -> Result<Option<Vec<(SquareCoord, GamePacketFrame)>>, ProtocolError> {
        let key = plan.anchor;
        let target = HouseTarget {
            square: key.square,
            object_index: world.wire_object_index(key.square, key.object_index),
        };
        let mut events = Vec::new();
        let h = HouseObjectKey::Curtain(key);
        match &plan.change {
            Change::AddSheet(sheet) => {
                match *sheet {
                    Sheet::Door { inside, .. } => events.push((
                        key.square,
                        ObjectChangePacket {
                            target,
                            change: HouseObjectChange::AddSheet(inside),
                        }
                        .encode()?,
                    )),
                    Sheet::Window { square, .. } => {
                        let Some(i) = world.house_append(square, h) else {
                            return Ok(None);
                        };
                        if i > 127 {
                            world.house_remove(square, h);
                            return Ok(None);
                        }
                        events.push((square, curtain_map(*sheet, i)?));
                    }
                }
                world.change_curtains().sheets.insert(key, *sheet);
            }
            Change::Toggle(sheet) => {
                let updated = sheet.toggled();
                match updated {
                    Sheet::Door { open, .. } => events.push((
                        key.square,
                        ObjectChangePacket {
                            target,
                            change: HouseObjectChange::SetCurtainOpen(open),
                        }
                        .encode()?,
                    )),
                    Sheet::Window { square, open, .. } => {
                        let Some(i) = world.house_wire(square, h) else {
                            return Ok(None);
                        };
                        events.push((
                            square,
                            SyncIsoObject::Curtain {
                                square,
                                object_index: i,
                                open,
                            }
                            .encode()?,
                        ));
                    }
                }
                world.change_curtains().sheets.insert(key, updated);
            }
            Change::RemoveSheet(sheet) => {
                match *sheet {
                    Sheet::Door { .. } => events.push((
                        key.square,
                        ObjectChangePacket {
                            target,
                            change: HouseObjectChange::RemoveSheet,
                        }
                        .encode()?,
                    )),
                    Sheet::Window { square, .. } => {
                        let Some(i) = world.house_remove(square, h) else {
                            return Ok(None);
                        };
                        events.push((
                            square,
                            RemoveItemFromSquarePacket {
                                square,
                                object_index: i,
                            }
                            .encode()?,
                        ));
                    }
                }
                world.change_curtains().sheets.remove(&key);
            }
            Change::ToggleNative(open) => {
                let update = !open;
                events.push((
                    key.square,
                    SyncIsoObject::Curtain {
                        square: key.square,
                        object_index: target.object_index,
                        open: update,
                    }
                    .encode()?,
                ));
                world.set_native_curtain(key, Some(update));
            }
            Change::RemoveNative(_) => {
                events.push((
                    key.square,
                    RemoveItemFromSquarePacket {
                        square: key.square,
                        object_index: target.object_index,
                    }
                    .encode()?,
                ));
                world.set_native_curtain(key, None);
            }
            Change::AddRope(rope) => {
                // Distinct squares. Undo appends if any square exceeds the wire index range.
                for &(s, sprite) in &rope.segments {
                    let Some(i) = world.house_append(s, HouseObjectKey::Rope(key, s)) else {
                        for (prev, _) in &events {
                            world.house_remove(*prev, HouseObjectKey::Rope(key, *prev));
                        }
                        return Ok(None);
                    };
                    events.push((s, rope_map(s, i, sprite, rope)?));
                }
                world.change_curtains().ropes.insert(key, rope.clone());
            }
            Change::RemoveRope(rope) => {
                if !rope.segments.iter().all(|(s, _)| {
                    world
                        .house_wire(*s, HouseObjectKey::Rope(key, *s))
                        .is_some()
                }) {
                    return Ok(None);
                }
                for &(s, _) in &rope.segments {
                    let i = world
                        .house_remove(s, HouseObjectKey::Rope(key, s))
                        .ok_or(ProtocolError::InvalidField("missing rope segment"))?;
                    events.push((
                        s,
                        RemoveItemFromSquarePacket {
                            square: s,
                            object_index: i,
                        }
                        .encode()?,
                    ));
                }
                world.change_curtains().ropes.remove(&key);
            }
        }
        Ok(Some(events))
    }

    pub(super) fn curtain_object_replay(
        &self,
        world: &WorldState,
        square: SquareCoord,
        h: HouseObjectKey,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let Some(i) = world.house_wire(square, h) else {
            return Ok(None);
        };
        let state = world.curtain_state();
        Ok(match h {
            HouseObjectKey::Curtain(k) => state
                .sheets
                .get(&k)
                .map(|s| curtain_map(*s, i))
                .transpose()?,
            HouseObjectKey::Rope(k, sq) if sq == square => {
                if let Some(rope) = state.ropes.get(&k) {
                    rope.segments
                        .iter()
                        .find(|(s, _)| *s == square)
                        .map(|(_, sprite)| rope_map(square, i, *sprite, rope))
                        .transpose()?
                } else {
                    None
                }
            }
            _ => None,
        })
    }

    pub(super) fn curtain_replay(
        &self,
        world: &WorldState,
        coord: ChunkCoord,
    ) -> Result<Vec<GamePacketFrame>, ProtocolError> {
        let mut out = Vec::new();
        for (k, sheet) in &world.curtain_state().sheets {
            let Sheet::Door { inside, open } = *sheet else {
                continue;
            };
            if k.square.chunk_coord() != coord
                || world
                    .door_for_object(k.square, k.object_index)
                    .and_then(|key| world.door_state(key))
                    .is_none_or(|d| d.destroyed())
            {
                continue;
            }
            let target = HouseTarget {
                square: k.square,
                object_index: world.wire_object_index(k.square, k.object_index),
            };
            out.push(
                ObjectChangePacket {
                    target,
                    change: HouseObjectChange::AddSheet(inside),
                }
                .encode()?,
            );
            if !open {
                out.push(
                    ObjectChangePacket {
                        target,
                        change: HouseObjectChange::SetCurtainOpen(false),
                    }
                    .encode()?,
                );
            }
        }
        Ok(out)
    }
}
fn direct_args(
    mut r: barricade_protocol::PacketReader<'_>,
) -> Result<(HouseTarget, bool), ProtocolError> {
    let bad = || ProtocolError::InvalidField("door curtain command");
    if !r.read_bool()? || r.read_i32_be()? != 5 {
        return Err(bad());
    }
    let mut nums = [None; 4];
    let mut open = None;
    for _ in 0..5 {
        if r.read_u8()? != 0 {
            return Err(bad());
        }
        let k = r.read_bytes_u16_be()?;
        if k == b"open" {
            if r.read_u8()? != 3 || open.replace(r.read_bool()?).is_some() {
                return Err(bad());
            }
        } else {
            let i = match k {
                b"x" => 0,
                b"y" => 1,
                b"z" => 2,
                b"index" => 3,
                _ => return Err(bad()),
            };
            if r.read_u8()? != 1 {
                return Err(bad());
            }
            let n = r.read_f64_be()?;
            let i32v = n as i32;
            if n != f64::from(i32v) || nums.get_mut(i).ok_or_else(bad)?.replace(i32v).is_some() {
                return Err(bad());
            }
        }
    }
    r.ensure_eof()?;
    let [Some(x), Some(y), Some(z), Some(index)] = nums else {
        return Err(bad());
    };
    let square = SquareCoord {
        x,
        y,
        z: i8::try_from(z).map_err(|_| bad())?,
    };
    if !SquareCoord::is_valid_z(square.z) || !(0..=127).contains(&index) {
        return Err(bad());
    }
    Ok((
        HouseTarget {
            square,
            object_index: index as i16,
        },
        open.ok_or_else(bad)?,
    ))
}
fn curtain_map(sheet: Sheet, index: i16) -> Result<GamePacketFrame, ProtocolError> {
    let Sheet::Window {
        square,
        north,
        open,
        sprites,
    } = sheet
    else {
        return Err(ProtocolError::InvalidField("expected window curtain"));
    };
    AddMapObjectPacket {
        square,
        object_index: index.into(),
        special: true,
        object: HouseMapObject::Curtain {
            sprite_id: sprites[usize::from(open)],
            alternate_sprite_id: sprites[usize::from(!open)],
            open,
            north,
            health: 1000,
            barricade_strength: 0,
        },
    }
    .encode()
}
fn rope_map(
    square: SquareCoord,
    i: i16,
    sprite_id: i32,
    rope: &Rope,
) -> Result<GamePacketFrame, ProtocolError> {
    AddMapObjectPacket {
        square,
        object_index: i.into(),
        special: false,
        object: HouseMapObject::SheetRope {
            sprite_id,
            health: 100.0,
            material: if rope.sheet { "SheetRope" } else { "Rope" }.into(),
        },
    }
    .encode()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chunks::{ChunkProvider, RopeTile},
        world::curtains::CurtainsState,
    };

    #[test]
    fn direct_command_checks_types_duplicate_keys_coordinates_and_frame_end() {
        use barricade_protocol::{PacketReader, PacketWriter};
        fn payload(x: f64, last: &[u8]) -> Vec<u8> {
            let mut w = PacketWriter::new();
            w.write_bool(true);
            w.write_i32_be(5);
            w.write_u8(0);
            w.write_bytes_u16_be(b"open").unwrap();
            w.write_u8(3);
            w.write_bool(false);
            for (key, n) in [(&b"x"[..], x), (&b"y"[..], 5.), (&b"z"[..], 0.), (last, 2.)] {
                w.write_u8(0);
                w.write_bytes_u16_be(key).unwrap();
                w.write_u8(1);
                w.write_f64_be(n);
            }
            w.as_slice().to_vec()
        }
        let bytes = payload(4., b"index");
        assert_eq!(
            direct_args(PacketReader::new(&bytes)).unwrap(),
            (
                HouseTarget {
                    square: SquareCoord { x: 4, y: 5, z: 0 },
                    object_index: 2
                },
                false
            )
        );
        for v in [
            payload(f64::NAN, b"index"),
            payload(4.5, b"index"),
            payload(4., b"x"),
            payload(4., b"slot"),
        ] {
            assert!(direct_args(PacketReader::new(&v)).is_err());
        }
        let mut bad = bytes.clone();
        bad.push(0);
        assert!(direct_args(PacketReader::new(&bad)).is_err());
        let mut bad = bytes;
        bad[12] = 1;
        assert!(direct_args(PacketReader::new(&bad)).is_err());
    }

    struct Drop {
        anchor: SquareCoord,
        blocked: Option<SquareCoord>,
        tied: bool,
    }
    impl ChunkProvider for Drop {
        fn get_chunk_wire_bytes(&self, _: ChunkCoord) -> Option<Vec<u8>> {
            None
        }
        fn house_sprite(&self, name: &str) -> Option<i32> {
            name.strip_prefix("crafted_01_")?.parse().ok()
        }
        fn rope_tile(&self, s: SquareCoord) -> Option<RopeTile> {
            Some(RopeTile {
                solid_floor: s == self.anchor || s.z == 0,
                climbable: self.blocked != Some(s),
                tie: self.tied && s.z == self.anchor.z && s != self.anchor,
            })
        }
    }
    #[test]
    fn rope_path_over_window_counts_levels_not_decorative_top_pieces() {
        let key = ObjectKey {
            square: SquareCoord { x: 7, y: 8, z: 2 },
            object_index: 1,
        };
        let provider = Drop {
            anchor: key.square,
            blocked: None,
            tied: true,
        };
        let (rope, tied) =
            ProtocolHandler::rope_path(&provider, &CurtainsState::default(), key, true).unwrap();
        assert!(tied);
        assert_eq!(rope.levels, 3);
        assert_eq!(
            rope.segments
                .iter()
                .map(|(sq, n)| (sq.x, sq.y, sq.z, *n))
                .collect::<Vec<_>>(),
            [(7, 8, 2, 4), (7, 7, 2, 5), (7, 7, 1, 13), (7, 7, 0, 13)]
        );
    }
    #[test]
    fn rope_path_rejects_blocked_level_and_existing_rope() {
        let key = ObjectKey {
            square: SquareCoord { x: 7, y: 8, z: 2 },
            object_index: 1,
        };
        let mut provider = Drop {
            anchor: key.square,
            blocked: Some(SquareCoord { x: 6, y: 8, z: 1 }),
            tied: false,
        };
        let mut state = CurtainsState::default();
        assert!(ProtocolHandler::rope_path(&provider, &state, key, false).is_none());
        provider.blocked = None;
        let (rope, tied) = ProtocolHandler::rope_path(&provider, &state, key, false).unwrap();
        assert!(!tied);
        assert_eq!(
            rope.segments.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
            [3, 2, 10, 10]
        );
        state.ropes.insert(key, rope);
        assert!(ProtocolHandler::rope_path(&provider, &state, key, false).is_none());
    }
}
