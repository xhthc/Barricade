use super::*;
use crate::{chunks::FlatWorldChunkProvider, config::ServerConfig};

#[test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
fn craft_inputs_rechecked_at_commit_and_partials_keep_first_cooking_progress() {
    let mut w = WorldState::default();
    let pos = WorldPos {
        x: 1.5,
        y: 1.5,
        z: 0,
    };
    let cfg = ServerConfig {
        game_dir: Some(std::env::var_os("PZ_GAME_DIR").unwrap().into()),
        ..Default::default()
    };
    let mut h = ProtocolHandler::new(&cfg, Box::new(FlatWorldChunkProvider), pos, &mut w).unwrap();
    let mut sessions = SessionManager::new(1).unwrap();
    let peer = PeerId(7);
    let actor = sessions
        .admit_peer(
            peer,
            ([127, 0, 0, 1], 722).into(),
            1,
            1400,
            w.tick(),
            crate::tests::test_limiter(),
        )
        .unwrap();
    sessions.get_mut(peer).unwrap().state = SessionState::InWorld;
    assert!(w.spawn_player(actor, peer, "cook".into(), pos));
    let inv = ContainerKey::PlayerInventory(actor);
    let action = |name: &str, ids: &[ItemId]| {
        let c = ContainerId::PlayerInventory(actor.0);
        HandcraftAction {
            character_id: actor.0,
            recipe: format!("Base.{name}"),
            containers: vec![c.clone()],
            items: ids.iter().map(|id| (c.clone(), id.0 as i32)).collect(),
            manual: Default::default(),
            variable_ratio: 1.,
            eat_percentage: 0.,
        }
    };
    let run = |h: &mut ProtocolHandler,
               w: &mut WorldState,
               sessions: &mut SessionManager,
               a: &HandcraftAction| {
        assert!(h.start_craft(sessions, w, peer, actor, 1, a).is_ok());
        let due = h.crafting.pending.get(&peer).unwrap().due;
        let mut out = Vec::new();
        h.poll_crafting(due, sessions, w, &mut out);
        assert!(h.reserved_items.is_empty());
        out
    };
    let dirty = w.mint_item("Base.BandageDirty", 10, inv).unwrap();
    let bottle = w.mint_item("Base.BottleCrafted", 10, inv).unwrap();
    let clean = action("CleanBandage", &[dirty, bottle]);
    w.record_water(bottle, 0.49);
    assert!(h.start_craft(&sessions, &w, peer, actor, 1, &clean).is_ok());
    assert!(!h.craft_pending(peer));
    w.record_water(bottle, 1.);
    let id = ItemId(w.next_item_id());
    run(&mut h, &mut w, &mut sessions, &clean);
    assert_eq!(w.get_item(id).unwrap().full_type, "Base.Bandage");
    assert_eq!(w.survival_item(bottle).unwrap().water, Some(0.5));
    let disinfect = action("DisinfectBandage", &[id, bottle]);
    let water = |heat| FoodThermal {
        heat,
        ..Default::default()
    };
    w.apply_food_thermal(bottle, water(2.));
    assert!(
        h.start_craft(&sessions, &w, peer, actor, 1, &disinfect)
            .is_ok()
    );
    let due = h.crafting.pending.get(&peer).unwrap().due;
    w.apply_food_thermal(bottle, water(1.6));
    h.poll_crafting(due, &mut sessions, &mut w, &mut Vec::new());
    assert_eq!(w.get_item(id).unwrap().full_type, "Base.Bandage");
    assert_eq!(w.survival_item(bottle).unwrap().water, Some(0.5));
    w.apply_food_thermal(bottle, water(1.61));
    let output = ItemId(w.next_item_id());
    run(&mut h, &mut w, &mut sessions, &disinfect);
    assert_eq!(w.get_item(output).unwrap().full_type, "Base.AlcoholBandage");
    assert_eq!(w.survival_item(bottle).unwrap().water, Some(0.));
    let shirt = w
        .mint_item("Base.Tshirt_DefaultTEXTURE_TINT", 0, inv)
        .unwrap();
    let rip = action("RipClothing", &[shirt]);
    let slot = "base:tshirt".to_owned();
    sessions.get_mut(peer).unwrap().character.worn_items.insert(
        slot.clone(),
        (shirt, "Base.Tshirt_DefaultTEXTURE_TINT".into()),
    );
    assert!(h.start_craft(&sessions, &w, peer, actor, 1, &rip).is_ok());
    assert!(!h.craft_pending(peer));
    sessions
        .get_mut(peer)
        .unwrap()
        .character
        .worn_items
        .remove(&slot);
    run(&mut h, &mut w, &mut sessions, &rip);
    assert!(
        (2..=5).contains(
            &w.items_in_container(inv)
                .iter()
                .filter(|r| r.full_type == "Base.RippedSheets")
                .count()
        )
    );
    let raw = w.mint_item("Base.MincedMeat", 10, inv).unwrap();
    let cooked = w.mint_item("Base.MincedMeat", 10, inv).unwrap();
    w.set_food_fraction(cooked, 0.5);
    w.apply_food_thermal(
        cooked,
        FoodThermal {
            heat: 2.,
            cooking_time: 56.,
            cooked: true,
            burnt: false,
        },
    );
    let mut patty = action("MakeMeatPatty", &[raw, cooked]);
    patty
        .manual
        .insert(0, patty.items.iter().rev().cloned().collect());
    let output = ItemId(w.next_item_id());
    run(&mut h, &mut w, &mut sessions, &patty);
    assert_eq!(w.food_fraction(raw), 0.5);
    assert!(w.get_item(cooked).is_none());
    assert_eq!(
        w.food_thermal(output),
        FoodThermal {
            cooked: true,
            cooking_time: 56.,
            ..Default::default()
        }
    );
}
