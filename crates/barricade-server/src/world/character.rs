use std::collections::{BTreeMap, BTreeSet};

use barricade_core::OnlineId;
use barricade_protocol::packets::{CreatePlayerResponse, STARTER_ITEM_BASE, SyncClothingPacket};

use super::{CharacterSnapshot, ItemId, ItemRecord, PlayerProfile, WorldError, WorldState};

const MAX_FOOD_TIMER: f32 = 11_000.0;

impl Default for CharacterSnapshot {
    fn default() -> Self {
        Self {
            primary_hand: None,
            secondary_hand: None,
            worn_items: BTreeMap::new(),
            worn_visuals: BTreeMap::new(),
            hotbar: BTreeMap::new(),
            survival: Default::default(),
            hunger: 0.0,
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
    pub(crate) fn die(&mut self) {
        self.dead = true;
        self.survival = Default::default();
        self.primary_hand = None;
        self.secondary_hand = None;
        self.worn_items.clear();
        self.worn_visuals.clear();
        self.hotbar.clear();
    }

    pub(crate) fn detach_item(&mut self, item: ItemId) {
        for hand in [&mut self.primary_hand, &mut self.secondary_hand] {
            if *hand == Some(item) {
                *hand = None;
            }
        }
        self.worn_items.retain(|_, (id, _)| *id != item);
        self.worn_visuals.remove(&item);
        self.hotbar.retain(|_, attached| attached.item != item);
    }

    /// Awake, resting character with default appetite.
    pub(crate) fn advance_metabolism_for_day(
        &mut self,
        seconds: f32,
        day_length_seconds: u32,
        stats_decrease: f32,
    ) -> bool {
        if self.dead || !seconds.is_finite() || seconds <= 0.0 || day_length_seconds == 0 {
            return false;
        }
        let before = (self.hunger, self.health_from_food_timer);
        // GameTime.getMultiplier: 60 updates/s × 0.8. Only hunger scales with day length.
        let elapsed = seconds * 48.0;
        let hungry = (elapsed - self.health_from_food_timer).max(0.0);
        self.health_from_food_timer = (self.health_from_food_timer - elapsed).max(0.0);
        if self.hunger < 1.0 {
            let rate = 0.000_009_6 * (1.0 - self.hunger) * (1800.0 / day_length_seconds as f32);
            let appetite = if self.has_trait("heartyappetite") {
                1.5
            } else if self.has_trait("lighteater") {
                0.75
            } else {
                1.0
            };
            self.hunger = (self.hunger + hungry * rate * stats_decrease * appetite).min(1.0);
        }
        before != (self.hunger, self.health_from_food_timer)
    }

    /// Applies the signed hunger change of the eaten fraction, in normalized stat units.
    pub(crate) fn eat(&mut self, hunger_delta: f32) {
        if self.dead || !hunger_delta.is_finite() {
            return;
        }
        self.hunger = (self.hunger + hunger_delta).clamp(0.0, 1.0);
        if self.hunger == 0.0 && hunger_delta < 0.0 {
            // BodyDamage.JustAteFood truncates the sum before applying the cap.
            self.health_from_food_timer = (self.health_from_food_timer - hunger_delta * 13_000.0)
                .trunc()
                .min(MAX_FOOD_TIMER);
        }
    }

    /// Hungry and FoodEaten levels, in that order. Vanilla uses strict thresholds.
    pub(crate) fn food_moodles(&self) -> (u8, u8) {
        if self.dead {
            return (0, 0);
        }
        let hunger = [0.15, 0.25, 0.45, 0.70].partition_point(|&v| self.hunger > v);
        let food =
            [0.0, 1600.0, 3200.0, 4800.0].partition_point(|&v| self.health_from_food_timer > v);
        (hunger as u8, food as u8)
    }

    fn validate_clothing_visuals(&self) -> Result<(), WorldError> {
        if self.worn_visuals.is_empty() {
            return Ok(());
        }
        let invalid = WorldError::InvalidCharacter;
        if self.worn_visuals.len() > 127 {
            return Err(invalid);
        }
        let base = STARTER_ITEM_BASE as u64;
        let has_starters = self.worn_visuals.keys().any(|id| id.0 >= base);
        let starter = if has_starters {
            Some(
                CreatePlayerResponse::decode_saved(
                    0,
                    &self.character_blob,
                    &self.stats_packet(OnlineId(0)),
                )
                .map_err(|_| WorldError::InvalidCharacter)?,
            )
        } else {
            None
        };
        for (key, visual) in &self.worn_visuals {
            if i32::try_from(key.0) != Ok(visual.item_id)
                || !(-1..=127).contains(&visual.texture_choice)
                || !(-1..=127).contains(&visual.base_texture)
            {
                return Err(invalid);
            }
            if key.0 < base {
                if self.worn_items.get(&visual.body_location)
                    != Some(&(*key, visual.full_type.clone()))
                {
                    return Err(invalid);
                }
            } else {
                let Some(index) = key
                    .0
                    .checked_sub(base + 1)
                    .and_then(|i| u16::try_from(i).ok())
                else {
                    return Err(invalid);
                };
                let Some(player) = starter.as_ref() else {
                    return Err(invalid);
                };
                if self.worn_items.contains_key(&visual.body_location)
                    || !player.starter_outfit().any(|entry| {
                        entry.is_ok_and(|s| {
                            s.index == index
                                && s.visual.full_type == visual.full_type
                                && s.location == visual.body_location
                        })
                    })
                {
                    return Err(invalid);
                }
            }
        }
        let packet = SyncClothingPacket {
            player_id: 0,
            items: self.worn_visuals.values().cloned().collect(),
        };
        packet.encode().map_err(|_| invalid)?;
        Ok(())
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
            || !(0.0..=MAX_FOOD_TIMER).contains(&self.health_from_food_timer)
            || !(0.0..=100.0).contains(&self.unhappiness)
            || !(0.0..=100.0).contains(&self.boredom)
            || [self.proteins, self.lipids, self.carbohydrates]
                .into_iter()
                .any(|v| !(-500.0..=1000.0).contains(&v))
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
        let mut hotbar_items = BTreeSet::new();
        for (&slot, attached) in &self.hotbar {
            if slot == 0
                || !inventory.contains(&attached.item)
                || !hotbar_items.insert(attached.item)
                || attached.model.is_empty()
                || attached.model.len() > 128
                || attached.slot_type.is_empty()
                || attached.slot_type.len() > 128
            {
                return Err(WorldError::InvalidCharacter);
            }
        }
        self.validate_clothing_visuals()?;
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
    pub(crate) fn perk_xp_multiplier(&self, perk: &str) -> f32 {
        let global = self
            .sandbox
            .as_ref()
            .and_then(|cfg| {
                cfg.get_bool("MultiplierConfig.GlobalToggle")
                    .or_else(|| cfg.get_bool("GlobalToggle"))
            })
            .unwrap_or(false);
        let key = if global { "Global" } else { perk };
        self.sandbox_f32(&format!("MultiplierConfig.{key}"))
            .or_else(|| self.sandbox_f32(key))
            .unwrap_or(1.0)
            .clamp(0.0, 1000.0)
    }

    /// Replace the connected player's snapshot only after validating all item references.
    pub(crate) fn set_character(
        &mut self,
        id: OnlineId,
        character: CharacterSnapshot,
    ) -> Result<(), WorldError> {
        let player = self.players.get(&id).ok_or(WorldError::UnknownPlayer(id))?;
        let key = super::profile_key(&player.username);
        let profile = self
            .profiles
            .get_mut(&key)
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
