//! Read-only smoke test verifying Build 42.23.0 character/perk/skillbook, map/vehicle zone,
//! BuildRecipe entity, and extended vehicle physics catalogs against `PZ_GAME_DIR`.

use std::path::PathBuf;

use barricade_formats::{
    CharacterCatalog, EntityBuildCatalog, MapZoneCatalog, PerkCategory, VehicleCatalog,
    VehicleZoneDistributions,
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
#[ignore = "read-only Build 42.23.0 character, zone, entity, and vehicle catalog smoke check (requires PZ_GAME_DIR)"]
fn smoke_build_42_23_core_catalogs() {
    let game_dir = pz_game_dir();

    // 1. Character occupations (25), traits (97), skill books (24), and canonical perks (35).
    let chars = CharacterCatalog::load_from_game_dir(&game_dir).unwrap();
    println!(
        "CHARACTER_CATALOG: occupations={} traits={} skill_books={} perks={}",
        chars.occupations().len(),
        chars.traits().len(),
        chars.skill_books().len(),
        CharacterCatalog::perks().len()
    );
    assert_eq!(chars.occupations().len(), 25);
    assert_eq!(chars.traits().len(), 97);
    assert_eq!(chars.skill_books().len(), 24);
    assert_eq!(CharacterCatalog::perks().len(), 35);

    let unemp = chars.occupation("base:unemployed").unwrap();
    assert_eq!(unemp.cost, 8);
    let vet = chars.occupation("base:veteran").unwrap();
    assert_eq!(vet.cost, -8);
    assert_eq!(vet.granted_traits, vec!["base:desensitized"]);
    let doctor = chars.occupation("base:doctor").unwrap();
    assert!(doctor.xp_boosts.contains(&("Doctor".to_owned(), 6)));
    let smither = chars.occupation("base:smither").unwrap();
    assert!(smither.free_recipes.len() >= 70);

    let strong = chars.trait_def("base:strong").unwrap();
    assert_eq!(strong.cost, 10);
    assert!(!strong.is_profession_trait);
    assert!(strong.exclusions.contains(&"base:weak".to_owned()));
    let vuw = chars.trait_def("base:very underweight").unwrap();
    assert!(vuw.is_profession_trait);
    assert_eq!(vuw.cost, 0);
    let smoker = chars.trait_def("base:smoker").unwrap();
    assert_eq!(smoker.cost, -3);
    assert!(smoker.exclusions.contains(&"base:athletic".to_owned()));

    for half_rate in ["Aiming", "Reloading", "LongBlade"] {
        let book = chars
            .skill_book(half_rate)
            .unwrap_or_else(|| panic!("missing half-rate skill book `{half_rate}`"));
        assert_eq!(book.multipliers, [1.5, 2.5, 4.0, 6.0, 8.0]);
    }
    let carp = chars.skill_book_for_perk("Woodwork").unwrap();
    assert_eq!(carp.name, "Carpentry");
    assert_eq!(carp.multipliers, [3.0, 5.0, 8.0, 12.0, 16.0]);
    let maint = chars.skill_book("Maintenance").unwrap();
    assert_eq!(maint.multipliers, [3.0, 5.0, 8.0, 12.0, 16.0]);

    let woodwork = CharacterCatalog::perk("Woodwork").unwrap();
    assert_eq!(woodwork.category, PerkCategory::Crafting);
    assert_eq!(woodwork.xp_deltas[0], 75);
    assert_eq!(woodwork.total_xp_for_level(10), 32_775);
    let strength = CharacterCatalog::perk("Strength").unwrap();
    assert!(strength.is_passive);
    assert_eq!(strength.xp_deltas[9], 150_000);
    assert_eq!(strength.total_xp_for_level(10), 487_500);

    // 2. Muldraugh map zones (9,686 ParkingStall) & VehicleZoneDefinition.lua tables.
    let zones = MapZoneCatalog::load_map_objects(&game_dir, "Muldraugh, KY").unwrap();
    let counts = zones.type_counts();
    let parking_stalls = zones.parking_stalls().count();
    let directional_stalls = zones.parking_stalls().filter(|z| z.dir.is_some()).count();
    println!(
        "MAP_ZONES: total={} parking_stalls={} directional_stalls={} nav={} town={} forest={} deep_forest={} farm={} farmland={} trailer_park={}",
        zones.len(),
        parking_stalls,
        directional_stalls,
        counts.get("Nav").copied().unwrap_or(0),
        counts.get("TownZone").copied().unwrap_or(0),
        counts.get("Forest").copied().unwrap_or(0),
        counts.get("DeepForest").copied().unwrap_or(0),
        counts.get("Farm").copied().unwrap_or(0),
        counts.get("FarmLand").copied().unwrap_or(0),
        counts.get("TrailerPark").copied().unwrap_or(0),
    );
    assert_eq!(parking_stalls, 9_686);
    assert!(directional_stalls > 1_000);
    assert!(counts.get("Nav").copied().unwrap_or(0) > 5_000);
    assert!(counts.get("TownZone").copied().unwrap_or(0) > 2_000);
    assert!(counts.get("Forest").copied().unwrap_or(0) > 2_000);
    assert!(counts.get("DeepForest").copied().unwrap_or(0) > 1_000);
    assert!(counts.get("Farm").copied().unwrap_or(0) > 100);
    assert!(counts.get("FarmLand").copied().unwrap_or(0) > 1_000);
    assert!(counts.get("TrailerPark").copied().unwrap_or(0) >= 40);

    let vz = VehicleZoneDistributions::load_from_game_dir(&game_dir).unwrap();
    let special_count = vz.iter().filter(|(_, t)| t.is_special_car).count();
    println!(
        "VEHICLE_ZONE_DIST: tables={} special_car_tables={}",
        vz.len(),
        special_count
    );
    assert!(vz.len() >= 45);
    assert_eq!(special_count, 16); // police, fire, ranger, ambulance + business..business12
    let ps = vz.get("parkingstall").unwrap();
    assert_eq!(ps.spawn_rate, 16.0);
    assert_eq!(ps.chance_to_spawn_key, 70.0);
    assert!(!ps.vehicles.is_empty());
    let jam_w = vz.get("trafficjamw").unwrap();
    assert_eq!(jam_w.chance_to_spawn_burnt, 80.0);
    assert_eq!(jam_w.chance_to_spawn_key, 20.0);
    assert!(!jam_w.vehicles.is_empty());
    let biz12 = vz.get("business12").unwrap();
    assert!(biz12.is_special_car);
    assert!(!biz12.vehicles.is_empty());
    let police = vz.get("police").unwrap();
    assert!(police.is_special_car);
    assert!(
        police
            .vehicles
            .iter()
            .any(|v| v.vehicle_type == "Base.CarLightsPolice")
    );

    // 3. Build 42 BuildRecipe entities (219).
    let entities = EntityBuildCatalog::load_from_game_dir(&game_dir).unwrap();
    let woodwork_count = entities
        .iter()
        .filter(|(_, e)| e.skill_required.iter().any(|(s, _)| s == "Woodwork"))
        .count();
    let welding_count = entities
        .iter()
        .filter(|(_, e)| e.skill_required.iter().any(|(s, _)| s == "MetalWelding"))
        .count();
    let masonry_count = entities
        .iter()
        .filter(|(_, e)| e.skill_required.iter().any(|(s, _)| s == "Masonry"))
        .count();
    let fluid_count = entities
        .iter()
        .filter(|(_, e)| e.fluid_capacity.is_some())
        .count();
    println!(
        "ENTITY_BUILD_CATALOG: total={} woodwork={} metalwelding={} masonry={} fluid_containers={}",
        entities.len(),
        woodwork_count,
        welding_count,
        masonry_count,
        fluid_count
    );
    assert_eq!(entities.len(), 219);
    assert_eq!(woodwork_count, 81);
    assert_eq!(welding_count, 38);
    assert_eq!(masonry_count, 14);
    let rc = entities.get("RainCollector").unwrap();
    assert_eq!(rc.fluid_capacity, Some(400.0));
    assert_eq!(rc.rain_factor, Some(0.4));
    assert_eq!(rc.sprites, vec!["carpentry_02_54"]);
    assert_eq!(rc.inputs.len(), 4);
    let rc_round = entities.get("RainCollectorRound").unwrap();
    assert_eq!(rc_round.fluid_capacity, Some(600.0));
    assert_eq!(rc_round.rain_factor, Some(0.25));
    let rc_closed = entities.get("RainCollectorRoundClosed").unwrap();
    assert_eq!(rc_closed.fluid_capacity, Some(600.0));
    assert_eq!(rc_closed.rain_factor, None);
    let piano = entities.get("Piano").unwrap();
    assert!(piano.sprites.len() >= 8);

    // 4. Extended VehicleCatalog (241 vehicles with additive physics fields).
    let vehicles = VehicleCatalog::load_from_game_dir(&game_dir).unwrap();
    let burnt_count = vehicles.iter().filter(|(_, v)| v.is_burnt).count();
    let trailer_count = vehicles.iter().filter(|(_, v)| v.is_trailer).count();
    let lightbar_count = vehicles.iter().filter(|(_, v)| v.has_lightbar).count();
    println!(
        "VEHICLE_EXTENDED: total={} burnt={} trailers={} lightbars={}",
        vehicles.len(),
        burnt_count,
        trailer_count,
        lightbar_count
    );
    assert_eq!(vehicles.len(), 241);
    assert_eq!(burnt_count, 20);
    assert_eq!(trailer_count, 5);
    assert!(lightbar_count >= 15);
    for (name, v) in vehicles.iter() {
        assert!(
            v.offroad_efficiency.is_finite(),
            "{name} offroad_efficiency"
        );
        assert!(
            v.player_damage_protection.is_finite(),
            "{name} player_damage_protection"
        );
    }

    let car = vehicles.get("Base.CarNormal").unwrap();
    assert_eq!(car.mechanic_type, 1);
    assert_eq!(car.engine_quality, 70);
    assert_eq!(car.engine_loudness, 80);
    assert_eq!(car.engine_repair_level, 4);
    assert_eq!(car.gear_ratio_count, 4);
    assert_eq!(car.offroad_efficiency, 1.0);
    assert_eq!(car.player_damage_protection, 1.0);
    assert!(!car.has_lightbar);
    assert!(!car.is_burnt);
    assert!(!car.is_trailer);
    assert_eq!(car.wheel_count, 4);

    let sport = vehicles.get("Base.SportsCar").unwrap();
    assert_eq!(sport.mechanic_type, 3);
    assert_eq!(sport.gear_ratio_count, 5);
    assert_eq!(sport.offroad_efficiency, 0.8);
    assert_eq!(sport.wheel_count, 4);

    let police_car = vehicles.get("Base.CarLightsPolice").unwrap();
    assert!(police_car.has_lightbar);
    assert_eq!(police_car.wheel_count, 4);

    let trailer = vehicles.get("Base.Trailer").unwrap();
    assert!(trailer.is_trailer);
    assert!(!trailer.is_burnt);
    assert_eq!(trailer.wheel_count, 2);

    let burnt = vehicles.get("Base.PickupBurnt").unwrap();
    assert!(burnt.is_burnt);
    assert!(!burnt.is_trailer);
    assert_eq!(burnt.wheel_count, 0);
}
