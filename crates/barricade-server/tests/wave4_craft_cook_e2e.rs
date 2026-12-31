#![cfg(test)]
mod common;
#[path = "common/scenarios/stove29.rs"]
mod stove;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/wave.rs"]
pub mod wave;

use barricade_formats::CraftRecipeCatalog;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::FlatWorldChunkProvider;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::ItemId;

fn inventory(character_id: i16, recipe: &str, ids: Vec<i32>) -> HandcraftAction {
    let c = ContainerId::PlayerInventory(character_id);
    HandcraftAction {
        character_id,
        recipe: format!("Base.{recipe}"),
        containers: vec![c.clone()],
        items: ids.into_iter().map(|id| (c.clone(), id)).collect(),
        manual: Default::default(),
        variable_ratio: 1.0,
        eat_percentage: 0.0,
    }
}

#[test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
fn installed_recipes_define_times_outputs_and_tool_retention() {
    let catalog = CraftRecipeCatalog::load_from_game_dir(&wave::game()).unwrap();
    assert_eq!(catalog.len(), 965);
    let rip = catalog.get("RipSheets").unwrap();
    assert_eq!(rip.time, 40.0);
    assert_eq!(rip.outputs[0].count, 10.0);
    assert!(
        rip.inputs[0]
            .tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case("base:sheet"))
    );
    let patty = catalog.get("MakeMeatPatty").unwrap();
    assert_eq!(patty.inputs[0].count, 40.0);
    assert_eq!(patty.outputs[0].item, "Base.MeatPatty");
    let opener = catalog.get("OpenCannedFood").unwrap();
    assert!(opener.inputs[0].mode_keep);
    assert_eq!(opener.outputs[0].item, "mapper:canSorts");
    let disinfect = catalog.get("DisinfectBandage").unwrap();
    assert!(disinfect.inputs[0].mode_destroy);
    assert!(catalog.get("RipClothing").is_some());
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn three_native_recipes_preserve_the_opener_and_mint_exact_outputs() {
    let (dir, ids) = wave::seed(&[
        "Base.Sheet",
        "Base.MincedMeat",
        "Base.TinOpener",
        "Base.TinnedBeans",
    ]);
    let server = wave::start(
        ServerConfig {
            game_dir: Some(wave::game()),
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (mut owner, player) = wave::join(&server, true, wave::NAME).await;
    wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    for (tx, recipe, input, duration, expected_add) in [
        (1, "RipSheets", vec![ids[0]], 4000, 10),
        (2, "MakeMeatPatty", vec![ids[1]], 3000, 1),
        (3, "OpenCannedFood", vec![ids[2], ids[3]], 10000, 1),
    ] {
        let mut action = inventory(player, recipe, input);
        if recipe == "OpenCannedFood" {
            action.eat_percentage = 50.;
        }
        let request = TimedAction::Handcraft(action);
        let (actual, updates) = wave::run_action(&mut owner, tx, request.clone()).await;
        assert_eq!(actual, duration);
        let mut minted = std::collections::BTreeSet::new();
        for f in updates
            .iter()
            .filter(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
        {
            let add = AddInventoryItemToContainerPacket::decode(&f.payload).unwrap();
            assert_eq!(add.container, Some(ContainerId::PlayerInventory(player)));
            for item in add.items {
                for id in std::iter::once(item.item_id).chain(item.stack_ids) {
                    assert!(minted.insert(id), "{recipe}: duplicate output ID");
                }
            }
        }
        assert_eq!(
            minted.len(),
            expected_add,
            "{recipe}: published output count"
        );
        if recipe == "OpenCannedFood" {
            let cmd = updates.iter().find(|f| f.id == CLIENT_COMMAND).unwrap();
            let mut r = barricade_protocol::PacketReader::new(&cmd.payload);
            assert_eq!(r.read_pz_string_i16().unwrap(), "recipe");
            assert_eq!(r.read_pz_string_i16().unwrap(), "openAndEat");
            assert!(r.read_bool().unwrap());
            assert_eq!(r.read_i32_be().unwrap(), 3);
            let mut args = std::collections::BTreeMap::new();
            for _ in 0..3 {
                assert_eq!(r.read_u8().unwrap(), 0);
                let name = r.read_pz_string_i16().unwrap();
                assert_eq!(r.read_u8().unwrap(), 1);
                args.insert(name, r.read_f64_be().unwrap());
            }
            assert_eq!(args["onlineID"], f64::from(player));
            assert_eq!(args["itemId"], f64::from(*minted.first().unwrap()));
            assert_eq!(args["eatPercentage"], 0.5);
            r.ensure_eof().unwrap();
        }
        wave::send_action(&mut owner, tx + 10, request).await;
        assert_eq!(
            wave::action_reply(&mut owner, tx + 10).await,
            TimedAction::Reject,
            "reusing spent {recipe} ingredients"
        );
    }
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let profile = world.profile(wave::NAME).unwrap();
    assert!(profile.inventory_items.contains(&ItemId(ids[2] as u64)));
    let mut counts = std::collections::BTreeMap::new();
    for &id in &profile.inventory_items {
        let ty = &world.get_item(id).unwrap().full_type;
        *counts.entry(ty.as_str()).or_insert(0_u32) += 1;
    }
    assert_eq!(
        counts,
        [
            ("Base.RippedSheets", 10),
            ("Base.MeatPatty", 1),
            ("Base.OpenBeans", 1),
            ("Base.TinOpener", 1)
        ]
        .into()
    );
}

#[path = "common/tz31/house.rs"]
mod house31;
