use std::collections::{BTreeMap, BTreeSet};

use barricade_core::OnlineId;

use super::{CharacterSnapshot, ItemId, ItemRecord, PlayerProfile, WorldError, WorldState};

impl Default for CharacterSnapshot {
    fn default() -> Self {
        Self {
            primary_hand: None,
            secondary_hand: None,
            worn_items: BTreeMap::new(),
            hunger: 0.2,
            thirst: 0.1,
            calories: 1600.0,
            proteins: 0.0,
            lipids: 0.0,
            carbohydrates: 0.0,
            unhappiness: 0.0,
            boredom: 0.0,
            health_from_food_timer: 0.0,
            world_version: 253,
            dead: false,
            split_username: String::new(),
            character_blob: Vec::new(),
        }
    }
}

impl CharacterSnapshot {
    pub(crate) fn detach_item(&mut self, item: ItemId) {
        for hand in [&mut self.primary_hand, &mut self.secondary_hand] {
            if *hand == Some(item) {
                *hand = None;
            }
        }
        self.worn_items.retain(|_, (id, _)| *id != item);
    }

    pub(crate) fn advance_metabolism(&mut self, seconds: f32) -> bool {
        let before = (self.hunger, self.health_from_food_timer);
        // Server policy: one hour from satiated to starving; timers use 60 units per second.
        self.hunger = (self.hunger + seconds / 3600.0).clamp(0.0, 1.0);
        self.health_from_food_timer =
            (self.health_from_food_timer - seconds * 60.0).clamp(0.0, 4800.0);
        before != (self.hunger, self.health_from_food_timer)
    }

    /// Full 0x0004 frame: header, existence, slot, XYZ, version, death, name and blob lengths.
    pub(crate) const MAX_CONTENT_BYTES: usize = 1_000_000 - (3 + 2 + 12 + 4 + 1 + 2 + 4);

    fn validate(
        &self,
        items: &BTreeMap<ItemId, ItemRecord>,
        inventory: &BTreeSet<ItemId>,
    ) -> Result<(), WorldError> {
        if self.world_version <= 0
            || self.split_username.len() > i16::MAX as usize
            || self.character_blob.is_empty()
            || self.character_blob.len() > Self::MAX_CONTENT_BYTES - self.split_username.len()
            || !(0.0..=1.0).contains(&self.hunger)
            || !(0.0..=1.0).contains(&self.thirst)
            || !(-2200.0..=3700.0).contains(&self.calories)
            || !(0.0..=4800.0).contains(&self.health_from_food_timer)
            || !(0.0..=100.0).contains(&self.unhappiness)
            || !(0.0..=100.0).contains(&self.boredom)
            || [self.proteins, self.lipids, self.carbohydrates]
                .into_iter()
                .any(|v| !v.is_finite() || v < 0.0)
            || self.worn_items.len() > i8::MAX as usize
        {
            return Err(WorldError::InvalidCharacter);
        }
        for id in [self.primary_hand, self.secondary_hand]
            .into_iter()
            .flatten()
        {
            if !inventory.contains(&id) {
                return Err(WorldError::InvalidCharacter);
            }
        }
        let mut worn = BTreeSet::new();
        for (slot, (id, full_type)) in &self.worn_items {
            if slot.trim().is_empty()
                || slot.len() > i16::MAX as usize
                || full_type.len() > i16::MAX as usize
                || !inventory.contains(id)
                || !worn.insert(id)
                || items
                    .get(id)
                    .is_none_or(|item| item.full_type != *full_type)
            {
                return Err(WorldError::InvalidCharacter);
            }
        }
        Ok(())
    }
}

impl WorldState {
    /// Replace the connected player's snapshot only after validating all item references.
    pub(crate) fn set_character(
        &mut self,
        id: OnlineId,
        character: CharacterSnapshot,
    ) -> Result<(), WorldError> {
        let player = self.players.get(&id).ok_or(WorldError::UnknownPlayer(id))?;
        let profile = self
            .profiles
            .get_mut(&player.username)
            .ok_or(WorldError::InventoryUnavailable)?;
        character.validate(&self.items, &profile.inventory_items)?;
        if profile.character.as_ref() != Some(&character) {
            profile.character = Some(character);
            self.changed();
        }
        Ok(())
    }

    pub(super) fn validate_characters(&self) -> Result<(), WorldError> {
        for profile in self.profiles() {
            if let Some(character) = &profile.character {
                character.validate(&self.items, &profile.inventory_items)?;
            }
        }
        Ok(())
    }
}

impl PlayerProfile {
    pub(super) fn remove_item(&mut self, id: ItemId) {
        self.inventory_items.remove(&id);
        if let Some(character) = &mut self.character {
            character.detach_item(id);
        }
    }
}
