//! Bounded `WorldVersion 253` (`IsoChunk`) sub-record verifiers for [`crate::chunk::verify_iso_chunk_42_23`].

use crate::binary::{
    read_i16_be, read_i32_be, read_i64_be, read_u8, read_u16_be, read_u64_be, skip_exact,
    skip_string_utf,
};
use crate::error::FormatError;

#[derive(Debug, Default)]
pub(crate) struct VerifiedObjectCounts {
    pub(crate) door_count: usize,
    pub(crate) window_count: usize,
    pub(crate) stove_count: usize,
    pub(crate) light_switch_count: usize,
    pub(crate) container_count: usize,
    pub(crate) tree_count: usize,
}

pub(crate) const MAX_FLOOR_BLOOD_SPLATS: usize = 1_000;
const FLOOR_BLOOD_SPLAT_BYTES: usize = 9;
const PARTIAL_COORD_BYTES: usize = 12;
const GENERATOR_RECORD_BYTES: usize = 9;
const MAX_GENERATORS_PER_CHUNK: usize = 4_096;
const MAX_SPAWNED_ROOMS_PER_CHUNK: usize = 32_767;
const MAX_KAHLUA_DEPTH: usize = 256;
const MAX_KAHLUA_TOTAL_PAIRS: usize = 100_000;
const MAX_WALL_SPLATS: usize = 32;
const MAX_RAGDOLL_BONES: usize = 256;
const MAX_DEVICE_PRESETS: usize = 4_096;
const MAX_TROUGH_FEEDS: usize = 4_096;
const MAX_ITEM_MULTIPLICITY: usize = 65_536;

const ISO_CLASS_OBJECT: u8 = 0;
const ISO_CLASS_WORLD_ITEM: u8 = 6;
const ISO_CLASS_JUKEBOX: u8 = 7;
const ISO_CLASS_CURTAIN: u8 = 8;
const ISO_CLASS_RADIO: u8 = 9;
const ISO_CLASS_TELEVISION: u8 = 10;
const ISO_CLASS_DEAD_BODY: u8 = 11;
const ISO_CLASS_BARBECUE: u8 = 12;
const ISO_CLASS_CLOTHING_DRYER: u8 = 13;
const ISO_CLASS_CLOTHING_WASHER: u8 = 14;
const ISO_CLASS_FIREPLACE: u8 = 15;
const ISO_CLASS_STOVE: u8 = 16;
const ISO_CLASS_DOOR: u8 = 17;
const ISO_CLASS_THUMPABLE: u8 = 18;
const ISO_CLASS_BROKEN_GLASS: u8 = 20;
const ISO_CLASS_COMPOST: u8 = 23;
const ISO_CLASS_MANNEQUIN: u8 = 24;
const ISO_CLASS_WINDOW: u8 = 26;
const ISO_CLASS_BARRICADE: u8 = 27;
const ISO_CLASS_TREE: u8 = 28;
const ISO_CLASS_LIGHT_SWITCH: u8 = 29;
const ISO_CLASS_FIRE: u8 = 32;
const ISO_CLASS_COMBO_WASHER_DRYER: u8 = 34;
const ISO_CLASS_STACKED_WASHER_DRYER: u8 = 35;
const ISO_CLASS_FEEDING_TROUGH: u8 = 37;
const ISO_CLASS_HUTCH: u8 = 38;
const ISO_CLASS_BUTCHER_HOOK: u8 = 40;
const ISO_CLASS_WINDOW_FRAME: u8 = 41;

const OBJ_BH_ATTACHED_LIST: u8 = 0x01;
const OBJ_BH_ATTACHED_SINGLE_BIT: u8 = 0x02;
const OBJ_BH_NAME_FLAGS: u8 = 0x04;
const OBJ_BH_CUSTOM_RGB: u8 = 0x08;
const OBJ_BH_EXTENDED: u8 = 0x40;
const OBJ_BH_UNUSED: u8 = 0x80;

const ATTACH_OFFSETS_AND_TINT: u8 = 0x02;
const ATTACH_HAS_ALPHA_F32: u8 = 0x10;
const ATTACH_KNOWN_MASK: u8 = 0x1E;

const OBJ_EXT_WALL_SPLATS: u16 = 0x0001;
const OBJ_EXT_CONTAINERS: u16 = 0x0002;
const OBJ_EXT_MOD_DATA: u16 = 0x0004;
const OBJ_EXT_KEY_ID: u16 = 0x0010;
const OBJ_EXT_SHEET_ROPE: u16 = 0x0040;
const OBJ_EXT_RENDER_OFFSET: u16 = 0x0080;
const OBJ_EXT_OVERLAY_SPRITE: u16 = 0x0100;
const OBJ_EXT_OVERLAY_LITERAL: u16 = 0x0200;
const OBJ_EXT_OVERLAY_RGBA: u16 = 0x0400;
const OBJ_EXT_GAME_ENTITY: u16 = 0x1000;
const OBJ_EXT_SPRITE_MODEL: u16 = 0x2000;
const OBJ_EXT_UNUSED: u16 = 0x8000;

pub(crate) fn verify_chunk_header_v253(
    raw: &[u8],
    cursor: &mut usize,
) -> Result<(i32, i32), FormatError> {
    let blend_full = read_u8(raw, cursor, "iso chunk blendingDoneFull")?;
    let blend_modified = read_u8(raw, cursor, "iso chunk blendingModified")?;
    let blend_partial = read_u8(raw, cursor, "iso chunk blendingDonePartial")?;
    if blend_full > 1 || blend_partial > 1 {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!("invalid blending booleans full={blend_full} partial={blend_partial}"),
        });
    }
    if blend_partial != 0 && (blend_modified & 0x0F) != 0x0F {
        skip_exact(raw, cursor, 4, "iso chunk partial blending depths")?;
    }

    let att_full = read_u8(raw, cursor, "iso chunk attachmentsDoneFull")?;
    let _att_state = read_u8(raw, cursor, "iso chunk attachmentsState")?;
    if att_full > 1 {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!("invalid attachmentsDoneFull boolean {att_full}"),
        });
    }
    let partial_count_raw = read_i16_be(raw, cursor, "iso chunk partial attachment count")?;
    let partial_count =
        usize::try_from(partial_count_raw).map_err(|_| FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!("negative partial attachment count {partial_count_raw}"),
        })?;
    let partial_bytes =
        partial_count
            .checked_mul(PARTIAL_COORD_BYTES)
            .ok_or(FormatError::LimitExceeded {
                kind: "iso chunk partial coordinates",
                len: usize::MAX,
                max: raw.len(),
            })?;
    skip_exact(raw, cursor, partial_bytes, "iso chunk partial coordinates")?;

    let max_level = read_i32_be(raw, cursor, "iso chunk max_level")?;
    let min_level = read_i32_be(raw, cursor, "iso chunk min_level")?;
    if !(-32..=31).contains(&min_level) || !(-32..=31).contains(&max_level) || min_level > max_level
    {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "invalid vertical bounds min_level={min_level}, max_level={max_level}"
            ),
        });
    }

    let splat_count_raw = read_i32_be(raw, cursor, "iso chunk floor blood splat count")?;
    let splat_count = usize::try_from(splat_count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk",
        message: format!("negative floor blood splat count {splat_count_raw}"),
    })?;
    if splat_count > MAX_FLOOR_BLOOD_SPLATS {
        return Err(FormatError::LimitExceeded {
            kind: "iso chunk floor blood splats",
            len: splat_count,
            max: MAX_FLOOR_BLOOD_SPLATS,
        });
    }
    let splat_bytes =
        splat_count
            .checked_mul(FLOOR_BLOOD_SPLAT_BYTES)
            .ok_or(FormatError::LimitExceeded {
                kind: "iso chunk floor blood splats",
                len: usize::MAX,
                max: MAX_FLOOR_BLOOD_SPLATS * FLOOR_BLOOD_SPLAT_BYTES,
            })?;
    skip_exact(raw, cursor, splat_bytes, "iso chunk floor blood splats")?;

    Ok((min_level, max_level))
}

pub(crate) fn verify_square_erosion(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let ef = read_u8(raw, cursor, "square erosion flags")?;
    if ef == 0x00 {
        return Ok(());
    }
    if (ef & 0x01) == 0 {
        return Err(FormatError::InvalidLayout {
            context: "square erosion",
            message: format!("unsupported erosion flags 0x{ef:02x}"),
        });
    }
    // noiseMain + soil + magicNum (3 compact bytes)
    skip_exact(raw, cursor, 3, "square erosion base")?;
    let region_count = match ef & !0x03 {
        0x00 => 0usize,
        0x04 => 1,
        0x08 => 2,
        0x10 => 3,
        0x20 => 4,
        0x40 => usize::from(read_u8(raw, cursor, "square erosion extra count")?),
        other => {
            return Err(FormatError::InvalidLayout {
                context: "square erosion",
                message: format!("unsupported erosion region mask 0x{other:02x}"),
            });
        }
    };
    for _ in 0..region_count {
        let region_id = read_u8(raw, cursor, "erosion region_id")?;
        let cat_id = read_u8(raw, cursor, "erosion category_id")?;
        let _display_season = read_u8(raw, cursor, "erosion display_season")?;
        let cat_flags = read_u8(raw, cursor, "erosion category flags")?;
        if (cat_flags & 0x80) != 0 {
            let _extra_stage = read_u8(raw, cursor, "erosion escaped stage")?;
        }
        match (region_id, cat_id) {
            // NatureTrees / NatureBush: i8 gameObj, i8 maxStage, i16 spawnTime
            (0, 0 | 1) => skip_exact(raw, cursor, 4, "erosion tree/bush tail")?,
            // NaturePlants: i8 gameObj, i16 spawnTime
            (0, 2) => skip_exact(raw, cursor, 3, "erosion plants tail")?,
            // NatureGeneric: Trees tail (4) + B notGrass (1)
            (0, 3) => skip_exact(raw, cursor, 5, "erosion generic tail")?,
            // StreetCracks: Trees tail (4) + i32 curId (4) + B hasGrass (1)
            (1, 0) => skip_exact(raw, cursor, 9, "erosion street cracks tail")?,
            // WallVines: Trees tail (4) + i32 curId (4) + B top? (i8 gameObj, i16 spawnTime, i32 curId)
            (2, 0) => {
                skip_exact(raw, cursor, 8, "erosion wall vines base")?;
                let has_top = read_u8(raw, cursor, "erosion wall vines top")?;
                if has_top != 0 {
                    skip_exact(raw, cursor, 7, "erosion wall vines top tail")?;
                }
            }
            // WallCracks: (i8 gameObj, i16 spawnTime, i32 curId, f32 alpha) + B top? repeat 11 bytes
            (2, 1) => {
                skip_exact(raw, cursor, 11, "erosion wall cracks base")?;
                let has_top = read_u8(raw, cursor, "erosion wall cracks top")?;
                if has_top != 0 {
                    skip_exact(raw, cursor, 11, "erosion wall cracks top tail")?;
                }
            }
            // Flowerbed: i8 gameObj
            (3, 0) => skip_exact(raw, cursor, 1, "erosion flowerbed tail")?,
            _ => {
                return Err(FormatError::InvalidLayout {
                    context: "square erosion",
                    message: format!("unsupported erosion category ({region_id}, {cat_id})"),
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_iso_object_v253(
    raw: &[u8],
    cursor: &mut usize,
    stats: &mut VerifiedObjectCounts,
) -> Result<(), FormatError> {
    let _membership = read_u8(raw, cursor, "object membership flags")?;
    let serialize = read_u8(raw, cursor, "object serialize flag")?;
    if serialize == 0x00 {
        return Ok(());
    }
    if serialize != 0x01 {
        return Err(FormatError::InvalidLayout {
            context: "iso object",
            message: format!("expected serialize 0x00 or 0x01, got 0x{serialize:02x}"),
        });
    }
    let class_id = read_u8(raw, cursor, "object class_id")?;

    // Classes without the ordinary IsoObject header `O`.
    if class_id == ISO_CLASS_WORLD_ITEM {
        skip_exact(raw, cursor, 20, "WorldInventoryItem offsets")?;
        skip_sized_item(raw, cursor, "WorldInventoryItem item")?;
        skip_exact(raw, cursor, 8, "WorldInventoryItem dropTime")?;
        let wmask = read_u8(raw, cursor, "WorldInventoryItem mask")?;
        if (wmask & 0x02) != 0 {
            verify_game_entity_components(raw, cursor)?;
        }
        return Ok(());
    }
    if class_id == ISO_CLASS_BARRICADE {
        let _dir = read_u8(raw, cursor, "IsoBarricade direction")?;
        let plank_count = usize::from(read_u8(raw, cursor, "IsoBarricade plank count")?);
        let tail_len = plank_count
            .checked_mul(2)
            .and_then(|n| n.checked_add(4))
            .ok_or(FormatError::InvalidLayout {
                context: "IsoBarricade",
                message: "plank health byte length overflow".to_owned(),
            })?;
        skip_exact(raw, cursor, tail_len, "IsoBarricade healths")?;
        return Ok(());
    }

    let _sprite_id = read_i32_be(raw, cursor, "object sprite_id")?;
    let obh = read_u8(raw, cursor, "object bit_header")?;
    if (obh & OBJ_BH_UNUSED) != 0 {
        return Err(FormatError::InvalidLayout {
            context: "iso object",
            message: format!("unsupported object bit_header 0x{obh:02x}"),
        });
    }

    if (obh & OBJ_BH_ATTACHED_LIST) != 0 {
        let count = if (obh & OBJ_BH_ATTACHED_SINGLE_BIT) != 0 {
            1usize
        } else {
            usize::from(read_u8(raw, cursor, "attached anim sprite count")?)
        };
        for _ in 0..count {
            let _att_sprite = read_i32_be(raw, cursor, "attached sprite_id")?;
            let att_flags = read_u8(raw, cursor, "attached sprite flags")?;
            if (att_flags & !ATTACH_KNOWN_MASK) != 0 {
                return Err(FormatError::InvalidLayout {
                    context: "attached sprite",
                    message: format!("unsupported attached sprite flags 0x{att_flags:02x}"),
                });
            }
            if (att_flags & ATTACH_OFFSETS_AND_TINT) != 0 {
                // 3 f32 offsets (12) + 3 compact tint bytes (3)
                skip_exact(raw, cursor, 15, "attached sprite offsets and tint")?;
            }
            if (att_flags & ATTACH_HAS_ALPHA_F32) != 0 {
                skip_exact(raw, cursor, 4, "attached sprite alpha f32")?;
            }
        }
    }

    if (obh & OBJ_BH_NAME_FLAGS) != 0 {
        let nbh = read_u8(raw, cursor, "object name flags bitheader")?;
        if (nbh & !0x3E) != 0 {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported name flags bitheader 0x{nbh:02x}"),
            });
        }
        if (nbh & 0x04) != 0 {
            skip_exact(raw, cursor, 1, "object dictionary name id")?;
        }
        if (nbh & 0x08) != 0 {
            skip_string_utf(raw, cursor, "object literal name")?;
        }
        if (nbh & 0x10) != 0 {
            skip_exact(raw, cursor, 4, "object sprite dictionary id")?;
        }
        if (nbh & 0x20) != 0 {
            skip_string_utf(raw, cursor, "object literal sprite name")?;
        }
    }

    if (obh & OBJ_BH_CUSTOM_RGB) != 0 {
        skip_exact(raw, cursor, 3, "object custom compact RGB")?;
    }

    if (obh & OBJ_BH_EXTENDED) != 0 {
        let ext = read_u16_be(raw, cursor, "object extended bitheader")?;
        if (ext & OBJ_EXT_UNUSED) != 0 {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported extended bitheader 0x{ext:04x}"),
            });
        }
        if (ext & OBJ_EXT_WALL_SPLATS) != 0 {
            let count = usize::from(read_u8(raw, cursor, "wall splat count")?);
            if count > MAX_WALL_SPLATS {
                return Err(FormatError::LimitExceeded {
                    kind: "object wall splats",
                    len: count,
                    max: MAX_WALL_SPLATS,
                });
            }
            skip_exact(raw, cursor, count * 8, "object wall splats")?;
        }
        if (ext & OBJ_EXT_CONTAINERS) != 0 {
            let cont_count = usize::from(read_u8(raw, cursor, "container count")?);
            for _ in 0..cont_count {
                verify_item_container_v253(raw, cursor)?;
                stats.container_count += 1;
            }
        }
        if (ext & OBJ_EXT_MOD_DATA) != 0 {
            verify_kahlua_table_v253(raw, cursor)?;
        }
        if (ext & OBJ_EXT_KEY_ID) != 0 {
            let _key_id = read_i32_be(raw, cursor, "object key_id")?;
        }
        if (ext & OBJ_EXT_SHEET_ROPE) != 0 {
            skip_exact(raw, cursor, 4, "object sheetRope health")?;
        }
        if (ext & OBJ_EXT_RENDER_OFFSET) != 0 {
            skip_exact(raw, cursor, 4, "object renderYOffset f32")?;
        }
        if (ext & OBJ_EXT_OVERLAY_SPRITE) != 0 {
            if (ext & OBJ_EXT_OVERLAY_LITERAL) != 0 {
                skip_string_utf(raw, cursor, "object overlay sprite literal")?;
            } else {
                let _overlay_id = read_i32_be(raw, cursor, "object overlay sprite id")?;
            }
            if (ext & OBJ_EXT_OVERLAY_RGBA) != 0 {
                skip_exact(raw, cursor, 4, "object overlay compact RGBA")?;
            }
        }
        if (ext & OBJ_EXT_GAME_ENTITY) != 0 {
            verify_game_entity_components(raw, cursor)?;
        }
        if (ext & OBJ_EXT_SPRITE_MODEL) != 0 {
            skip_string_utf(raw, cursor, "object spriteModelName")?;
        }
    }

    match class_id {
        ISO_CLASS_OBJECT | ISO_CLASS_JUKEBOX | ISO_CLASS_BROKEN_GLASS | ISO_CLASS_BUTCHER_HOOK => {}
        ISO_CLASS_CURTAIN => skip_exact(raw, cursor, 14, "IsoCurtain payload")?,
        ISO_CLASS_RADIO | ISO_CLASS_TELEVISION => {
            let has_device = read_u8(raw, cursor, "IsoWaveSignal hasDevice")?;
            if has_device != 0 {
                verify_device_data_v253(raw, cursor)?;
            }
        }
        ISO_CLASS_BARBECUE => {
            skip_exact(raw, cursor, 14, "IsoBarbecue core payload")?;
            for _ in 0..2 {
                let present = read_u8(raw, cursor, "IsoBarbecue sprite present")?;
                if present != 0 {
                    let _sid = read_i32_be(raw, cursor, "IsoBarbecue sprite_id")?;
                }
            }
        }
        ISO_CLASS_CLOTHING_DRYER => skip_exact(raw, cursor, 1, "IsoClothingDryer payload")?,
        ISO_CLASS_CLOTHING_WASHER => skip_exact(raw, cursor, 5, "IsoClothingWasher payload")?,
        ISO_CLASS_FIREPLACE => skip_exact(raw, cursor, 13, "IsoFireplace payload")?,
        ISO_CLASS_STOVE => {
            stats.stove_count += 1;
            let activated = read_u8(raw, cursor, "IsoStove activated")?;
            let _seconds_timer = read_i32_be(raw, cursor, "IsoStove secondsTimer")?;
            let _max_temp = read_i32_be(raw, cursor, "IsoStove maxTemperature")?;
            let first_turn_on = read_u8(raw, cursor, "IsoStove firstTurnOn")?;
            let broken = read_u8(raw, cursor, "IsoStove broken")?;
            if activated > 1 || first_turn_on > 1 || broken > 1 {
                return Err(FormatError::InvalidLayout {
                    context: "IsoStove",
                    message: format!(
                        "invalid stove flags activated={activated} firstTurnOn={first_turn_on} broken={broken}"
                    ),
                });
            }
        }
        ISO_CLASS_DOOR => {
            stats.door_count += 1;
            skip_exact(raw, cursor, 25, "IsoDoor payload")?;
        }
        ISO_CLASS_THUMPABLE => verify_thumpable_v253(raw, cursor)?,
        ISO_CLASS_COMPOST => skip_exact(raw, cursor, 16, "IsoCompost payload")?,
        ISO_CLASS_MANNEQUIN => verify_mannequin_v253(raw, cursor)?,
        ISO_CLASS_WINDOW => {
            stats.window_count += 1;
            skip_exact(raw, cursor, 10, "IsoWindow core payload")?;
            for _ in 0..4 {
                let present = read_u8(raw, cursor, "IsoWindow sprite present")?;
                if present != 0 {
                    let _sid = read_i32_be(raw, cursor, "IsoWindow sprite_id")?;
                }
            }
            let _max_health = read_i32_be(raw, cursor, "IsoWindow maxHealth")?;
        }
        ISO_CLASS_TREE => {
            stats.tree_count += 1;
            skip_exact(raw, cursor, 2, "IsoTree payload")?;
        }
        ISO_CLASS_LIGHT_SWITCH => {
            stats.light_switch_count += 1;
            let light_room = read_u8(raw, cursor, "IsoLightSwitch lightRoom")?;
            let _room_id = read_i64_be(raw, cursor, "IsoLightSwitch roomId")?;
            let activated = read_u8(raw, cursor, "IsoLightSwitch activated")?;
            let can_mod = read_u8(raw, cursor, "IsoLightSwitch canBeModified")?;
            if light_room > 1 || activated > 1 || can_mod > 1 {
                return Err(FormatError::InvalidLayout {
                    context: "IsoLightSwitch",
                    message: format!(
                        "invalid lightswitch flags lightRoom={light_room} activated={activated} canBeModified={can_mod}"
                    ),
                });
            }
            if can_mod != 0 {
                let use_battery = read_u8(raw, cursor, "IsoLightSwitch useBattery")?;
                let has_battery = read_u8(raw, cursor, "IsoLightSwitch hasBattery")?;
                let has_bulb = read_u8(raw, cursor, "IsoLightSwitch hasBulb")?;
                if use_battery > 1 || has_battery > 1 || has_bulb > 1 {
                    return Err(FormatError::InvalidLayout {
                        context: "IsoLightSwitch",
                        message: format!(
                            "invalid lightswitch modifiable flags useBattery={use_battery} hasBattery={has_battery} hasBulb={has_bulb}"
                        ),
                    });
                }
                if has_bulb != 0 {
                    skip_string_utf(raw, cursor, "IsoLightSwitch bulbItem")?;
                }
                skip_exact(raw, cursor, 20, "IsoLightSwitch power/delta/rgb")?;
            }
            let _last_minute = read_i64_be(raw, cursor, "IsoLightSwitch lastMinuteStamp")?;
            let _burn_minutes = read_i32_be(raw, cursor, "IsoLightSwitch bulbBurnMinutes")?;
        }
        ISO_CLASS_FIRE => skip_exact(raw, cursor, 47, "IsoFire payload")?,
        ISO_CLASS_COMBO_WASHER_DRYER => {
            skip_exact(raw, cursor, 7, "IsoCombinationWasherDryer payload")?;
        }
        ISO_CLASS_STACKED_WASHER_DRYER => {
            skip_exact(raw, cursor, 6, "IsoStackedWasherDryer payload")?;
        }
        ISO_CLASS_FEEDING_TROUGH => verify_feeding_trough_v253(raw, cursor)?,
        ISO_CLASS_HUTCH => verify_hutch_v253(raw, cursor)?,
        ISO_CLASS_WINDOW_FRAME => {
            let _north = read_u8(raw, cursor, "IsoWindowFrame north")?;
        }
        other => {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported object class_id 0x{other:02x}"),
            });
        }
    }

    Ok(())
}

pub(crate) fn verify_square_secondary_v253(
    raw: &[u8],
    cursor: &mut usize,
) -> Result<(), FormatError> {
    let ext2 = read_u8(raw, cursor, "square secondary bitheader")?;
    if (ext2 & !0x1F) != 0 {
        return Err(FormatError::InvalidLayout {
            context: "iso square",
            message: format!("unsupported secondary square bitheader 0x{ext2:02x}"),
        });
    }
    if (ext2 & 0x01) != 0 {
        let body_count_raw = read_i16_be(raw, cursor, "square dead body count")?;
        let body_count =
            usize::try_from(body_count_raw).map_err(|_| FormatError::InvalidLayout {
                context: "iso square",
                message: format!("negative dead body count {body_count_raw}"),
            })?;
        for _ in 0..body_count {
            verify_dead_body_v253(raw, cursor)?;
        }
    }
    if (ext2 & 0x02) != 0 {
        verify_kahlua_table_v253(raw, cursor)?;
    }
    if (ext2 & 0x08) != 0 {
        skip_exact(raw, cursor, 12, "square trap position")?;
    }
    Ok(())
}

pub(crate) fn verify_chunk_footer_v253(
    raw: &[u8],
    cursor: &mut usize,
) -> Result<usize, FormatError> {
    let trailer_start = *cursor;
    let erosion_init = read_u8(raw, cursor, "chunk trailer erosion_init")?;
    match erosion_init {
        // eTickStamp(4) + epoch(4) + moisture(4) + minerals(4) + soil(1) = 17 bytes
        0x01 => skip_exact(raw, cursor, 17, "chunk trailer erosion data")?,
        0x00 => {}
        other => {
            return Err(FormatError::InvalidLayout {
                context: "iso chunk trailer",
                message: format!("invalid erosion_init byte 0x{other:02x}"),
            });
        }
    }

    let gen_count_raw = read_i16_be(raw, cursor, "chunk trailer generator count")?;
    let gen_count = usize::try_from(gen_count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk trailer",
        message: format!("negative generator count {gen_count_raw}"),
    })?;
    if gen_count > MAX_GENERATORS_PER_CHUNK {
        return Err(FormatError::LimitExceeded {
            kind: "iso chunk generators",
            len: gen_count,
            max: MAX_GENERATORS_PER_CHUNK,
        });
    }
    skip_exact(
        raw,
        cursor,
        gen_count * GENERATOR_RECORD_BYTES,
        "chunk trailer generator coords",
    )?;

    let vehicle_count = read_i16_be(raw, cursor, "chunk trailer vehicle count")?;
    if vehicle_count != 0 {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk trailer",
            message: format!("unsupported non-zero chunk trailer vehicle count {vehicle_count}"),
        });
    }

    let _loot_respawn_hour = read_i32_be(raw, cursor, "chunk trailer lootRespawnHour")?;
    let room_count_raw = read_i16_be(raw, cursor, "chunk trailer spawnedRoom count")?;
    let room_count = usize::try_from(room_count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk trailer",
        message: format!("negative spawnedRoom count {room_count_raw}"),
    })?;
    if room_count > MAX_SPAWNED_ROOMS_PER_CHUNK {
        return Err(FormatError::LimitExceeded {
            kind: "iso chunk spawned rooms",
            len: room_count,
            max: MAX_SPAWNED_ROOMS_PER_CHUNK,
        });
    }
    skip_exact(raw, cursor, room_count * 8, "chunk trailer spawned rooms")?;

    if *cursor != raw.len() {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk trailer",
            message: format!(
                "trailing {} unconsumed bytes after chunk footer",
                raw.len().saturating_sub(*cursor)
            ),
        });
    }
    Ok(raw.len().saturating_sub(trailer_start))
}

fn verify_game_entity_components(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let comp_count = usize::from(read_u8(raw, cursor, "game entity component count")?);
    for _ in 0..comp_count {
        let comp_len_raw = read_i32_be(raw, cursor, "game entity component len")?;
        let comp_len = usize::try_from(comp_len_raw).map_err(|_| FormatError::InvalidLayout {
            context: "game entity",
            message: format!("negative component length {comp_len_raw}"),
        })?;
        if comp_len < 2 {
            return Err(FormatError::InvalidLayout {
                context: "game entity",
                message: format!("component length {comp_len} smaller than 2-byte type id"),
            });
        }
        skip_exact(raw, cursor, comp_len, "game entity component payload")?;
    }
    Ok(())
}

fn skip_sized_item(
    raw: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let len_raw = read_i32_be(raw, cursor, context)?;
    let len = usize::try_from(len_raw).map_err(|_| FormatError::InvalidLayout {
        context,
        message: format!("negative sized item payload len {len_raw}"),
    })?;
    skip_exact(raw, cursor, len, context)
}

fn verify_item_container_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    skip_string_utf(raw, cursor, "ItemContainer type")?;
    let explored = read_u8(raw, cursor, "ItemContainer explored")?;
    if explored > 1 {
        return Err(FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("invalid explored bool 0x{explored:02x}"),
        });
    }
    let group_count = usize::from(read_u16_be(raw, cursor, "ItemContainer group_count")?);
    let mut total_items = 0usize;
    for _ in 0..group_count {
        let instances_raw = read_i32_be(raw, cursor, "ItemContainer group instances")?;
        let instances = usize::try_from(instances_raw).map_err(|_| FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("negative item group instance count {instances_raw}"),
        })?;
        if instances == 0 {
            return Err(FormatError::InvalidLayout {
                context: "ItemContainer",
                message: "zero item group multiplicity".to_owned(),
            });
        }
        total_items = total_items
            .checked_add(instances)
            .ok_or(FormatError::LimitExceeded {
                kind: "ItemContainer total items",
                len: usize::MAX,
                max: MAX_ITEM_MULTIPLICITY,
            })?;
        if total_items > MAX_ITEM_MULTIPLICITY {
            return Err(FormatError::LimitExceeded {
                kind: "ItemContainer total items",
                len: total_items,
                max: MAX_ITEM_MULTIPLICITY,
            });
        }
        skip_sized_item(raw, cursor, "ItemContainer item payload")?;
        if instances > 1 {
            let extra_ids =
                instances
                    .saturating_sub(1)
                    .checked_mul(4)
                    .ok_or(FormatError::LimitExceeded {
                        kind: "ItemContainer extra instance IDs",
                        len: usize::MAX,
                        max: raw.len(),
                    })?;
            skip_exact(raw, cursor, extra_ids, "ItemContainer extra instance IDs")?;
        }
    }
    let has_been_looted = read_u8(raw, cursor, "ItemContainer hasBeenLooted")?;
    if has_been_looted > 1 {
        return Err(FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("invalid hasBeenLooted bool 0x{has_been_looted:02x}"),
        });
    }
    let _capacity = read_i32_be(raw, cursor, "ItemContainer capacity")?;
    Ok(())
}

fn verify_kahlua_table_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let mut total_pairs = 0usize;
    verify_kahlua_table_inner(raw, cursor, 0, &mut total_pairs)
}

fn verify_kahlua_table_inner(
    raw: &[u8],
    cursor: &mut usize,
    depth: usize,
    total_pairs: &mut usize,
) -> Result<(), FormatError> {
    if depth >= MAX_KAHLUA_DEPTH {
        return Err(FormatError::LimitExceeded {
            kind: "KahluaTable nesting depth",
            len: depth + 1,
            max: MAX_KAHLUA_DEPTH,
        });
    }
    let count_raw = read_i32_be(raw, cursor, "KahluaTable pair count")?;
    let count = usize::try_from(count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "KahluaTable",
        message: format!("negative pair count {count_raw}"),
    })?;
    *total_pairs = total_pairs
        .checked_add(count)
        .ok_or(FormatError::LimitExceeded {
            kind: "KahluaTable total pairs",
            len: usize::MAX,
            max: MAX_KAHLUA_TOTAL_PAIRS,
        })?;
    if *total_pairs > MAX_KAHLUA_TOTAL_PAIRS {
        return Err(FormatError::LimitExceeded {
            kind: "KahluaTable total pairs",
            len: *total_pairs,
            max: MAX_KAHLUA_TOTAL_PAIRS,
        });
    }
    for _ in 0..count {
        let key_tag = read_u8(raw, cursor, "KahluaTable key tag")?;
        match key_tag {
            0 => skip_string_utf(raw, cursor, "KahluaTable string key")?,
            1 => skip_exact(raw, cursor, 8, "KahluaTable f64 key")?,
            other => {
                return Err(FormatError::InvalidLayout {
                    context: "KahluaTable",
                    message: format!("invalid key tag {other}"),
                });
            }
        }
        let val_tag = read_u8(raw, cursor, "KahluaTable value tag")?;
        match val_tag {
            0 => skip_string_utf(raw, cursor, "KahluaTable string value")?,
            1 => skip_exact(raw, cursor, 8, "KahluaTable f64 value")?,
            2 => verify_kahlua_table_inner(raw, cursor, depth + 1, total_pairs)?,
            3 => {
                let _bool_val = read_u8(raw, cursor, "KahluaTable bool value")?;
            }
            other => {
                return Err(FormatError::InvalidLayout {
                    context: "KahluaTable",
                    message: format!("invalid value tag {other}"),
                });
            }
        }
    }
    Ok(())
}

fn verify_device_data_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    skip_string_utf(raw, cursor, "DeviceData deviceName")?;
    // twoWay(1) + transmitRange(4) + micRange(4) + micMuted(1) + baseVolumeRange(4)
    // + deviceVolume(4) + portable/tv/highTier/turnedOn(4) + channel/min/max(12)
    // + batteryPowered/hasBattery(2) + powerDelta(4) + useDelta(4) + headphoneType(4) = 48 bytes
    skip_exact(raw, cursor, 48, "DeviceData core fields")?;
    let has_presets = read_u8(raw, cursor, "DeviceData hasPresets")?;
    if has_presets != 0 {
        let _max_presets = read_i32_be(raw, cursor, "DeviceData maxPresets")?;
        let count_raw = read_i32_be(raw, cursor, "DeviceData preset count")?;
        let count = usize::try_from(count_raw).map_err(|_| FormatError::InvalidLayout {
            context: "DeviceData",
            message: format!("negative preset count {count_raw}"),
        })?;
        if count > MAX_DEVICE_PRESETS {
            return Err(FormatError::LimitExceeded {
                kind: "DeviceData presets",
                len: count,
                max: MAX_DEVICE_PRESETS,
            });
        }
        for _ in 0..count {
            skip_string_utf(raw, cursor, "DeviceData preset name")?;
            let _freq = read_i32_be(raw, cursor, "DeviceData preset frequency")?;
        }
    }
    // mediaIndex(2) + mediaType(1)
    skip_exact(raw, cursor, 3, "DeviceData media header")?;
    let has_media_item = read_u8(raw, cursor, "DeviceData hasMediaItem")?;
    if has_media_item != 0 {
        skip_string_utf(raw, cursor, "DeviceData mediaItem")?;
    }
    let _no_transmit = read_u8(raw, cursor, "DeviceData noTransmit")?;
    Ok(())
}

fn verify_thumpable_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let mask = read_u64_be(raw, cursor, "IsoThumpable mask")?;
    for bit in [3u32, 4, 5, 6, 7, 20] {
        if (mask & (1u64 << bit)) != 0 {
            skip_exact(raw, cursor, 4, "IsoThumpable 32-bit field")?;
        }
    }
    if (mask & (1u64 << 21)) != 0 {
        verify_kahlua_table_v253(raw, cursor)?;
    }
    if (mask & (1u64 << 22)) != 0 {
        verify_kahlua_table_v253(raw, cursor)?;
    }
    for bit in [26u32, 27, 28, 29] {
        if (mask & (1u64 << bit)) != 0 {
            skip_exact(raw, cursor, 4, "IsoThumpable light field")?;
        }
    }
    if (mask & (1u64 << 30)) != 0 {
        skip_exact(raw, cursor, 2, "IsoThumpable fuel item id")?;
    }
    for bit in [31u32, 32, 33, 37] {
        if (mask & (1u64 << bit)) != 0 {
            skip_exact(raw, cursor, 4, "IsoThumpable lock/life field")?;
        }
    }
    if (mask & (1u64 << 38)) != 0 {
        skip_string_utf(raw, cursor, "IsoThumpable thumpSound")?;
    }
    if (mask & (1u64 << 39)) != 0 {
        skip_exact(raw, cursor, 4, "IsoThumpable lastUpdateHours")?;
    }
    if (mask & (1u64 << 42)) != 0 {
        verify_kahlua_table_v253(raw, cursor)?;
    }
    Ok(())
}

fn verify_feeding_trough_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let count_raw = read_i32_be(raw, cursor, "IsoFeedingTrough feed count")?;
    let count = usize::try_from(count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "IsoFeedingTrough",
        message: format!("negative feed count {count_raw}"),
    })?;
    if count > MAX_TROUGH_FEEDS {
        return Err(FormatError::LimitExceeded {
            kind: "IsoFeedingTrough entries",
            len: count,
            max: MAX_TROUGH_FEEDS,
        });
    }
    for _ in 0..count {
        skip_string_utf(raw, cursor, "IsoFeedingTrough feedingType")?;
        skip_exact(raw, cursor, 4, "IsoFeedingTrough amount")?;
    }
    skip_exact(raw, cursor, 4, "IsoFeedingTrough water")?;
    let is_slave = read_u8(raw, cursor, "IsoFeedingTrough slave")?;
    if is_slave != 0 {
        skip_exact(raw, cursor, 8, "IsoFeedingTrough linked coords")?;
    }
    let _north = read_u8(raw, cursor, "IsoFeedingTrough north")?;
    Ok(())
}

fn verify_hutch_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let linked_x = read_i32_be(raw, cursor, "IsoHutch linkedX")?;
    let linked_y = read_i32_be(raw, cursor, "IsoHutch linkedY")?;
    let _linked_z = read_i32_be(raw, cursor, "IsoHutch linkedZ")?;
    if linked_x > 0 && linked_y > 0 {
        return Ok(());
    }
    skip_string_utf(raw, cursor, "IsoHutch spriteName")?;
    // open(1) + eggHatchOpen(1) + xyz saved(12) = 14 bytes
    skip_exact(raw, cursor, 14, "IsoHutch master state")?;
    let animal_block_raw = read_i32_be(raw, cursor, "IsoHutch animal block len")?;
    let animal_block_len =
        usize::try_from(animal_block_raw).map_err(|_| FormatError::InvalidLayout {
            context: "IsoHutch",
            message: format!("negative animal block len {animal_block_raw}"),
        })?;
    skip_exact(raw, cursor, animal_block_len, "IsoHutch animal block")?;
    skip_exact(raw, cursor, 8, "IsoHutch dirt floats")?;
    let box_count = usize::from(read_u8(raw, cursor, "IsoHutch box count")?);
    for _ in 0..box_count {
        let egg_count = usize::from(read_u8(raw, cursor, "IsoHutch egg count")?);
        for _ in 0..egg_count {
            skip_sized_item(raw, cursor, "IsoHutch egg item")?;
        }
        let occupied = read_u8(raw, cursor, "IsoHutch box occupied")?;
        if occupied != 0 {
            return Err(FormatError::InvalidLayout {
                context: "IsoHutch",
                message:
                    "occupied nest box requires species definitions to verify unprefixed IsoAnimal"
                        .to_owned(),
            });
        }
    }
    Ok(())
}

fn verify_worn_list(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let count = usize::from(read_u8(raw, cursor, "Worn item count")?);
    for _ in 0..count {
        skip_string_utf(raw, cursor, "Worn location")?;
        skip_exact(raw, cursor, 2, "Worn item index")?;
    }
    Ok(())
}

fn verify_item_visual(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let mask = read_u8(raw, cursor, "ItemVisual mask")?;
    skip_string_utf(raw, cursor, "ItemVisual fullType")?;
    skip_string_utf(raw, cursor, "ItemVisual alternateModelName")?;
    skip_string_utf(raw, cursor, "ItemVisual clothingItemName")?;
    if (mask & 0x01) != 0 {
        skip_exact(raw, cursor, 3, "ItemVisual tint RGB")?;
    }
    if (mask & 0x02) != 0 {
        skip_exact(raw, cursor, 1, "ItemVisual baseTexture")?;
    }
    if (mask & 0x04) != 0 {
        skip_exact(raw, cursor, 1, "ItemVisual textureChoice")?;
    }
    if (mask & 0x08) != 0 {
        skip_exact(raw, cursor, 4, "ItemVisual hue")?;
    }
    if (mask & 0x10) != 0 {
        skip_string_utf(raw, cursor, "ItemVisual decal")?;
    }
    for _ in 0..6 {
        let arr_len = usize::from(read_u8(raw, cursor, "ItemVisual patch array len")?);
        skip_exact(raw, cursor, arr_len, "ItemVisual patch array")?;
    }
    Ok(())
}

fn verify_human_visual(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let mask = read_u8(raw, cursor, "HumanVisual mask")?;
    if (mask & 0x04) != 0 {
        skip_exact(raw, cursor, 3, "HumanVisual hair RGB")?;
    }
    if (mask & 0x02) != 0 {
        skip_exact(raw, cursor, 3, "HumanVisual beard RGB")?;
    }
    if (mask & 0x08) != 0 {
        skip_exact(raw, cursor, 3, "HumanVisual skin RGB")?;
    }
    skip_exact(raw, cursor, 3, "HumanVisual bodyHair/skinTexture/rotStage")?;
    if (mask & 0x40) != 0 {
        skip_string_utf(raw, cursor, "HumanVisual skinTextureName")?;
    }
    if (mask & 0x10) != 0 {
        skip_string_utf(raw, cursor, "HumanVisual beardModel")?;
    }
    if (mask & 0x20) != 0 {
        skip_string_utf(raw, cursor, "HumanVisual hairModel")?;
    }
    for _ in 0..3 {
        let arr_len = usize::from(read_u8(raw, cursor, "HumanVisual overlay array len")?);
        skip_exact(raw, cursor, arr_len, "HumanVisual overlay array")?;
    }
    let iv_count = usize::from(read_u8(raw, cursor, "HumanVisual ItemVisual count")?);
    for _ in 0..iv_count {
        verify_item_visual(raw, cursor)?;
    }
    skip_string_utf(raw, cursor, "HumanVisual nonAttachedHair")?;
    let mask2 = read_u8(raw, cursor, "HumanVisual natural color mask")?;
    if (mask2 & 0x04) != 0 {
        skip_exact(raw, cursor, 3, "HumanVisual natural hair RGB")?;
    }
    if (mask2 & 0x02) != 0 {
        skip_exact(raw, cursor, 3, "HumanVisual natural beard RGB")?;
    }
    Ok(())
}

fn verify_mannequin_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    // direction(1) + init/female/zombie/skeleton(4)
    skip_exact(raw, cursor, 5, "IsoMannequin flags")?;
    skip_string_utf(raw, cursor, "IsoMannequin scriptName")?;
    skip_string_utf(raw, cursor, "IsoMannequin pose")?;
    verify_human_visual(raw, cursor)?;
    let has_cont = read_u8(raw, cursor, "IsoMannequin hasContainer")?;
    if has_cont != 0 {
        skip_exact(raw, cursor, 4, "IsoMannequin containerId")?;
        verify_item_container_v253(raw, cursor)?;
        verify_worn_list(raw, cursor)?;
    }
    Ok(())
}

fn verify_survivor_desc(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    skip_exact(raw, cursor, 4, "SurvivorDesc id")?;
    skip_string_utf(raw, cursor, "SurvivorDesc forename")?;
    skip_string_utf(raw, cursor, "SurvivorDesc surname")?;
    skip_string_utf(raw, cursor, "SurvivorDesc torso")?;
    skip_exact(raw, cursor, 4, "SurvivorDesc female")?;
    skip_string_utf(raw, cursor, "SurvivorDesc profession")?;
    let has_extras = read_i32_be(raw, cursor, "SurvivorDesc hasExtras")?;
    if has_extras != 0 {
        let extra_count_raw = read_i32_be(raw, cursor, "SurvivorDesc extras count")?;
        let extra_count =
            usize::try_from(extra_count_raw).map_err(|_| FormatError::InvalidLayout {
                context: "SurvivorDesc",
                message: format!("negative extras count {extra_count_raw}"),
            })?;
        for _ in 0..extra_count {
            skip_string_utf(raw, cursor, "SurvivorDesc extra")?;
        }
    }
    let xp_count_raw = read_i32_be(raw, cursor, "SurvivorDesc xp boost count")?;
    let xp_count = usize::try_from(xp_count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "SurvivorDesc",
        message: format!("negative xp boost count {xp_count_raw}"),
    })?;
    for _ in 0..xp_count {
        skip_string_utf(raw, cursor, "SurvivorDesc perk")?;
        skip_exact(raw, cursor, 4, "SurvivorDesc perk boost")?;
    }
    skip_string_utf(raw, cursor, "SurvivorDesc voicePrefix")?;
    skip_exact(raw, cursor, 8, "SurvivorDesc voicePitch/voiceType")?;
    Ok(())
}

fn verify_moving_object(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    // offsetX, offsetY, x, y, z (5 f32 = 20) + direction (i32 = 4)
    skip_exact(raw, cursor, 24, "IsoMovingObject base")?;
    let has_table = read_u8(raw, cursor, "IsoMovingObject hasTable")?;
    if has_table != 0 {
        verify_kahlua_table_v253(raw, cursor)?;
    }
    Ok(())
}

fn verify_animal_gene(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    skip_exact(raw, cursor, 4, "AnimalGene id")?;
    skip_string_utf(raw, cursor, "AnimalGene name")?;
    for _ in 0..2 {
        skip_string_utf(raw, cursor, "AnimalGene allele name")?;
        // value(f32) + trueRatio(f32) + flags(u8)
        skip_exact(raw, cursor, 9, "AnimalGene allele data")?;
        skip_string_utf(raw, cursor, "AnimalGene allele disorder")?;
    }
    Ok(())
}

fn verify_dead_body_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let serialize = read_u8(raw, cursor, "IsoDeadBody serialize")?;
    if serialize == 0 {
        return Ok(());
    }
    if serialize != 1 {
        return Err(FormatError::InvalidLayout {
            context: "IsoDeadBody",
            message: format!("invalid serialize byte 0x{serialize:02x}"),
        });
    }
    let class_id = read_u8(raw, cursor, "IsoDeadBody class_id")?;
    if class_id != ISO_CLASS_DEAD_BODY {
        return Err(FormatError::InvalidLayout {
            context: "IsoDeadBody",
            message: format!("expected class_id {ISO_CLASS_DEAD_BODY}, got {class_id}"),
        });
    }
    verify_moving_object(raw, cursor)?;
    let _female = read_u8(raw, cursor, "IsoDeadBody female")?;
    let _was_zombie = read_u8(raw, cursor, "IsoDeadBody wasZombie")?;
    let is_animal = read_u8(raw, cursor, "IsoDeadBody animal")?;
    if is_animal != 0 {
        skip_string_utf(raw, cursor, "IsoDeadBody animalType")?;
        skip_exact(raw, cursor, 4, "IsoDeadBody animal size")?;
        let gene_count = usize::from(read_u8(raw, cursor, "IsoDeadBody gene count")?);
        for _ in 0..gene_count {
            verify_animal_gene(raw, cursor)?;
        }
        let disorder_count = usize::from(read_u8(raw, cursor, "IsoDeadBody disorder count")?);
        for _ in 0..disorder_count {
            skip_string_utf(raw, cursor, "IsoDeadBody disorder")?;
        }
        skip_string_utf(raw, cursor, "IsoDeadBody customName")?;
        skip_string_utf(raw, cursor, "IsoDeadBody corpseItem")?;
        skip_exact(raw, cursor, 4, "IsoDeadBody weight")?;
        skip_string_utf(raw, cursor, "IsoDeadBody invIcon")?;
        skip_exact(raw, cursor, 12, "IsoDeadBody shadow")?;
    }
    // objectId(i16) + type(i8) + multiplayer(B) + persistentOutfitId(i32) = 8 bytes
    skip_exact(raw, cursor, 8, "IsoDeadBody identity")?;
    let has_desc = read_u8(raw, cursor, "IsoDeadBody hasDesc")?;
    if has_desc != 0 {
        verify_survivor_desc(raw, cursor)?;
    }
    let visual_type = read_u8(raw, cursor, "IsoDeadBody visualType")?;
    match visual_type {
        0 => verify_human_visual(raw, cursor)?,
        1 => {
            skip_string_utf(raw, cursor, "AnimalVisual skinTextureName")?;
            skip_exact(raw, cursor, 1, "AnimalVisual rotStage")?;
        }
        other => {
            return Err(FormatError::InvalidLayout {
                context: "IsoDeadBody",
                message: format!("unsupported visualType {other}"),
            });
        }
    }
    let has_cont = read_u8(raw, cursor, "IsoDeadBody hasContainer")?;
    if has_cont != 0 {
        skip_exact(raw, cursor, 4, "IsoDeadBody containerId")?;
        verify_item_container_v253(raw, cursor)?;
        verify_worn_list(raw, cursor)?;
        verify_worn_list(raw, cursor)?;
    }
    // deathTime(4) + reanimateTime(4) + flags(1) + skeleton(1) + angle(4) + zRot(1) + aRot(1) = 16
    skip_exact(raw, cursor, 16, "IsoDeadBody timestamps and state")?;
    skip_string_utf(raw, cursor, "IsoDeadBody rottenTexture")?;
    skip_string_utf(raw, cursor, "IsoDeadBody skelInvIcon")?;
    // crawling(1) + fakeDead(1)
    skip_exact(raw, cursor, 2, "IsoDeadBody pose flags")?;
    let ragdoll_fall = read_u8(raw, cursor, "IsoDeadBody ragdollFall")?;
    if ragdoll_fall != 0 {
        let bone_count_raw = read_i32_be(raw, cursor, "IsoDeadBody ragdoll bone count")?;
        let bone_count =
            usize::try_from(bone_count_raw).map_err(|_| FormatError::InvalidLayout {
                context: "IsoDeadBody",
                message: format!("negative ragdoll bone count {bone_count_raw}"),
            })?;
        if bone_count > MAX_RAGDOLL_BONES {
            return Err(FormatError::LimitExceeded {
                kind: "IsoDeadBody ragdoll bones",
                len: bone_count,
                max: MAX_RAGDOLL_BONES,
            });
        }
        skip_exact(raw, cursor, bone_count * 44, "IsoDeadBody ragdoll bones")?;
    }
    Ok(())
}
