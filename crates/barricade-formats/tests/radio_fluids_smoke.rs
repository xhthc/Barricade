//! Read-only smoke test verifying Build 42.23.0 Radio/TV (`RadioData.xml` + AEBS) and Fluid
//! (`media/scripts/generated/fluids*.txt`) catalogs against `PZ_GAME_DIR`.

use std::path::PathBuf;

use barricade_formats::{AEBS_CHANNEL_UUID, FluidCatalog, FluidPoisonLevel, RadioCatalog};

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
#[ignore = "read-only Build 42.23.0 RadioData.xml + AEBS + FluidCatalog smoke check (requires PZ_GAME_DIR)"]
fn smoke_build_42_23_radio_and_fluids_catalogs() {
    let game_dir = pz_game_dir();

    // 1. RadioData.xml (18 static channels + 2 advert scripts) + AEBS dynamic channel (19 total).
    let radio = RadioCatalog::load_from_game_dir(&game_dir).unwrap();
    let total_channel_broadcasts: usize = radio.channels().iter().map(|c| c.broadcasts.len()).sum();
    let total_advert_broadcasts: usize = radio.adverts().values().map(Vec::len).sum();
    let total_channel_lines: usize = radio
        .channels()
        .iter()
        .flat_map(|c| c.broadcasts.iter())
        .map(|b| b.lines.len())
        .sum();
    let total_advert_lines: usize = radio
        .adverts()
        .values()
        .flat_map(|v| v.iter())
        .map(|b| b.lines.len())
        .sum();
    let tv_channels = radio
        .channels()
        .iter()
        .filter(|c| c.category.eq_ignore_ascii_case("Television"))
        .count();
    let fm_channels = radio
        .channels()
        .iter()
        .filter(|c| c.category.eq_ignore_ascii_case("Radio"))
        .count();
    println!(
        "RADIO_CATALOG: channels={} (tv={} radio={}) channel_broadcasts={} advert_broadcasts={} total_broadcasts={} total_lines={}",
        radio.len(),
        tv_channels,
        fm_channels,
        total_channel_broadcasts,
        total_advert_broadcasts,
        total_channel_broadcasts + total_advert_broadcasts,
        total_channel_lines + total_advert_lines
    );

    assert_eq!(radio.len(), 19);
    assert_eq!(tv_channels, 10);
    assert_eq!(fm_channels, 5);
    assert_eq!(total_channel_broadcasts, 1_050);
    assert_eq!(total_advert_broadcasts, 73);
    assert_eq!(total_channel_lines + total_advert_lines, 13_166);

    // Life and Living TV schedule and XP/recipe codes.
    let life_and_living = radio.channel_by_name("Life and Living TV").unwrap();
    assert_eq!(life_and_living.frequency, 203);
    assert_eq!(life_and_living.category, "Television");
    assert_eq!(life_and_living.start_script.as_deref(), Some("main"));
    assert_eq!(life_and_living.broadcasts.len(), 61);
    let xp_broadcasts = life_and_living
        .broadcasts
        .iter()
        .filter(|b| !b.xp_codes.is_empty())
        .count();
    println!(
        "LIFE_AND_LIVING: broadcasts={} xp_broadcasts={}",
        life_and_living.broadcasts.len(),
        xp_broadcasts
    );
    assert_eq!(xp_broadcasts, 25);
    for expected_code in [
        "COO+1",
        "CRP+1",
        "FIS+1",
        "FRM+1",
        "FOR+1",
        "TRA+1",
        "RCP=Make Fishing Rod",
        "RCP=Make Cake Batter",
    ] {
        assert!(
            life_and_living
                .broadcasts
                .iter()
                .any(|b| b.xp_codes.iter().any(|c| c == expected_code)),
            "Life and Living TV missing expected code `{expected_code}`"
        );
    }

    // AEBS emergency weather channel from ISDynamicRadio.lua.
    let aebs = radio.aebs_channel().unwrap();
    assert_eq!(aebs.uuid, AEBS_CHANNEL_UUID);
    assert_eq!(aebs.name, "Automated Emergency Broadcast System");
    assert_eq!(aebs.category, "Emergency");
    assert_eq!(aebs.frequency, 88_000);
    assert_eq!(aebs.frequency_max, Some(108_000));

    // 2. Build 42.23.0 FluidCatalog (61 fluids across fluids.txt, fluids_Alcoholic.txt, fluids_Beverages.txt).
    let fluids = FluidCatalog::load_from_game_dir(&game_dir).unwrap();
    let poisonous = fluids
        .iter()
        .filter(|(_, f)| f.poison_level != FluidPoisonLevel::None)
        .count();
    let alcoholic = fluids.iter().filter(|(_, f)| f.alcohol > 0.0).count();
    let colored = fluids.iter().filter(|(_, f)| f.color_rgb.is_some()).count();
    println!(
        "FLUID_CATALOG: total={} poisonous={} alcoholic={} colored={}",
        fluids.len(),
        poisonous,
        alcoholic,
        colored
    );
    assert_eq!(fluids.len(), 61);
    assert_eq!(colored, 61, "every vanilla fluid must resolve an RGB color");
    assert_eq!(poisonous, 10);
    assert_eq!(alcoholic, 20);

    let water = fluids.get("Water").unwrap();
    assert_eq!(water.thirst_change, -50.0);
    assert_eq!(water.poison_level, FluidPoisonLevel::None);
    assert!(water.categories.iter().any(|c| c == "Water"));

    let tainted = fluids.get("TaintedWater").unwrap();
    assert_eq!(tainted.thirst_change, -50.0);
    assert_eq!(tainted.poison_level, FluidPoisonLevel::Medium);
    assert!(tainted.categories.iter().any(|c| c == "Hazardous"));

    let petrol = fluids.get("Base.Petrol").unwrap();
    assert_eq!(petrol.id, "Petrol");
    assert_eq!(petrol.poison_level, FluidPoisonLevel::Deadly);
    assert!(petrol.categories.iter().any(|c| c == "Fuel"));

    let bleach = fluids.get("Bleach").unwrap();
    assert_eq!(bleach.poison_level, FluidPoisonLevel::Deadly);
    assert_eq!(bleach.thirst_change, -20.0);

    let whiskey = fluids.get("Whiskey").unwrap();
    assert_eq!(whiskey.alcohol, 0.4);
    assert_eq!(whiskey.calories, 2500.0);

    let coffee = fluids.get("Coffee").unwrap();
    assert_eq!(coffee.fatigue_change, -10.0);
    assert_eq!(coffee.stress_change, -20.0);
    assert_eq!(coffee.unhappiness_change, -50.0);
}
