//! Build 42 ISClothingExtraAction replaces an item; a wrist switch is not ordinary wear.
use super::{ProtocolHandler, description, full_set, invalid, visual_key};
use crate::handler::{ServerCommand, game, player_relevant};
use crate::session::{PeerSession, SessionManager};
use crate::world::{CharacterSnapshot, ContainerKey, ItemId, ItemRecord, WorldState};
use barricade_core::PeerId;
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, CreatePlayerResponse, InventoryItem,
    RemoveInventoryItemFromContainerPacket, STARTER_ITEM_BASE, SpawnItemKind, SyncClothingItem,
};

fn owned_type<'a>(s: &'a PeerSession, w: &'a WorldState, id: ItemId) -> Option<&'a str> {
    if let Some(record) = w.get_item(id) {
        return (record.location == ContainerKey::PlayerInventory(s.online_id)
            && record.condition > 0)
            .then_some(record.full_type.as_str());
    }
    let (_, item) = s
        .appearance
        .as_ref()?
        .starter_clothing(i32::try_from(id.0).ok()?)?;
    let SpawnItemKind::Clothing { visual, .. } = &item.kind else {
        return None;
    };
    Some(&visual.full_type)
}

struct Replacement {
    next: Option<ItemRecord>,
    wire: InventoryItem,
    starter: Option<u16>,
    visual: SyncClothingItem,
}

impl ProtocolHandler {
    pub(in crate::handler) fn can_clothing_extra(
        &self,
        s: &PeerSession,
        w: &WorldState,
        id: ItemId,
        extra: &str,
    ) -> bool {
        owned_type(s, w, id)
            .and_then(|ty| self.items.clothing_extra_slot(ty, extra))
            .is_some()
    }

    fn replacement(
        &self,
        w: &WorldState,
        id: ItemId,
        extra: &str,
        slot: &str,
        player: &mut CreatePlayerResponse,
    ) -> Result<Option<Replacement>, ProtocolError> {
        let old = i32::try_from(id.0).map_err(|_| invalid())?;
        if let Some(rec) = w.get_item(id) {
            let Some(mut next) = w.preview_house_item(0, extra, rec.condition, rec.location) else {
                return Ok(None);
            };
            if next.id.0 >= STARTER_ITEM_BASE as u64 {
                return Ok(None);
            }
            next.food_fraction = rec.food_fraction;
            // Keep the old id for the visual and nested contents lookups, but encode the new type.
            let new_id = std::mem::replace(&mut next.id, id);
            let Some(mut spec) = self.items.projected_spec(&next, w, &[], 0)? else {
                return Ok(None);
            };
            next.id = new_id;
            spec.item_id = i32::try_from(next.id.0).map_err(|_| invalid())?;
            let wire = InventoryItem::from_wire_spec(&spec)?;
            let visual = description(
                wire.item_id,
                slot,
                extra,
                spec.visual_textures,
                spec.visual_tint,
            );
            return Ok(Some(Replacement {
                next: Some(next),
                wire,
                starter: None,
                visual,
            }));
        }
        let Some(mut spec) =
            self.items
                .build_wire_spec(extra, old, self.items.default_condition(extra))
        else {
            return Ok(None);
        };
        let Some((index, visual, alarm)) = player.replace_starter_clothing(
            old,
            spec.registry_id,
            extra,
            spec.clothing_item.as_deref().unwrap_or_default(),
            spec.class == barricade_protocol::packets::WireItemClass::AlarmClockClothing,
        ) else {
            return Ok(None);
        };
        spec.alarm = alarm.unwrap_or_default();
        spec.visual_tint = visual.tint;
        spec.visual_textures = visual.textures;
        Ok(Some(Replacement {
            next: None,
            wire: InventoryItem::from_wire_spec(&spec)?,
            starter: Some(index),
            visual: description(old, slot, extra, visual.textures, visual.tint),
        }))
    }

    fn dress_replacement(
        &self,
        player: &mut CreatePlayerResponse,
        ch: &mut CharacterSnapshot,
        old: ItemId,
        swap: &Replacement,
    ) -> Result<(), ProtocolError> {
        let slot = &swap.visual.body_location;
        let old_key = visual_key(player, old).ok_or_else(invalid)?;
        let saved = ch.worn_visuals.remove(&old_key);
        ch.detach_item(old);
        player.remove_starter_worn(i32::try_from(old.0).map_err(|_| invalid())?);
        for i in player.replace_starter_worn(slot, swap.starter, |a, b| {
            self.clothing_rules.conflicts(a, b)
        })? {
            ch.worn_visuals
                .remove(&ItemId(STARTER_ITEM_BASE as u64 + u64::from(i) + 1));
        }
        ch.worn_items.retain(|loc, (id, _)| {
            let keep = !self.clothing_rules.conflicts(loc, slot);
            if !keep {
                ch.worn_visuals.remove(id);
            }
            keep
        });
        let id = ItemId(swap.wire.item_id as u64);
        let mut visual = swap.visual.clone();
        if let Some(v) = saved {
            visual.patches = v.patches;
            visual.base_texture = v.base_texture;
            visual.texture_choice = v.texture_choice;
            visual.tint = v.tint;
        }
        if swap.starter.is_none() {
            ch.worn_items
                .insert(slot.clone(), (id, visual.full_type.clone()));
        }
        let key = visual_key(player, id).ok_or_else(invalid)?;
        visual.item_id = i32::try_from(key.0).map_err(|_| invalid())?;
        ch.worn_visuals.insert(key, visual);
        Ok(())
    }

    pub(in crate::handler) fn commit_clothing_extra(
        &self,
        peer: PeerId,
        id: ItemId,
        extra: &str,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some(s) = sessions.get_mut(peer) else {
            return Ok(false);
        };
        let Some(slot) =
            owned_type(s, world, id).and_then(|ty| self.items.clothing_extra_slot(ty, extra))
        else {
            return Ok(false);
        };
        let owner = s.online_id;
        let Some(mut player) = s.appearance.clone() else {
            return Ok(false);
        };
        let mut ch = s.character.clone();
        let Some(swap) = self.replacement(world, id, extra, &slot, &mut player)? else {
            return Ok(false);
        };
        self.dress_replacement(&mut player, &mut ch, id, &swap)?;
        let Ok(clothing) = full_set(owner, &player, &ch, Some(&s.parts))?.encode() else {
            return Ok(false);
        };
        let equip = if (s.character.primary_hand, s.character.secondary_hand)
            != (ch.primary_hand, ch.secondary_hand)
        {
            Some(
                self.build_equip_sync(owner, ch.primary_hand, ch.secondary_hand, world)?
                    .encode()?,
            )
        } else {
            None
        };
        let hotbar = s
            .character
            .hotbar
            .values()
            .find(|a| a.item == id)
            .map(|a| a.model.clone());
        let inventory = ContainerId::PlayerInventory(owner.0);
        let remove = RemoveInventoryItemFromContainerPacket {
            container: inventory.clone(),
            item_ids: vec![id.0 as i32],
        }
        .encode()?;
        let add = AddInventoryItemToContainerPacket {
            container: Some(inventory),
            items: vec![swap.wire],
        }
        .encode()?;
        if let Some(next) = swap.next
            && world.replace_wearable(id, next, &slot, owner).is_err()
        {
            return Ok(false);
        }
        s.character = ch;
        s.appearance = Some(player);
        out.push(game(peer, remove));
        out.push(game(peer, add));
        for recipient in sessions
            .in_world()
            .filter(|v| v.peer_id == peer || player_relevant(world, v.online_id, owner))
        {
            if let Some(frame) = &equip {
                out.push(game(recipient.peer_id, frame.clone()));
            }
            out.push(game(recipient.peer_id, clothing.clone()));
        }
        if let Some(slot) = hotbar {
            Self::relay_hotbar_clear(owner, &slot, sessions, world, out)?;
        }
        Ok(true)
    }
}
