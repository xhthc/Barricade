//! Stable native-container loot selection and seed derivation.
use barricade_core::SquareCoord;
use barricade_formats::{ExtractedContainer, ExtractedRoom, LootTables};
use std::collections::HashMap;

/// Uses the exact per-square room when available, otherwise [`match_container_room`].
#[must_use]
pub fn match_container_room_exact<'a>(
    container: &ExtractedContainer,
    square_rooms: &'a HashMap<SquareCoord, String>,
    rooms: &'a [ExtractedRoom],
    loot_tables: Option<&LootTables>,
) -> &'a str {
    if let Some(exact) = square_rooms.get(&container.square)
        && !exact.is_empty()
    {
        return exact.as_str();
    }
    match_container_room(container, rooms, loot_tables)
}

/// Prefers an explicit loot entry, then the largest room on this floor, then the lowest room ID.
#[must_use]
pub fn match_container_room<'a>(
    container: &ExtractedContainer,
    rooms: &'a [ExtractedRoom],
    loot_tables: Option<&LootTables>,
) -> &'a str {
    rooms
        .iter()
        .filter(|room| room.z == container.square.z && !room.name.is_empty())
        .max_by_key(|room| {
            let exact = loot_tables.is_some_and(|tables| {
                has_exact_room_container(tables, &room.name, &container.container_type)
            });
            (exact, room.square_count, std::cmp::Reverse(room.room_id))
        })
        .map_or("all", |room| room.name.as_str())
}

fn has_exact_room_container(tables: &LootTables, room: &str, container: &str) -> bool {
    if tables
        .rooms
        .contains_key(&(room.to_owned(), container.to_owned()))
    {
        return true;
    }
    let room_lc = room.to_ascii_lowercase();
    let container_lc = container.to_ascii_lowercase();
    (room_lc != room || container_lc != container)
        && tables.rooms.contains_key(&(room_lc, container_lc))
}

pub(super) fn container_loot_seed(world_seed: u64, container: &ExtractedContainer) -> u64 {
    let mut x = world_seed
        ^ (u64::from(container.square.x as u32) << 32)
        ^ u64::from(container.square.y as u32);
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(
        (u64::from(container.square.z as u8) << 32)
            | (u64::from(container.obj_index) << 16)
            | u64::from(container.index),
    );
    barricade_formats::loot::mix64(x)
}
