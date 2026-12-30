//! Read-only smoke tests verifying Build 42.23.0 vanilla outfits, `craftRecipe` scripts,
//! and Wave 3/4 `ItemTypedStats` against a local installation pointed to by `PZ_GAME_DIR`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use barricade_core::ChunkCoord;
use barricade_formats::{
    CraftRecipeCatalog, ItemCatalog, NativeMapLoader, OutfitCatalog, TileDefinitions,
};

fn pz_game_dir() -> PathBuf {
    let raw = std::env::var("PZ_GAME_DIR").unwrap_or_default();
    let path = PathBuf::from(raw);
    assert!(
        path.is_dir(),
        "set PZ_GAME_DIR to a valid Build 42.23.0 installation directory (got {})",
        path.display()
    );
    path
}

#[test]
#[ignore = "read-only Build 42.23.0 vanilla outfit resolution check (requires PZ_GAME_DIR)"]
fn smoke_build_42_23_vanilla_outfits_and_generic_zombies() {
    let game_dir = pz_game_dir();
    let scripts_dir = game_dir.join("media").join("scripts");
    let report = ItemCatalog::load_dir(&scripts_dir).unwrap();
    let outfits = OutfitCatalog::load_from_game_dir(&game_dir, &report.catalog).unwrap();

    println!(
        "OUTFIT_CATALOG: female={} male={} matched_guids={}",
        outfits.female_outfit_count(),
        outfits.male_outfit_count(),
        outfits.matched_guid_count()
    );
    assert!(
        outfits.female_outfit_count() >= 160,
        "expected >= 160 vanilla female outfits, got {}",
        outfits.female_outfit_count()
    );
    assert!(
        outfits.male_outfit_count() >= 220,
        "expected >= 220 vanilla male outfits, got {}",
        outfits.male_outfit_count()
    );
    assert!(
        outfits.matched_guid_count() >= 1_400,
        "expected >= 1400 matched clothing GUIDs, got {}",
        outfits.matched_guid_count()
    );

    let mut min_items = usize::MAX;
    let mut max_items = 0usize;
    let mut over_seven = 0usize;

    for outfit_idx in 64_u32..=68_u32 {
        for female in [false, true] {
            let sex_bit = if female { 0x8000_0000_u32 } else { 0 };
            for seed in 1_u32..=50_u32 {
                let outfit_id = (sex_bit | (outfit_idx << 16) | seed) as i32;
                let items = outfits.resolve_outfit_id(outfit_id);
                let items_repeat = outfits.resolve_outfit_id(outfit_id);
                assert_eq!(
                    items, items_repeat,
                    "non-deterministic resolution for outfit_id=0x{outfit_id:08x}"
                );
                min_items = min_items.min(items.len());
                max_items = max_items.max(items.len());
                if items.len() > 7 {
                    over_seven += 1;
                }
                assert!(
                    items.len() >= 3,
                    "Generic index {outfit_idx} female={female} seed={seed} resolved only {} items (expected >= 3): {items:?}",
                    items.len()
                );
                for item in &items {
                    assert!(
                        report.catalog.get(&item.full_type).is_some(),
                        "resolved unknown catalog item `{}`",
                        item.full_type
                    );
                    assert!(
                        !item.body_location.is_empty(),
                        "resolved empty body_location for `{}`",
                        item.full_type
                    );
                }
                if seed == 1 {
                    let summary: Vec<String> = items
                        .iter()
                        .map(|i| format!("{}[{}]", i.full_type, i.body_location))
                        .collect();
                    println!(
                        "GENERIC_SAMPLE idx={outfit_idx} female={female} seed={seed} count={}: {:?}",
                        items.len(),
                        summary
                    );
                }
            }
        }
    }

    println!("GENERIC_RANGE: min={min_items} max={max_items} over_seven={over_seven}/500");

    // Verify every vanilla outfit index resolves with zero invalid catalog items or empty slots.
    let mut non_empty_outfits = 0usize;
    for outfit_idx in 0_u32..300_u32 {
        for female in [false, true] {
            let sex_bit = if female { 0x8000_0000_u32 } else { 0 };
            let outfit_id = (sex_bit | (outfit_idx << 16) | 1) as i32;
            let items = outfits.resolve_outfit_id(outfit_id);
            if !items.is_empty() {
                non_empty_outfits += 1;
            }
            for item in &items {
                assert!(
                    report.catalog.get(&item.full_type).is_some(),
                    "outfit_idx={outfit_idx} female={female} resolved unknown `{}`",
                    item.full_type
                );
                assert!(
                    !item.body_location.is_empty(),
                    "outfit_idx={outfit_idx} female={female} resolved empty body_location"
                );
            }
        }
    }
    println!("ALL_VANILLA_OUTFITS_RESOLVED: non_empty_sex_entries={non_empty_outfits}");
    assert!(non_empty_outfits >= 390);
}

#[test]
#[ignore = "read-only Build 42.23.0 craftRecipe & Wave 3/4 item stats check (requires PZ_GAME_DIR)"]
fn smoke_build_42_23_craft_recipes_and_wave_3_4_item_stats() {
    let game_dir = pz_game_dir();
    let recipes = CraftRecipeCatalog::load_from_game_dir(&game_dir).unwrap();
    println!("CRAFT_RECIPES: total={}", recipes.len());
    assert!(
        recipes.len() >= 900,
        "expected >= 900 Build 42.23.0 craftRecipes, got {}",
        recipes.len()
    );

    let patty = recipes
        .get("MakeMeatPatty")
        .expect("MakeMeatPatty must exist in Build 42.23.0");
    assert_eq!(patty.category.as_deref(), Some("Cooking"));
    assert!(patty.time > 0.0);
    assert!(!patty.inputs.is_empty());
    assert!(
        patty
            .outputs
            .iter()
            .any(|out| out.item == "Base.MeatPatty" && out.count >= 1.0)
    );
    println!("RECIPE_SAMPLE MakeMeatPatty: {patty:?}");

    let rip_sheets = recipes
        .get("RipSheets")
        .expect("RipSheets must exist in Build 42.23.0");
    assert!(!rip_sheets.inputs.is_empty());
    assert!(
        rip_sheets
            .outputs
            .iter()
            .any(|out| out.item == "Base.RippedSheets")
    );
    println!("RECIPE_SAMPLE RipSheets: {rip_sheets:?}");

    let rip_clothing = recipes
        .get("RipClothing")
        .expect("RipClothing must exist in Build 42.23.0");
    assert!(!rip_clothing.inputs.is_empty());
    assert!(
        rip_clothing
            .outputs
            .iter()
            .any(|out| out.item == "Base.RippedSheets")
    );

    let open_can = recipes
        .get("OpenCannedFood")
        .expect("OpenCannedFood must exist in Build 42.23.0");
    assert!(open_can.inputs.iter().any(|inp| inp.mode_keep));
    assert!(!open_can.outputs.is_empty());
    println!("RECIPE_SAMPLE OpenCannedFood: {open_can:?}");

    let disinfect_bandage = recipes
        .get("DisinfectBandage")
        .expect("DisinfectBandage must exist in Build 42.23.0");
    assert_eq!(disinfect_bandage.category.as_deref(), Some("Medical"));
    assert!(disinfect_bandage.inputs.iter().any(|inp| inp.mode_destroy));
    println!("RECIPE_SAMPLE DisinfectBandage: {disinfect_bandage:?}");

    let scripts_dir = game_dir.join("media").join("scripts");
    let item_report = ItemCatalog::load_dir(&scripts_dir).unwrap();
    let mut with_defense = 0usize;
    let mut with_blood = 0usize;
    let mut with_bandage = 0usize;
    let mut with_alcohol = 0usize;
    let mut with_skill_book = 0usize;
    let mut with_teached = 0usize;
    let mut with_mag = 0usize;
    let mut with_ammo = 0usize;
    let mut with_attach = 0usize;
    let mut with_attach_prov = 0usize;

    for (_, def) in item_report.catalog.iter() {
        let stats = def.typed_stats();
        if stats.bite_defense > 0.0 || stats.scratch_defense > 0.0 || stats.bullet_defense > 0.0 {
            with_defense += 1;
        }
        if !stats.blood_locations.is_empty() {
            with_blood += 1;
        }
        if stats.bandage_power > 0.0 {
            with_bandage += 1;
        }
        if stats.alcohol_power > 0.0 {
            with_alcohol += 1;
        }
        if stats.skill_trained.is_some()
            && stats.lvl_skill_trained > 0
            && stats.max_level_trained > stats.lvl_skill_trained
        {
            with_skill_book += 1;
        }
        if !stats.teached_recipes.is_empty() {
            with_teached += 1;
        }
        if stats.magazine_type.is_some() {
            with_mag += 1;
        }
        if stats.ammo_type.is_some() {
            with_ammo += 1;
        }
        if stats.attachment_type.is_some() {
            with_attach += 1;
        }
        if !stats.attachments_provided.is_empty() {
            with_attach_prov += 1;
        }
    }

    println!(
        "WAVE34_STATS: defense={with_defense} blood={with_blood} bandage={with_bandage} alcohol={with_alcohol} skill_books={with_skill_book} teached={with_teached} mag={with_mag} ammo={with_ammo} attach={with_attach} attach_prov={with_attach_prov}"
    );
    assert!(with_defense > 100);
    assert!(with_blood > 100);
    assert!(with_bandage > 0);
    assert!(with_alcohol > 0);
    assert!(with_skill_book > 50);
    assert!(with_teached > 20);
    assert!(with_mag > 0);
    assert!(with_ammo > 0);
    assert!(with_attach > 0);
    assert!(with_attach_prov > 0);
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedObj {
    class_id: u8,
    sprite_id: i32,
    attachments: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedSquare {
    have_roof: bool,
    erosion_flag: u8,
    objects: Vec<DecodedObj>,
}

fn decode_z0_squares(raw: &[u8]) -> Option<BTreeMap<(u8, u8), DecodedSquare>> {
    if raw.len() < 36 {
        return None;
    }
    let blend_mod = *raw.get(18)?;
    let blend_partial = *raw.get(19)?;
    let mut pos = 20usize;
    if blend_partial != 0 && (blend_mod & 0x0F) != 0x0F {
        pos += 4;
    }
    pos += 2;
    let partial_cnt = i16::from_be_bytes(raw.get(pos..pos + 2)?.try_into().ok()?);
    if partial_cnt < 0 {
        return None;
    }
    pos += 2 + (partial_cnt as usize) * 12;
    pos += 8;
    let blood_cnt = i32::from_be_bytes(raw.get(pos..pos + 4)?.try_into().ok()?);
    if !(0..=1000).contains(&blood_cnt) {
        return None;
    }
    pos += 4 + (blood_cnt as usize) * 9;

    let mut out = BTreeMap::new();
    for col in 0u8..64 {
        let lx = col / 8;
        let ly = col % 8;
        let z_mask = u64::from_be_bytes(raw.get(pos..pos + 8)?.try_into().ok()?);
        pos += 8;
        for bit in 0..64u32 {
            if (z_mask & (1u64 << bit)) == 0 {
                continue;
            }
            let z = (bit as i32) - 32;
            let ef = *raw.get(pos)?;
            pos += 1;
            if (ef & 0x01) != 0 {
                pos += 3;
                let region_count = match ef & !0x03 {
                    0x00 => 0usize,
                    0x04 => 1,
                    0x08 => 2,
                    0x10 => 3,
                    0x20 => 4,
                    0x40 => {
                        let c = usize::from(*raw.get(pos)?);
                        pos += 1;
                        c
                    }
                    _ => return None,
                };
                for _ in 0..region_count {
                    let rid = *raw.get(pos)?;
                    let cid = *raw.get(pos + 1)?;
                    let cflags = *raw.get(pos + 3)?;
                    pos += 4;
                    if (cflags & 0x80) != 0 {
                        pos += 1;
                    }
                    match (rid, cid) {
                        (0, 0 | 1) => pos += 4,
                        (0, 2) => pos += 3,
                        (0, 3) => pos += 5,
                        (1, 0) => pos += 9,
                        (2, 0) => {
                            pos += 8;
                            let top = *raw.get(pos)?;
                            pos += 1;
                            if top != 0 {
                                pos += 7;
                            }
                        }
                        (2, 1) => {
                            pos += 11;
                            let top = *raw.get(pos)?;
                            pos += 1;
                            if top != 0 {
                                pos += 11;
                            }
                        }
                        (3, 0) => pos += 1,
                        _ => return None,
                    }
                }
            }
            let sq_bh = *raw.get(pos)?;
            pos += 1;
            let obj_count = match sq_bh & 0x0F {
                0x00 => 0usize,
                0x01 => 1,
                0x03 => 2,
                0x05 => 3,
                0x09 => {
                    let n =
                        usize::from(u16::from_be_bytes(raw.get(pos..pos + 2)?.try_into().ok()?));
                    pos += 2;
                    n
                }
                _ => return None,
            };
            let mut objects = Vec::with_capacity(obj_count);
            for _ in 0..obj_count {
                let _oflags = *raw.get(pos)?;
                let ser = *raw.get(pos + 1)?;
                pos += 2;
                if ser == 0 {
                    continue;
                }
                let cls = *raw.get(pos)?;
                pos += 1;
                if cls == 6 || cls == 27 {
                    return None;
                }
                let sp = i32::from_be_bytes(raw.get(pos..pos + 4)?.try_into().ok()?);
                pos += 4;
                let obh = *raw.get(pos)?;
                pos += 1;
                let mut attachments = Vec::new();
                if (obh & 0x01) != 0 {
                    let cnt = if (obh & 0x02) != 0 {
                        1usize
                    } else {
                        let c = usize::from(*raw.get(pos)?);
                        pos += 1;
                        c
                    };
                    for _ in 0..cnt {
                        let asp = i32::from_be_bytes(raw.get(pos..pos + 4)?.try_into().ok()?);
                        pos += 4;
                        attachments.push(asp);
                        let af = *raw.get(pos)?;
                        pos += 1;
                        if (af & 0x02) != 0 {
                            pos += 15;
                        }
                        if (af & 0x10) != 0 {
                            pos += 4;
                        }
                    }
                }
                if (obh & 0x04) != 0 {
                    let nbh = *raw.get(pos)?;
                    pos += 1;
                    if (nbh & 0x04) != 0 {
                        pos += 1;
                    }
                    if (nbh & 0x08) != 0 {
                        let n = usize::from(u16::from_be_bytes(
                            raw.get(pos..pos + 2)?.try_into().ok()?,
                        ));
                        pos += 2 + n;
                    }
                    if (nbh & 0x10) != 0 {
                        pos += 4;
                    }
                    if (nbh & 0x20) != 0 {
                        let n = usize::from(u16::from_be_bytes(
                            raw.get(pos..pos + 2)?.try_into().ok()?,
                        ));
                        pos += 2 + n;
                    }
                }
                if (obh & 0x08) != 0 {
                    pos += 3;
                }
                if (obh & 0x40) != 0 {
                    let ext = u16::from_be_bytes(raw.get(pos..pos + 2)?.try_into().ok()?);
                    pos += 2;
                    if (ext & 0x0001) != 0 {
                        let sc = usize::from(*raw.get(pos)?);
                        pos += 1 + sc * 8;
                    }
                    if (ext & 0x0002) != 0 {
                        let cc = usize::from(*raw.get(pos)?);
                        pos += 1;
                        for _ in 0..cc {
                            let n = usize::from(u16::from_be_bytes(
                                raw.get(pos..pos + 2)?.try_into().ok()?,
                            ));
                            pos += 2 + n + 1;
                            let gc = usize::from(u16::from_be_bytes(
                                raw.get(pos..pos + 2)?.try_into().ok()?,
                            ));
                            pos += 2;
                            for _ in 0..gc {
                                let inst =
                                    i32::from_be_bytes(raw.get(pos..pos + 4)?.try_into().ok()?)
                                        as usize;
                                let ilen =
                                    i32::from_be_bytes(raw.get(pos + 4..pos + 8)?.try_into().ok()?)
                                        as usize;
                                pos += 8 + ilen + inst.saturating_sub(1) * 4;
                            }
                            pos += 1 + 4;
                        }
                    }
                    if (ext & 0x0004) != 0 {
                        return None;
                    }
                    if (ext & 0x0010) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0040) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0080) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0100) != 0 {
                        if (ext & 0x0200) != 0 {
                            let n = usize::from(u16::from_be_bytes(
                                raw.get(pos..pos + 2)?.try_into().ok()?,
                            ));
                            pos += 2 + n;
                        } else {
                            pos += 4;
                        }
                        if (ext & 0x0400) != 0 {
                            pos += 4;
                        }
                    }
                    if (ext & 0x1000) != 0 {
                        let cc = usize::from(*raw.get(pos)?);
                        pos += 1;
                        for _ in 0..cc {
                            let clen = i32::from_be_bytes(raw.get(pos..pos + 4)?.try_into().ok()?)
                                as usize;
                            pos += 4 + clen;
                        }
                    }
                    if (ext & 0x2000) != 0 {
                        let n = usize::from(u16::from_be_bytes(
                            raw.get(pos..pos + 2)?.try_into().ok()?,
                        ));
                        pos += 2 + n;
                    }
                }
                match cls {
                    0x00 | 0x07 | 0x14 | 0x28 => {}
                    0x08 => pos += 14,
                    0x0D => pos += 1,
                    0x0E => pos += 5,
                    0x0F => pos += 13,
                    0x10 => pos += 11,
                    0x11 => pos += 25,
                    0x17 => pos += 16,
                    0x1A => {
                        pos += 10;
                        for _ in 0..4 {
                            let p = *raw.get(pos)?;
                            pos += 1;
                            if p != 0 {
                                pos += 4;
                            }
                        }
                        pos += 4;
                    }
                    0x1C => pos += 2,
                    0x1D => {
                        let cm = *raw.get(pos + 10)?;
                        pos += 11;
                        if cm != 0 {
                            let hb = *raw.get(pos + 2)?;
                            pos += 3;
                            if hb != 0 {
                                let n = usize::from(u16::from_be_bytes(
                                    raw.get(pos..pos + 2)?.try_into().ok()?,
                                ));
                                pos += 2 + n;
                            }
                            pos += 20;
                        }
                        pos += 12;
                    }
                    0x20 => pos += 47,
                    0x22 => pos += 7,
                    0x23 => pos += 6,
                    0x29 => pos += 1,
                    _ => return None,
                }
                objects.push(DecodedObj {
                    class_id: cls,
                    sprite_id: sp,
                    attachments,
                });
            }
            if (sq_bh & 0x40) != 0 {
                return None;
            }
            pos += 1;
            if z == 0 {
                out.insert(
                    (lx, ly),
                    DecodedSquare {
                        have_roof: (sq_bh & 0x20) != 0,
                        erosion_flag: ef,
                        objects,
                    },
                );
            }
        }
    }
    Some(out)
}

fn sprite_label(defs: &TileDefinitions, id: i32) -> String {
    defs.get_by_id(id)
        .map_or_else(|| format!("0x{id:08x}"), |d| d.name.clone())
}

#[test]
#[ignore = "read-only Issue #9 Muldraugh road overlay audit against server-ref"]
fn audit_muldraugh_road_overlays_vs_server_ref() {
    let game_dir = pz_game_dir();
    let sandbox = std::env::var("BARRICADE_SANDBOX_DIR").unwrap_or_default();
    let ref_map = Path::new(&sandbox)
        .join("server-ref")
        .join("Saves")
        .join("Multiplayer")
        .join("barricade_ref")
        .join("map");
    assert!(
        ref_map.is_dir(),
        "server-ref map dir missing: {}",
        ref_map.display()
    );

    let mut loader = NativeMapLoader::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();
    let defs = loader.tile_defs().unwrap().clone();

    // Find all server-ref chunks containing road/highway tiles near x=10640 (cx=1328..=1332, cy=1172..=1181)
    let mut cone_chunks = Vec::new();
    for cx in 1325..=1335 {
        for cy in 1168..=1184 {
            let p = ref_map.join(cx.to_string()).join(format!("{cy}.bin"));
            if !p.is_file() {
                continue;
            }
            let raw = std::fs::read(&p).unwrap();
            let Some(ref_sqs) = decode_z0_squares(&raw) else {
                continue;
            };
            let has_cone = ref_sqs.values().any(|s| {
                s.objects.iter().any(|o| {
                    let n = sprite_label(&defs, o.sprite_id);
                    n.contains("traffic_cone")
                        || n.starts_with("street_decoration_01_26")
                        || n.starts_with("construction_01_9")
                })
            });
            let has_highway = ref_sqs.values().any(|s| {
                s.objects
                    .iter()
                    .any(|o| sprite_label(&defs, o.sprite_id).starts_with("blends_street_01_"))
            });
            if has_cone
                || (has_highway && (1328..=1332).contains(&cx) && (1173..=1177).contains(&cy))
            {
                cone_chunks.push((cx, cy, has_cone, ref_sqs));
            }
        }
    }
    println!(
        "AUDITED_ROAD_CHUNKS: count={} (with_cone={})",
        cone_chunks.len(),
        cone_chunks.iter().filter(|c| c.2).count()
    );

    let mut total_squares = 0usize;
    let mut floor_mismatches = 0usize;
    let mut roof_mismatches = 0usize;
    let mut exact_matches = 0usize;
    let mut diff_squares = 0usize;
    let mut category_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut samples: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (cx, cy, _has_cone, ref_sqs) in &cone_chunks {
        let coord = ChunkCoord { x: *cx, y: *cy };
        let synth = loader.load_chunk(coord).unwrap().unwrap();
        let syn_sqs = decode_z0_squares(&synth.raw_iso_chunk).unwrap();
        let mut lot_names: BTreeMap<(u8, u8), Vec<String>> = BTreeMap::new();
        loader
            .with_chunk_tiles(coord, |tiles, header, _| {
                for sq in &tiles.squares {
                    if sq.z == 0 {
                        let names: Vec<String> = sq
                            .tile_indices
                            .iter()
                            .filter_map(|&i| header.tile_names.get(i).cloned())
                            .collect();
                        lot_names.insert((sq.local_x, sq.local_y), names);
                    }
                }
            })
            .unwrap();

        for lx in 0u8..8 {
            for ly in 0u8..8 {
                let Some(rs) = ref_sqs.get(&(lx, ly)) else {
                    continue;
                };
                let Some(ss) = syn_sqs.get(&(lx, ly)) else {
                    continue;
                };
                total_squares += 1;
                if rs.have_roof != ss.have_roof {
                    roof_mismatches += 1;
                }
                let rf = rs.objects.first().map(|o| o.sprite_id);
                let sf = ss.objects.first().map(|o| o.sprite_id);
                if rf != sf {
                    floor_mismatches += 1;
                }
                if rs.objects == ss.objects {
                    exact_matches += 1;
                    continue;
                }
                diff_squares += 1;

                // Classify diff
                let r_all: BTreeSet<String> = rs
                    .objects
                    .iter()
                    .flat_map(|o| std::iter::once(o.sprite_id).chain(o.attachments.iter().copied()))
                    .map(|id| sprite_label(&defs, id))
                    .collect();
                let s_all: BTreeSet<String> = ss
                    .objects
                    .iter()
                    .flat_map(|o| std::iter::once(o.sprite_id).chain(o.attachments.iter().copied()))
                    .map(|id| sprite_label(&defs, id))
                    .collect();

                let ref_only: Vec<String> = r_all.difference(&s_all).cloned().collect();
                let syn_only: Vec<String> = s_all.difference(&r_all).cloned().collect();
                let cat = if ref_only.is_empty() && syn_only.is_empty() {
                    "SAME_SPRITES_DIFF_STRUCTURE".to_owned()
                } else {
                    format!(
                        "ref_only=[{}] syn_only=[{}]",
                        ref_only
                            .iter()
                            .map(|s| s.rsplit_once('_').map_or(s.as_str(), |(p, _)| p))
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(","),
                        syn_only
                            .iter()
                            .map(|s| s.rsplit_once('_').map_or(s.as_str(), |(p, _)| p))
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(","),
                    )
                };
                *category_counts.entry(cat.clone()).or_insert(0) += 1;
                let list = samples.entry(cat).or_default();
                if list.len() < 4 {
                    let wx = cx * 8 + i32::from(lx);
                    let wy = cy * 8 + i32::from(ly);
                    let fmt_objs = |objs: &[DecodedObj]| -> Vec<String> {
                        objs.iter()
                            .map(|o| {
                                let atts: Vec<String> = o
                                    .attachments
                                    .iter()
                                    .map(|&a| sprite_label(&defs, a))
                                    .collect();
                                if atts.is_empty() {
                                    format!(
                                        "{}(c{:02x})",
                                        sprite_label(&defs, o.sprite_id),
                                        o.class_id
                                    )
                                } else {
                                    format!(
                                        "{}(c{:02x})+{:?}",
                                        sprite_label(&defs, o.sprite_id),
                                        o.class_id,
                                        atts
                                    )
                                }
                            })
                            .collect()
                    };
                    list.push(format!(
                        "({wx},{wy}) {cx}/{cy} ref_ef=0x{:02x} lot={:?} | REF={:?} | SYN={:?}",
                        rs.erosion_flag,
                        lot_names.get(&(lx, ly)).cloned().unwrap_or_default(),
                        fmt_objs(&rs.objects),
                        fmt_objs(&ss.objects),
                    ));
                }
            }
        }
    }

    println!(
        "SUMMARY: total_sq={total_squares} exact={exact_matches} diff={diff_squares} floor_mis={floor_mismatches} roof_mis={roof_mismatches}"
    );
    // Also scan ALL server-ref chunks for STATIC .lotpack synthesis divergences:
    // i.e., sprites that ARE present in .lotpack (not runtime Erosion/TileOverlays)
    // yet differ in object vs attachment structure or presence between REF and SYN.
    let mut ref_files = Vec::new();
    for x_ent in std::fs::read_dir(&ref_map).unwrap().flatten() {
        let Ok(cx) = x_ent.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        for y_ent in std::fs::read_dir(x_ent.path()).unwrap().flatten() {
            let p = y_ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(cy) = stem.parse::<i32>() else {
                continue;
            };
            ref_files.push((cx, cy, p));
        }
    }
    ref_files.sort_by_key(|(cx, cy, _)| (*cx, *cy));

    let mut static_diffs: BTreeMap<String, usize> = BTreeMap::new();
    let mut static_samples: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut scanned_chunks = 0usize;
    let mut scanned_squares = 0usize;

    for (cx, cy, path) in &ref_files {
        let raw = std::fs::read(path).unwrap();
        let Some(ref_sqs) = decode_z0_squares(&raw) else {
            continue;
        };
        let coord = ChunkCoord { x: *cx, y: *cy };
        let Ok(Some(synth)) = loader.load_chunk(coord) else {
            continue;
        };
        let Some(syn_sqs) = decode_z0_squares(&synth.raw_iso_chunk) else {
            continue;
        };
        scanned_chunks += 1;

        let mut lot_names: BTreeMap<(u8, u8), Vec<String>> = BTreeMap::new();
        loader
            .with_chunk_tiles(coord, |tiles, header, _| {
                for sq in &tiles.squares {
                    if sq.z == 0 {
                        let names: Vec<String> = sq
                            .tile_indices
                            .iter()
                            .filter_map(|&i| header.tile_names.get(i).cloned())
                            .collect();
                        lot_names.insert((sq.local_x, sq.local_y), names);
                    }
                }
            })
            .unwrap();

        for lx in 0u8..8 {
            for ly in 0u8..8 {
                let Some(rs) = ref_sqs.get(&(lx, ly)) else {
                    continue;
                };
                let Some(ss) = syn_sqs.get(&(lx, ly)) else {
                    continue;
                };
                scanned_squares += 1;
                let lot = lot_names.get(&(lx, ly)).cloned().unwrap_or_default();
                let lot_set: BTreeSet<String> = lot.iter().cloned().collect();

                // Project both REF and SYN down to sprites that came from .lotpack (ignoring class_id)
                let project = |objs: &[DecodedObj]| -> Vec<(String, Vec<String>)> {
                    objs.iter()
                        .filter_map(|o| {
                            let name = sprite_label(&defs, o.sprite_id);
                            let atts: Vec<String> = o
                                .attachments
                                .iter()
                                .map(|&a| sprite_label(&defs, a))
                                .filter(|a| lot_set.contains(a))
                                .collect();
                            if lot_set.contains(&name) || !atts.is_empty() {
                                Some((name, atts))
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                let r_proj = project(&rs.objects);
                let s_proj = project(&ss.objects);
                if r_proj == s_proj {
                    continue;
                }
                // Ignore pure runtime erosion replacements (vegetation/grassoverlays/trees/bushes)
                let has_erosion_lot = lot.iter().any(|n| {
                    n.starts_with("vegetation_")
                        || n.starts_with("blends_grassoverlays_")
                        || n.starts_with("e_")
                        || n.starts_with("f_bushes_")
                });
                let key = if has_erosion_lot {
                    "EROSION_LOT_REPLACE".to_owned()
                } else {
                    // Identify first differing sprite prefix
                    let r_flat: Vec<&str> = r_proj
                        .iter()
                        .flat_map(|(n, a)| {
                            std::iter::once(n.as_str()).chain(a.iter().map(String::as_str))
                        })
                        .collect();
                    let s_flat: Vec<&str> = s_proj
                        .iter()
                        .flat_map(|(n, a)| {
                            std::iter::once(n.as_str()).chain(a.iter().map(String::as_str))
                        })
                        .collect();
                    if r_flat == s_flat {
                        // Exact same sprites in same order, but different object-vs-attachment grouping!
                        let diff_tile = lot
                            .iter()
                            .skip(1)
                            .find(|t| {
                                let in_r_att = r_proj.iter().any(|(_, a)| a.contains(t));
                                let in_s_att = s_proj.iter().any(|(_, a)| a.contains(t));
                                in_r_att != in_s_att
                            })
                            .map(|s| s.rsplit_once('_').map_or(s.as_str(), |(p, _)| p))
                            .unwrap_or("unknown");
                        format!("GROUPING_DIFF:{diff_tile}")
                    } else {
                        let first_diff = lot
                            .iter()
                            .find(|t| r_flat.contains(&t.as_str()) != s_flat.contains(&t.as_str()))
                            .map(|s| s.rsplit_once('_').map_or(s.as_str(), |(p, _)| p))
                            .unwrap_or("order_or_other");
                        format!("PRESENCE_OR_ORDER:{first_diff}")
                    }
                };
                *static_diffs.entry(key.clone()).or_insert(0) += 1;
                let list = static_samples.entry(key).or_default();
                if list.len() < 3 {
                    list.push(format!(
                        "({},{}) {cx}/{cy} lot={lot:?} | R={r_proj:?} | S={s_proj:?}",
                        cx * 8 + i32::from(lx),
                        cy * 8 + i32::from(ly)
                    ));
                }
            }
        }
    }
    println!("ALL_REF_STATIC_SCAN: chunks={scanned_chunks} squares={scanned_squares}");
    let mut grouping_diffs = 0usize;
    for (k, c) in &static_diffs {
        if k.starts_with("GROUPING_DIFF:") {
            grouping_diffs += *c;
        }
        println!("STATIC [{c:4}]: {k}");
        if let Some(list) = static_samples.get(k) {
            for s in list {
                println!("    {s}");
            }
        }
    }
    assert_eq!(floor_mismatches, 0, "cone-road floor IDs must match 100%");
    assert_eq!(roof_mismatches, 0, "cone-road roof flags must match 100%");
    assert_eq!(
        grouping_diffs, 0,
        "all static .lotpack overlay attachments must match server-ref across scanned chunks"
    );
}
