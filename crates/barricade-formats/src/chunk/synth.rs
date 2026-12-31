//! Build `42.23.0` (`WorldVersion 253`) `IsoChunk` tile synthesis and binary encoding.

use std::collections::{BTreeMap, HashMap};

use barricade_core::{CHUNK_SIZE_SQUARES, CellCoord, ChunkCoord, SquareCoord};

use crate::error::FormatError;
use crate::lotpack::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedStove, ExtractedWindow,
    LotChunkTiles, LotHeaderFull, room_index_for_square,
};
use crate::map::MAX_CHUNK_BIN_BYTES;
use crate::tiles::{
    JUMBO_TREE_SYNTHETIC_NAME, TileDefinitions, TileSpriteDef, WALL_EDGE_NORTH, WALL_EDGE_SE,
    WALL_EDGE_WEST,
};
use crate::zlib::{crc32_ieee, encode_zlib_stored};

pub(super) const WORLD_VERSION_V253: i32 = 253;
pub(super) const OUTER_HEADER_LEN: usize = 17;

pub(super) const ISO_OBJ_FLAG_NORMAL: u8 = 0x00;
const ISO_OBJ_FLAG_SPECIAL: u8 = 0x02;

const ISO_CLASS_OBJECT: u8 = 0x00;
const ISO_CLASS_STOVE: u8 = 0x10;
const ISO_CLASS_DOOR: u8 = 0x11;
const ISO_CLASS_WINDOW: u8 = 0x1A;
pub(super) const ISO_CLASS_TREE: u8 = 0x1C;
const ISO_CLASS_LIGHT_SWITCH: u8 = 0x1D;

pub(super) const ISO_SQUARE_BIT_1_OBJ: u8 = 0x11;
const ISO_SQUARE_BIT_2_OBJ: u8 = 0x13;
pub(super) const ISO_SQUARE_BIT_3_OBJ: u8 = 0x15;
const ISO_SQUARE_BIT_N_OBJ: u8 = 0x19;
pub(super) const ISO_SQUARE_BIT_HAVE_ROOF: u8 = 0x20;
pub(super) const ISO_SQUARE_BIT_SECONDARY: u8 = 0x40;

const OBJ_BH_ATTACHED_LIST: u8 = 0x01;
const OBJ_BH_ATTACHED_SINGLE: u8 = 0x03;
const OBJ_BH_OUTLINE: u8 = 0x20;
const OBJ_BH_EXTENDED: u8 = 0x40;

const OBJ_EXT_CONTAINERS: u16 = 0x0002;
const ATTACH_COPY_TARGET_ALPHA: u8 = 0x08;
const WINDOW_DEFAULT_HEALTH: i32 = 50;

/// Synthesized Build `42.23.0` (`WorldVersion 253`) chunk ready for `0x0028 SentChunk` streaming
/// and server world-state registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedChunk {
    pub coord: ChunkCoord,
    pub raw_iso_chunk: Vec<u8>,
    pub wire_compressed: Vec<u8>,
    pub checksum: i64,
    pub doors: Vec<ExtractedDoor>,
    pub containers: Vec<ExtractedContainer>,
    pub windows: Vec<ExtractedWindow>,
    pub stoves: Vec<ExtractedStove>,
    pub light_switches: Vec<ExtractedLightSwitch>,
    pub square_object_counts: HashMap<SquareCoord, u16>,
}

#[derive(Debug, Clone)]
pub(super) enum SerializedObjectKind {
    Static,
    Door {
        north: bool,
        locked: bool,
        health: i32,
        closed_sprite: i32,
        open_sprite: i32,
        double_door_index: Option<u8>,
        garage_door_index: Option<u8>,
    },
    Window {
        north: bool,
        perma_locked: bool,
        open_sprite: i32,
        closed_sprite: i32,
        smashed_sprite: i32,
        glass_removed_sprite: i32,
    },
    Stove,
    LightSwitch {
        light_room: bool,
        room_id: i64,
        activated: bool,
        bulb_rgb: Option<[u8; 3]>,
    },
    Tree {
        logs: u8,
        erosion: Option<ErosionTree>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ErosionTree {
    pub(super) species: u8,
    pub(super) name: &'static str,
    pub(super) stage: u8,
}

#[derive(Debug, Clone)]
pub(super) struct SerializedSquareObject {
    pub(super) sprite_id: i32,
    pub(super) sprite_name: String,
    pub(super) kind: SerializedObjectKind,
    pub(super) attachments: Vec<i32>,
    pub(super) containers: Vec<(String, i32)>,
    pub(super) is_solid_floor: bool,
    pub(super) is_block_rain: bool,
    pub(super) is_diamond_floor: bool,
    pub(super) is_countertop_attach: bool,
    pub(super) wall_edges: u8,
}

pub(super) struct ExtractedChunkObjects {
    pub(super) doors: Vec<ExtractedDoor>,
    pub(super) containers: Vec<ExtractedContainer>,
    pub(super) windows: Vec<ExtractedWindow>,
    pub(super) stoves: Vec<ExtractedStove>,
    pub(super) light_switches: Vec<ExtractedLightSwitch>,
    pub(super) square_object_counts: HashMap<SquareCoord, u16>,
}

pub(super) type ChunkColumns = [[BTreeMap<i8, Vec<SerializedSquareObject>>; 8]; 8];

// NatureTrees.init: stage selects the trunk; summer foliage is a separate child sprite.
fn seasonal_tree<'a>(
    defs: &'a TileDefinitions,
    tile: &TileSpriteDef,
) -> Option<(&'a TileSpriteDef, Option<i32>, ErosionTree)> {
    let (sheet, index) = tile.name.rsplit_once("_1_")?;
    let index = index.parse::<u8>().ok()?;
    let (species, stage, base, stride) = if let Some(s) = sheet.strip_suffix("JUMBOXXL") {
        (s, 7, 0, 1)
    } else if let Some(s) = sheet.strip_suffix("JUMBOXL") {
        (s, 6, 0, 1)
    } else if let Some(s) = sheet.strip_suffix("JUMBO") {
        (s, 4 + index % 2, index % 2, 2)
    } else {
        (sheet, index % 4, index % 4, 4)
    };
    let (species, name) = match species {
        "e_americanholly" => (0, "American Holly"),
        "e_canadianhemlock" => (1, "Canadian Hemlock"),
        "e_virginiapine" => (2, "Virginia Pine"),
        "e_riverbirch" => (3, "Riverbirch"),
        "e_cockspurhawthorn" => (4, "Cockspur Hawthorn"),
        "e_dogwood" => (5, "Dogwood"),
        "e_carolinasilverbell" => (6, "Carolina Silverbell"),
        "e_yellowwood" => (7, "Yellowwood"),
        "e_easternredbud" => (8, "Eastern Redbud"),
        "e_redmaple" => (9, "Redmaple"),
        "e_americanlinden" => (10, "American Linden"),
        _ => return None,
    };
    let trunk = defs.get_by_name(&format!("{sheet}_1_{base}"))?;
    let foliage = if species < 3 {
        None // evergreens
    } else {
        defs.sprite_id_by_name(&format!("{sheet}_1_{}", base + 3 * stride))
    };
    Some((
        trunk,
        foliage,
        ErosionTree {
            species,
            name,
            stage,
        },
    ))
}

fn make_room_id(cell: CellCoord, room_index: i32) -> i64 {
    let cy = i64::from(cell.y) & 0xFFFF;
    let cx = i64::from(cell.x) & 0xFFFF;
    let idx = i64::from(room_index) & 0xFFFF_FFFF;
    (cy << 48) | (cx << 32) | idx
}

/// Matches Build 42.23.0 `CellLoader.DoTileObjectCreation` `WallOverlay` parent lookup:
/// - `attachedSE`: first `WallSE` object
/// - `attachedW` / `attachedN`: first non-`WallSE` wall on that edge, falling back to a matching
///   `IsoWindow`, then a matching `GarageDoor`
/// - other (`attachedE`, `attachedS`, `attachedNW`, unspecified): last object matching any bit
fn find_wall_overlay_parent(
    objects: &mut [SerializedSquareObject],
    wall_overlay_edge: u8,
) -> Option<&mut SerializedSquareObject> {
    if wall_overlay_edge == WALL_EDGE_SE {
        return objects
            .iter_mut()
            .find(|o| (o.wall_edges & WALL_EDGE_SE) != 0);
    }
    if wall_overlay_edge == WALL_EDGE_WEST || wall_overlay_edge == WALL_EDGE_NORTH {
        let want_north = wall_overlay_edge == WALL_EDGE_NORTH;
        let idx = objects
            .iter()
            .position(|o| {
                (o.wall_edges & WALL_EDGE_SE) == 0 && (o.wall_edges & wall_overlay_edge) != 0
            })
            .or_else(|| {
                objects.iter().position(|o| {
                    matches!(
                        o.kind,
                        SerializedObjectKind::Window { north, .. } if north == want_north
                    )
                })
            })
            .or_else(|| {
                objects.iter().position(|o| {
                    matches!(
                        o.kind,
                        SerializedObjectKind::Door {
                            north,
                            garage_door_index: Some(_),
                            ..
                        } if north == want_north
                    )
                })
            });
        return idx.and_then(|i| objects.get_mut(i));
    }
    objects
        .iter_mut()
        .rev()
        .find(|o| (o.wall_edges & wall_overlay_edge) != 0)
}

/// Resolves tile stacks for one chunk into serialized per-column square objects and extracted
/// interactive feature tables.
pub(super) fn build_chunk_columns(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
    tile_defs: Option<&TileDefinitions>,
    fallback_sprite_id: impl Fn(&str) -> i32,
) -> Result<(ChunkColumns, i32, i32, ExtractedChunkObjects), FormatError> {
    let mut columns: ChunkColumns =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    let mut min_level: i32 = 0;
    let mut max_level: i32 = 0;

    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
    let cell = coord.cell_coord();
    let mut doors = Vec::new();
    let mut containers = Vec::new();
    let mut windows = Vec::new();
    let mut stoves = Vec::new();
    let mut light_switches = Vec::new();
    let mut square_object_counts = HashMap::new();

    for sq in &tiles.squares {
        let lx = usize::from(sq.local_x);
        let ly = usize::from(sq.local_y);
        if lx >= CHUNK_SIZE_SQUARES as usize || ly >= CHUNK_SIZE_SQUARES as usize {
            return Err(FormatError::InvalidLayout {
                context: "chunk synthesis",
                message: format!(
                    "square ({}, {}) out of 8x8 chunk bounds",
                    sq.local_x, sq.local_y
                ),
            });
        }
        if !SquareCoord::is_valid_z(sq.z) {
            return Err(FormatError::InvalidLayout {
                context: "chunk synthesis",
                message: format!("square Z level {} out of range -32..=31", sq.z),
            });
        }
        if sq.tile_indices.is_empty() {
            continue;
        }

        let world_x = base_x.saturating_add(i32::from(sq.local_x));
        let world_y = base_y.saturating_add(i32::from(sq.local_y));

        let mut objects: Vec<SerializedSquareObject> = Vec::with_capacity(sq.tile_indices.len());
        for &tid in &sq.tile_indices {
            let name = header
                .tile_names
                .get(tid)
                .ok_or_else(|| FormatError::InvalidLayout {
                    context: "chunk synthesis",
                    message: format!("tile index {tid} out of bounds"),
                })?;

            if let Some(defs) = tile_defs
                && let Some(raw_def) = defs.get_by_name(name)
            {
                let mut def = raw_def;
                let mut erosion = None;
                let mut attachments = Vec::new();
                if def.tree_logs.is_some() {
                    let vegetation = name.starts_with("vegetation_trees_");
                    let natural = objects
                        .iter()
                        .find(|o| o.is_solid_floor)
                        .is_some_and(|o| o.sprite_name.starts_with("blends_natural"));
                    if vegetation && !natural {
                        continue;
                    }
                    if (vegetation || name == JUMBO_TREE_SYNTHETIC_NAME)
                        && let Some(jumbo) = defs.resolve_seasonal_tree(world_x, world_y)
                    {
                        def = jumbo;
                        // shortcut: use stage 2 until server-side erosion noise selects stage 2 or 3.
                        if vegetation
                            && let Some((species, _)) = jumbo.name.split_once("JUMBO")
                            && let Some(regular) = defs.get_by_name(&format!("{species}_1_2"))
                        {
                            def = regular;
                        }
                    }
                    if sq.z == 0
                        && natural
                        && let Some((trunk, foliage, tree)) = seasonal_tree(defs, def)
                    {
                        def = trunk;
                        attachments.extend(foliage);
                        erosion = Some(tree);
                    }
                    objects.retain(|o| !matches!(o.kind, SerializedObjectKind::Tree { .. }));
                }
                if def.is_floor_overlay {
                    if let Some(parent) = objects.iter_mut().find(|o| o.is_solid_floor)
                        && parent.attachments.len() < usize::from(u8::MAX)
                    {
                        parent.attachments.push(def.sprite_id);
                        continue;
                    }
                } else if def.is_wall_overlay
                    && let Some(parent) =
                        find_wall_overlay_parent(&mut objects, def.wall_overlay_edge)
                    && parent.attachments.len() < usize::from(u8::MAX)
                {
                    parent.attachments.push(def.sprite_id);
                    continue;
                } else if def.is_countertop
                    && let Some(parent) = objects.iter_mut().rev().find(|o| o.is_countertop_attach)
                    && parent.attachments.len() < usize::from(u8::MAX)
                {
                    parent.attachments.push(def.sprite_id);
                    continue;
                }

                let diamond_floor = def.is_diamond_floor && !def.is_transparent_floor;
                if def.is_solid_floor
                    && diamond_floor
                    && let Some(prev) = objects
                        .iter_mut()
                        .find(|o| o.is_solid_floor && o.is_diamond_floor)
                {
                    prev.sprite_id = def.sprite_id;
                    prev.sprite_name = def.name.clone();
                    prev.attachments.clear();
                    continue;
                }

                let kind = if def.is_door() {
                    SerializedObjectKind::Door {
                        north: def.is_door_north,
                        locked: def.is_door_locked && !def.is_double_door,
                        health: def.door_health,
                        closed_sprite: def.sprite_id,
                        open_sprite: def.door_open_sprite_id(),
                        double_door_index: def.double_door_index,
                        garage_door_index: def.garage_door_index,
                    }
                } else if def.is_window() {
                    SerializedObjectKind::Window {
                        north: def.is_window_north,
                        perma_locked: def.is_window_locked,
                        open_sprite: def.sprite_id.saturating_add(def.open_tile_offset),
                        closed_sprite: def.sprite_id,
                        smashed_sprite: def.sprite_id.saturating_add(def.smashed_tile_offset),
                        glass_removed_sprite: def
                            .sprite_id
                            .saturating_add(def.glass_removed_offset),
                    }
                } else if def.is_stove {
                    SerializedObjectKind::Stove
                } else if def.is_light_switch {
                    if let Some(rgb) = def.light_rgb {
                        // shortcut: restrict fixed lamps to verified sheets until tiles expose IsMoveAble.
                        let streetlamp = def.is_streetlight
                            && matches!(
                                name.rsplit_once('_'),
                                Some(("lighting_outdoor_01" | "appliances_com_01", _))
                            );
                        SerializedObjectKind::LightSwitch {
                            light_room: false,
                            room_id: -1,
                            activated: streetlamp, // The client checks night and grid power.
                            bulb_rgb: (!streetlamp).then_some(rgb),
                        }
                    } else {
                        let room_idx =
                            room_index_for_square(header, tiles, sq.local_x, sq.local_y, sq.z);
                        SerializedObjectKind::LightSwitch {
                            light_room: room_idx.is_some(),
                            room_id: room_idx.map_or(-1, |idx| make_room_id(cell, idx)),
                            activated: false,
                            bulb_rgb: None,
                        }
                    }
                } else if let Some(logs) = def.tree_logs {
                    SerializedObjectKind::Tree { logs, erosion }
                } else {
                    SerializedObjectKind::Static
                };

                let slots: Vec<(String, i32)> = def
                    .container_slots()
                    .into_iter()
                    .map(|(ctype, cap)| (ctype.to_owned(), cap))
                    .collect();

                objects.push(SerializedSquareObject {
                    sprite_id: def.sprite_id,
                    sprite_name: def.name.clone(),
                    kind,
                    attachments,
                    containers: slots,
                    is_solid_floor: def.is_solid_floor,
                    is_block_rain: def.is_block_rain,
                    is_diamond_floor: diamond_floor,
                    is_countertop_attach: def.is_countertop_attach,
                    wall_edges: def.wall_edges,
                });
                continue;
            }

            objects.push(SerializedSquareObject {
                sprite_id: fallback_sprite_id(name),
                sprite_name: name.clone(),
                kind: SerializedObjectKind::Static,
                attachments: Vec::new(),
                containers: Vec::new(),
                is_solid_floor: false,
                is_block_rain: false,
                is_diamond_floor: false,
                is_countertop_attach: false,
                wall_edges: 0,
            });
        }

        if objects.is_empty() {
            continue;
        }

        let world_sq = SquareCoord {
            x: world_x,
            y: world_y,
            z: sq.z,
        };
        let obj_count_u16 =
            u16::try_from(objects.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "iso square objects",
                len: objects.len(),
                max: usize::from(u16::MAX),
            })?;
        square_object_counts.insert(world_sq, obj_count_u16);

        if tile_defs.is_some() {
            for (obj_idx, obj) in objects.iter().enumerate() {
                let obj_index = u16::try_from(obj_idx).map_err(|_| FormatError::LimitExceeded {
                    kind: "iso square objects",
                    len: obj_idx,
                    max: usize::from(u16::MAX),
                })?;
                match obj.kind {
                    SerializedObjectKind::Door {
                        north,
                        double_door_index,
                        garage_door_index,
                        ..
                    } => {
                        doors.push(ExtractedDoor {
                            square: world_sq,
                            obj_index,
                            north,
                            sprite_name: obj.sprite_name.clone(),
                            double_door_index,
                            garage_door_index,
                        });
                    }
                    SerializedObjectKind::Window {
                        north,
                        perma_locked,
                        ..
                    } => {
                        windows.push(ExtractedWindow {
                            square: world_sq,
                            obj_index,
                            north,
                            perma_locked,
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::Stove => {
                        stoves.push(ExtractedStove {
                            square: world_sq,
                            obj_index,
                            container_type: obj.containers.first().map(|(c, _)| c.clone()),
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::LightSwitch {
                        light_room,
                        room_id,
                        ..
                    } => {
                        light_switches.push(ExtractedLightSwitch {
                            square: world_sq,
                            obj_index,
                            light_room,
                            room_id,
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::Static | SerializedObjectKind::Tree { .. } => {}
                }
                for (slot_idx, (ctype, _cap)) in obj.containers.iter().enumerate() {
                    let slot_u16 =
                        u16::try_from(slot_idx).map_err(|_| FormatError::LimitExceeded {
                            kind: "object containers",
                            len: slot_idx,
                            max: usize::from(u16::MAX),
                        })?;
                    containers.push(ExtractedContainer {
                        square: world_sq,
                        obj_index,
                        index: slot_u16,
                        container_type: ctype.clone(),
                        sprite_name: obj.sprite_name.clone(),
                    });
                }
            }
        }

        let z_i32 = i32::from(sq.z);
        min_level = min_level.min(z_i32);
        max_level = max_level.max(z_i32);

        if let Some(col) = columns.get_mut(lx).and_then(|row| row.get_mut(ly)) {
            col.insert(sq.z, objects);
        }
    }

    Ok((
        columns,
        min_level,
        max_level,
        ExtractedChunkObjects {
            doors,
            containers,
            windows,
            stoves,
            light_switches,
            square_object_counts,
        },
    ))
}

pub(super) fn encode_iso_chunk_v253(
    coord: ChunkCoord,
    min_level: i32,
    max_level: i32,
    columns: &ChunkColumns,
    extracted: ExtractedChunkObjects,
) -> Result<SynthesizedChunk, FormatError> {
    let mut raw = Vec::with_capacity(2048);

    // 1. Outer 17-byte Build 42.23.0 IsoChunk frame (total_len and crc32 patched after encoding body).
    raw.push(0x00); // flags
    raw.extend_from_slice(&WORLD_VERSION_V253.to_be_bytes());
    raw.extend_from_slice(&0i32.to_be_bytes()); // total_len placeholder [5..9]
    raw.extend_from_slice(&0i64.to_be_bytes()); // crc32 placeholder [9..17]

    // 2. 19-byte IsoChunk WorldVersion 253 header [17..36].
    raw.push(0x00); // blendingDoneFull
    raw.push(0x0F); // blendingModified (N|S|W|E)
    raw.push(0x00); // blendingDonePartial
    raw.extend_from_slice(&[0x01, 0x1F, 0x00, 0x00]); // verified Build 42.23.0 header constants
    raw.extend_from_slice(&max_level.to_be_bytes());
    raw.extend_from_slice(&min_level.to_be_bytes());
    raw.extend_from_slice(&0i32.to_be_bytes()); // floor blood splat count = 0

    // 3. 64 columns in X-major, Y-minor order (matching Build 42.23.0 IsoChunk & LotPack order).
    let mut needs_erosion = false;
    for row in columns {
        for level_map in row {
            let mut z_mask = 0u64;
            let mut highest_rain_blocker: Option<i8> = None;
            for (&z, objs) in level_map {
                if !objs.is_empty() && SquareCoord::is_valid_z(z) {
                    let bit = (i32::from(z) + 32) as u32;
                    z_mask |= 1u64 << bit;
                    if objs.iter().any(|o| o.is_solid_floor || o.is_block_rain) {
                        highest_rain_blocker =
                            Some(highest_rain_blocker.map_or(z, |prev| prev.max(z)));
                    }
                }
            }
            raw.extend_from_slice(&z_mask.to_be_bytes());

            // BTreeMap iterates ascending Z, matching lowest-set-bit to highest-set-bit order.
            for (&z, objs) in level_map {
                if objs.is_empty() || !SquareCoord::is_valid_z(z) {
                    continue;
                }
                // Uninitialized NatureTrees are removed during client-side spawn validation.
                if let Some(tree) = objs.iter().find_map(|o| match o.kind {
                    SerializedObjectKind::Tree { erosion, .. } => erosion,
                    _ => None,
                }) {
                    // shortcut: neutral noise/soil/magic and summer 2 until the server models seasons.
                    raw.extend_from_slice(&[0x05, 0, 0, 0, 0, 0, 2]);
                    match tree.stage {
                        0 => raw.push(2),
                        1..=4 => raw.push(2 | (4 << tree.stage)),
                        stage => raw.extend_from_slice(&[0x82, stage]),
                    }
                    let max_stage = if tree.stage == 4 { 5 } else { tree.stage };
                    raw.extend_from_slice(&[tree.species, max_stage, 0, 0]);
                } else {
                    raw.push(0);
                    if z == 0 && !needs_erosion {
                        needs_erosion = objs.iter().any(|o| {
                            o.sprite_name.starts_with("vegetation_foliage_")
                                || o.sprite_name.starts_with("vegetation_groundcover_01_")
                                || o.sprite_name.starts_with("blends_grassoverlays_01_")
                                || o.sprite_name.starts_with("e_newgrass_1_")
                                || o.sprite_name.starts_with("f_bushes_1_")
                        });
                    }
                }

                // IsoGridSquare BitHeader object count + overlayDone (0x10) + haveRoof (0x20).
                let roof_flag = if highest_rain_blocker.is_some_and(|top| z < top) {
                    ISO_SQUARE_BIT_HAVE_ROOF
                } else {
                    0x00
                };
                match objs.len() {
                    1 => raw.push(ISO_SQUARE_BIT_1_OBJ | roof_flag),
                    2 => raw.push(ISO_SQUARE_BIT_2_OBJ | roof_flag),
                    3 => raw.push(ISO_SQUARE_BIT_3_OBJ | roof_flag),
                    n => {
                        let count_u16 =
                            u16::try_from(n).map_err(|_| FormatError::LimitExceeded {
                                kind: "iso square objects",
                                len: n,
                                max: usize::from(u16::MAX),
                            })?;
                        raw.push(ISO_SQUARE_BIT_N_OBJ | roof_flag);
                        raw.extend_from_slice(&count_u16.to_be_bytes());
                    }
                }

                for obj in objs {
                    write_iso_object_v253(&mut raw, obj)?;
                }

                // IsoGridSquare visibility byte (0x00 in multiplayer).
                raw.push(0x00);
            }
        }
    }

    // Let ErosionMain.initChunk compute soil and start at tick -1 for authored vegetation.
    raw.push(u8::from(!needs_erosion));
    if !needs_erosion {
        raw.extend_from_slice(&0i32.to_be_bytes()); // eTickStamp
        raw.extend_from_slice(&0i32.to_be_bytes()); // epoch
        raw.extend_from_slice(&0.5f32.to_be_bytes()); // moisture
        raw.extend_from_slice(&0.5f32.to_be_bytes()); // minerals
        raw.push(0x00); // soil
    }
    raw.extend_from_slice(&0i16.to_be_bytes()); // generator count = 0
    raw.extend_from_slice(&0i16.to_be_bytes()); // vehicle count = 0
    raw.extend_from_slice(&(-1i32).to_be_bytes()); // lootRespawnHour = -1
    raw.extend_from_slice(&0i16.to_be_bytes()); // spawnedRoom count = 0

    // 5. Patch total_len and IEEE CRC-32 over raw[17..].
    let total_len = i32::try_from(raw.len()).map_err(|_| FormatError::LimitExceeded {
        kind: "synthesized chunk bytes",
        len: raw.len(),
        max: MAX_CHUNK_BIN_BYTES,
    })?;
    if raw.len() > MAX_CHUNK_BIN_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "synthesized chunk bytes",
            len: raw.len(),
            max: MAX_CHUNK_BIN_BYTES,
        });
    }
    let body = raw
        .get(OUTER_HEADER_LEN..)
        .ok_or(FormatError::UnexpectedEof {
            context: "synthesized chunk body",
            needed: OUTER_HEADER_LEN,
            remaining: raw.len(),
        })?;
    let checksum = i64::from(crc32_ieee(body));

    if let Some(len_slot) = raw.get_mut(5..9) {
        for (dst, src) in len_slot.iter_mut().zip(total_len.to_be_bytes()) {
            *dst = src;
        }
    }
    if let Some(crc_slot) = raw.get_mut(9..17) {
        for (dst, src) in crc_slot.iter_mut().zip(checksum.to_be_bytes()) {
            *dst = src;
        }
    }

    let wire_compressed = encode_zlib_stored(&raw);

    Ok(SynthesizedChunk {
        coord,
        raw_iso_chunk: raw,
        wire_compressed,
        checksum,
        doors: extracted.doors,
        containers: extracted.containers,
        windows: extracted.windows,
        stoves: extracted.stoves,
        light_switches: extracted.light_switches,
        square_object_counts: extracted.square_object_counts,
    })
}

fn write_iso_object_v253(
    raw: &mut Vec<u8>,
    obj: &SerializedSquareObject,
) -> Result<(), FormatError> {
    let (obj_flags, class_id) = match obj.kind {
        SerializedObjectKind::Static => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_OBJECT),
        SerializedObjectKind::Door { .. } => (ISO_OBJ_FLAG_SPECIAL, ISO_CLASS_DOOR),
        SerializedObjectKind::Window { .. } => (ISO_OBJ_FLAG_SPECIAL, ISO_CLASS_WINDOW),
        SerializedObjectKind::Stove => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_STOVE),
        SerializedObjectKind::LightSwitch { .. } => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_LIGHT_SWITCH),
        SerializedObjectKind::Tree { .. } => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_TREE),
    };

    raw.push(obj_flags);
    raw.push(0x01); // serialize = true
    raw.push(class_id);
    raw.extend_from_slice(&obj.sprite_id.to_be_bytes());

    let mut bit_header = match obj.attachments.len() {
        0 => 0x00,
        1 => OBJ_BH_ATTACHED_SINGLE,
        _ => OBJ_BH_ATTACHED_LIST,
    };
    if matches!(obj.kind, SerializedObjectKind::Door { .. }) {
        bit_header |= OBJ_BH_OUTLINE;
    }
    let tree_name = match obj.kind {
        SerializedObjectKind::Tree {
            erosion: Some(tree),
            ..
        } => {
            bit_header |= 0x14; // name and doNotSync
            Some(tree.name)
        }
        _ => None,
    };
    if !obj.containers.is_empty() {
        bit_header |= OBJ_BH_OUTLINE | OBJ_BH_EXTENDED;
    }
    raw.push(bit_header);

    if obj.attachments.len() > 1 {
        let att_count =
            u8::try_from(obj.attachments.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "attached anim sprites",
                len: obj.attachments.len(),
                max: usize::from(u8::MAX),
            })?;
        raw.push(att_count);
    }
    for &att_sprite in &obj.attachments {
        raw.extend_from_slice(&att_sprite.to_be_bytes());
        raw.push(ATTACH_COPY_TARGET_ALPHA);
    }

    if let Some(name) = tree_name {
        raw.push(0x08); // literal object name: no object IDs in the bootstrap dictionary
        raw.extend_from_slice(&(name.len() as u16).to_be_bytes());
        raw.extend_from_slice(name.as_bytes());
    }

    if !obj.containers.is_empty() {
        let cont_count =
            u8::try_from(obj.containers.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "object containers",
                len: obj.containers.len(),
                max: usize::from(u8::MAX),
            })?;
        raw.extend_from_slice(&OBJ_EXT_CONTAINERS.to_be_bytes());
        raw.push(cont_count);
        for (ctype, capacity) in &obj.containers {
            let name_len = u16::try_from(ctype.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "container type UTF-8 bytes",
                len: ctype.len(),
                max: usize::from(u16::MAX),
            })?;
            raw.extend_from_slice(&name_len.to_be_bytes());
            raw.extend_from_slice(ctype.as_bytes());
            raw.push(0x00); // explored = false
            raw.extend_from_slice(&0u16.to_be_bytes()); // compressed item group count = 0
            raw.push(0x00); // hasBeenLooted = false
            raw.extend_from_slice(&capacity.to_be_bytes());
        }
    }

    match obj.kind {
        SerializedObjectKind::Static => {}
        SerializedObjectKind::Door {
            north,
            locked,
            health,
            closed_sprite,
            open_sprite,
            ..
        } => {
            raw.push(0x00); // open = false
            raw.push(u8::from(locked));
            raw.push(u8::from(north));
            raw.extend_from_slice(&health.to_be_bytes());
            raw.extend_from_slice(&health.to_be_bytes()); // maxHealth
            raw.extend_from_slice(&closed_sprite.to_be_bytes());
            raw.extend_from_slice(&open_sprite.to_be_bytes());
            raw.extend_from_slice(&(-1i32).to_be_bytes()); // keyId = -1
            raw.push(0x00); // lockedByKey = false
            raw.push(0x00); // hasCurtain = false
        }
        SerializedObjectKind::Window {
            north,
            perma_locked,
            open_sprite,
            closed_sprite,
            smashed_sprite,
            glass_removed_sprite,
        } => {
            raw.push(0x00); // open = false
            raw.push(u8::from(north));
            raw.extend_from_slice(&WINDOW_DEFAULT_HEALTH.to_be_bytes());
            raw.push(0x00); // locked = false
            raw.push(u8::from(perma_locked));
            raw.push(0x00); // destroyed = false
            raw.push(0x00); // glassRemoved = false
            for sprite in [
                open_sprite,
                closed_sprite,
                smashed_sprite,
                glass_removed_sprite,
            ] {
                raw.push(0x01); // sprite present
                raw.extend_from_slice(&sprite.to_be_bytes());
            }
            raw.extend_from_slice(&WINDOW_DEFAULT_HEALTH.to_be_bytes()); // maxHealth
        }
        SerializedObjectKind::Stove => {
            // Exact 11-byte Build 42.23.0 IsoStove tail:
            // activated(0), secondsTimer(0), maxTemperature(0.0), firstTurnOn(0), broken(0).
            raw.push(0x00);
            raw.extend_from_slice(&0i32.to_be_bytes());
            raw.extend_from_slice(&0.0f32.to_be_bytes());
            raw.push(0x00);
            raw.push(0x00);
        }
        SerializedObjectKind::LightSwitch {
            light_room,
            room_id,
            activated,
            bulb_rgb,
        } => {
            // Exact Build 42.23.0 IsoLightSwitch tail (03-world-chunks-objects.md §3):
            // B lightRoom, i64 roomId, B activated, B canBeModified, [optional bulb/battery/RGB],
            // always i64 lastMinuteStamp, i32 bulbBurnMinutes.
            raw.push(u8::from(light_room));
            raw.extend_from_slice(&room_id.to_be_bytes());
            raw.push(u8::from(activated));
            raw.push(u8::from(bulb_rgb.is_some())); // canBeModified
            if let Some(rgb) = bulb_rgb {
                raw.push(0x00); // useBattery = false
                raw.push(0x00); // hasBattery = false
                raw.push(0x01); // hasBulb = true
                const DEFAULT_BULB: &[u8] = b"Base.LightBulb";
                raw.extend_from_slice(&(DEFAULT_BULB.len() as u16).to_be_bytes());
                raw.extend_from_slice(DEFAULT_BULB);
                raw.extend_from_slice(&0.0f32.to_be_bytes()); // power
                raw.extend_from_slice(&0.00025f32.to_be_bytes()); // delta
                for ch in rgb {
                    raw.extend_from_slice(&(f32::from(ch) / 255.0).to_be_bytes());
                }
            }
            raw.extend_from_slice(&(-1i64).to_be_bytes()); // lastMinuteStamp
            raw.extend_from_slice(&(-1i32).to_be_bytes()); // bulbBurnMinutes
        }
        SerializedObjectKind::Tree { logs, .. } => {
            raw.push(logs);
            raw.push(logs.saturating_sub(1).saturating_mul(8).max(4));
        }
    }

    Ok(())
}
