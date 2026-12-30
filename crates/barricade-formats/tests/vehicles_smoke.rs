//! Read-only smoke test verifying Build 42.23.0 vanilla vehicle scripts against `PZ_GAME_DIR`.

use std::path::PathBuf;

use barricade_formats::VehicleCatalog;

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
#[ignore = "read-only Build 42.23.0 vanilla vehicle catalog smoke check (requires PZ_GAME_DIR)"]
fn smoke_build_42_23_vanilla_vehicles() {
    let game_dir = pz_game_dir();
    let catalog = VehicleCatalog::load_from_game_dir(&game_dir).unwrap();

    let with_trunk = catalog.iter().filter(|(_, v)| v.trunk_capacity > 0).count();
    let with_gas_tank = catalog
        .iter()
        .filter(|(_, v)| v.gas_tank_capacity > 0.0)
        .count();
    let with_passengers = catalog
        .iter()
        .filter(|(_, v)| !v.passenger_ids.is_empty())
        .count();
    println!(
        "VEHICLE_CATALOG: total={} with_trunk={} with_gas_tank={} with_passengers={}",
        catalog.len(),
        with_trunk,
        with_gas_tank,
        with_passengers
    );
    assert!(
        catalog.len() >= 200,
        "expected >= 200 vanilla Build 42.23.0 vehicles, got {}",
        catalog.len()
    );

    for (full_type, def) in catalog.iter() {
        assert!(!full_type.is_empty());
        assert!(def.mass.is_finite(), "{full_type} mass must be finite");
        assert!(
            def.engine_force.is_finite(),
            "{full_type} engine_force must be finite"
        );
        assert!(
            def.max_speed.is_finite(),
            "{full_type} max_speed must be finite"
        );
        assert!(
            def.gas_tank_capacity.is_finite(),
            "{full_type} gas_tank_capacity must be finite"
        );
        assert!(
            def.extents.iter().all(|v| v.is_finite()),
            "{full_type} extents must be finite"
        );
    }

    let car = catalog
        .get("Base.CarNormal")
        .expect("Base.CarNormal must exist");
    assert_eq!(car.seats, 4);
    assert_eq!(car.mass, 800.0);
    assert_eq!(car.engine_force, 4000.0);
    assert_eq!(car.max_speed, 90.0);
    assert_eq!(car.trunk_capacity, 55);
    assert_eq!(car.gas_tank_capacity, 49.0);
    assert_eq!(car.passenger_ids.len(), 4);
    assert!(car.parts.iter().any(|p| p.id == "TruckBed"));
    assert!(car.parts.iter().any(|p| p.id == "GasTank"));
    assert!(car.parts.iter().any(|p| p.id == "Engine"));
    assert!(car.parts.iter().any(|p| p.id == "Battery"));

    let pickup_van = catalog
        .get("Base.PickUpVan")
        .expect("Base.PickUpVan must exist");
    assert_eq!(pickup_van.seats, 2);
    assert_eq!(pickup_van.mass, 1104.0);
    assert_eq!(pickup_van.trunk_capacity, 130);
    assert_eq!(pickup_van.gas_tank_capacity, 65.0);
    assert_eq!(pickup_van.passenger_ids.len(), 2);

    let step_van = catalog
        .get("Base.StepVan")
        .expect("Base.StepVan must exist");
    assert_eq!(step_van.seats, 2);
    assert_eq!(step_van.mass, 1160.0);
    assert_eq!(step_van.trunk_capacity, 160);
    assert_eq!(step_van.gas_tank_capacity, 65.0);
    assert_eq!(step_van.passenger_ids.len(), 2);

    for sample in [
        "Base.CarNormal",
        "Base.PickUpVan",
        "Base.StepVan",
        "Base.SportsCar",
        "Base.VanSeats",
        "Base.Trailer",
        "Base.PickupBurnt",
    ] {
        let def = catalog
            .get(sample)
            .unwrap_or_else(|| panic!("expected sample vehicle `{sample}`"));
        println!(
            "VEHICLE_SAMPLE {sample}: seats={} mass={} engine_force={} max_speed={} extents={:?} trunk={} gas_tank={} parts={} passengers={:?}",
            def.seats,
            def.mass,
            def.engine_force,
            def.max_speed,
            def.extents,
            def.trunk_capacity,
            def.gas_tank_capacity,
            def.parts.len(),
            def.passenger_ids
        );
    }
}
