use barricade_formats::SandboxConfig;
use std::path::PathBuf;

#[test]
#[ignore = "requires local Project Zomboid 42.23.0"]
fn every_stock_preset_has_the_complete_wire_layout() {
    let root = PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let names = SandboxConfig::list_presets(&root).unwrap();
    assert_eq!(names.len(), 5);
    let base = SandboxConfig::load_from_game_dir(&root, "apocalypse").unwrap();
    assert_eq!(base.get("LootItemRemovalList"), Some(""));
    for name in &names {
        let config = SandboxConfig::load_from_game_dir(&root, &name.to_lowercase()).unwrap();
        assert_eq!(&config.preset, name);
        assert_eq!(config.version, 6);
        assert_eq!(config.options.len(), 269);
        assert!(
            config
                .options
                .iter()
                .zip(&base.options)
                .all(|(a, b)| a.0 == b.0)
        );
        assert!(
            config
                .get_f32("ZombieConfig.PopulationMultiplier")
                .is_some()
        );
        println!("{name}: {} options", config.options.len());
    }
    let error = SandboxConfig::load_from_game_dir(&root, "missing")
        .unwrap_err()
        .to_string();
    assert!(names.iter().all(|n| error.contains(n)));
}
