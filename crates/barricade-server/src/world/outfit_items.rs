//! The authoritative item ID owns its visual, including after a corpse has been looted.
use super::{ContainerKey, ItemId, WorldError, WorldState};
use barricade_formats::ResolvedOutfitItem;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OutfitVisual {
    pub slot: String,
    pub textures: [Option<u8>; 2],
    pub tint: Option<[u8; 3]>,
}

impl WorldState {
    pub(crate) fn outfit_visual(&self, id: ItemId) -> Option<&OutfitVisual> {
        self.outfit_items.get(&id)
    }

    /// Re-key the exact owned wearable and its direct children without re-minting bag contents.
    /// All ownership and allocation checks precede the first mutation.
    pub(crate) fn replace_wearable(
        &mut self,
        old: ItemId,
        new: super::ItemRecord,
        slot: &str,
        actor: barricade_core::OnlineId,
    ) -> Result<(), WorldError> {
        let root = ContainerKey::PlayerInventory(actor);
        self.validate_source(old, root, actor)?;
        self.validate_destination(root)?;
        if new.id.0 != self.next_item_id
            || new.location != root
            || new.id.0 >= barricade_protocol::packets::STARTER_ITEM_BASE as u64
        {
            return Err(WorldError::InvalidItemId(new.id));
        }
        let fresh = new.id;
        self.insert_item(new)?;
        self.next_item_id += 1;
        if let Some(children) = self.container_index.remove(&ContainerKey::Bag(old)) {
            for id in &children {
                if let Some(child) = self.items.get_mut(id) {
                    child.location = ContainerKey::Bag(fresh);
                }
            }
            self.container_index
                .insert(ContainerKey::Bag(fresh), children);
        }
        self.unindex_item(old, root);
        self.items.remove(&old);
        if let Some(mut appearance) = self.outfit_items.remove(&old) {
            appearance.slot = slot.to_owned();
            self.outfit_items.insert(fresh, appearance);
        }
        if let Some(state) = self.survival_items.remove(&old) {
            self.survival_items.insert(fresh, state);
        }
        self.changed();
        Ok(())
    }

    pub(crate) fn mint_outfit_item(
        &mut self,
        item: ResolvedOutfitItem,
        condition: u16,
        dst: ContainerKey,
    ) -> Result<ItemId, WorldError> {
        if !matches!(dst, ContainerKey::DeadBody { .. })
            || item.body_location.is_empty()
            || item.body_location.len() > 256
            || ![item.base_texture, item.texture_choice]
                .into_iter()
                .all(|n| (-1..=127).contains(&n))
        {
            return Err(WorldError::InvalidItemType);
        }
        let id = self.mint_item(item.full_type, condition, dst)?;
        self.outfit_items.insert(
            id,
            OutfitVisual {
                slot: item.body_location,
                textures: [item.base_texture, item.texture_choice].map(|n| u8::try_from(n).ok()),
                tint: item.tint_rgb,
            },
        );
        Ok(id)
    }
}
