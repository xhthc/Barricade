//! Full-list clothing replacement. Starter items live in the saved character inventory;
//! world items live in the ownership index and must reach the client before this packet.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use barricade_core::OnlineId;
use barricade_formats::ItemClass;
use barricade_protocol::packets::{
    BodyPartState, CreatePlayerResponse, STARTER_ITEM_BASE, SyncClothingItem, SyncClothingPacket,
};
use barricade_protocol::{GamePacketFrame, ProtocolError};

use super::ProtocolHandler;
#[path = "clothing_extra.rs"]
mod extra;
use crate::session::PeerSession;
use crate::world::{CharacterSnapshot, ContainerKey, ItemId, WorldState};

#[derive(Default)]
pub(super) struct ClothingRules(BTreeSet<(String, String)>);

impl ClothingRules {
    pub(super) fn load(root: Option<&Path>) -> Result<Self, crate::config::ConfigError> {
        let Some(root) = root else {
            return Ok(Self::default());
        };
        let path = root.join("media/lua/shared/NPCs/BodyLocations.lua");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(crate::config::ConfigError::Read { path, source }),
        };
        Ok(Self::parse(&text))
    }

    fn parse(text: &str) -> Self {
        let mut rules = BTreeSet::new();
        let location = |arg: &str| {
            let code = arg.trim().strip_prefix("ItemBodyLocation.")?;
            code.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                .then(|| {
                    // ItemBodyLocation's registered ResourceLocations do not uniformly drop underscores.
                    let name = match code {
                        "CALF_LEFT" | "CALF_LEFT_TEXTURE" | "CALF_RIGHT" | "CALF_RIGHT_TEXTURE"
                        | "JACKET_BULKY" | "JACKET_DOWN" | "KNEE_LEFT" | "KNEE_RIGHT"
                        | "NECK_TEXTURE" | "PANTS_SKINNY" => code.to_ascii_lowercase(),
                        "FORE_ARM_LEFT" => "forearm_left".into(),
                        "FORE_ARM_RIGHT" => "forearm_right".into(),
                        "JACKET_HAT_BULKY" => "jackethat_bulky".into(),
                        _ => code.replace('_', "").to_ascii_lowercase(),
                    };
                    format!("base:{name}")
                })
        };
        for line in text.lines() {
            let code = line.split("--").next().unwrap_or("").trim();
            let Some((a, b)) = code
                .strip_prefix("group:setExclusive(")
                .and_then(|s| s.split_once(')'))
                .and_then(|(args, _)| args.split_once(','))
            else {
                continue;
            };
            if let (Some(a), Some(b)) = (location(a), location(b)) {
                rules.insert((a.clone(), b.clone()));
                rules.insert((b, a));
            }
        }
        Self(rules)
    }

    /// Legacy v5 profiles saved starter slots and looted slots independently.
    pub(super) fn reconcile_legacy(
        &self,
        player: &mut CreatePlayerResponse,
        character: &CharacterSnapshot,
    ) -> Result<(), ProtocolError> {
        for location in character.worn_items.keys() {
            player.replace_starter_worn(location, None, |a, b| self.conflicts(a, b))?;
        }
        Ok(())
    }

    fn conflicts(&self, a: &str, b: &str) -> bool {
        a == b || self.0.contains(&(a.to_owned(), b.to_owned()))
    }
}

fn invalid() -> ProtocolError {
    ProtocolError::InvalidField("incomplete worn inventory")
}

// A reconnect remaps descriptor-dependent starter IDs; the inventory index does not change.
fn visual_key(player: &CreatePlayerResponse, id: ItemId) -> Option<ItemId> {
    if id.0 < STARTER_ITEM_BASE as u64 {
        return Some(id);
    }
    player
        .starter_clothing(i32::try_from(id.0).ok()?)
        .map(|(i, _)| ItemId(STARTER_ITEM_BASE as u64 + u64::from(i) + 1))
}

fn description(
    id: i32,
    location: &str,
    full_type: &str,
    textures: [Option<u8>; 2],
    tint: Option<[u8; 3]>,
) -> SyncClothingItem {
    // Null ItemVisual/colour: use the exact vanilla ItemDescription constructor sentinels.
    let [base, choice] = textures.map(|n| n.map_or(-1, i32::from));
    let [r, g, b] = tint.unwrap_or([255; 3]).map(|c| f32::from(c) / 255.);
    SyncClothingItem {
        item_id: id,
        body_location: location.into(),
        full_type: full_type.into(),
        texture_choice: choice,
        base_texture: base,
        tint: [r, g, b, 1.],
        patches: Vec::new(),
    }
}

// BodyPartType.getBandageModel in ordinal order.
const LIMBS: [&str; 17] = [
    "LeftHand",
    "RightHand",
    "LeftLowerArm",
    "RightLowerArm",
    "LeftUpperArm",
    "RightUpperArm",
    "Chest",
    "Abdomen",
    "Head",
    "Neck",
    "Groin",
    "LeftUpperLeg",
    "RightUpperLeg",
    "LeftLowerLeg",
    "RightLowerLeg",
    "LeftFoot",
    "RightFoot",
];

fn project_bandages(
    packet: &mut SyncClothingPacket,
    player: &CreatePlayerResponse,
    parts: &[BodyPartState; 17],
) -> Result<(), ProtocolError> {
    for (index, (limb, part)) in LIMBS
        .iter()
        .zip(parts)
        .enumerate()
        .filter(|(_, (_, part))| part.bandaged)
    {
        let dirty = part.bandage_life <= 0.0;
        // The native clothing receiver creates a missing worn item by ID and type,
        // but reuses an existing ID. Distinguish the two variants to force replacement.
        let offset = index as i32 * 2 + i32::from(dirty);
        let id = (0..128)
            .map(|salt| i32::MAX - offset - 34 * salt)
            .find(|&id| {
                id >= STARTER_ITEM_BASE
                    && !player.has_inventory_id(id)
                    && packet.items.iter().all(|i| i.item_id != id)
            })
            .ok_or(ProtocolError::InvalidField("bandage visual id"))?;
        let kind = format!("Base.Bandage_{}{}", limb, if dirty { "_Blood" } else { "" });
        packet
            .items
            .push(description(id, "base:bandage", &kind, [None; 2], None));
    }
    Ok(())
}

fn full_set(
    subject: OnlineId,
    player: &CreatePlayerResponse,
    character: &CharacterSnapshot,
    bandages: Option<&[BodyPartState; 17]>,
) -> Result<SyncClothingPacket, ProtocolError> {
    let mut items = Vec::new();
    for worn in player.starter_outfit() {
        let worn = worn?;
        let visual = worn.visual;
        if character.worn_items.contains_key(worn.location) {
            continue;
        }
        items.push(description(
            worn.item_id,
            worn.location,
            &visual.full_type,
            visual.textures,
            visual.tint,
        ));
    }
    for (location, (id, full_type)) in &character.worn_items {
        items.push(description(
            i32::try_from(id.0).map_err(|_| invalid())?,
            location,
            full_type,
            [None; 2],
            None,
        ));
    }
    let mut ids = BTreeSet::new();
    for item in &mut items {
        if !ids.insert(item.item_id) {
            return Err(invalid());
        }
        let key = visual_key(
            player,
            ItemId(u64::try_from(item.item_id).map_err(|_| invalid())?),
        )
        .ok_or_else(invalid)?;
        if let Some(saved) = character.worn_visuals.get(&key) {
            if saved.full_type != item.full_type || saved.body_location != item.body_location {
                return Err(invalid());
            }
            item.tint = saved.tint;
            item.base_texture = saved.base_texture;
            item.texture_choice = saved.texture_choice;
            item.patches.clone_from(&saved.patches);
        }
    }
    let mut packet = SyncClothingPacket {
        player_id: subject.0,
        items,
    };
    if let Some(parts) = bandages {
        project_bandages(&mut packet, player, parts)?;
    }
    Ok(packet)
}

impl ProtocolHandler {
    pub(super) fn clothing_frame(
        session: &PeerSession,
        parts: &[BodyPartState; 17],
    ) -> Result<GamePacketFrame, ProtocolError> {
        let player = session.appearance.as_ref().ok_or_else(invalid)?;
        full_set(session.online_id, player, &session.character, Some(parts))?.encode()
    }

    pub(super) fn wearable_slot(
        &self,
        session: &PeerSession,
        world: &WorldState,
        id: ItemId,
    ) -> Option<String> {
        let player = session.appearance.as_ref()?;
        if let Some((_, registry)) = player.starter_clothing(i32::try_from(id.0).ok()?) {
            return self.items.worn_metadata(registry.registry_id).map(|m| m.0);
        }
        let record = world.get_item(id)?;
        (record.location == ContainerKey::PlayerInventory(session.online_id)
            && record.condition > 0)
            .then(|| self.items.body_location_for_type(&record.full_type))
            .flatten()
    }

    pub(super) fn apply_wear(
        &self,
        session: &mut PeerSession,
        world: &WorldState,
        id: ItemId,
        location: &str,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        if self.wearable_slot(session, world, id).as_deref() != Some(location) {
            return Ok(None);
        }
        let player = session.appearance.as_mut().ok_or_else(invalid)?;
        let raw = i32::try_from(id.0).map_err(|_| invalid())?;
        let starter_item = player.starter_clothing(raw);
        let starter = starter_item.map(|(i, _)| i);
        let mut candidate = full_set(session.online_id, player, &session.character, None)?;
        if candidate.items.iter().any(|i| i.item_id == raw) {
            return Ok(None);
        }
        candidate
            .items
            .retain(|i| !self.clothing_rules.conflicts(&i.body_location, location));
        let outfit = world.outfit_visual(id);
        let next = if let Some((_, entry)) = starter_item {
            let barricade_protocol::packets::SpawnItemKind::Clothing { visual, .. } = &entry.kind
            else {
                return Err(invalid());
            };
            description(
                raw,
                location,
                &visual.full_type,
                visual.textures,
                visual.tint,
            )
        } else {
            description(
                raw,
                location,
                &world.get_item(id).ok_or_else(invalid)?.full_type,
                outfit.map_or([None; 2], |v| v.textures),
                outfit.and_then(|v| v.tint),
            )
        };
        candidate.items.push(next);
        // Validate the entire replacement (both count and byte budget) before mutating ownership.
        let mut wire = candidate.clone();
        project_bandages(&mut wire, player, &session.parts)?;
        let Ok(frame) = wire.encode() else {
            return Ok(None);
        };
        let worn = candidate.items.pop().ok_or_else(invalid)?;
        let character = &mut session.character;
        let mut displaced: Vec<_> = player
            .replace_starter_worn(location, starter, |a, b| {
                self.clothing_rules.conflicts(a, b)
            })?
            .into_iter()
            .map(|idx| ItemId(STARTER_ITEM_BASE as u64 + u64::from(idx) + 1))
            .collect();
        character.worn_items.retain(|slot, (i, _)| {
            let keep = !self.clothing_rules.conflicts(slot, location);
            if !keep {
                displaced.push(*i);
            }
            keep
        });
        for i in displaced {
            character.worn_visuals.remove(&i);
        }
        if starter.is_none() {
            character
                .worn_items
                .insert(location.into(), (id, worn.full_type.clone()));
            if outfit.is_some() {
                character.worn_visuals.insert(id, worn);
            }
        }
        // The container branch of ISWearClothing.complete explicitly removes it from the hands.
        if world
            .get_item(id)
            .and_then(|i| self.items.typed_stats(&i.full_type))
            .is_some_and(|s| s.class == ItemClass::Container)
        {
            if character.primary_hand == Some(id) {
                character.primary_hand = None;
            }
            if character.secondary_hand == Some(id) {
                character.secondary_hand = None;
            }
        }
        Ok(Some(frame))
    }

    pub(super) fn remove_worn(
        session: &mut PeerSession,
        id: ItemId,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        let Some(player) = session.appearance.as_mut() else {
            return Ok(None);
        };
        let removed_starter = i32::try_from(id.0).is_ok_and(|raw| player.remove_starter_worn(raw));
        let ch = &mut session.character;
        let prev = ch.worn_items.len();
        ch.worn_items.retain(|_, (i, _)| *i != id);
        if !removed_starter && ch.worn_items.len() == prev {
            return Ok(None);
        }
        if let Some(key) = visual_key(player, id) {
            ch.worn_visuals.remove(&key);
        }
        Self::clothing_frame(session, &session.parts).map(Some)
    }

    pub(super) fn accept_clothing(
        &self,
        session: &mut PeerSession,
        request: SyncClothingPacket,
    ) -> Result<GamePacketFrame, ProtocolError> {
        let player = session.appearance.as_ref().ok_or_else(invalid)?;
        let expected = full_set(session.online_id, player, &session.character, None)?;
        let mut projected = expected.clone();
        project_bandages(&mut projected, player, &session.parts)?;
        if request.player_id != 0 {
            return Err(invalid());
        }
        let ordinary: Vec<_> = request
            .items
            .into_iter()
            .filter(|item| {
                !projected
                    .items
                    .iter()
                    .skip(expected.items.len())
                    .any(|visual| {
                        visual.item_id == item.item_id
                            && visual.full_type == item.full_type
                            && visual.body_location == item.body_location
                    })
            })
            .collect();
        if ordinary.len() != expected.items.len() {
            return Err(invalid());
        }
        let expected: BTreeMap<_, _> = expected.items.iter().map(|i| (i.item_id, i)).collect();
        let mut visuals = BTreeMap::new();
        for mut item in ordinary {
            let owned = expected.get(&item.item_id).ok_or_else(invalid)?;
            if item.full_type != owned.full_type
                || item.body_location != owned.body_location
                || !(-1..=127).contains(&item.texture_choice)
                || !(-1..=127).contains(&item.base_texture)
                || self
                    .items
                    .typed_stats(&item.full_type)
                    .is_some_and(|s| s.class == ItemClass::Container)
                    && !item.patches.is_empty()
            {
                return Err(invalid());
            }
            let key = visual_key(
                player,
                ItemId(u64::try_from(item.item_id).map_err(|_| invalid())?),
            )
            .ok_or_else(invalid)?;
            item.item_id = i32::try_from(key.0).map_err(|_| invalid())?;
            if visuals.insert(key, item).is_some() {
                return Err(invalid());
            }
        }
        session.character.worn_visuals = visuals;
        Self::clothing_frame(session, &session.parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::WorldPos;
    use barricade_protocol::packets::{ClothingPatch, CreatePlayerRequest, WornItem};

    #[test]
    fn hidden_bandage_models_are_multi_item_dirty_swaps_not_inventory_grants() {
        let req = CreatePlayerRequest {
            slot: 0,
            spawn_region: "test".into(),
            descriptor: Default::default(),
            visual: Default::default(),
            traits: Vec::new(),
            worn: Vec::new(),
        };
        let player = CreatePlayerResponse::from_request(
            &req,
            1,
            WorldPos {
                x: 5.5,
                y: 5.5,
                z: 0,
            },
            "alice",
            |_| Some(1),
        )
        .unwrap();
        let mut parts = std::array::from_fn(|_| BodyPartState::default());
        parts[2].bandaged = true;
        parts[2].bandage_life = 2.0;
        parts[13].bandaged = true;
        parts[13].bandage_life = 1.0;
        let mut clean = SyncClothingPacket {
            player_id: 0,
            items: Vec::new(),
        };
        project_bandages(&mut clean, &player, &parts).unwrap();
        assert_eq!(clean.items.len(), 2);
        assert_eq!(clean.items[0].full_type, "Base.Bandage_LeftLowerArm");
        assert_eq!(clean.items[1].full_type, "Base.Bandage_LeftLowerLeg");
        assert_ne!(clean.items[0].item_id, clean.items[1].item_id);
        assert!(
            clean.items.iter().all(|i| i.body_location == "base:bandage"
                && player.starter_clothing(i.item_id).is_none())
        );
        let prior = parts.clone();
        parts[2].bandage_life = 0.0;
        parts[13].bandaged = false;
        assert!(
            prior
                .iter()
                .zip(&parts)
                .any(|(a, b)| b.bandage_model_changed(a))
        );
        let mut dirty = SyncClothingPacket {
            player_id: 0,
            items: Vec::new(),
        };
        project_bandages(&mut dirty, &player, &parts).unwrap();
        assert_eq!(dirty.items.len(), 1);
        assert_eq!(dirty.items[0].full_type, "Base.Bandage_LeftLowerArm_Blood");
        assert_ne!(dirty.items[0].item_id, clean.items[0].item_id);
        let frame = dirty.encode().unwrap();
        assert_eq!(SyncClothingPacket::decode(&frame.payload).unwrap(), dirty);
    }

    #[test]
    fn exclusive_pairs_are_symmetric_and_comments_are_not_rules() {
        let rules = ClothingRules::parse(
            "  group:setExclusive(ItemBodyLocation.FULL_HAT, ItemBodyLocation.HAT) -- hide\n-- group:setExclusive(ItemBodyLocation.BACK, ItemBodyLocation.HAT)",
        );
        assert!(rules.conflicts("base:fullhat", "base:hat"));
        assert!(rules.conflicts("base:hat", "base:fullhat"));
        assert!(!rules.conflicts("base:back", "base:hat"));
        assert!(rules.conflicts("base:back", "base:back"));
        let rules = ClothingRules::parse(
            "group:setExclusive(ItemBodyLocation.JACKET_HAT_BULKY,ItemBodyLocation.JACKET_DOWN)",
        );
        assert!(rules.conflicts("base:jackethat_bulky", "base:jacket_down"));
    }

    #[test]
    fn full_list_preserves_starter_textures_tint_loot_and_remapped_ids() {
        let req = CreatePlayerRequest {
            slot: 0,
            spawn_region: "test".into(),
            descriptor: Default::default(),
            visual: Default::default(),
            traits: Vec::new(),
            worn: vec![WornItem {
                body_location: "base:pants".into(),
                item_type: "Trousers".into(),
                texture: String::new(),
                color: [1.0; 4],
                texture_indices: [7, 3],
                tint: [0.2, 0.6, 1.0, 1.0],
            }],
        };
        let pos = WorldPos {
            x: 9.5,
            y: 1.5,
            z: 0,
        };
        let mut player =
            CreatePlayerResponse::from_request(&req, 1, pos, "test", |_| Some(7)).unwrap();
        let mut character = CharacterSnapshot::default();
        character
            .worn_items
            .insert("base:back".into(), (ItemId(3), "Base.Bag_DuffelBag".into()));
        let mut pkt = full_set(OnlineId(0), &player, &character, None).unwrap();
        assert_eq!(pkt.items.len(), 2);
        let starter = &mut pkt.items[0];
        assert_eq!((starter.texture_choice, starter.base_texture), (3, 7));
        assert_eq!(starter.tint, [0.2, 0.6, 1., 1.]);
        starter.patches.push(ClothingPatch {
            blood_part: 6,
            tailor_level: 3,
            fabric: 1,
            had_hole: true,
        });
        let key = visual_key(&player, ItemId(starter.item_id as u64)).unwrap();
        character.worn_visuals.insert(key, starter.clone());
        player.bind_session(OnlineId(8), pos).unwrap();
        let restored = full_set(OnlineId(8), &player, &character, None).unwrap();
        assert_eq!(restored.items[0].item_id, STARTER_ITEM_BASE + 8 * 128 + 1);
        assert_eq!(restored.items[0].patches, starter.patches);
        assert!(restored.items[1].patches.is_empty());
        assert_eq!(restored.items[1].item_id, 3);
        assert_eq!(
            SyncClothingPacket::decode(&restored.encode().unwrap().payload).unwrap(),
            restored
        );
        // A pre-WV21 save can retain the original trousers under another looted pair.
        // Taking off the replacement must not silently equip the displaced trousers again.
        let mut legacy = player.clone();
        let mut old = character.clone();
        old.worn_visuals.clear();
        old.worn_items
            .insert("base:pants".into(), (ItemId(12), "Base.Replacement".into()));
        ClothingRules::default()
            .reconcile_legacy(&mut legacy, &old)
            .unwrap();
        assert_eq!(legacy.starter_outfit().count(), 0);
        assert!(
            legacy
                .starter_clothing(STARTER_ITEM_BASE + 8 * 128 + 1)
                .is_some()
        );
        old.worn_items.remove("base:pants");
        assert!(
            full_set(OnlineId(8), &legacy, &old, None)
                .unwrap()
                .items
                .iter()
                .all(|i| i.body_location != "base:pants")
        );
        assert!(player.remove_starter_worn(STARTER_ITEM_BASE + 8 * 128 + 1));
        character.worn_visuals.remove(&key);
        assert_eq!(
            full_set(OnlineId(8), &player, &character, None)
                .unwrap()
                .items
                .len(),
            1
        );
    }
    #[test]
    fn incomplete_foreign_or_duplicate_clothing_cannot_replace_the_saved_set() {
        use crate::{
            chunks::FlatWorldChunkProvider, config::ServerConfig, session::SessionManager,
        };
        use barricade_core::PeerId;
        let pos = WorldPos {
            x: 8.5,
            y: 1.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let handler = ProtocolHandler::new(
            &ServerConfig::default(),
            Box::new(FlatWorldChunkProvider),
            pos,
            &mut world,
        )
        .unwrap();
        let peer = PeerId(7);
        let mut sessions = SessionManager::new(1).unwrap();
        sessions
            .admit_peer(
                peer,
                ([127, 0, 0, 1], 722).into(),
                1,
                1400,
                world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        let session = sessions.get_mut(peer).unwrap();
        assert!(world.spawn_player(session.online_id, peer, "test".into(), pos));
        let root = ContainerKey::PlayerInventory(session.online_id);
        let request = CreatePlayerRequest {
            slot: 0,
            spawn_region: "test".into(),
            descriptor: Default::default(),
            visual: Default::default(),
            traits: Vec::new(),
            worn: vec![WornItem {
                body_location: "base:belt".into(),
                item_type: "Belt2".into(),
                texture: String::new(),
                color: [1.; 4],
                texture_indices: [2, 1],
                tint: [1.; 4],
            }],
        };
        let player = CreatePlayerResponse::from_request(&request, 1, pos, "test", |ft| {
            handler.items.registry_id(ft)
        })
        .unwrap();
        session.appearance = Some(player);
        let bag = world.mint_item("Base.Bag_DuffelBag", 100, root).unwrap();
        session.character.primary_hand = Some(bag);
        let frame = handler
            .apply_wear(session, &world, bag, "base:back")
            .unwrap()
            .unwrap();
        assert!(session.character.primary_hand.is_none());
        let mut valid = SyncClothingPacket::decode(&frame.payload).unwrap();
        valid.player_id = 0;
        assert_eq!(valid.items.len(), 2);
        valid.items[0].tint = [0.1, 0.2, 0.3, 1.];
        assert!(handler.accept_clothing(session, valid.clone()).is_ok());
        let snapshots = session.character.worn_visuals.clone();
        session.was_in_world = true;
        session.checkpoint(&mut world).unwrap();
        let dir = crate::common::TestDir::new();
        let store = crate::storage::WorldStore::new(&dir.0);
        store.save(&world, "wardrobe").unwrap();
        let restored = store.load().unwrap().unwrap().world;
        let saved = restored
            .profile("test")
            .unwrap()
            .character
            .as_ref()
            .unwrap();
        assert_eq!(saved.worn_visuals, snapshots);
        let mut bad = session.character.clone();
        let (_, mut phantom) = bad.worn_visuals.pop_last().unwrap();
        phantom.item_id = STARTER_ITEM_BASE + 120;
        bad.worn_visuals
            .insert(ItemId(phantom.item_id as u64), phantom);
        assert!(world.set_character(session.online_id, bad).is_err());

        let mut partial = valid.clone();
        partial.items.pop();
        let mut foreign = valid.clone();
        foreign.items[1].item_id = 1234;
        let mut dup = valid.clone();
        dup.items[1] = dup.items[0].clone();
        let mut bag_patches = valid;
        bag_patches.items[1].patches.push(ClothingPatch {
            blood_part: 1,
            tailor_level: 3,
            fabric: 1,
            had_hole: false,
        });
        for invalid in [partial, foreign, dup, bag_patches] {
            assert!(handler.accept_clothing(session, invalid).is_err());
            assert_eq!(session.character.worn_visuals, snapshots);
        }
        let clear = ProtocolHandler::remove_worn(session, bag).unwrap().unwrap();
        let left = SyncClothingPacket::decode(&clear.payload).unwrap();
        assert_eq!(left.items.len(), 1);
        assert_eq!(left.items[0].tint, [0.1, 0.2, 0.3, 1.]);
        assert_eq!(world.get_item(bag).unwrap().location, root);
    }

    #[test]
    fn wrist_switch_preserves_starter_keys_and_looted_visuals_after_rewear() {
        use crate::{
            chunks::FlatWorldChunkProvider, config::ServerConfig, item_factory::ItemFactory,
            session::SessionManager, world::CorpsePose,
        };
        use barricade_core::PeerId;
        let pos = WorldPos {
            x: 8.5,
            y: 1.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let mut handler = ProtocolHandler::new(
            &ServerConfig::default(),
            Box::new(FlatWorldChunkProvider),
            pos,
            &mut world,
        )
        .unwrap();
        let mut catalog = ItemFactory::fallback_catalog().unwrap();
        catalog.ingest_script_str(r#"module Base {
            item Left { ItemType = base:clothing, BodyLocation = base:leftwrist, ClothingItem = Bracelet_L, ClothingItemExtra = Right;Belt2, ClothingItemExtraOption = RightWrist, }
            item Right { ItemType = base:clothing, BodyLocation = base:rightwrist, ClothingItem = Bracelet_R, ClothingItemExtra = Base.Left, ClothingItemExtraOption = LeftWrist, }
        }"#).unwrap();
        handler.items = ItemFactory::from_catalog(catalog).unwrap();
        let mut sessions = SessionManager::new(2).unwrap();
        for n in 0..2 {
            sessions
                .admit_peer(
                    PeerId(n),
                    ([127, 0, 0, 1], 722).into(),
                    n,
                    1400,
                    world.tick(),
                    crate::tests::test_limiter(),
                )
                .unwrap();
        }
        let peer = PeerId(1);
        let s = sessions.get_mut(peer).unwrap();
        s.was_in_world = true;
        let actor = s.online_id;
        assert!(world.spawn_player(actor, peer, "wearer".into(), pos));
        let broken = world
            .mint_item("Base.Left", 0, ContainerKey::PlayerInventory(actor))
            .unwrap();
        let request = CreatePlayerRequest {
            slot: 0,
            spawn_region: "test".into(),
            descriptor: Default::default(),
            visual: Default::default(),
            traits: vec![],
            worn: vec![WornItem {
                body_location: "base:leftwrist".into(),
                item_type: "Left".into(),
                texture: String::new(),
                color: [1.; 4],
                texture_indices: [3, 5],
                tint: [1.; 4],
            }],
        };
        let player = CreatePlayerResponse::from_request(&request, 2, pos, "wearer", |ft| {
            handler.items.registry_id(ft)
        })
        .unwrap();
        let starter = ItemId(player.starter_outfit().next().unwrap().unwrap().item_id as u64);
        s.appearance = Some(player);
        assert!(!handler.can_clothing_extra(s, &world, broken, "Base.Right"));
        assert!(
            handler
                .apply_wear(s, &world, broken, "base:leftwrist")
                .unwrap()
                .is_none()
        );
        assert!(
            handler
                .commit_clothing_extra(
                    peer,
                    starter,
                    "Base.Right",
                    &mut sessions,
                    &mut world,
                    &mut vec![]
                )
                .unwrap()
        );
        let s = sessions.get_mut(peer).unwrap();
        s.checkpoint(&mut world).unwrap();
        let worn = s
            .appearance
            .as_ref()
            .unwrap()
            .starter_outfit()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(worn.location, "base:rightwrist");
        assert_eq!(worn.visual.clothing_item, "Bracelet_R");
        assert_eq!(worn.visual.textures, [Some(3), Some(5)]);
        let body = world.create_corpse(pos, 77, CorpsePose::default()).unwrap();
        let source = world.corpse(body).unwrap().key();
        let loot = world
            .mint_outfit_item(
                barricade_formats::ResolvedOutfitItem {
                    full_type: "Base.Left".into(),
                    body_location: "base:leftwrist".into(),
                    base_texture: 4,
                    texture_choice: 2,
                    tint_rgb: Some([51, 153, 255]),
                },
                8,
                source,
            )
            .unwrap();
        world
            .transfer_item(loot, source, ContainerKey::PlayerInventory(actor), actor)
            .unwrap();
        let frame = handler
            .apply_wear(s, &world, loot, "base:leftwrist")
            .unwrap()
            .unwrap();
        let worn = SyncClothingPacket::decode(&frame.payload).unwrap();
        let bracelet = worn
            .items
            .iter()
            .find(|i| i.item_id == loot.0 as i32)
            .unwrap();
        assert_eq!((bracelet.base_texture, bracelet.texture_choice), (4, 2));
        assert_eq!(bracelet.tint, [0.2, 0.6, 1., 1.]);
        assert_eq!(ProtocolHandler::clothing_frame(s, &s.parts).unwrap(), frame);
        assert!(!handler.can_clothing_extra(s, &world, loot, "Base.Belt2"));
        assert!(!handler.can_clothing_extra(s, &world, loot, "Right"));
        assert!(
            handler
                .commit_clothing_extra(
                    peer,
                    loot,
                    "Base.Right",
                    &mut sessions,
                    &mut world,
                    &mut vec![]
                )
                .unwrap()
        );
        let s = sessions.get_mut(peer).unwrap();
        let new_id = s.character.worn_items["base:rightwrist"].0;
        assert_ne!(new_id, loot);
        assert!(world.get_item(loot).is_none());
        assert_eq!(world.outfit_visual(new_id).unwrap().slot, "base:rightwrist");
        assert_eq!(s.character.worn_visuals.len(), 1);
        assert_eq!(s.character.worn_visuals[&new_id].tint, bracelet.tint);
        s.checkpoint(&mut world).unwrap();
    }

    #[test]
    fn bag_capacity_counts_batch_and_nested_contents_before_commit() {
        use crate::item_factory::ItemFactory;
        use barricade_core::PeerId;
        let items = ItemFactory::from_catalog(ItemFactory::fallback_catalog().unwrap()).unwrap();
        let mut w = WorldState::default();
        let actor = OnlineId(1);
        let owner = ContainerKey::PlayerInventory(actor);
        assert!(w.spawn_player(
            actor,
            PeerId(1),
            "test".into(),
            WorldPos { x: 0., y: 0., z: 0 }
        ));
        let outer = w.mint_item("Base.Bag_DuffelBag", 100, owner).unwrap();
        let nested = w
            .mint_item("Base.Bag_DuffelBag", 100, ContainerKey::Bag(outer))
            .unwrap();
        for _ in 0..5 {
            w.mint_item("Base.Axe", 100, ContainerKey::Bag(nested))
                .unwrap();
        }
        let a = w.mint_item("Base.Jacket_Black", 100, owner).unwrap();
        let b = w.mint_item("Base.Apple", 100, owner).unwrap();
        // 1 (inner bag) + 15 (axes) + 2 = 18, the outer's capacity.
        let first = (a, owner, ContainerKey::Bag(nested));
        let second = (b, owner, ContainerKey::Bag(outer));
        assert!(items.bags_fit(&w, &[first]));
        assert!(items.bags_fit(&w, &[second]));
        assert!(!items.bags_fit(&w, &[first, second]));
        assert!(
            w.transfer_batch(&[(outer, owner, ContainerKey::Bag(nested))], actor)
                .is_err()
        );
        assert_eq!(w.get_item(outer).unwrap().location, owner);
    }
}
