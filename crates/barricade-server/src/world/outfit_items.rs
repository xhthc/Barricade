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
