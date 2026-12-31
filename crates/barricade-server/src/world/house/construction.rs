//! Server-owned structures, moved furniture, and their optional BLD1 snapshot.
use std::collections::{BTreeMap, BTreeSet};

use barricade_core::{SquareCoord, WorldPos};
use barricade_protocol::packets::{ConstructedObjectPacket, RemoveItemFromSquarePacket};
use barricade_protocol::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError, packet_id};

use super::{AppendedObject, HouseObjectKey, ItemId, ObjectKey, WorldState};

const MAX_OBJECTS: usize = 1_000_000;
pub(super) const BLD_TAG: &[u8; 4] = b"BLD1";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BuiltObject {
    pub square: SquareCoord,
    pub entity: String,
    pub sprite: String,
    pub sprite_id: i32,
    pub north: bool,
    pub flags: u64,
    pub open_sprite: Option<i32>,
    pub max_health: i32,
    pub health: i32,
    pub furniture: bool,
    pub capacity: f32,
    pub rain_factor: f32,
}

impl BuiltObject {
    pub(crate) fn packet(&self, object_index: i16) -> ConstructedObjectPacket {
        ConstructedObjectPacket {
            square: self.square,
            object_index,
            sprite_id: self.sprite_id,
            max_health: self.max_health,
            health: self.health,
            north: self.north,
            flags: self.flags,
            open_sprite: self.open_sprite,
            furniture: self.furniture,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        SquareCoord::is_valid_z(self.square.z)
            && !self.entity.is_empty()
            && self.entity.len() <= 128
            && !self.sprite.is_empty()
            && self.sprite.len() <= 128
            && self.sprite_id >= 0
            && self.flags & !ConstructedObjectPacket::FLAGS == 0
            && self.open_sprite.is_none_or(|v| v >= 0)
            && self.health > 0
            && self.max_health >= self.health
            && self.capacity.is_finite()
            && self.capacity >= 0.0
            && self.rain_factor.is_finite()
            && (0.0..=1.0).contains(&self.rain_factor)
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if !self.valid() {
            return Err(invalid());
        }
        super::storage_codec::write_square(w, self.square);
        w.write_pz_string_i16(&self.entity)?;
        w.write_pz_string_i16(&self.sprite)?;
        w.write_i32_be(self.sprite_id);
        w.write_bool(self.north);
        w.write_u64_be(self.flags);
        w.write_i32_be(self.open_sprite.unwrap_or(-1));
        w.write_i32_be(self.max_health);
        w.write_i32_be(self.health);
        w.write_bool(self.furniture);
        w.write_f32_be(self.capacity);
        w.write_f32_be(self.rain_factor);
        Ok(())
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let square = super::storage_codec::read_square(r, invalid())?;
        let entity = r.read_pz_string_i16()?;
        let sprite = r.read_pz_string_i16()?;
        let sprite_id = r.read_i32_be()?;
        let north = r.read_bool()?;
        let flags = r.read_u64_be()?;
        let raw_sprite = r.read_i32_be()?;
        if raw_sprite < -1 {
            return Err(invalid());
        }
        let object = Self {
            square,
            entity,
            sprite,
            sprite_id,
            north,
            flags,
            open_sprite: (raw_sprite >= 0).then_some(raw_sprite),
            max_health: r.read_i32_be()?,
            health: r.read_i32_be()?,
            furniture: r.read_bool()?,
            capacity: r.read_f32_be()?,
            rain_factor: r.read_f32_be()?,
        };
        if !object.valid() {
            return Err(invalid());
        }
        Ok(object)
    }
}

#[derive(Debug)]
pub(crate) struct ConstructionStore {
    next_id: u64,
    objects: BTreeMap<u64, BuiltObject>,
    native_removed: BTreeSet<ObjectKey>,
    carried: BTreeMap<ItemId, BuiltObject>,
}

impl Default for ConstructionStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            objects: BTreeMap::new(),
            native_removed: BTreeSet::new(),
            carried: BTreeMap::new(),
        }
    }
}

fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("construction snapshot")
}

impl ConstructionStore {
    fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.native_removed.is_empty() && self.carried.is_empty()
    }

    pub(crate) fn expected_objects(
        &self,
    ) -> impl Iterator<Item = (SquareCoord, HouseObjectKey)> + '_ {
        self.objects
            .iter()
            .map(|(&id, object)| (object.square, HouseObjectKey::Construction(id)))
    }

    pub(crate) fn removed_before(&self, square: SquareCoord, base: i32) -> i32 {
        self.native_removed
            .range(
                ObjectKey {
                    square,
                    object_index: 0,
                }..=ObjectKey {
                    square,
                    object_index: u8::MAX,
                },
            )
            .filter(|key| i32::from(key.object_index) < base)
            .count() as i32
    }

    fn encode(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if [
            self.objects.len(),
            self.native_removed.len(),
            self.carried.len(),
        ]
        .into_iter()
        .any(|n| n > MAX_OBJECTS)
        {
            return Err(invalid());
        }
        w.write_u64_be(self.next_id);
        w.write_u32_be(self.objects.len() as u32);
        for (&id, object) in &self.objects {
            w.write_u64_be(id);
            object.write(w)?;
        }
        w.write_u32_be(self.native_removed.len() as u32);
        for key in &self.native_removed {
            super::storage_codec::write_square(w, key.square);
            w.write_u8(key.object_index);
        }
        w.write_u32_be(self.carried.len() as u32);
        for (&id, object) in &self.carried {
            w.write_u64_be(id.0);
            object.write(w)?;
        }
        Ok(())
    }

    fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let next_id = r.read_u64_be()?;
        if next_id == 0 {
            return Err(invalid());
        }
        let mut store = Self {
            next_id,
            ..Self::default()
        };
        let count = bounded_count(r, 48)?;
        for _ in 0..count {
            let id = r.read_u64_be()?;
            if id == 0 || id >= next_id || store.objects.insert(id, BuiltObject::read(r)?).is_some()
            {
                return Err(invalid());
            }
        }
        let count = bounded_count(r, 10)?;
        for _ in 0..count {
            let key = ObjectKey {
                square: super::storage_codec::read_square(r, invalid())?,
                object_index: r.read_u8()?,
            };
            if !store.native_removed.insert(key) {
                return Err(invalid());
            }
        }
        let count = bounded_count(r, 48)?;
        for _ in 0..count {
            let id = ItemId(r.read_u64_be()?);
            if id.0 == 0 || store.carried.insert(id, BuiltObject::read(r)?).is_some() {
                return Err(invalid());
            }
        }
        Ok(store)
    }

    fn validate_carried(&self, exists: impl Fn(ItemId) -> bool) -> bool {
        self.carried.keys().copied().all(exists)
    }
}

fn bounded_count(r: &mut PacketReader<'_>, min: usize) -> Result<usize, ProtocolError> {
    let count = r.read_u32_be()? as usize;
    if count > MAX_OBJECTS || count > r.remaining() / min {
        return Err(invalid());
    }
    Ok(count)
}

impl WorldState {
    pub(in crate::world) fn write_construction(
        &self,
        w: &mut PacketWriter,
    ) -> Result<(), ProtocolError> {
        if self.construction.is_empty() {
            return Ok(());
        }
        if !self
            .construction
            .validate_carried(|id| self.get_item(id).is_some())
        {
            return Err(ProtocolError::InvalidField(
                "missing carried construction item",
            ));
        }
        w.write_bytes(BLD_TAG);
        self.construction.encode(w)?;
        Ok(())
    }

    pub(in crate::world) fn read_construction(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        if r.read_bytes_exact(BLD_TAG.len())? != BLD_TAG {
            return Err(ProtocolError::InvalidField("construction snapshot tag"));
        }
        let store = ConstructionStore::decode(r)?;
        if !store.validate_carried(|id| self.get_item(id).is_some()) {
            return Err(ProtocolError::InvalidField(
                "missing carried construction item",
            ));
        }
        self.construction = store;
        Ok(())
    }

    /// Compute the actual live appended index before a transaction consumes anything.
    pub(crate) fn construction_next_index(&self, square: SquareCoord) -> Option<i16> {
        let count = i32::from(*self.square_object_counts.get(&square)?);
        if self.construction.next_id == u64::MAX || self.construction.objects.len() >= MAX_OBJECTS {
            return None;
        }
        let appended = self
            .appended_objects()
            .filter(|(sq, _)| *sq == square)
            .count();
        let index = count - self.removed_before(square, count) + i32::try_from(appended).ok()?;
        (0..=127).contains(&index).then_some(index as i16)
    }

    pub(crate) fn construction_at(&self, square: SquareCoord) -> Option<(u64, &BuiltObject)> {
        self.appended_objects().find_map(|(sq, entry)| match entry {
            AppendedObject::House(HouseObjectKey::Construction(id)) if sq == square => {
                Some((id, self.construction.objects.get(&id)?))
            }
            _ => None,
        })
    }

    pub(crate) fn construction_lookup(
        &self,
        square: SquareCoord,
        index: i16,
    ) -> Option<(u64, &BuiltObject)> {
        let HouseObjectKey::Construction(id) = self.house_lookup(square, index)? else {
            return None;
        };
        Some((id, self.construction.objects.get(&id)?))
    }

    pub(crate) fn construction_append(&mut self, obj: BuiltObject) -> Option<(u64, i16)> {
        if !obj.valid() {
            return None;
        }
        self.construction_next_index(obj.square)?;
        let id = self.construction.next_id;
        let next = id.checked_add(1)?;
        let index = self.house_append(obj.square, HouseObjectKey::Construction(id))?;
        self.construction.objects.insert(id, obj);
        self.construction.next_id = next;
        Some((id, index))
    }

    pub(crate) fn construction_remove(
        &mut self,
        square: SquareCoord,
        id: u64,
    ) -> Option<(i16, BuiltObject)> {
        let o = self.construction.objects.get(&id)?;
        if o.square != square {
            return None;
        }
        let index = self.house_remove(square, HouseObjectKey::Construction(id))?;
        Some((index, self.construction.objects.remove(&id)?))
    }

    pub(crate) fn construction_replay(
        &self,
        square: SquareCoord,
        id: u64,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let Some(obj) = self.construction.objects.get(&id) else {
            return Err(invalid());
        };
        let index = self
            .house_wire(square, HouseObjectKey::Construction(id))
            .ok_or_else(invalid)?;
        obj.packet(index).encode().map(Some)
    }

    pub(crate) fn construction_native_removed(&self, key: ObjectKey) -> bool {
        self.construction.native_removed.contains(&key)
    }

    pub(crate) fn construction_native_removals(
        &self,
    ) -> impl DoubleEndedIterator<Item = ObjectKey> + '_ {
        self.construction.native_removed.iter().copied()
    }

    pub(crate) fn construction_mark_native_removed(&mut self, key: ObjectKey) -> bool {
        if self.construction.native_removed.len() >= MAX_OBJECTS
            || !self.construction.native_removed.insert(key)
        {
            return false;
        }
        self.changed();
        true
    }

    pub(crate) fn construction_carried(&self, id: ItemId) -> Option<&BuiltObject> {
        self.construction.carried.get(&id)
    }

    pub(crate) fn construction_carried_sprite(&self, id: ItemId) -> Option<&str> {
        self.construction_carried(id)
            .map(|object| object.sprite.as_str())
    }

    pub(crate) fn construction_carry(&mut self, id: ItemId, object: BuiltObject) {
        self.construction.carried.insert(id, object);
        self.changed();
    }

    pub(crate) fn construction_forget_item(&mut self, id: ItemId) {
        if self.construction.carried.remove(&id).is_some() {
            self.changed();
        }
    }

    /// The caller has already checked zombie ownership, contact cooldown and reach.
    pub(crate) fn damage_construction(
        &mut self,
        square: SquareCoord,
        id: u64,
        damage: i32,
    ) -> Option<GamePacketFrame> {
        if damage <= 0 {
            return None;
        }
        let object = self.construction.objects.get(&id)?;
        if object.square != square
            || object.furniture
            || object.flags & ConstructedObjectPacket::THUMPABLE == 0
        {
            return None;
        }
        let index = self.house_wire(square, HouseObjectKey::Construction(id))?;
        let health = object.health.saturating_sub(damage);
        if health <= 0 {
            let frame = RemoveItemFromSquarePacket {
                square,
                object_index: index,
            }
            .encode()
            .ok()?;
            self.construction_remove(square, id)?;
            return Some(frame);
        }
        let frame = construction_health_frame(square, index, health);
        self.construction.objects.get_mut(&id)?.health = health;
        self.changed();
        Some(frame)
    }
}

fn construction_health_frame(square: SquareCoord, index: i16, health: i32) -> GamePacketFrame {
    let mut w = PacketWriter::new();
    w.write_i32_be(square.x);
    w.write_i32_be(square.y);
    w.write_i32_be(i32::from(square.z));
    w.write_i8(index as i8);
    w.write_bool(true);
    w.write_u8(0);
    w.write_u8(18);
    // open, locked, lockedByKey, lockedByPadlock, keyId, health, lastPlayerOnlineId,
    // barricaded-attempt, locked-attempt (this state has no client lock ownership).
    for _ in 0..4 {
        w.write_bool(false);
    }
    w.write_i32_be(-1);
    w.write_i32_be(health);
    w.write_i16_be(-1);
    w.write_bool(false);
    w.write_bool(false);
    GamePacketFrame {
        id: packet_id::SYNC_ISO_OBJECT,
        payload: w.finish(),
    }
}

pub(crate) fn adjacent(pos: WorldPos, square: SquareCoord) -> bool {
    let dx = f64::from(pos.x) - (f64::from(square.x) + 0.5);
    let dy = f64::from(pos.y) - (f64::from(square.y) + 0.5);
    pos.z == square.z && dx.abs() <= 1.5 && dy.abs() <= 1.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object() -> BuiltObject {
        BuiltObject {
            square: SquareCoord { x: 10, y: 20, z: 0 },
            entity: "WallFrame".into(),
            sprite: "wall_1".into(),
            sprite_id: 9,
            north: true,
            flags: ConstructedObjectPacket::THUMPABLE,
            open_sprite: None,
            health: 50,
            max_health: 50,
            furniture: false,
            capacity: 0.,
            rain_factor: 0.,
        }
    }

    #[test]
    fn stable_identity_damage_and_removal() {
        let mut w = WorldState::default();
        let obj = object();
        let square = obj.square;
        w.register_house_square_count(square, 2);
        let (id, index) = w.construction_append(obj).unwrap();
        assert_eq!(index, 2);
        let update = w.damage_construction(square, id, 40).unwrap();
        assert_eq!(update.id, packet_id::SYNC_ISO_OBJECT);
        assert_eq!(w.construction_lookup(square, index).unwrap().1.health, 10);
        let update = w.damage_construction(square, id, 10).unwrap();
        assert_eq!(update.id, packet_id::REMOVE_ITEM_FROM_SQUARE);
        assert!(w.construction_lookup(square, index).is_none());
    }

    #[test]
    fn construction_snapshot_roundtrip_and_truncation() {
        let mut w = WorldState::default();
        let obj = object();
        w.register_house_square_count(obj.square, 2);
        let (id, _) = w.construction_append(obj.clone()).unwrap();
        let mut writer = PacketWriter::new();
        w.construction.encode(&mut writer).unwrap();
        let bytes = writer.finish();
        let mut reader = PacketReader::new(&bytes);
        let restored = ConstructionStore::decode(&mut reader).unwrap();
        reader.ensure_eof().unwrap();
        assert_eq!(&restored.objects[&id], &obj);
        assert!(
            ConstructionStore::decode(&mut PacketReader::new(&bytes[..bytes.len() - 1])).is_err()
        );
    }
}
