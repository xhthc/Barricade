//! Native barricades are attached to a side of an opening; their square index moves.
use std::collections::{BTreeMap, BTreeSet};

use super::{HouseObjectKey, ObjectKey, WorldState};
use barricade_core::{SquareCoord, WorldPos};
use barricade_protocol::packets::{
    AddMapObjectPacket, BarricadeHealth, HouseMapObject, HouseObjectChange, HouseTarget,
    ObjectChangePacket, RemoveItemFromSquarePacket,
};
use barricade_protocol::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

/// Values read from the class-28 save, never supplied by a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeSpec {
    pub logs: u8,
    pub health: i32,
    pub sprite_id: i32,
    pub stump: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Material {
    Plank,
    Sheet,
    Bars,
}

impl Material {
    pub(crate) const fn item(self) -> &'static str {
        match self {
            Self::Plank => "Base.Plank",
            Self::Sheet => "Base.SheetMetal",
            Self::Bars => "Base.MetalBar",
        }
    }
    pub(crate) const fn count(self) -> usize {
        if matches!(self, Self::Bars) { 3 } else { 1 }
    }
    fn hp(self) -> i32 {
        if matches!(self, Self::Plank) {
            1000
        } else {
            5000
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Layers([i16; 6]);
impl Layers {
    fn valid(self) -> bool {
        let v = self.0;
        !v.iter().any(|&n| n < 0)
            && v.iter().any(|&n| n > 0)
            && !v[..4].windows(2).any(|s| s[0] == 0 && s[1] > 0)
            && ((v[0] > 0) as u8 + (v[4] > 0) as u8 + (v[5] > 0) as u8) == 1
    }
    fn wire(self) -> BarricadeHealth {
        let [a, b, c, d, metal, bars] = self.0;
        BarricadeHealth {
            planks: [a, b, c, d],
            metal,
            bars,
        }
    }
    pub(crate) fn material(self) -> Option<Material> {
        if self.0[4] > 0 {
            Some(Material::Sheet)
        } else if self.0[5] > 0 {
            Some(Material::Bars)
        } else {
            self.0[..4]
                .iter()
                .any(|&x| x > 0)
                .then_some(Material::Plank)
        }
    }
    #[cfg(test)]
    fn add(self, kind: Material, condition: u16, max: u16) -> Option<Self> {
        self.add_strength(kind, condition, max, 1.0)
    }
    pub(crate) fn add_strength(
        mut self,
        kind: Material,
        condition: u16,
        max: u16,
        strength: f32,
    ) -> Option<Self> {
        if max == 0 || condition == 0 {
            return None;
        }
        let base = (i32::from(condition.min(max)) * kind.hp() / i32::from(max)).max(1);
        let hp = (base as f32 * strength) as i16;
        let slot = match (kind, self.material()) {
            (Material::Plank, None | Some(Material::Plank)) => {
                self.0[..4].iter().position(|&x| x == 0)?
            }
            (Material::Sheet, None) => 4,
            (Material::Bars, None) => 5,
            _ => return None,
        };
        *self.0.get_mut(slot)? = hp;
        Some(self)
    }
    pub(crate) fn strip(mut self) -> Option<(Self, Material, i16)> {
        let kind = self.material()?;
        let hp = self.0.iter_mut().rfind(|x| **x > 0)?;
        let removed = *hp;
        *hp = 0;
        Some((self, kind, removed))
    }
    fn damaged(mut self, damage: i32) -> Option<Self> {
        if damage <= 0 {
            return None;
        }
        let layer = self.0.iter_mut().rfind(|n| **n > 0)?;
        *layer = (i32::from(*layer) - damage).max(0) as i16;
        Some(self)
    }
}

#[derive(Debug, Default)]
pub(crate) struct BarricadeStore {
    layers: BTreeMap<(ObjectKey, bool), Layers>,
    trees: BTreeMap<ObjectKey, i32>,
    pub(crate) felled: BTreeSet<ObjectKey>,
    stumps: BTreeMap<ObjectKey, i32>,
}

fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("invalid house barricade/tree snapshot")
}
fn write_key(w: &mut PacketWriter, k: ObjectKey) {
    w.write_i32_be(k.square.x);
    w.write_i32_be(k.square.y);
    w.write_i8(k.square.z);
    w.write_u8(k.object_index);
}
fn read_key(r: &mut PacketReader<'_>) -> Result<ObjectKey, ProtocolError> {
    let square = SquareCoord {
        x: r.read_i32_be()?,
        y: r.read_i32_be()?,
        z: r.read_i8()?,
    };
    let object_index = r.read_u8()?;
    if !SquareCoord::is_valid_z(square.z) || object_index > 127 {
        return Err(invalid());
    }
    Ok(ObjectKey {
        square,
        object_index,
    })
}
impl BarricadeStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.layers.is_empty() && self.trees.is_empty() && self.felled.is_empty()
    }
    pub(crate) fn encode(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        for n in [self.layers.len(), self.trees.len(), self.felled.len()] {
            w.write_u32_be(u32::try_from(n).map_err(|_| invalid())?)
        }
        for (&(key, side), layer) in &self.layers {
            write_key(w, key);
            w.write_bool(side);
            for n in layer.0 {
                w.write_i16_be(n)
            }
        }
        for (&key, &hp) in &self.trees {
            write_key(w, key);
            w.write_i32_be(hp)
        }
        for &key in &self.felled {
            write_key(w, key);
            w.write_i32_be(self.stumps.get(&key).copied().unwrap_or(-1))
        }
        Ok(())
    }
    pub(crate) fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut s = Self::default();
        let counts = [r.read_u32_be()?, r.read_u32_be()?, r.read_u32_be()?];
        if u64::from(counts[0]) * 23 + u64::from(counts[1]) * 14 + u64::from(counts[2]) * 14
            > r.remaining() as u64
        {
            return Err(invalid());
        }
        for _ in 0..counts[0] {
            let k = read_key(r)?;
            let side = r.read_bool()?;
            let mut l = Layers::default();
            for n in &mut l.0 {
                *n = r.read_i16_be()?
            }
            if !l.valid() || s.layers.insert((k, side), l).is_some() {
                return Err(invalid());
            }
        }
        for _ in 0..counts[1] {
            let k = read_key(r)?;
            let hp = r.read_i32_be()?;
            if hp <= 0 || s.trees.insert(k, hp).is_some() {
                return Err(invalid());
            }
        }
        for _ in 0..counts[2] {
            let k = read_key(r)?;
            let stump = r.read_i32_be()?;
            if !s.felled.insert(k) || s.trees.contains_key(&k) || stump < -1 {
                return Err(invalid());
            }
            if stump >= 0 {
                s.stumps.insert(k, stump);
            }
        }
        Ok(s)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BarricadeSide {
    pub owner: ObjectKey,
    pub opposite: bool,
    pub square: SquareCoord,
    pub direction: u8,
}
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarricadeUpdate {
    side: BarricadeSide,
    index: i16,
    layers: Layers,
    created: bool,
}
impl BarricadeUpdate {
    pub(crate) fn square(self) -> SquareCoord {
        self.side.square
    }
    pub(crate) fn frame(self) -> Result<GamePacketFrame, ProtocolError> {
        let square = self.side.square;
        if self.layers.material().is_none() {
            return RemoveItemFromSquarePacket {
                square,
                object_index: self.index,
            }
            .encode();
        }
        let health = self.layers.wire();
        if self.created {
            AddMapObjectPacket {
                square,
                object_index: i32::from(self.index),
                special: true,
                object: HouseMapObject::Barricade {
                    direction: self.side.direction,
                    health,
                },
            }
            .encode()
        } else {
            ObjectChangePacket {
                target: HouseTarget {
                    square,
                    object_index: self.index,
                },
                change: HouseObjectChange::State(health),
            }
            .encode()
        }
    }
}
impl WorldState {
    pub(crate) fn barricade_expected_objects(&self) -> Option<Vec<(SquareCoord, HouseObjectKey)>> {
        let mut out = Vec::new();
        for &(owner, opposite) in self.barricades.layers.keys() {
            let side = self.opening_side(owner, opposite)?;
            out.push((side.square, HouseObjectKey::Barricade(owner, opposite)))
        }
        out.extend(
            self.barricades
                .stumps
                .keys()
                .map(|&k| (k.square, HouseObjectKey::Stump(k))),
        );
        Some(out)
    }
    pub(crate) fn removable_material(
        &self,
        id: super::ItemId,
        actor: barricade_core::OnlineId,
    ) -> bool {
        let inv = super::ContainerKey::PlayerInventory(actor);
        self.validate_source(id, inv, actor).is_ok()
            && !self
                .container_index
                .contains_key(&super::ContainerKey::Bag(id))
    }
    pub(crate) fn preview_house_item(
        &self,
        offset: usize,
        ty: &str,
        condition: u16,
        dest: super::ContainerKey,
    ) -> Option<super::ItemRecord> {
        self.validate_destination(dest).ok()?;
        let id = super::ItemId(self.next_item_id.checked_add(u64::try_from(offset).ok()?)?);
        if id.0 > i32::MAX as u64 || self.get_item(id).is_some() {
            return None;
        }
        Some(super::ItemRecord {
            id,
            full_type: ty.to_owned(),
            condition,
            location: dest,
            food_fraction: 1.0,
        })
    }
    pub(crate) fn can_mint_house(&self, n: usize) -> bool {
        u64::try_from(n)
            .ok()
            .and_then(|n| self.next_item_id.checked_add(n))
            .is_some_and(|end| end <= i32::MAX as u64 + 1)
    }
    pub(crate) fn wear_axe(&mut self, id: super::ItemId) -> Option<u16> {
        let item = self.items.get_mut(&id)?;
        item.condition = item.condition.checked_sub(1)?;
        let c = item.condition;
        self.changed();
        Some(c)
    }
    fn opening_north(&self, key: ObjectKey) -> Option<bool> {
        self.window_state(key).map(|w| w.north).or_else(|| {
            let k = self.door_for_object(key.square, key.object_index)?;
            (!self.door_state(k)?.destroyed()).then_some(k.north)
        })
    }
    fn opening_side(&self, key: ObjectKey, opposite: bool) -> Option<BarricadeSide> {
        let north = self.opening_north(key)?;
        let mut square = key.square;
        if opposite {
            if north {
                square.y = square.y.checked_sub(1)?
            } else {
                square.x = square.x.checked_sub(1)?
            }
        }
        let direction = match (north, opposite) {
            (true, false) => 0,
            (true, true) => 4,
            (false, false) => 2,
            (false, true) => 6,
        };
        Some(BarricadeSide {
            owner: key,
            opposite,
            square,
            direction,
        })
    }
    pub(crate) fn barricade_side(&self, key: ObjectKey, pos: WorldPos) -> Option<BarricadeSide> {
        if pos.z != key.square.z {
            return None;
        }
        let opposite = if self.opening_north(key)? {
            pos.y < key.square.y as f32
        } else {
            pos.x < key.square.x as f32
        };
        self.opening_side(key, opposite)
    }
    pub(crate) fn barricade_layers(&self, s: BarricadeSide) -> Layers {
        self.barricades
            .layers
            .get(&(s.owner, s.opposite))
            .copied()
            .unwrap_or_default()
    }
    pub(crate) fn set_layers(
        &mut self,
        side: BarricadeSide,
        layers: Layers,
    ) -> Option<BarricadeUpdate> {
        let key = (side.owner, side.opposite);
        let attachment = HouseObjectKey::Barricade(key.0, key.1);
        let created = !self.barricades.layers.contains_key(&key);
        let index = if layers.material().is_none() {
            let idx = self.house_remove(side.square, attachment)?;
            self.barricades.layers.remove(&key);
            idx
        } else {
            let idx = if created {
                self.house_append(side.square, attachment)?
            } else {
                self.house_wire(side.square, attachment)?
            };
            self.barricades.layers.insert(key, layers);
            idx
        };
        self.changed();
        Some(BarricadeUpdate {
            side,
            index,
            layers,
            created,
        })
    }
    pub(crate) fn has_barricade(&self, key: ObjectKey) -> bool {
        [false, true]
            .into_iter()
            .any(|side| self.barricades.layers.contains_key(&(key, side)))
    }

    pub(crate) fn thump_barricade(
        &mut self,
        key: ObjectKey,
        pos: WorldPos,
        damage: i32,
    ) -> Option<BarricadeUpdate> {
        let side = self.barricade_side(key, pos)?;
        let side = if self.barricade_layers(side).material().is_some() {
            side
        } else {
            self.opening_side(key, !side.opposite)?
        };
        self.set_layers(side, self.barricade_layers(side).damaged(damage)?)
    }
    pub(crate) fn felled_trees(&self) -> impl Iterator<Item = ObjectKey> + '_ {
        self.barricades.felled.iter().copied()
    }
    pub(crate) fn tree_removed_before(&self, square: SquareCoord, base: i32) -> i32 {
        if base <= 0 {
            return 0;
        }
        self.barricades
            .felled
            .range(
                ObjectKey {
                    square,
                    object_index: 0,
                }..=ObjectKey {
                    square,
                    object_index: (base - 1).min(255) as u8,
                },
            )
            .count() as i32
    }
    pub(crate) fn tree_removed(&self, key: ObjectKey) -> bool {
        self.barricades.felled.contains(&key)
    }
    pub(crate) fn chop_tree(
        &mut self,
        key: ObjectKey,
        tree: TreeSpec,
        damage: i32,
    ) -> Option<bool> {
        if self.tree_removed(key) || tree.health <= 0 || damage <= 0 || tree.logs == 0 {
            return None;
        }
        let hp = self
            .barricades
            .trees
            .get(&key)
            .copied()
            .unwrap_or(tree.health)
            .saturating_sub(damage);
        if hp > 0 {
            self.barricades.trees.insert(key, hp);
        } else {
            self.barricades.trees.remove(&key);
            self.barricades.felled.insert(key);
            if let Some(sprite) = tree.stump
                && self
                    .house_append(key.square, HouseObjectKey::Stump(key))
                    .is_some()
            {
                self.barricades.stumps.insert(key, sprite);
            }
        }
        self.changed();
        Some(hp <= 0)
    }
    pub(crate) fn barricade_replay(
        &self,
        square: SquareCoord,
        attachment: HouseObjectKey,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let Some(idx) = self.house_wire(square, attachment) else {
            return Ok(None);
        };
        let frame = match attachment {
            HouseObjectKey::Barricade(key, opposite) => {
                let Some(side) = self.opening_side(key, opposite) else {
                    return Ok(None);
                };
                let layers = self.barricade_layers(side);
                if !layers.valid() {
                    return Ok(None);
                }
                BarricadeUpdate {
                    side,
                    index: idx,
                    layers,
                    created: true,
                }
                .frame()?
            }
            HouseObjectKey::Stump(key) => {
                let Some(&sprite_id) = self.barricades.stumps.get(&key) else {
                    return Ok(None);
                };
                AddMapObjectPacket {
                    square,
                    object_index: i32::from(idx),
                    special: false,
                    object: HouseMapObject::Stump { sprite_id },
                }
                .encode()?
            }
            _ => return Ok(None),
        };
        Ok(Some(frame))
    }
}
/// An entry in the serialized object list (not a raw lot tile index).
#[derive(Debug, Clone)]
pub struct MapObjectSpec {
    pub class: u8,
    pub sprite_id: i32,
    pub sprite_name: String,
    pub tree: Option<TreeSpec>,
}

pub(crate) fn native_object(
    key: ObjectKey,
    tiles: &barricade_formats::LotChunkTiles,
    header: &barricade_formats::LotHeaderFull,
    defs: &barricade_formats::TileDefinitions,
) -> Option<MapObjectSpec> {
    let sq = key.square;
    let lx = sq.x.rem_euclid(8) as u8;
    let ly = sq.y.rem_euclid(8) as u8;
    let src = tiles
        .squares
        .iter()
        .find(|s| s.local_x == lx && s.local_y == ly && s.z == sq.z)?;
    // Reuse the production synthesizer: tile overlays and seasonal/raw trees need not occupy a slot.
    let isolated = barricade_formats::LotChunkTiles {
        local_cx: tiles.local_cx,
        local_cy: tiles.local_cy,
        squares: vec![src.clone()],
        doors: vec![],
        containers: vec![],
    };
    let chunk = barricade_formats::synthesize_chunk_42_23_with_tiles(
        sq.chunk_coord(),
        header,
        &isolated,
        Some(defs),
    )
    .ok()?;
    let count = *chunk.square_object_counts.get(&sq)?;
    if u16::from(key.object_index) >= count {
        return None;
    }
    let start = 36 + 8 * (usize::from(lx) * 8 + usize::from(ly));
    let mut r = PacketReader::new(chunk.raw_iso_chunk.get(start..)?);
    if r.read_u64_be().ok()? != 1_u64.checked_shl((i32::from(sq.z) + 32) as u32)? {
        return None;
    }
    match r.read_u8().ok()? {
        0 => (),
        5 => {
            r.read_bytes_exact(6).ok()?;
            if r.read_u8().ok()? & 128 != 0 {
                r.read_u8().ok()?;
            }
            r.read_bytes_exact(4).ok()?;
        }
        _ => return None,
    }
    let header = r.read_u8().ok()?;
    let n = match header & 15 {
        1 => 1,
        3 => 2,
        5 => 3,
        9 => r.read_u16_be().ok()?,
        _ => return None,
    };
    if n != count {
        return None;
    }
    for i in 0..=key.object_index {
        let (class, sprite_id, tree) = native_object_record(&mut r)?;
        if i == key.object_index {
            let def = defs.get_by_id(sprite_id)?;
            let tree = tree.map(|mut t| {
                t.stump = jumbo_stump(&def.name).and_then(|s| defs.sprite_id_by_name(&s));
                t
            });
            return Some(MapObjectSpec {
                class,
                sprite_id,
                sprite_name: def.name.clone(),
                tree,
            });
        }
    }
    None
}
// IsoTreeJumbo registers XL/XXL variants only; ordinary trunks never leave a stump.
fn jumbo_stump(name: &str) -> Option<String> {
    let (sheet, stage) = name.rsplit_once("_1_")?;
    let stage = stage.parse::<u8>().ok()?;
    let (species, size) = sheet
        .strip_suffix("JUMBOXXL")
        .map(|s| (s, "JUMBOXXL"))
        .or_else(|| sheet.strip_suffix("JUMBOXL").map(|s| (s, "JUMBOXL")))?;
    let names = [
        "e_redmaple",
        "e_easternredbud",
        "e_dogwood",
        "e_cockspurhawthorn",
        "e_carolinasilverbell",
        "e_americanlinden",
        "e_canadianhemlock",
        "e_americanholly",
        "e_yellowwood",
        "e_virginiapine",
        "e_riverbirch",
    ];
    let i = names.iter().position(|&s| s == species)?;
    if stage >= if matches!(i, 6 | 7 | 9) { 2 } else { 6 } {
        return None;
    }
    let id = i % 8 + 8 + 32 * usize::from(stage == 1) + 64 * (i / 8);
    Some(format!("e_stumps_{size}_{id}"))
}
fn native_object_record(r: &mut PacketReader<'_>) -> Option<(u8, i32, Option<TreeSpec>)> {
    let flags = r.read_u8().ok()?;
    if flags & !2 != 0 || !r.read_bool().ok()? {
        return None;
    }
    let class = r.read_u8().ok()?;
    let sprite = r.read_i32_be().ok()?;
    let h = r.read_u8().ok()?;
    if h & !0x77 != 0 {
        return None;
    }
    let attached = match h & 3 {
        0 => 0,
        3 => 1,
        1 => r.read_u8().ok()?,
        _ => return None,
    };
    for _ in 0..attached {
        r.read_i32_be().ok()?;
        if r.read_u8().ok()? != 8 {
            return None;
        }
    }
    if h & 4 != 0 {
        if r.read_u8().ok()? != 8 {
            return None;
        }
        r.read_bytes_u16_be().ok()?;
    }
    if h & 0x40 != 0 {
        if r.read_u16_be().ok()? != 2 {
            return None;
        }
        for _ in 0..r.read_u8().ok()? {
            r.read_bytes_u16_be().ok()?;
            r.read_bytes_exact(8).ok()?;
        }
    }
    let tree = match class {
        0 => None,
        16 | 17 | 26 => {
            let len = match class {
                16 => 11,
                17 => 25,
                _ => 34,
            };
            r.read_bytes_exact(len).ok()?;
            None
        }
        28 => {
            let logs = r.read_u8().ok()?;
            let health = i32::from(r.read_u8().ok()?) * 10;
            if logs == 0 || health == 0 {
                return None;
            }
            Some(TreeSpec {
                logs,
                health,
                sprite_id: sprite,
                stump: None,
            })
        }
        29 => {
            r.read_bytes_exact(10).ok()?;
            if r.read_bool().ok()? {
                r.read_bytes_exact(3).ok()?;
                r.read_bytes_u16_be().ok()?;
                r.read_bytes_exact(20).ok()?;
            }
            r.read_bytes_exact(12).ok()?;
            None
        }
        _ => return None,
    };
    Some((class, sprite, tree))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_door_damage_cannot_orphan_barricaded_leaf() {
        use super::super::DoorKey;
        let mut world = WorldState::default();
        let hinge = SquareCoord { x: 0, y: 1, z: 0 };
        let leaf = SquareCoord { x: 1, y: 1, z: 0 };
        for (square, segment) in [(hinge, 1), (leaf, 2)] {
            assert!(world.register_door_with_meta(
                DoorKey {
                    square,
                    north: true
                },
                2,
                false,
                false,
                Some(segment),
                None
            ));
            world.register_house_square_count(square, 3);
        }
        let owner = ObjectKey {
            square: leaf,
            object_index: 2,
        };
        let side = world
            .barricade_side(
                owner,
                WorldPos {
                    x: 1.5,
                    y: 1.5,
                    z: 0,
                },
            )
            .unwrap();
        let layers = Layers::default().add(Material::Plank, 10, 10).unwrap();
        assert!(world.set_layers(side, layers).is_some());
        assert!(
            world
                .damage_object(
                    ObjectKey {
                        square: hinge,
                        object_index: 2
                    },
                    None,
                    500
                )
                .is_err()
        );
        assert!(world.doors().all(|(_, door)| !door.destroyed()));
        assert_eq!(world.barricade_layers(side), layers);
        assert!(world.barricade_expected_objects().is_some());
    }
    #[test]
    fn fourth_plank_and_lethal_overkill_do_not_pierce_next_layer() {
        let mut l = Layers::default();
        for _ in 0..4 {
            l = l.add(Material::Plank, 10, 10).unwrap()
        }
        assert!(l.add(Material::Plank, 10, 10).is_none());
        assert!(l.add(Material::Sheet, 10, 10).is_none());
        assert_eq!(l.damaged(20000).unwrap().0, [1000, 1000, 1000, 0, 0, 0]);
    }
    #[test]
    #[ignore = "requires installed Build 42.23 map in PZ_GAME_DIR"]
    fn installed_map_tree_is_class_28_not_an_adjacent_floor() {
        use crate::chunks::{ChunkProvider, NativeMapChunkProvider};
        let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
        let map = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
        for x in 1330..=1338 {
            for y in 1166..=1174 {
                let coord = barricade_core::ChunkCoord { x, y };
                let chunk = map.load_chunk(coord).unwrap();
                let mut squares: Vec<_> = chunk
                    .square_object_counts
                    .iter()
                    .filter(|(sq, n)| sq.z == 0 && **n >= 2)
                    .collect();
                squares.sort_by_key(|(s, _)| (s.x, s.y));
                for (&square, &count) in squares {
                    for i in 1..count.min(128) {
                        let k = ObjectKey {
                            square,
                            object_index: i as u8,
                        };
                        if let Some(tree) = map.tree_at(k) {
                            let earlier = ObjectKey {
                                object_index: 0,
                                ..k
                            };
                            assert!(map.tree_at(earlier).is_none());
                            assert_eq!(map.map_object_at(k).unwrap().class, 28);
                            assert!(tree.logs > 0 && tree.health >= 40);
                            println!(
                                "installed tree {:?}: slot {}, sprite {}, {} logs, {} hp, stump {:?}",
                                square, i, tree.sprite_id, tree.logs, tree.health, tree.stump
                            );
                            return;
                        }
                    }
                }
            }
        }
        panic!("expected a serialized native tree in Muldraugh test range")
    }
    #[test]
    fn stump_matches_jumbo_table_and_excludes_regular_trees() {
        assert_eq!(
            jumbo_stump("e_redmapleJUMBOXL_1_0").as_deref(),
            Some("e_stumps_JUMBOXL_8")
        );
        assert_eq!(
            jumbo_stump("e_riverbirchJUMBOXXL_1_1").as_deref(),
            Some("e_stumps_JUMBOXXL_106")
        );
        assert!(jumbo_stump("e_redmaple_1_0").is_none());
    }
    #[test]
    fn metal_return_preserves_condition() {
        let l = Layers::default().add(Material::Sheet, 3, 10).unwrap();
        assert_eq!(l.strip(), Some((Layers::default(), Material::Sheet, 1500)));
    }
    #[test]
    fn empty_and_malformed_snapshot() {
        let mut w = PacketWriter::new();
        BarricadeStore::default().encode(&mut w).unwrap();
        assert!(
            BarricadeStore::decode(&mut PacketReader::new(w.as_slice()))
                .unwrap()
                .is_empty()
        );
        assert!(BarricadeStore::decode(&mut PacketReader::new(&[255; 12])).is_err());
    }
}
