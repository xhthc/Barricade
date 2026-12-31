use super::storage_codec::write_square;
use std::collections::{HashMap, HashSet};

use barricade_core::SquareCoord;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

use super::{GroundObjectMeta, ItemId, ObjectKey, WorldState};
const MAX_APPEND_SQUARES: usize = 1_000_000;

/// Stable identities of objects added after the native square's object list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HouseObjectKey {
    Curtain(ObjectKey),
    Rope(ObjectKey, SquareCoord),
    Barricade(ObjectKey, bool),
    Stump(ObjectKey),
    Construction(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum AppendedObject {
    Ground(ItemId),
    House(HouseObjectKey),
}

#[derive(Debug, Default)]
pub(super) struct HouseObjects {
    order: HashMap<SquareCoord, Vec<AppendedObject>>,
}

impl HouseObjects {
    pub(super) fn appended(&self) -> impl Iterator<Item = (SquareCoord, AppendedObject)> + '_ {
        let mut ordered: Vec<_> = self.order.iter().collect();
        ordered.sort_by_key(|(square, _)| (square.x, square.y, square.z));
        ordered.into_iter().flat_map(|(&square, entries)| {
            entries.iter().copied().map(move |entry| (square, entry))
        })
    }

    fn pos(&self, square: SquareCoord, entry: AppendedObject) -> Option<usize> {
        self.order.get(&square)?.iter().position(|v| *v == entry)
    }

    fn len_at(&self, square: SquareCoord) -> usize {
        self.order.get(&square).map_or(0, Vec::len)
    }

    fn push(&mut self, square: SquareCoord, entry: AppendedObject) {
        self.order.entry(square).or_default().push(entry);
    }

    fn remove(&mut self, square: SquareCoord, entry: AppendedObject) -> bool {
        let Some(entries) = self.order.get_mut(&square) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|value| *value != entry);
        if entries.len() == before {
            return false;
        }
        if entries.is_empty() {
            self.order.remove(&square);
        }
        true
    }

    pub(super) fn has_house(&self) -> bool {
        self.appended()
            .any(|(_, entry)| matches!(entry, AppendedObject::House(_)))
    }

    // Only the order is persisted; static object counts come from the installed map.
    pub(super) fn encode(
        &self,
        counts: &HashMap<SquareCoord, u16>,
        w: &mut PacketWriter,
    ) -> Result<(), ProtocolError> {
        if self.order.len() > MAX_APPEND_SQUARES {
            return Err(ProtocolError::InvalidField("append order length"));
        }
        w.write_u32_be(self.order.len() as u32);
        let mut ordered: Vec<_> = self.order.iter().collect();
        ordered.sort_by_key(|(square, _)| (square.x, square.y, square.z));
        for (&square, entries) in ordered {
            if entries.is_empty() || entries.len() > i16::MAX as usize {
                return Err(ProtocolError::InvalidField("append order length"));
            }
            write_square(w, square);
            let count = counts.get(&square);
            w.write_bool(count.is_some());
            if let Some(&count) = count {
                w.write_u16_be(count);
            }
            w.write_u16_be(entries.len() as u16);
            for &entry in entries {
                match entry {
                    AppendedObject::Ground(id) => {
                        w.write_u8(0);
                        w.write_u64_be(id.0);
                    }
                    AppendedObject::House(key) => match key {
                        HouseObjectKey::Curtain(k) => {
                            w.write_u8(1);
                            write_key(w, k);
                        }
                        HouseObjectKey::Rope(k, seg) => {
                            w.write_u8(2);
                            write_key(w, k);
                            write_square(w, seg);
                        }
                        HouseObjectKey::Barricade(k, side) => {
                            w.write_u8(3);
                            write_key(w, k);
                            w.write_bool(side);
                        }
                        HouseObjectKey::Stump(k) => {
                            w.write_u8(4);
                            write_key(w, k);
                        }
                        HouseObjectKey::Construction(id) => {
                            w.write_u8(5);
                            w.write_u64_be(id);
                        }
                    },
                }
            }
        }
        Ok(())
    }

    pub(super) fn decode(
        r: &mut PacketReader<'_>,
    ) -> Result<(Self, HashMap<SquareCoord, u16>), ProtocolError> {
        let len = r.read_u32_be()? as usize;
        if len > MAX_APPEND_SQUARES || len > r.remaining() / 12 {
            return Err(ProtocolError::InvalidField("append order length"));
        }
        let mut order = Self::default();
        let mut counts = HashMap::new();
        let mut seen = HashSet::new();
        for _ in 0..len {
            let square = read_square(r)?;
            if r.read_bool()? {
                counts.insert(square, r.read_u16_be()?);
            }
            let n = usize::from(r.read_u16_be()?);
            if n == 0
                || n > i16::MAX as usize
                || n > r.remaining() / 9
                || order.order.contains_key(&square)
            {
                return Err(ProtocolError::InvalidField("append order length"));
            }
            for _ in 0..n {
                let entry = match r.read_u8()? {
                    0 => AppendedObject::Ground(ItemId(r.read_u64_be()?)),
                    1 => AppendedObject::House(HouseObjectKey::Curtain(read_key(r)?)),
                    2 => AppendedObject::House(HouseObjectKey::Rope(read_key(r)?, read_square(r)?)),
                    3 => AppendedObject::House(HouseObjectKey::Barricade(
                        read_key(r)?,
                        r.read_bool()?,
                    )),
                    4 => AppendedObject::House(HouseObjectKey::Stump(read_key(r)?)),
                    5 => AppendedObject::House(HouseObjectKey::Construction(r.read_u64_be()?)),
                    _ => return Err(ProtocolError::InvalidField("unknown append object")),
                };
                if !seen.insert(entry) {
                    return Err(ProtocolError::InvalidField("duplicate append object"));
                }
                order.push(square, entry);
            }
        }
        Ok((order, counts))
    }
}

impl WorldState {
    fn append_base(&self, square: SquareCoord) -> i32 {
        let base = i32::from(self.square_object_counts.get(&square).copied().unwrap_or(2));
        base - self.removed_before(square, base)
    }

    fn append_index(&self, square: SquareCoord, entry: AppendedObject) -> Option<i32> {
        let index = i32::try_from(self.house_objects.pos(square, entry)?).ok()?;
        self.append_base(square).checked_add(index)
    }

    fn append_wire(&self, square: SquareCoord, entry: AppendedObject) -> Option<i16> {
        i16::try_from(self.append_index(square, entry)?).ok()
    }

    pub(crate) fn register_house_square_count(&mut self, square: SquareCoord, count: u16) {
        self.square_object_counts.entry(square).or_insert(count);
    }

    pub(crate) fn house_append(&mut self, square: SquareCoord, key: HouseObjectKey) -> Option<i16> {
        let entry = AppendedObject::House(key);
        if !self.square_object_counts.contains_key(&square)
            || self.house_objects.pos(square, entry).is_some()
        {
            return None;
        }
        let index = i16::try_from(
            self.append_base(square)
                .checked_add(i32::try_from(self.house_objects.len_at(square)).ok()?)?,
        )
        .ok()?;
        self.house_objects.push(square, entry);
        self.changed();
        Some(index)
    }

    pub(crate) fn house_wire(&self, square: SquareCoord, key: HouseObjectKey) -> Option<i16> {
        self.append_wire(square, AppendedObject::House(key))
    }

    pub(crate) fn house_remove(&mut self, square: SquareCoord, key: HouseObjectKey) -> Option<i16> {
        let index = self.house_wire(square, key)?;
        self.house_objects
            .remove(square, AppendedObject::House(key));
        self.changed();
        Some(index)
    }

    pub(crate) fn house_lookup(&self, square: SquareCoord, index: i16) -> Option<HouseObjectKey> {
        let pos = usize::try_from(i32::from(index) - self.append_base(square)).ok()?;
        match self.house_objects.order.get(&square)?.get(pos)? {
            AppendedObject::House(key) => Some(*key),
            AppendedObject::Ground(_) => None,
        }
    }

    pub(crate) fn has_house_objects_at(&self, square: SquareCoord) -> bool {
        self.house_objects
            .order
            .get(&square)
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|e| matches!(e, AppendedObject::House(_)))
            })
    }

    pub(crate) fn appended_objects(
        &self,
    ) -> impl Iterator<Item = (SquareCoord, AppendedObject)> + '_ {
        self.house_objects.appended()
    }

    pub(crate) fn ground_object(&self, item_id: ItemId) -> Option<GroundObjectMeta> {
        let mut meta = *self.ground_objects.get(&item_id)?;
        meta.object_index = self.append_index(meta.square, AppendedObject::Ground(item_id))?;
        Some(meta)
    }

    pub(super) fn attach_ground_object(
        &mut self,
        item_id: ItemId,
        square: SquareCoord,
    ) -> GroundObjectMeta {
        self.house_objects
            .push(square, AppendedObject::Ground(item_id));
        let meta = GroundObjectMeta {
            square,
            object_index: self
                .append_index(square, AppendedObject::Ground(item_id))
                .unwrap_or(i32::MAX),
            xoff: 0.5,
            yoff: 0.5,
            zoff: 0.0,
        };
        self.ground_objects.insert(item_id, meta);
        meta
    }

    pub(super) fn detach_ground_object(&mut self, item_id: ItemId) -> Option<GroundObjectMeta> {
        let removed = self.ground_object(item_id)?;
        self.ground_objects.remove(&item_id);
        self.house_objects
            .remove(removed.square, AppendedObject::Ground(item_id));
        Some(removed)
    }
}

fn read_square(r: &mut PacketReader<'_>) -> Result<SquareCoord, ProtocolError> {
    super::storage_codec::read_square(r, ProtocolError::InvalidField("append square level"))
}

fn write_key(w: &mut PacketWriter, key: ObjectKey) {
    write_square(w, key.square);
    w.write_u8(key.object_index);
}

fn read_key(r: &mut PacketReader<'_>) -> Result<ObjectKey, ProtocolError> {
    Ok(ObjectKey {
        square: read_square(r)?,
        object_index: r.read_u8()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{ContainerKey, curtains::Sheet};

    #[test]
    fn append_order_between_house_and_ground_survives_v5_tail() {
        let square = SquareCoord {
            x: 100,
            y: 200,
            z: 0,
        };
        let key = ObjectKey {
            square,
            object_index: 1,
        };
        let mut world = WorldState::default();
        world.register_house_square_count(square, 3);
        let one = world
            .mint_item("Base.Log", 1, ContainerKey::GroundSquare(square))
            .unwrap();
        let house = HouseObjectKey::Curtain(key);
        assert_eq!(world.house_append(square, house), Some(4));
        world.curtains.sheets.insert(
            key,
            Sheet::Window {
                square,
                north: true,
                open: true,
                sprites: [1, 5],
            },
        );
        let two = world
            .mint_item("Base.Log", 1, ContainerKey::GroundSquare(square))
            .unwrap();
        assert_eq!(world.ground_object(one).unwrap().object_index, 3);
        assert_eq!(world.ground_object(two).unwrap().object_index, 5);
        let saved = super::super::snapshot::encode(&world, "append-order")
            .unwrap()
            .finish();
        let mut restored = super::super::snapshot::decode(&saved, 5).unwrap().world;
        assert_eq!(restored.house_lookup(square, 4), Some(house));
        assert_eq!(restored.ground_object(one).unwrap().object_index, 3);
        assert_eq!(restored.ground_object(two).unwrap().object_index, 5);
        assert_eq!(restored.house_remove(square, house), Some(4));
        assert_eq!(restored.ground_object(two).unwrap().object_index, 4);
        for n in saved.len().saturating_sub(12)..saved.len() {
            assert!(super::super::snapshot::decode(&saved[..n], 5).is_err());
        }
    }
}
