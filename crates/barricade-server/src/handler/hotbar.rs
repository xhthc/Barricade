//! Authoritative model attachments for stock Back / SmallBelt slots.
use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::{
    ContainerId, HotbarSyncRequest, LuaTable, LuaValue, attached_item_frame,
};
use barricade_protocol::{GamePacketFrame, ProtocolError};

use super::player_sync::player_relevant;
use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::session::{PeerSession, SessionManager};
use crate::world::{ContainerKey, HotbarAttachment, ItemId, WorldState};

// ISHotbarAttachDefinition maps item script AttachmentType to model names, not UI labels.
fn model_for(slot: &str, category: &str, bag: bool) -> Option<&'static str> {
    match (slot, category, bag) {
        ("Back", "BigWeapon", false) => Some("Big Weapon On Back"),
        ("Back", "BigBlade" | "Sword", false) => Some("Blade On Back"),
        ("Back", "Racket", false) => Some("Racket On Back"),
        ("Back", "Shovel", false) => Some("Shovel Back"),
        ("Back", "Guitar", false) => Some("Guitar"),
        ("Back", "GuitarAcoustic", false) => Some("Guitar Acoustic"),
        ("Back", "Pan", false) => Some("Pan On Back"),
        ("Back", "Rifle", false) => Some("Rifle On Back"),
        ("Back", "Saucepan", false) => Some("Saucepan Back"),
        ("Back", "BigWeapon", true) => Some("Big Weapon On Back with Bag"),
        ("Back", "BigBlade" | "Sword", true) => Some("Big Blade On Back with Bag"),
        ("Back", "Racket", true) => Some("Racket Back with Bag"),
        ("Back", "Shovel", true) => Some("Shovel Back with Bag"),
        ("Back", "Pan", true) => Some("Pan On Back with Bag"),
        ("Back", "Rifle", true) => Some("Rifle On Back with Bag"),
        ("Back", "Saucepan", true) => Some("Saucepan Back with Bag"),
        ("SmallBeltLeft", "Knife" | "NotKnife" | "Sword", _) => Some("Belt Left Upside"),
        ("SmallBeltLeft", "Hammer", _) => Some("Belt Left"),
        ("SmallBeltLeft", "HammerRotated", _) => Some("Belt Rotated Left"),
        ("SmallBeltLeft", "Nightstick", _) => Some("Nightstick Left"),
        ("SmallBeltLeft", "Screwdriver", _) => Some("Belt Left Screwdriver"),
        ("SmallBeltLeft", "Wrench", _) => Some("Wrench Left"),
        ("SmallBeltLeft", "MeatCleaver", _) => Some("MeatCleaver Belt Left"),
        ("SmallBeltLeft", "Walkie", _) => Some("Walkie Belt Left"),
        ("SmallBeltRight", "Knife" | "NotKnife" | "Sword", _) => Some("Belt Right Upside"),
        ("SmallBeltRight", "Hammer", _) => Some("Belt Right"),
        ("SmallBeltRight", "HammerRotated", _) => Some("Belt Rotated Right"),
        ("SmallBeltRight", "Nightstick", _) => Some("Nightstick Right"),
        ("SmallBeltRight", "Screwdriver", _) => Some("Belt Right Screwdriver"),
        ("SmallBeltRight", "Wrench", _) => Some("Wrench Right"),
        ("SmallBeltRight", "MeatCleaver", _) => Some("MeatCleaver Belt Right"),
        ("SmallBeltRight", "Walkie", _) => Some("Walkie Belt Right"),
        _ => None,
    }
}

fn relay(
    frame: GamePacketFrame,
    owner: OnlineId,
    sessions: &SessionManager,
    world: &WorldState,
    out: &mut Vec<ServerCommand>,
) {
    for s in sessions
        .in_world()
        .filter(|s| s.online_id != owner && player_relevant(world, s.online_id, owner))
    {
        out.push(game(s.peer_id, frame.clone()));
    }
}

impl ProtocolHandler {
    fn item_property<'a>(&'a self, full_type: &str, key: &str) -> Option<&'a str> {
        self.items
            .catalog()
            .get(full_type)?
            .properties
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim())
    }

    pub(super) fn hotbar_attachment(
        &self,
        session: &PeerSession,
        world: &WorldState,
        id: ItemId,
        model: &str,
        index: u8,
        def: &LuaTable,
    ) -> Option<HotbarAttachment> {
        let rec = world.get_item(id)?;
        if rec.location != ContainerKey::PlayerInventory(session.online_id) || rec.condition == 0 {
            return None;
        }
        let category = self.item_property(&rec.full_type, "AttachmentType")?;
        let slot_type = def.iter().find_map(|(k, v)| match (k, v) {
            (LuaValue::String(k), LuaValue::String(v)) if k == "type" => Some(v.as_str()),
            _ => None,
        })?;
        if !self.valid_hotbar_slot(session, world, category, slot_type, index, model) {
            return None;
        }
        Some(HotbarAttachment {
            item: id,
            slot_type: slot_type.to_owned(),
            model: model.to_owned(),
        })
    }

    fn valid_hotbar_slot(
        &self,
        session: &PeerSession,
        world: &WorldState,
        category: &str,
        slot_type: &str,
        index: u8,
        model: &str,
    ) -> bool {
        let worn = &session.character.worn_items;
        let starter = session.appearance.as_ref().into_iter().flat_map(|player| {
            player
                .worn_registry_ids()
                .filter_map(|(location, registry_id)| {
                    if worn.contains_key(location) {
                        return None;
                    }
                    let entries = world.world_dict();
                    let entry = entries
                        .get(usize::try_from(registry_id).ok()?)
                        .filter(|e| e.id == registry_id)
                        .or_else(|| entries.iter().find(|e| e.id == registry_id))?;
                    Some(entry.full_type.as_str())
                })
        });
        let mut providers = worn.values().map(|(_, ft)| ft.as_str()).chain(starter);
        let bag = providers
            .clone()
            .any(|ft| self.item_property(ft, "AttachmentReplacement") == Some("Bag"));
        let available = match slot_type {
            "Back" => index == 1,
            "SmallBeltLeft" | "SmallBeltRight" => {
                index > 1
                    && providers.any(|ft| {
                        self.item_property(ft, "AttachmentsProvided")
                            .is_some_and(|p| p.split(';').any(|s| s.trim() == slot_type))
                    })
            }
            _ => false,
        };
        available && model_for(slot_type, category, bag) == Some(model)
    }

    pub(super) fn relay_hotbar_clear(
        owner: OnlineId,
        location: &str,
        sessions: &SessionManager,
        world: &WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        relay(
            attached_item_frame(owner.0, location, None)?,
            owner,
            sessions,
            world,
            out,
        );
        Ok(())
    }

    pub(super) fn commit_hotbar(
        &self,
        peer: PeerId,
        index: u8,
        attached: HotbarAttachment,
        sessions: &mut SessionManager,
        world: &WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some(s) = sessions.get_mut(peer) else {
            return Ok(false);
        };
        let owner = s.online_id;
        let Some(item) = world
            .get_item(attached.item)
            .filter(|item| item.location == ContainerKey::PlayerInventory(owner))
        else {
            return Ok(false);
        };
        let valid = self
            .item_property(&item.full_type, "AttachmentType")
            .is_some_and(|cat| {
                item.condition != 0
                    && self.valid_hotbar_slot(
                        s,
                        world,
                        cat,
                        &attached.slot_type,
                        index,
                        &attached.model,
                    )
            });
        if !valid {
            return Ok(false);
        }
        let Some(blob) = self.items.encode_wire_item_blob(item, world)? else {
            return Ok(false);
        };
        let set = attached_item_frame(owner.0, &attached.model, Some(&blob))?;
        let mut removed = Vec::new();
        s.character.hotbar.retain(|slot, old| {
            let replaced =
                *slot == index || old.item == attached.item || old.slot_type == attached.slot_type;
            if replaced && old.model != attached.model {
                removed.push(old.model.clone());
            }
            !replaced
        });
        let mut changed_hands = false;
        for hand in [
            &mut s.character.primary_hand,
            &mut s.character.secondary_hand,
        ] {
            if *hand == Some(attached.item) {
                *hand = None;
                changed_hands = true;
            }
        }
        s.character.hotbar.insert(index, attached);
        let hands = (s.character.primary_hand, s.character.secondary_hand);
        for model in removed {
            relay(
                attached_item_frame(owner.0, &model, None)?,
                owner,
                sessions,
                world,
                out,
            );
        }
        relay(set, owner, sessions, world, out);
        if changed_hands {
            let equip = self
                .build_equip_sync(owner, hands.0, hands.1, world)?
                .encode()?;
            for s in sessions
                .in_world()
                .filter(|s| s.online_id == owner || player_relevant(world, s.online_id, owner))
            {
                out.push(game(s.peer_id, equip.clone()));
            }
        }
        Ok(true)
    }

    pub(super) fn handle_hotbar_sync(
        &self,
        peer: PeerId,
        body: &[u8],
        sessions: &mut SessionManager,
        world: &WorldState,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let request = HotbarSyncRequest::decode(body)?;
        let Some(s) = sessions.get_mut(peer) else {
            return Ok(Vec::new());
        };
        // Attach is committed by the timed action. Its client-side animation also sends
        // 0x0019; don't let that duplicate authorize or relocate an item.
        if request.player_id != s.online_id.0 || request.container != ContainerId::Undefined {
            return Ok(Vec::new());
        }
        let owner = s.online_id;
        let before = s.character.hotbar.len();
        s.character
            .hotbar
            .retain(|_, a| a.model != request.location);
        let mut out = Vec::new();
        if s.character.hotbar.len() != before {
            relay(
                attached_item_frame(owner.0, &request.location, None)?,
                owner,
                sessions,
                world,
                &mut out,
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chunks::FlatWorldChunkProvider, config::ServerConfig, item_factory::ItemFactory};
    use barricade_core::WorldPos;

    #[test]
    fn kitchen_knife_needs_a_worn_belt_and_correct_left_model() {
        let pos = WorldPos {
            x: 100.5,
            y: 100.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let mut h = ProtocolHandler::new(
            &ServerConfig::default(),
            Box::new(FlatWorldChunkProvider),
            pos,
            &mut world,
        )
        .unwrap();
        let mut catalog = ItemFactory::fallback_catalog().unwrap();
        catalog.ingest_script_str("module Base { item KitchenKnife { ItemType = base:weapon, AttachmentType = Knife, } item TestBelt { ItemType = base:clothing, AttachmentsProvided = SmallBeltLeft;SmallBeltRight, } }").unwrap();
        h.items = ItemFactory::from_catalog(catalog).unwrap();
        let mut sessions = SessionManager::new(1).unwrap();
        let peer = PeerId(1);
        let id = sessions
            .admit_peer(
                peer,
                ([127, 0, 0, 1], 42).into(),
                1,
                1400,
                world.tick(),
                crate::tests::test_limiter(),
            )
            .unwrap();
        assert!(world.spawn_player(id, peer, "hotbar".into(), pos));
        let inventory = ContainerKey::PlayerInventory(id);
        let knife = world
            .mint_item("Base.KitchenKnife", 100, inventory)
            .unwrap();
        let belt = world.mint_item("Base.TestBelt", 100, inventory).unwrap();
        let v = |s: &str| LuaValue::String(s.to_owned());
        let def = vec![(v("type"), v("SmallBeltLeft"))];
        let s = sessions.get_mut(peer).unwrap();
        assert!(
            h.hotbar_attachment(s, &world, knife, "Belt Left Upside", 2, &def)
                .is_none()
        );
        s.character
            .worn_items
            .insert("base:belt".into(), (belt, "Base.TestBelt".into()));
        let attached = h
            .hotbar_attachment(s, &world, knife, "Belt Left Upside", 2, &def)
            .unwrap();
        assert!(
            h.hotbar_attachment(s, &world, knife, "Big Weapon On Back", 2, &def)
                .is_none()
        );
        s.character.worn_items.clear();
        assert!(
            !h.commit_hotbar(peer, 2, attached, &mut sessions, &world, &mut Vec::new())
                .unwrap()
        );
        assert!(sessions.get(peer).unwrap().character.hotbar.is_empty());
    }
}
