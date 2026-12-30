use super::*;
use crate::{
    chunks::FlatWorldChunkProvider, config::ServerConfig, item_factory::ItemFactory,
    world::snapshot,
};
use barricade_formats::{ItemCatalog, OutfitCatalog};
use std::collections::BTreeSet;

#[test]
#[ignore = "reads installed vanilla clothing from PZ_GAME_DIR"]
fn installed_outfit_death_links_loot_and_reload() {
    let root = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").expect("set PZ_GAME_DIR"));
    let items = ItemCatalog::load_dir(&root.join("media/scripts"))
        .unwrap()
        .catalog;
    let outfits = OutfitCatalog::load_from_game_dir(&root, &items).unwrap();
    let mut world = WorldState::default();
    let pos = WorldPos {
        x: 8.5,
        y: 7.5,
        z: 0,
    };
    let mut handler = ProtocolHandler::new(
        &ServerConfig::default(),
        Box::new(FlatWorldChunkProvider),
        pos,
        &mut world,
    )
    .unwrap();
    handler.items = ItemFactory::from_catalog(items).unwrap();
    handler.outfits = Some(outfits);
    let id = OnlineId(3);
    let inventory = ContainerKey::PlayerInventory(id);
    assert!(world.spawn_player(id, PeerId(7), "looter".into(), pos));
    let pose = CorpsePose {
        outfit_id: 0x00400001,
        ..Default::default()
    };
    let body = world.create_corpse(pos, 17, pose).unwrap();
    let key = world.corpse(body).unwrap().key();
    handler
        .populate_body(&mut world, body, pose.outfit_id)
        .unwrap();
    let death = |w: &WorldState| {
        let (death, inventory, _) = handler
            .death(w, body, CharacterId::Zombie(17), CharacterId::Unknown)
            .unwrap();
        let packet = ZombieDeathPacket { death, inventory }.encode().unwrap();
        ZombieDeathPacket::decode(&packet.payload)
            .unwrap()
            .inventory
    };
    let before = death(&world);
    let expected = handler
        .outfits
        .as_ref()
        .unwrap()
        .resolve_outfit_id(pose.outfit_id);
    assert!(expected.len() >= 2);
    assert_eq!(before.worn.len(), expected.len());
    let mut ids = BTreeSet::new();
    for (slot, index) in &before.worn {
        let wire = &before.items[*index as usize];
        let item = world.get_item(ItemId(wire.item_id as u64)).unwrap();
        let piece = expected
            .iter()
            .find(|e| &e.body_location == slot && e.full_type == item.full_type)
            .unwrap();
        let saved = world.outfit_visual(item.id).unwrap();
        assert_eq!(
            saved.textures,
            [piece.base_texture, piece.texture_choice].map(|i| u8::try_from(i).ok())
        );
        assert_eq!(saved.tint, piece.tint_rgb);
        assert!(ids.insert(item.id));
        assert_eq!(
            handler.items.registry_id(&piece.full_type),
            Some(wire.registry_id)
        );
    }
    handler
        .populate_body(&mut world, body, pose.outfit_id)
        .unwrap();
    assert_eq!(before, death(&world));
    let picked = *ids.first().unwrap();
    let raw = handler
        .items
        .encode_wire_item_blob(world.get_item(picked).unwrap(), &world)
        .unwrap()
        .unwrap();
    world.transfer_item(picked, key, inventory, id).unwrap();
    assert!(world.transfer_item(picked, key, inventory, id).is_err());
    let reduced = death(&world);
    assert_eq!(reduced.worn.len() + 1, before.worn.len());
    assert!(reduced.items.iter().all(|i| i.item_id as u64 != picked.0));
    let bytes = snapshot::encode(&world, "outfit").unwrap();
    let mut saved = snapshot::decode(bytes.as_slice(), 5).unwrap().world;
    assert_eq!(reduced, death(&saved));
    assert!(saved.spawn_player(id, PeerId(77), "looter".into(), pos));
    assert_eq!(saved.get_item(picked).unwrap().location, inventory);
    assert_eq!(
        Some(raw),
        handler
            .items
            .encode_wire_item_blob(saved.get_item(picked).unwrap(), &saved)
            .unwrap()
    );
    assert!(saved.transfer_item(picked, key, inventory, id).is_err());
    println!(
        "outfit_id={:#x} unique_worn={} corpse_items={} restored_worn={}",
        pose.outfit_id,
        ids.len(),
        before.items.len(),
        reduced.worn.len()
    );
}
