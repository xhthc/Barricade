use std::net::SocketAddr;
use std::time::{Duration, Instant};

use barricade_core::{ChunkCoord, OnlineId, PeerId, ServerTick, WorldPos};

use crate::config::ServerConfig;
use crate::rate_limit::{PeerRateLimiter, RateLimitVerdict::*};
use crate::session::{SessionManager, SessionState};
use crate::world::WorldState;

pub(crate) fn test_limiter() -> PeerRateLimiter {
    PeerRateLimiter::new(10, 10, 2, None)
}

#[test]
fn default_config_round_trips_through_toml() {
    let config = ServerConfig::default();
    assert_eq!(config.bind_addr.to_string(), "127.0.0.1:16261");
    assert_eq!(config.max_players, 32);
    assert_eq!(config.autosave_interval_secs, 60);
    assert_eq!(config.max_packets_per_sec, 512);
    assert_eq!(config.rate_limit_burst, 512);
    assert_eq!(config.rate_limit_disconnect_strikes, 20);
    assert!(!config.strict_unknown_packets);
    assert!(!config.zombies_enabled);
    assert_eq!(config.max_active_zombies, 512);
    assert_eq!(config.day_length_seconds, 3600);
    let encoded = toml::to_string(&config).unwrap();
    assert_eq!(toml::from_str::<ServerConfig>(&encoded).unwrap(), config);
}

#[test]
fn sandbox_accepts_native_toml_scalars_and_dotted_keys() {
    let text = "sandbox_preset = 'Rising'\n[sandbox]\nZombieLore.Strength = 3\nMuscleStrainFactor = 0.25\nPVP = true";
    let config: ServerConfig = toml::from_str(text).unwrap();
    assert_eq!(
        toml::from_str::<ServerConfig>(&toml::to_string(&config).unwrap()).unwrap(),
        config
    );
}

#[test]
fn save_overrides_merge_in_order_and_reject_bad_bounds() {
    let dir = crate::common::TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        sandbox: [("DayLength".into(), "4".into())].into(),
        ..Default::default()
    };
    std::fs::write(
        dir.0.join("SandboxVars.lua"),
        "SandboxVars = { DayLength=6, StatsDecrease=2, WaterShutModifier=-1 }",
    )
    .unwrap();
    let toml = dir.0.join("sandbox.toml");
    std::fs::write(
        &toml,
        "DayLength=3\nStatsDecrease=1\nZombieLore.Toughness=3\nFoodLoot=0.25\nPVP=true\n",
    )
    .unwrap();
    let (cfg, pvp) = config.load_sandbox(config.world_seed).unwrap();
    assert!(pvp.enabled);
    assert_eq!(cfg.get_i32("DayLength"), Some(4));
    assert_eq!(cfg.get_i32("StatsDecrease"), Some(1));
    assert_eq!(cfg.get_i32("WaterShutModifier"), Some(-1));
    assert_eq!(cfg.get_i32("ZombieLore.Toughness"), Some(3));
    assert_eq!(cfg.get_f32("FoodLootNew"), Some(0.25));
    for bad in [
        "ZombieLore.Toughness=5",
        "SafetyDisconnectDelay=-1",
        "PVP=42",
        "StatsDecrease=[]",
        "MuscleStrainFactor=nan",
    ] {
        std::fs::write(&toml, bad).unwrap();
        assert!(config.load_sandbox(config.world_seed).is_err(), "{bad}");
    }
}

#[test]
fn utility_modes_resolve_to_saved_world_days() {
    fn days(seed: u64, mode: i32, override_water: Option<i32>) -> (i32, i32) {
        let dir = crate::common::TestDir::new();
        let mut config = ServerConfig {
            save_dir: dir.0.clone(),
            sandbox: [
                ("WaterShut".into(), mode.to_string()),
                ("ElecShut".into(), mode.to_string()),
            ]
            .into(),
            ..Default::default()
        };
        if let Some(value) = override_water {
            config
                .sandbox
                .insert("WaterShutModifier".into(), value.to_string());
        }
        let mut world = WorldState::with_seed(seed);
        let (options, _) = world.configure_sandbox(&config).unwrap();
        (
            options.get_i32("WaterShutModifier").unwrap(),
            options.get_i32("ElecShutModifier").unwrap(),
        )
    }
    assert_eq!(days(17, 1, None), (-1, -1));
    assert_eq!(days(17, 9, None), (i32::MAX, i32::MAX));
    assert_eq!(days(17, 9, Some(41)), (41, i32::MAX));
    for (mode, water_min, power_min, max) in [
        (2, 0, 14, 30),
        (3, 0, 14, 60),
        (4, 0, 14, 180),
        (5, 0, 14, 360),
        (6, 0, 14, 1800),
        (7, 60, 60, 180),
        (8, 180, 180, 360),
    ] {
        let (water, power) = days(17, mode, None);
        assert!((water_min..max).contains(&water));
        assert!((power_min..max).contains(&power));
        assert_eq!(days(17, mode, None), (water, power));
    }
    assert_ne!(days(17, 6, None), days(29, 6, None));
}

#[test]
fn partial_config_keeps_unspecified_defaults() {
    let config: ServerConfig = toml::from_str("max_players = 8").unwrap();
    assert_eq!(
        config,
        ServerConfig {
            max_players: 8,
            ..ServerConfig::default()
        }
    );
    assert!(toml::from_str::<ServerConfig>("max_player = 8").is_err());
    let addr = SocketAddr::from(([127, 0, 0, 1], 12345));
    assert_eq!(
        ServerConfig::load(None, Some(addr)).unwrap().bind_addr,
        addr
    );
}

#[test]
fn validate_server_bounds() {
    for text in [
        "max_players = 0",
        "max_players = 1025",
        "max_active_zombies = 0",
        "max_active_zombies = 16385",
        "day_length_seconds = 0",
        "tick_rate_hz = 0",
        "tick_rate_hz = 121",
        "max_packets_per_sec = 0",
        "rate_limit_burst = 0",
        "rate_limit_disconnect_strikes = 0",
        "world_name = ''",
        "world_name = '  '",
        "server_name = '  '",
    ] {
        let config: ServerConfig = toml::from_str(text).unwrap();
        assert!(config.validate().is_err(), "{text}");
    }
    for text in [
        "max_players = 1\ntick_rate_hz = 1",
        "max_players = 1024\ntick_rate_hz = 120",
    ] {
        toml::from_str::<ServerConfig>(text)
            .unwrap()
            .validate()
            .unwrap();
    }
}

#[test]
fn fractional_refill_and_cumulative_strikes() {
    let now = Instant::now();
    let mut limiter = PeerRateLimiter::new(2, 3, 3, now);
    assert_eq!(limiter.check(now, 2), Allow);
    assert_eq!(limiter.check(now, 1), Allow);
    assert_eq!(limiter.check(now, 1), Drop { strikes: 1 });
    assert_eq!(
        limiter.check(now + Duration::from_millis(250), 1),
        Drop { strikes: 2 }
    );
    assert_eq!(limiter.check(now + Duration::from_millis(500), 1), Allow);
    assert_eq!(limiter.check(now + Duration::from_secs(60), 3), Allow);
    assert_eq!(
        limiter.check(now + Duration::from_secs(60), 1),
        Disconnect { strikes: 3 }
    );
}

#[test]
fn limiter_keeps_monotonic_time_and_caps_extreme_refills() {
    let now = Instant::now();
    let later = now + Duration::from_secs(86_400);
    let mut limiter = PeerRateLimiter::new(u32::MAX, u32::MAX, 10, now);
    assert_eq!(limiter.check(now, u32::MAX), Allow);
    assert_eq!(limiter.check(later, u32::MAX), Allow);
    assert_eq!(limiter.check(now, 1), Drop { strikes: 1 });
    assert_eq!(limiter.check(later, 1), Drop { strikes: 2 });
}

#[test]
fn hunger_and_well_fed_decay_are_bounded_and_quiet_between_updates() {
    let mut vitals = crate::world::CharacterSnapshot {
        health_from_food_timer: 5.0,
        ..Default::default()
    };
    let before = vitals.hunger;
    assert!(vitals.advance_metabolism_for_day(1.0, 3600, 1.0));
    assert!(vitals.hunger > before);
    assert!(vitals.health_from_food_timer < 5.0);
    assert!(vitals.advance_metabolism_for_day(100_000.0, 3600, 1.0));
    assert_eq!(vitals.hunger, 1.0);
    assert_eq!(vitals.health_from_food_timer, 0.0);
    assert!(!vitals.advance_metabolism_for_day(1.0, 3600, 1.0));
}

#[test]
fn sessions_reject_duplicates_and_recycle_ids_after_removal() {
    let mut sessions = SessionManager::new(2).unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], 4321));
    let admit = |sessions: &mut SessionManager, peer| {
        sessions.admit_peer(
            PeerId(peer),
            addr,
            peer,
            1400,
            ServerTick(8),
            test_limiter(),
        )
    };
    assert_eq!(admit(&mut sessions, 1), Some(OnlineId(0)));
    assert_eq!(admit(&mut sessions, 1), None);
    assert_eq!(admit(&mut sessions, 2), Some(OnlineId(1)));
    assert_eq!(admit(&mut sessions, 3), None);
    assert!(sessions.is_full());
    assert_eq!(sessions.len(), 2);
    let first = sessions.remove_peer(PeerId(1)).unwrap();
    assert_eq!(first.state, SessionState::Handshaking);
    assert_eq!(first.connected_at_tick, ServerTick(8));
    assert_eq!(first.last_activity_tick, ServerTick(8));
    assert!(sessions.remove_peer(PeerId(1)).is_none());
    for peer in 3..40_000 {
        assert_eq!(admit(&mut sessions, peer), Some(OnlineId(0)));
        sessions.remove_peer(PeerId(peer)).unwrap();
    }
    assert_eq!(sessions.get(PeerId(2)).unwrap().online_id, OnlineId(1));
    assert!(SessionManager::new(usize::MAX).is_err());
}

#[test]
fn sessions_use_fifo_online_id_recycling_and_monotonic_generation_fence() {
    let mut sessions = SessionManager::new(4).unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], 4321));
    let admit = |sessions: &mut SessionManager, peer| {
        sessions.admit_peer(
            PeerId(peer),
            addr,
            peer,
            1400,
            ServerTick(1),
            test_limiter(),
        )
    };
    assert_eq!(admit(&mut sessions, 1), Some(OnlineId(0)));
    assert_eq!(admit(&mut sessions, 2), Some(OnlineId(1)));
    let gen1 = sessions.get(PeerId(1)).unwrap().session_generation;
    let gen2 = sessions.get(PeerId(2)).unwrap().session_generation;
    assert!(gen2 > gen1);

    // Free OnlineId(0) -> FIFO must push it behind OnlineId(2) and OnlineId(3).
    sessions.remove_peer(PeerId(1)).unwrap();
    assert_eq!(admit(&mut sessions, 3), Some(OnlineId(2)));
    assert_eq!(admit(&mut sessions, 4), Some(OnlineId(3)));
    assert_eq!(admit(&mut sessions, 5), Some(OnlineId(0)));
    let gen5 = sessions.get(PeerId(5)).unwrap().session_generation;
    assert!(gen5 > gen2);
}

#[test]
fn chunk_membership_tracks_spawn_move_unsubscribe_and_despawn() {
    let mut world = WorldState::default();
    assert_eq!(world.advance_tick(), ServerTick(1));
    let a = OnlineId(0);
    let b = OnlineId(1);
    let chunk = ChunkCoord { x: -1, y: 1 };
    let other = ChunkCoord { x: 2, y: 3 };
    let pos = WorldPos {
        x: 0.0,
        y: 0.0,
        z: 0,
    };
    assert!(!world.set_chunk_interest(a, chunk, true));
    assert!(world.spawn_player(a, PeerId(1), "a".into(), pos));
    assert!(world.spawn_player(b, PeerId(2), "b".into(), pos));
    assert!(world.set_chunk_interest(a, chunk, true));
    assert!(world.set_chunk_interest(b, chunk, true));
    assert!(world.set_chunk_interest(a, other, true));
    assert!(!world.spawn_player(a, PeerId(3), "c".into(), pos));
    assert_eq!(world.subscribers_for_chunk(chunk).unwrap().len(), 2);
    let moved = WorldPos { x: 1.5, ..pos };
    assert!(world.update_player_pos(a, moved));
    assert!(!world.update_player_pos(a, WorldPos { x: f32::NAN, ..pos }));
    assert_eq!(world.player(a).unwrap().pos, moved);
    assert!(world.set_chunk_interest(b, chunk, false));
    assert!(world.player(b).unwrap().loaded_chunks.is_empty());
    assert!(world.subscribers_for_chunk(chunk).unwrap().contains(&a));
    world.set_chunk_interest(b, chunk, true);
    world.despawn_player(a).unwrap();
    assert!(world.player(a).is_none());
    assert!(world.subscribers_for_chunk(other).is_none());
    assert_eq!(world.subscribers_for_chunk(chunk).unwrap().len(), 1);
    assert!(world.subscribers_for_chunk(chunk).unwrap().contains(&b));
    world.despawn_player(b).unwrap();
    assert!(world.subscribers_for_chunk(chunk).is_none());
}
