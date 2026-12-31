use barricade_core::{OnlineId, SquareCoord, WorldPos};

use super::{ContainerKey, ItemId, ObjectKey, WorldError, WorldState, advance_revision, valid_pos};

/// Appearance fields shared by the death record and a saved remote body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CorpsePose {
    pub angle: f32,
    pub fall_on_front: bool,
    pub outfit_id: i32,
}

/// A body's network ID and its square-local inventory index have separate namespaces.
#[derive(Debug, PartialEq)]
pub(crate) struct CorpseRecord {
    pub body_id: i16,
    pub pos: WorldPos,
    pub former_online_id: i16,
    pub pose: CorpsePose,
    pub was_zombie: bool,
    pub static_moving_index: i16,
    pub container_items: Vec<ItemId>,
}

fn square(pos: WorldPos) -> SquareCoord {
    SquareCoord {
        x: pos.x.floor() as i32,
        y: pos.y.floor() as i32,
        z: pos.z,
    }
}

impl CorpseRecord {
    pub fn key(&self) -> ContainerKey {
        ContainerKey::DeadBody {
            square: square(self.pos),
            index: self.static_moving_index,
        }
    }
}

/// Changing health by a loss or restoring an absolute health value require distinct validation.
#[derive(Clone, Copy)]
pub(crate) enum HealthChange {
    Damage(f32),
    HealTo(f32),
}

impl HealthChange {
    fn next_health(self, current: f32) -> Result<f32, WorldError> {
        if current <= 0.0 {
            return Err(WorldError::InvalidDamage);
        }
        match self {
            Self::Damage(damage) if damage > 0.0 && damage <= 200.0 => {
                Ok((current - damage).max(0.0))
            }
            Self::HealTo(health) if (current..=100.0).contains(&health) => Ok(health),
            _ => Err(WorldError::InvalidDamage),
        }
    }
}

impl WorldState {
    // Keep the persistent inventory under a negative, non-addressable index while
    // the zombie lives. On restart the saved body and deadline recreate the owner.
    pub(crate) fn lift_body(&mut self, id: i16) {
        let Some(body) = self.corpse(id) else { return };
        let sq = square(body.pos);
        let index = body.static_moving_index as usize;
        let Some(ids) = self.corpse_ids.get_mut(&sq) else {
            return;
        };
        if ids.get(index) != Some(&id) {
            return;
        }
        ids.remove(index);
        let shifted: Vec<_> = ids.iter().skip(index).copied().collect();
        self.reindex_body(id, !id);
        for (offset, body) in shifted.into_iter().enumerate() {
            self.reindex_body(body, (index + offset) as i16);
        }
        self.changed();
    }

    fn reindex_body(&mut self, id: i16, index: i16) {
        if let Some(Some(body)) = self.corpses.get_mut(id as usize) {
            let from = body.key();
            body.static_moving_index = index;
            let to = body.key();
            self.rebind_inventory(from, to);
        }
    }

    pub(crate) fn drop_carried_body(&mut self, id: i16, dead: i16) {
        let Some(to) = self.corpse(dead).map(CorpseRecord::key) else {
            return;
        };
        if let Some(slot) = self.corpses.get_mut(id as usize)
            && let Some(carried) = slot.take_if(|body| body.static_moving_index == !id)
        {
            self.rebind_inventory(carried.key(), to);
            if let Some(target) = self.corpse_mut(to) {
                target.container_items = carried.container_items;
            }
            self.life.risen.remove(&id);
            self.changed();
        }
    }

    pub(super) fn has_combat_state(&self) -> bool {
        !self.corpses.is_empty()
            || !self.ammo.is_empty()
            || self
                .doors()
                .any(|(_, door)| door.health != super::DoorState::default().health)
            || self.profiles().any(|profile| profile.health != 100.0)
    }

    pub(crate) fn corpse_slots(&self) -> impl ExactSizeIterator<Item = Option<&CorpseRecord>> {
        self.corpses.iter().map(Option::as_ref)
    }

    /// Stock currentAmmoCount, excluding any separately recorded chambered round.
    pub fn ammo(&self, id: ItemId) -> u16 {
        self.ammo.get(&id).copied().unwrap_or_default()
    }

    pub fn set_ammo(&mut self, id: ItemId, rounds: u16) -> Result<(), WorldError> {
        if !self.items.contains_key(&id) {
            return Err(WorldError::ItemNotFound(id));
        }
        if self.ammo(id) != rounds {
            if rounds == 0 {
                self.ammo.remove(&id);
            } else {
                self.ammo.insert(id, rounds);
            }
            self.changed();
        }
        Ok(())
    }

    pub(crate) fn corpse(&self, body_id: i16) -> Option<&CorpseRecord> {
        self.corpses.get(usize::try_from(body_id).ok()?)?.as_ref()
    }

    pub(super) fn corpse_at(&self, square: SquareCoord, index: i16) -> Option<&CorpseRecord> {
        let id = self
            .corpse_ids
            .get(&square)?
            .get(usize::try_from(index).ok()?)?;
        self.corpse(*id)
    }

    pub(super) fn corpse_mut(&mut self, key: ContainerKey) -> Option<&mut CorpseRecord> {
        let ContainerKey::DeadBody { square, index } = key else {
            return None;
        };
        let id = self.corpse_at(square, index)?.body_id;
        self.corpses.get_mut(id as usize)?.as_mut()
    }

    /// Only the last body can leave a square without shifting the other wire indices.
    pub(crate) fn remove_empty_corpse(&mut self, body_id: i16) -> bool {
        if self.life.risen.contains_key(&body_id) {
            return false;
        }
        let Ok(slot) = usize::try_from(body_id) else {
            return false;
        };
        let Some(record) = self.corpses.get_mut(slot) else {
            return false;
        };
        let Some(body) = record.as_ref() else {
            return false;
        };
        if !body.container_items.is_empty() || self.container_index.contains_key(&body.key()) {
            return false;
        }
        let square = square(body.pos);
        let Some(ids) = self.corpse_ids.get_mut(&square) else {
            return false;
        };
        if ids.last() != Some(&body_id) {
            return false;
        }
        ids.pop();
        if ids.is_empty() {
            self.corpse_ids.remove(&square);
        }
        *record = None;
        self.changed();
        true
    }

    /// Empty zombie inventory. Player deaths use `damage_player` to move their inventory.
    pub(crate) fn create_corpse(
        &mut self,
        pos: WorldPos,
        former_online_id: i16,
        pose: CorpsePose,
    ) -> Result<i16, WorldError> {
        if !pose.angle.is_finite() {
            return Err(WorldError::InvalidCharacter);
        }
        let mut body = self.new_body(pos, former_online_id)?;
        body.pose = pose;
        let id = body.body_id;
        self.append_body(body);
        Ok(id)
    }

    fn new_body(&self, pos: WorldPos, former_online_id: i16) -> Result<CorpseRecord, WorldError> {
        if !valid_pos(pos) || former_online_id == -1 {
            return Err(WorldError::InvalidCharacter);
        }
        let id = i16::try_from(self.corpses.len()).map_err(|_| WorldError::CounterExhausted)?;
        let count = self.corpse_ids.get(&square(pos)).map_or(0, Vec::len);
        let index = i16::try_from(count).map_err(|_| WorldError::CounterExhausted)?;
        Ok(CorpseRecord {
            body_id: id,
            pos,
            former_online_id,
            pose: CorpsePose::default(),
            was_zombie: true,
            static_moving_index: index,
            container_items: Vec::new(),
        })
    }

    fn append_body(&mut self, body: CorpseRecord) {
        self.corpse_ids
            .entry(square(body.pos))
            .or_default()
            .push(body.body_id);
        self.corpses.push(Some(body));
        self.changed();
    }

    pub(super) fn restore_corpse(
        &mut self,
        saved: Option<(WorldPos, i16, bool, CorpsePose)>,
    ) -> Result<(), WorldError> {
        if let Some((pos, former_id, was_zombie, pose)) = saved {
            if !pose.angle.is_finite() {
                return Err(WorldError::InvalidCharacter);
            }
            let mut body = self.new_body(pos, former_id)?;
            body.pose = pose;
            body.was_zombie = was_zombie;
            self.append_body(body);
        } else {
            self.corpses.push(None);
        }
        Ok(())
    }

    pub(crate) fn player_health(&self, id: OnlineId) -> Option<f32> {
        Some(self.profile(&self.player(id)?.username)?.health)
    }

    /// One authoritative health transition; returns a body ID only on living-to-dead.
    pub(crate) fn change_player_health(
        &mut self,
        id: OnlineId,
        change: HealthChange,
    ) -> Result<Option<i16>, WorldError> {
        let player = self.players.get(&id).ok_or(WorldError::UnknownPlayer(id))?;
        let key = super::profile_key(&player.username);
        let profile = self.profiles.get_mut(&key).ok_or(match change {
            HealthChange::Damage(_) => WorldError::UnknownPlayer(id),
            HealthChange::HealTo(_) => WorldError::InventoryUnavailable,
        })?;
        let next = change.next_health(profile.health)?;
        if next == 0.0 {
            return self.kill_player(id).map(Some);
        }
        profile.health = next;
        self.changed();
        Ok(None)
    }

    fn kill_player(&mut self, id: OnlineId) -> Result<i16, WorldError> {
        let player = self.player(id).ok_or(WorldError::UnknownPlayer(id))?;
        let source = ContainerKey::PlayerInventory(id);
        let profile = self
            .profile(&player.username)
            .ok_or(WorldError::InventoryUnavailable)?;
        if self.container_index.get(&source).map_or(0, |ids| ids.len())
            != profile.inventory_items.len()
            || profile.inventory_items.iter().any(|item| {
                self.get_item(*item)
                    .is_none_or(|record| record.location != source)
                    || self
                        .container_index
                        .get(&source)
                        .is_none_or(|ids| !ids.contains(item))
            })
        {
            return Err(WorldError::InventoryUnavailable);
        }
        let mut body = self.new_body(player.pos, id.0)?;
        body.was_zombie = false;
        let body_id = body.body_id;
        let profile = self
            .inventory_profile_mut(source)
            .ok_or(WorldError::InventoryUnavailable)?;
        profile.health = 0.0;
        body.container_items = std::mem::take(&mut profile.inventory_items)
            .into_iter()
            .collect();
        if let Some(character) = &mut profile.character {
            character.die();
        }
        self.rebind_inventory(source, body.key());
        self.append_body(body);
        Ok(body_id)
    }

    /// Apply a validated weapon hit or zombie thump to an existing object only.
    pub(crate) fn damage_object(
        &mut self,
        key: ObjectKey,
        actor: Option<OnlineId>,
        damage: i32,
    ) -> Result<Vec<ObjectKey>, WorldError> {
        if let Some(id) = actor
            && self.player_health(id).is_none_or(|health| health <= 0.0)
        {
            return Err(WorldError::InvalidDamage);
        }
        if damage <= 0 {
            return Err(WorldError::InvalidDamage);
        }
        let changed = if let Some(window) = self.windows.get_mut(&key) {
            if window.destroyed {
                return Err(WorldError::InvalidSquare(key.square));
            }
            advance_revision(&mut window.revision)?;
            window.health = (window.health - damage).max(0);
            if window.health == 0 {
                window.destroy();
            }
            vec![key]
        } else {
            self.damage_door(key, actor, damage)?
        };
        self.changed();
        Ok(changed)
    }
}
