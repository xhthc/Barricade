//! Read-only smoke tests verifying Build 42.23.0 vanilla outfits, `craftRecipe` scripts,
//! and Wave 3/4 `ItemTypedStats` against a local installation pointed to by `PZ_GAME_DIR`.

use std::path::PathBuf;

use barricade_formats::{CraftRecipeCatalog, ItemCatalog, OutfitCatalog};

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
