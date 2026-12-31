//! Player-built sheets and ropes. Anchors use base object slots; segments use their own squares.
use std::collections::{BTreeMap, HashSet};

use barricade_core::SquareCoord;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

use super::{ObjectKey, WorldState, storage_codec::write_square};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sheet {
    Door {
        inside: bool,
        open: bool,
    },
    Window {
        square: SquareCoord,
        north: bool,
        open: bool,
        sprites: [i32; 2],
    },
}

impl Sheet {
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Door { inside, open } => Self::Door {
                inside,
                open: !open,
            },
            Self::Window {
                square,
                north,
                open,
                sprites,
            } => Self::Window {
                square,
                north,
                open: !open,
                sprites,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rope {
    pub(crate) sheet: bool,
    pub(crate) levels: u8,
    pub(crate) segments: Vec<(SquareCoord, i32)>,
}
impl Rope {
    pub(crate) fn material(&self) -> &'static str {
        if self.sheet {
            "Base.SheetRope"
        } else {
            "Base.Rope"
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CurtainsState {
    pub(crate) sheets: BTreeMap<ObjectKey, Sheet>,
    pub(crate) ropes: BTreeMap<ObjectKey, Rope>,
    /// A native curtain keeps its original base object index. None is a persistent removal.
    native: BTreeMap<ObjectKey, Option<bool>>,
}

impl WorldState {
    pub(crate) fn curtain_inventory(
        &self,
        actor: barricade_core::OnlineId,
        used: &[super::ItemId],
        kind: &str,
        condition: u16,
        count: u8,
    ) -> Option<Vec<super::ItemRecord>> {
        let inv = super::ContainerKey::PlayerInventory(actor);
        self.validate_destination(inv).ok()?;
        for &id in used {
            self.validate_source(id, inv, actor).ok()?;
            if self
                .container_index
                .contains_key(&super::ContainerKey::Bag(id))
            {
                return None;
            }
        }
        let mut items = Vec::new();
        for off in 0..count {
            let id = super::ItemId(self.next_item_id().checked_add(u64::from(off))?);
            if id.0 == 0 || i32::try_from(id.0).is_err() || self.get_item(id).is_some() {
                return None;
            }
            items.push(super::ItemRecord {
                id,
                full_type: kind.into(),
                location: inv,
                condition,
                food_fraction: 1.0,
            });
        }
        Some(items)
    }
    pub(crate) fn native_curtain_open(&self, key: ObjectKey, initial: bool) -> Option<bool> {
        self.curtains
            .native
            .get(&key)
            .copied()
            .unwrap_or(Some(initial))
    }
    pub(crate) fn set_native_curtain(&mut self, key: ObjectKey, open: Option<bool>) {
        self.curtains.native.insert(key, open);
        self.changed();
    }
    pub(crate) fn native_curtains(&self) -> impl Iterator<Item = (ObjectKey, Option<bool>)> + '_ {
        self.curtains.native.iter().map(|(&k, &v)| (k, v))
    }
    pub(crate) fn native_curtains_removed_before(&self, square: SquareCoord, base: i32) -> i32 {
        self.curtains
            .native
            .range(
                ObjectKey {
                    square,
                    object_index: 0,
                }..=ObjectKey {
                    square,
                    object_index: u8::MAX,
                },
            )
            .filter(|(k, open)| i32::from(k.object_index) < base && open.is_none())
            .count() as i32
    }
    pub(crate) fn native_square_count(&self, sq: SquareCoord) -> Option<u16> {
        self.square_object_counts.get(&sq).copied()
    }

    pub(crate) fn curtain_square_registered(&self, sq: SquareCoord) -> bool {
        self.square_object_counts.contains_key(&sq)
    }
    pub(crate) fn curtain_anchors(&self) -> impl Iterator<Item = &ObjectKey> {
        self.curtains.sheets.keys()
    }
    pub(crate) fn curtain_state(&self) -> &CurtainsState {
        &self.curtains
    }
    pub(crate) fn change_curtains(&mut self) -> &mut CurtainsState {
        self.changed();
        &mut self.curtains
    }
}

impl WorldState {
    pub(super) fn write_native_curtains(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if self.curtains.native.is_empty() {
            return Ok(());
        }
        if self.curtains.native.len() > 1_000_000 {
            return Err(ProtocolError::InvalidField("native curtain count"));
        }
        w.write_bytes(b"NCR1");
        w.write_u32_be(self.curtains.native.len() as u32);
        for (key, open) in self.native_curtains() {
            put_key(w, key);
            w.write_u8(open.map_or(0, |v| if v { 2 } else { 1 }));
        }
        Ok(())
    }

    pub(super) fn read_native_curtains(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        if r.read_bytes_exact(4)? != b"NCR1" {
            return Err(ProtocolError::InvalidField("native curtain section"));
        }
        for _ in 0..count(r, 11)? {
            let key = get_key(r)?;
            let open = match r.read_u8()? {
                0 => None,
                1 => Some(false),
                2 => Some(true),
                _ => return Err(ProtocolError::InvalidField("native curtain state")),
            };
            if key.object_index > 127
                || !self.object_slot_available(key)
                || self.curtains.native.insert(key, open).is_some()
            {
                return Err(ProtocolError::InvalidField("native curtain index"));
            }
        }
        Ok(())
    }
}

impl CurtainsState {
    pub(crate) fn expected_objects(&self) -> Vec<(SquareCoord, super::HouseObjectKey)> {
        let sheets = self.sheets.iter().filter_map(|(&k, &sheet)| match sheet {
            Sheet::Window { square, .. } => Some((square, super::HouseObjectKey::Curtain(k))),
            Sheet::Door { .. } => None,
        });
        let ropes = self.ropes.iter().flat_map(|(&k, rope)| {
            rope.segments
                .iter()
                .map(move |&(s, _)| (s, super::HouseObjectKey::Rope(k, s)))
        });
        sheets.chain(ropes).collect()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.sheets.is_empty() && self.ropes.is_empty()
    }
    pub(crate) fn encode(&self, w: &mut PacketWriter) {
        w.write_u32_be(self.sheets.len() as u32);
        for (anchor, sheet) in &self.sheets {
            put_key(w, *anchor);
            match sheet {
                Sheet::Door { inside, open } => {
                    w.write_u8(0);
                    w.write_bool(*inside);
                    w.write_bool(*open);
                }
                Sheet::Window {
                    square,
                    north,
                    open,
                    sprites,
                } => {
                    w.write_u8(1);
                    write_square(w, *square);
                    w.write_bool(*north);
                    w.write_bool(*open);
                    for id in sprites {
                        w.write_i32_be(*id);
                    }
                }
            }
        }
        w.write_u32_be(self.ropes.len() as u32);
        for (anchor, rope) in &self.ropes {
            put_key(w, *anchor);
            w.write_bool(rope.sheet);
            w.write_u8(rope.levels);
            w.write_u8(rope.segments.len() as u8);
            for (square, sprite) in &rope.segments {
                write_square(w, *square);
                w.write_i32_be(*sprite);
            }
        }
    }

    pub(crate) fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut out = Self::default();
        for _ in 0..count(r, 13)? {
            let key = get_key(r)?;
            let sheet = match r.read_u8()? {
                0 => Sheet::Door {
                    inside: r.read_bool()?,
                    open: r.read_bool()?,
                },
                1 => {
                    let square = get_square(r)?;
                    let north = r.read_bool()?;
                    if square != key.square && Some(square) != opposite(key.square, north) {
                        return Err(ProtocolError::InvalidField("curtain square"));
                    }
                    let open = r.read_bool()?;
                    Sheet::Window {
                        square,
                        north,
                        open,
                        sprites: [sprite(r)?, sprite(r)?],
                    }
                }
                _ => return Err(ProtocolError::InvalidField("curtain type")),
            };
            if out.sheets.insert(key, sheet).is_some() {
                return Err(ProtocolError::InvalidField("duplicate curtain"));
            }
        }
        let mut occupied = HashSet::new();
        for _ in 0..count(r, 26)? {
            let key = get_key(r)?;
            let sheet = r.read_bool()?;
            let levels = r.read_u8()?;
            let segments = r.read_u8()?;
            if key.square.z < 1
                || levels < 2
                || levels > key.square.z as u8 + 1
                || !(levels..=levels + 1).contains(&segments)
            {
                return Err(ProtocolError::InvalidField("rope length"));
            }
            let mut cells = Vec::new();
            for index in 0..segments {
                let square = get_square(r)?;
                if !occupied.insert(square)
                    || !valid_segment(key.square, &cells, index, square, segments > levels)
                {
                    return Err(ProtocolError::InvalidField("rope geometry"));
                }
                cells.push((square, sprite(r)?));
            }
            if out
                .ropes
                .insert(
                    key,
                    Rope {
                        sheet,
                        levels,
                        segments: cells,
                    },
                )
                .is_some()
            {
                return Err(ProtocolError::InvalidField("duplicate rope"));
            }
        }
        Ok(out)
    }
}
fn valid_segment(
    anchor: SquareCoord,
    prev: &[(SquareCoord, i32)],
    index: u8,
    sq: SquareCoord,
    over_edge: bool,
) -> bool {
    if index == 0 {
        return sq == anchor;
    }
    if index == 1 && over_edge {
        return [false, true]
            .into_iter()
            .any(|north| opposite(anchor, north) == Some(sq));
    }
    prev.last()
        .is_some_and(|(p, _)| p.x == sq.x && p.y == sq.y && p.z.checked_sub(1) == Some(sq.z))
}
pub(crate) fn opposite(square: SquareCoord, north: bool) -> Option<SquareCoord> {
    Some(if north {
        SquareCoord {
            y: square.y.checked_sub(1)?,
            ..square
        }
    } else {
        SquareCoord {
            x: square.x.checked_sub(1)?,
            ..square
        }
    })
}
fn put_key(w: &mut PacketWriter, k: ObjectKey) {
    write_square(w, k.square);
    w.write_u8(k.object_index);
}
fn get_square(r: &mut PacketReader<'_>) -> Result<SquareCoord, ProtocolError> {
    super::storage_codec::read_square(r, ProtocolError::InvalidField("invalid curtain level"))
}
fn get_key(r: &mut PacketReader<'_>) -> Result<ObjectKey, ProtocolError> {
    Ok(ObjectKey {
        square: get_square(r)?,
        object_index: r.read_u8()?,
    })
}
fn count(r: &mut PacketReader<'_>, min: usize) -> Result<usize, ProtocolError> {
    super::storage_codec::count(
        r,
        min,
        ProtocolError::InvalidField("invalid curtain snapshot length"),
    )
}
fn sprite(r: &mut PacketReader<'_>) -> Result<i32, ProtocolError> {
    let id = r.read_i32_be()?;
    if id < 0 {
        return Err(ProtocolError::InvalidField("invalid sprite"));
    }
    Ok(id)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sq(x: i32, y: i32, z: i8) -> SquareCoord {
        SquareCoord { x, y, z }
    }
    fn sample() -> CurtainsState {
        let mut state = CurtainsState::default();
        let k = ObjectKey {
            square: sq(12, 9, 1),
            object_index: 1,
        };
        state.sheets.insert(
            k,
            Sheet::Window {
                square: sq(12, 8, 1),
                north: true,
                open: false,
                sprites: [31, 35],
            },
        );
        state.ropes.insert(
            k,
            Rope {
                sheet: true,
                levels: 2,
                segments: vec![(k.square, 7), (sq(12, 8, 1), 8), (sq(12, 8, 0), 17)],
            },
        );
        state
    }
    #[test]
    fn curtains_snapshot_round_trip_preserves_actual_side_and_segments() {
        let state = sample();
        let mut w = PacketWriter::new();
        state.encode(&mut w);
        let mut r = PacketReader::new(w.as_slice());
        let restored = CurtainsState::decode(&mut r).unwrap();
        assert_eq!(restored, state);
        assert!(r.is_empty());
        assert_eq!(restored.expected_objects().len(), 4);
    }
    #[test]
    fn rope_snapshot_rejects_lateral_teleport() {
        let mut bad = sample();
        bad.ropes.values_mut().next().unwrap().segments[2].0.x += 2;
        let mut w = PacketWriter::new();
        bad.encode(&mut w);
        assert!(CurtainsState::decode(&mut PacketReader::new(w.as_slice())).is_err());
    }
    #[test]
    fn sheet_toggle_changes_only_open_state() {
        let s = Sheet::Window {
            square: sq(1, 2, 0),
            north: false,
            open: true,
            sprites: [11, 15],
        };
        assert_eq!(
            s.toggled(),
            Sheet::Window {
                square: sq(1, 2, 0),
                north: false,
                open: false,
                sprites: [11, 15]
            }
        );
        assert_eq!(s.toggled().toggled(), s);
    }
}
