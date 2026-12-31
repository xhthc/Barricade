//! World snapshot payload and validation. File headers and atomic replacement live in storage.

#[path = "house_snapshot.rs"]
mod house_extension;

use super::storage_codec::write_square;
#[path = "outfit_snapshot.rs"]
mod outfits;

use std::collections::BTreeMap;
use std::io;

use barricade_core::{BuildVersion, ChunkCoord, ServerTick, SquareCoord, WorldPos};
use barricade_protocol::{PacketLimits, PacketReader, PacketWriter, ProtocolError};
use thiserror::Error;

use super::{
    CharacterSnapshot, ContainerKey, DoorKey, DoorState, ItemId, ItemRecord, LightSwitchState,
    ObjectKey, StoveState, WORLD_DICT_FLAG_MODDED, WORLD_DICT_FLAG_OBSOLETE,
    WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA, WindowState, WorldDictEntry, WorldError,
    WorldState, valid_pos,
};

const ALLOWED_WORLD_DICT_FLAGS: u8 = WORLD_DICT_FLAG_MODDED
    | WORLD_DICT_FLAG_VANILLA
    | WORLD_DICT_FLAG_OBSOLETE
    | WORLD_DICT_FLAG_REMOVED;
// V5 object prefix: square (9), index (1) and revision (8).
pub(crate) const STOVE_BYTES: usize = 18 + 1 + 4 + 4;
pub(crate) const LIGHT_SWITCH_BYTES: usize = 18 + 2 + 8;
pub(crate) const WINDOW_BYTES: usize = 18 + 6 + 4;
// Outside the valid v5 door-count range. Unmodified worlds retain the original layout.
const COMBAT_TAG: &[u8; 4] = b"CMB1";
const CORPSE_POSE_TAG: &[u8; 4] = b"CMB2";
pub(crate) const LIMITS: PacketLimits = PacketLimits {
    max_bytes_len: 64 * 1024 * 1024,
    max_string_bytes: u16::MAX as usize,
    max_collection_len: 1_000_000,
};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("world snapshot I/O: {0}")]
    Io(#[from] io::Error),
    #[error("world snapshot worker: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("bad world snapshot magic")]
    BadMagic,
    #[error("unsupported world snapshot version: {0}")]
    UnsupportedVersion(u16),
    #[error("unsupported world snapshot build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("invalid world snapshot length")]
    InvalidLength,
    #[error("world snapshot checksum mismatch")]
    ChecksumMismatch,
    #[error("invalid world snapshot: {0}")]
    InvalidData(&'static str),
    #[error("invalid world snapshot encoding: {0}")]
    Codec(#[from] ProtocolError),
    #[error(transparent)]
    World(#[from] WorldError),
}

#[derive(Debug)]
pub struct LoadedWorld {
    pub world_name: String,
    pub world: WorldState,
}

fn write_character(
    w: &mut PacketWriter,
    character: &CharacterSnapshot,
) -> Result<(), StorageError> {
    for stat in [
        character.hunger,
        character.thirst,
        character.calories,
        character.proteins,
        character.lipids,
        character.carbohydrates,
        character.unhappiness,
        character.boredom,
        character.health_from_food_timer,
    ] {
        w.write_f32_be(stat);
    }
    // Zero is reserved by the item allocator and denotes an empty hand.
    for hand in [character.primary_hand, character.secondary_hand] {
        w.write_u64_be(hand.map_or(0, |id| id.0));
    }
    // Vanilla v5 limits worn_count to 127. Its unused high bit marks a hotbar record.
    let hotbar_flag = if character.hotbar.is_empty() { 0 } else { 0x80 };
    w.write_u8(character.worn_items.len() as u8 | hotbar_flag);
    for (slot, (id, full_type)) in &character.worn_items {
        w.write_pz_string_i16(slot)?;
        w.write_u64_be(id.0);
        w.write_pz_string_i16(full_type)?;
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if !character.hotbar.is_empty() {
        w.write_u8(character.hotbar.len() as u8);
        for (&slot, attached) in &character.hotbar {
            w.write_u8(slot);
            w.write_u64_be(attached.item.0);
            w.write_pz_string_i16(&attached.slot_type)?;
            w.write_pz_string_i16(&attached.model)?;
        }
    }
    w.write_i32_be(character.world_version);
    w.write_bool(character.dead);
    w.write_pz_string_i16(&character.split_username)?;
    w.write_u32_be(character.character_blob.len() as u32);
    w.write_bytes(&character.character_blob);
    Ok(())
}

fn write_object(w: &mut PacketWriter, key: ObjectKey, revision: u64) {
    write_square(w, key.square);
    w.write_u8(key.object_index);
    w.write_u64_be(revision);
}

pub(crate) fn encode(world: &WorldState, world_name: &str) -> Result<PacketWriter, StorageError> {
    if world_name.trim().is_empty() {
        return Err(StorageError::InvalidData("empty world name"));
    }
    let mut w = PacketWriter::new();
    w.write_pz_string(world_name)?;
    w.write_u64_be(world.tick().0);
    w.write_u64_be(world.world_revision());
    w.write_u64_be(world.next_item_id());
    let items = world.items();
    if [
        world.doors().len(),
        world.profiles().len(),
        items.len(),
        world.seeded_loot_chunks().len(),
        world.world_dict().len(),
        world.stoves().len(),
        world.light_switches().len(),
        world.windows().len(),
    ]
    .into_iter()
    .any(|len| len > LIMITS.max_collection_len)
    {
        return Err(StorageError::InvalidLength);
    }
    let combat = world.has_combat_state();
    if combat {
        let poses = world
            .corpse_slots()
            .flatten()
            .any(|b| b.pose != super::CorpsePose::default());
        w.write_bytes(if poses { CORPSE_POSE_TAG } else { COMBAT_TAG });
        w.write_u32_be(world.corpse_slots().len() as u32);
        // Preserve tombstones: creation order determines both body ID and square index.
        for body in world.corpse_slots() {
            w.write_bool(body.is_some());
            let Some(body) = body else { continue };
            w.write_f32_be(body.pos.x);
            w.write_f32_be(body.pos.y);
            w.write_i8(body.pos.z);
            w.write_i16_be(body.former_online_id);
            w.write_bool(body.was_zombie);
            if poses && body.was_zombie {
                w.write_f32_be(body.pose.angle);
                w.write_bool(body.pose.fall_on_front);
                w.write_i32_be(body.pose.outfit_id);
            }
        }
    }
    w.write_u32_be(world.doors().len() as u32);
    for (key, door) in world.doors() {
        write_square(&mut w, key.square);
        w.write_bool(key.north);
        w.write_bool(door.is_open);
        w.write_bool(door.is_locked);
        w.write_u64_be(door.revision);
        w.write_u8(door.object_index);
        if combat {
            w.write_i32_be(door.health);
        }
    }
    world.validate_characters()?;
    w.write_u32_be(world.profiles().len() as u32);
    for profile in world.profiles() {
        w.write_pz_string(&profile.username)?;
        w.write_f32_be(profile.last_pos.x);
        w.write_f32_be(profile.last_pos.y);
        w.write_i8(profile.last_pos.z);
        if combat {
            w.write_f32_be(profile.health);
        }
        w.write_bool(profile.character.is_some());
        if let Some(character) = &profile.character {
            write_character(&mut w, character)?;
        }
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    w.write_u32_be(items.len() as u32);
    for item in items {
        w.write_u64_be(item.id.0);
        w.write_pz_string(&item.full_type)?;
        w.write_u16_be(item.condition);
        match item.location {
            ContainerKey::PlayerInventory(_) | ContainerKey::OfflinePlayer(_) => {
                w.write_u8(0);
                let name = world
                    .inventory_owner(item.location)
                    .ok_or(StorageError::InvalidData("unknown inventory owner"))?;
                w.write_pz_string(name)?;
            }
            ContainerKey::WorldContainer { square, index } => {
                w.write_u8(1);
                write_square(&mut w, square);
                w.write_u16_be(index);
            }
            ContainerKey::GroundSquare(square) => {
                w.write_u8(2);
                write_square(&mut w, square);
            }
            ContainerKey::DeadBody { square, index } => {
                let body = if index < 0 {
                    world.corpse(!index).filter(|b| b.key() == item.location)
                } else {
                    world.corpse_at(square, index)
                }
                .ok_or(StorageError::InvalidData("unknown corpse"))?;
                w.write_u8(3);
                w.write_i16_be(body.body_id);
            }
            ContainerKey::Bag(parent) => {
                w.write_u8(4);
                w.write_u64_be(parent.0);
            }
            ContainerKey::VehiclePart {
                square,
                vehicle_id,
                part_index,
            } => {
                w.write_u8(5);
                write_square(&mut w, square);
                w.write_i16_be(vehicle_id);
                w.write_i16_be(part_index);
            }
        }
        w.write_f32_be(item.food_fraction);
        if combat {
            w.write_u16_be(world.ammo(item.id));
        }
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if world.world_seed() == 0 {
        return Err(StorageError::InvalidData("zero world seed"));
    }
    w.write_u64_be(world.world_seed());
    w.write_u32_be(world.seeded_loot_chunks().len() as u32);
    for chunk in world.seeded_loot_chunks() {
        w.write_i32_be(chunk.x);
        w.write_i32_be(chunk.y);
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if world.next_dict_info_id() < 0 {
        return Err(StorageError::InvalidData("negative next dictionary ID"));
    }
    w.write_i16_be(world.next_dict_info_id());
    w.write_u32_be(world.world_dict().len() as u32);
    for entry in world.world_dict() {
        if entry.id < 0
            || entry.id >= world.next_dict_info_id()
            || entry.full_type.trim().is_empty()
            || (entry.flags & !ALLOWED_WORLD_DICT_FLAGS) != 0
        {
            return Err(StorageError::InvalidData("invalid world dictionary entry"));
        }
        w.write_i16_be(entry.id);
        w.write_u8(entry.flags);
        w.write_pz_string(&entry.full_type)?;
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    let tail_bytes = 12
        + world.stoves().len() * STOVE_BYTES
        + world.light_switches().len() * LIGHT_SWITCH_BYTES
        + world.windows().len() * WINDOW_BYTES;
    if w.len() + tail_bytes > LIMITS.max_bytes_len {
        return Err(StorageError::InvalidLength);
    }
    w.write_u32_be(world.stoves().len() as u32);
    for (&key, stove) in world.stoves() {
        write_object(&mut w, key, stove.revision);
        w.write_bool(stove.activated);
        w.write_i32_be(stove.seconds_timer);
        w.write_f32_be(stove.max_temperature);
    }
    w.write_u32_be(world.light_switches().len() as u32);
    for (&key, light) in world.light_switches() {
        write_object(&mut w, key, light.revision);
        w.write_bool(light.activated);
        w.write_bool(light.light_room);
        w.write_i64_be(light.room_id);
    }
    w.write_u32_be(world.windows().len() as u32);
    for (&key, window) in world.windows() {
        write_object(&mut w, key, window.revision);
        w.write_bool(window.north);
        w.write_bool(window.is_open);
        w.write_bool(window.is_locked);
        w.write_bool(window.perma_locked);
        w.write_bool(window.destroyed);
        w.write_bool(window.glass_removed);
        w.write_i32_be(window.health);
    }
    world.write_house_extension(&mut w)?;
    world.write_outfit_items(&mut w)?;
    world.write_life(&mut w)?;
    world.write_cooking(&mut w)?;
    world.write_vehicles(&mut w, LIMITS.max_bytes_len)?;
    world.write_zombie_population(&mut w, LIMITS.max_bytes_len)?;
    world.write_native_curtains(&mut w)?;
    world.write_forage(&mut w)?;
    world.write_item_appearances(&mut w, LIMITS.max_bytes_len)?;
    world.write_safehouses(&mut w)?;
    world.write_factions(&mut w)?;
    world.write_construction(&mut w)?;
    if w.len() > LIMITS.max_bytes_len {
        return Err(StorageError::InvalidLength);
    }
    Ok(w)
}

fn read_square(r: &mut PacketReader<'_>) -> Result<SquareCoord, StorageError> {
    super::storage_codec::read_square(r, StorageError::InvalidData("invalid square level"))
}
fn count(r: &mut PacketReader<'_>, min_size: usize) -> Result<usize, StorageError> {
    super::storage_codec::count(r, min_size, StorageError::InvalidLength)
}

fn read_character(r: &mut PacketReader<'_>) -> Result<CharacterSnapshot, StorageError> {
    let hunger = r.read_f32_be()?;
    let thirst = r.read_f32_be()?;
    let calories = r.read_f32_be()?;
    let proteins = r.read_f32_be()?;
    let lipids = r.read_f32_be()?;
    let carbohydrates = r.read_f32_be()?;
    let unhappiness = r.read_f32_be()?;
    let boredom = r.read_f32_be()?;
    let health_from_food_timer = r.read_f32_be()?;
    let hand = |id| (id != 0).then_some(ItemId(id));
    let primary_hand = hand(r.read_u64_be()?);
    let secondary_hand = hand(r.read_u64_be()?);
    let flags_and_count = r.read_u8()?;
    let worn_count = flags_and_count & 0x7f;
    if usize::from(worn_count) > r.remaining() / 14 {
        return Err(StorageError::InvalidLength);
    }
    let mut worn_items = BTreeMap::new();
    for _ in 0..worn_count {
        let slot = r.read_pz_string_i16()?;
        let item = (ItemId(r.read_u64_be()?), r.read_pz_string_i16()?);
        if worn_items.insert(slot, item).is_some() {
            return Err(StorageError::InvalidData("duplicate clothing slot"));
        }
    }
    let mut hotbar = BTreeMap::new();
    if flags_and_count & 0x80 != 0 {
        let n = r.read_u8()?;
        if n == 0 || usize::from(n) > r.remaining() / 15 {
            return Err(StorageError::InvalidLength);
        }
        for _ in 0..n {
            let slot = r.read_u8()?;
            let attached = super::HotbarAttachment {
                item: ItemId(r.read_u64_be()?),
                slot_type: r.read_pz_string_i16()?,
                model: r.read_pz_string_i16()?,
            };
            if hotbar.insert(slot, attached).is_some() {
                return Err(StorageError::InvalidData("duplicate hotbar slot"));
            }
        }
    }
    let world_version = r.read_i32_be()?;
    let dead = r.read_bool()?;
    let split_username = r.read_pz_string_i16()?;
    let blob = r.read_bytes_u32_be()?;
    if blob.len() > CharacterSnapshot::MAX_CONTENT_BYTES - split_username.len() {
        return Err(StorageError::InvalidLength);
    }
    Ok(CharacterSnapshot {
        hunger,
        thirst,
        calories,
        proteins,
        lipids,
        carbohydrates,
        unhappiness,
        boredom,
        health_from_food_timer,
        primary_hand,
        secondary_hand,
        worn_items,
        hotbar,
        worn_visuals: BTreeMap::new(),
        survival: Default::default(),
        world_version,
        dead,
        split_username,
        character_blob: blob.to_vec(),
    })
}

fn read_object(r: &mut PacketReader<'_>) -> Result<(ObjectKey, u64), StorageError> {
    let key = ObjectKey {
        square: read_square(r)?,
        object_index: r.read_u8()?,
    };
    Ok((key, r.read_u64_be()?))
}

fn read_interactables(
    r: &mut PacketReader<'_>,
    world: &mut WorldState,
) -> Result<(), StorageError> {
    for _ in 0..count(r, STOVE_BYTES)? {
        let (key, revision) = read_object(r)?;
        let stove = StoveState {
            revision,
            activated: r.read_bool()?,
            seconds_timer: r.read_i32_be()?,
            max_temperature: r.read_f32_be()?,
        };
        if stove.seconds_timer < 0
            || !(0.0..=500.0).contains(&stove.max_temperature)
            || !world.restore_stove(key, stove)
        {
            return Err(StorageError::InvalidData("invalid or duplicate stove"));
        }
    }
    for _ in 0..count(r, LIGHT_SWITCH_BYTES)? {
        let (key, revision) = read_object(r)?;
        let light = LightSwitchState {
            revision,
            activated: r.read_bool()?,
            light_room: r.read_bool()?,
            room_id: r.read_i64_be()?,
        };
        if !world.restore_light_switch(key, light) {
            return Err(StorageError::InvalidData(
                "invalid or duplicate light switch",
            ));
        }
    }
    for _ in 0..count(r, WINDOW_BYTES)? {
        let (key, revision) = read_object(r)?;
        let window = WindowState {
            revision,
            north: r.read_bool()?,
            is_open: r.read_bool()?,
            is_locked: r.read_bool()?,
            perma_locked: r.read_bool()?,
            destroyed: r.read_bool()?,
            glass_removed: r.read_bool()?,
            health: r.read_i32_be()?,
        };
        if window.health < 0
            || window.destroyed != (window.health == 0)
            || (window.glass_removed && !window.destroyed)
            || (window.is_open && (window.is_locked || window.perma_locked || window.destroyed))
            || (window.destroyed && window.is_locked)
            || !world.restore_window(key, window)
        {
            return Err(StorageError::InvalidData("invalid or duplicate window"));
        }
    }
    Ok(())
}

pub(crate) fn decode(payload: &[u8], version: u16) -> Result<LoadedWorld, StorageError> {
    let mut r = PacketReader::with_limits(payload, LIMITS);
    let world_name = r.read_pz_string()?;
    if world_name.trim().is_empty() {
        return Err(StorageError::InvalidData("empty world name"));
    }
    let mut world = WorldState::default();
    let tick = ServerTick(r.read_u64_be()?);
    let revision = r.read_u64_be()?;
    let next_item_id = r.read_u64_be()?;
    if next_item_id == 0 {
        return Err(StorageError::InvalidData("zero next item ID"));
    }
    let remaining = payload
        .get(r.position()..)
        .ok_or(StorageError::InvalidLength)?;
    let poses = version >= 5 && remaining.starts_with(CORPSE_POSE_TAG);
    let combat = poses || version >= 5 && remaining.starts_with(COMBAT_TAG);
    if combat {
        r.read_bytes_exact(COMBAT_TAG.len())?;
        let slots = count(&mut r, 1)?;
        if slots > i16::MAX as usize + 1 {
            return Err(StorageError::InvalidLength);
        }
        for _ in 0..slots {
            if !r.read_bool()? {
                world.restore_corpse(None)?;
                continue;
            }
            let pos = WorldPos {
                x: r.read_f32_be()?,
                y: r.read_f32_be()?,
                z: r.read_i8()?,
            };
            let former_id = r.read_i16_be()?;
            let zombie = r.read_bool()?;
            let pose = if poses && zombie {
                super::CorpsePose {
                    angle: r.read_f32_be()?,
                    fall_on_front: r.read_bool()?,
                    outfit_id: r.read_i32_be()?,
                }
            } else {
                super::CorpsePose::default()
            };
            world.restore_corpse(Some((pos, former_id, zombie, pose)))?;
        }
    }
    for _ in 0..count(&mut r, 20)? {
        let key = DoorKey {
            square: read_square(&mut r)?,
            north: r.read_bool()?,
        };
        let door = DoorState {
            is_open: r.read_bool()?,
            is_locked: r.read_bool()?,
            revision: r.read_u64_be()?,
            object_index: if version == 1 {
                key.default_index()
            } else {
                r.read_u8()?
            },
            health: if combat {
                r.read_i32_be()?
            } else {
                DoorState::default().health
            },
            ..DoorState::default()
        };
        if !(0..=DoorState::default().health).contains(&door.health)
            || (door.health == 0 && (door.is_locked || !door.is_open))
            || !world.restore_door(key, door)
        {
            return Err(StorageError::InvalidData("invalid or duplicate door"));
        }
    }
    for _ in 0..count(&mut r, 12)? {
        let name = r.read_pz_string()?;
        let pos = WorldPos {
            x: r.read_f32_be()?,
            y: r.read_f32_be()?,
            z: r.read_i8()?,
        };
        if name.trim().is_empty() || world.profile(&name).is_some() || !valid_pos(pos) {
            return Err(StorageError::InvalidData(
                "invalid or duplicate player profile",
            ));
        }
        let health = if combat { r.read_f32_be()? } else { 100.0 };
        if !(0.0..=100.0).contains(&health) {
            return Err(StorageError::InvalidData("invalid player health"));
        }
        let character = if version >= 5 && r.read_bool()? {
            Some(read_character(&mut r)?)
        } else {
            None
        };
        world.add_profile(name, pos, character, health);
    }
    for _ in 0..count(&mut r, 17)? {
        let id = ItemId(r.read_u64_be()?);
        if id.0 >= next_item_id {
            return Err(StorageError::InvalidData(
                "next item ID must exceed every item ID",
            ));
        }
        let full_type = r.read_pz_string()?;
        let condition = r.read_u16_be()?;
        let location = match r.read_u8()? {
            0 => {
                world
                    .profile(&r.read_pz_string()?)
                    .ok_or(StorageError::InvalidData("unknown inventory owner"))?
                    .offline_key
            }
            1 => ContainerKey::WorldContainer {
                square: read_square(&mut r)?,
                index: r.read_u16_be()?,
            },
            2 => ContainerKey::GroundSquare(read_square(&mut r)?),
            3 if combat => world
                .corpse(r.read_i16_be()?)
                .ok_or(StorageError::InvalidData("unknown corpse"))?
                .key(),
            4 if version >= 5 => ContainerKey::Bag(ItemId(r.read_u64_be()?)),
            5 if version >= 5 => ContainerKey::VehiclePart {
                square: read_square(&mut r)?,
                vehicle_id: r.read_i16_be()?,
                part_index: r.read_i16_be()?,
            },
            _ => return Err(StorageError::InvalidData("unknown location tag")),
        };
        world.insert_item(ItemRecord {
            id,
            full_type,
            condition,
            location,
            food_fraction: if version >= 5 { r.read_f32_be()? } else { 1.0 },
        })?;
        if combat {
            world.set_ammo(id, r.read_u16_be()?)?;
        }
        if version < 3
            && let ContainerKey::WorldContainer { square, .. } = location
        {
            world.mark_loot_chunk_seeded(square.chunk_coord());
        }
    }
    // Children may precede their bag in item ID order.
    for key in world.occupied_containers() {
        if matches!(key, ContainerKey::Bag(_) | ContainerKey::VehiclePart { .. }) {
            world.validate_destination(key)?;
        }
    }
    let mut seed = world.world_seed();
    if version >= 3 {
        seed = r.read_u64_be()?;
        if seed == 0 {
            return Err(StorageError::InvalidData("zero world seed"));
        }
        for _ in 0..count(&mut r, 8)? {
            let chunk = ChunkCoord {
                x: r.read_i32_be()?,
                y: r.read_i32_be()?,
            };
            if !world.mark_loot_chunk_seeded(chunk) {
                return Err(StorageError::InvalidData("duplicate seeded loot chunk"));
            }
        }
    }
    if version >= 4 {
        let next_dict_info_id = r.read_i16_be()?;
        if next_dict_info_id < 0 {
            return Err(StorageError::InvalidData("negative next dictionary ID"));
        }
        let dict_len = count(&mut r, 5)?;
        if dict_len > next_dict_info_id as usize {
            return Err(StorageError::InvalidData("too many dictionary entries"));
        }
        let mut entries = Vec::with_capacity(dict_len);
        for _ in 0..dict_len {
            let id = r.read_i16_be()?;
            let flags = r.read_u8()?;
            let full_type = r.read_pz_string()?;
            if full_type.trim().is_empty() || (flags & !ALLOWED_WORLD_DICT_FLAGS) != 0 {
                return Err(StorageError::InvalidData("invalid world dictionary entry"));
            }
            entries.push(WorldDictEntry {
                id,
                full_type,
                flags,
            });
        }
        if !world.restore_dictionary(next_dict_info_id, entries) {
            return Err(StorageError::InvalidData(
                "invalid or duplicate dictionary mapping",
            ));
        }
    }
    if version >= 5 {
        world.validate_characters()?;
        read_interactables(&mut r, &mut world)?;
        let next_is = |r: &PacketReader<'_>, tag: &[u8]| {
            payload
                .get(r.position()..)
                .is_some_and(|tail| tail.starts_with(tag))
        };
        let had_house_extension = next_is(&r, b"WV21");
        if had_house_extension {
            world.read_house_extension(&mut r)?;
            world.validate_characters()?;
        }
        if next_is(&r, outfits::TAG) {
            world.read_outfit_items(&mut r)?;
        }
        if next_is(&r, b"W3LF") {
            r.read_bytes_exact(4)?;
            world.read_life(&mut r)?;
        }
        if next_is(&r, b"COOK") {
            world.read_cooking(&mut r)?;
        }
        if next_is(&r, b"VEH4") || next_is(&r, b"VEH5") || next_is(&r, b"VEH6") {
            world.read_vehicles(&mut r, next_item_id)?;
        }
        if next_is(&r, b"ZPOP") {
            world.read_zombie_population(&mut r)?;
        }
        if next_is(&r, b"NCR1") {
            world.read_native_curtains(&mut r)?;
        }
        if next_is(&r, b"FOR1") {
            world.read_forage(&mut r)?;
        }
        if next_is(&r, b"ITV1") {
            world.read_item_appearances(&mut r)?;
        }
        if next_is(&r, b"SFH1") {
            world.read_safehouses(&mut r)?;
        }
        if next_is(&r, b"FAC1") {
            world.read_factions(&mut r)?;
        }
        let had_construction = next_is(&r, super::construction::BLD_TAG);
        if had_construction {
            world.read_construction(&mut r)?;
        }
        if had_house_extension || had_construction {
            world.validate_house_order()?;
        }
    }
    r.ensure_eof()?;
    world.restore_counters(tick, revision, next_item_id, seed);
    world.validate_life()?;
    Ok(LoadedWorld { world_name, world })
}
