use std::collections::HashSet;

use barricade_core::{OnlineId, PeerId, SquareCoord};

use super::{ContainerKey, ItemId, WorldError, WorldState};

impl WorldState {
    pub(crate) fn online_for_peer(&self, peer: PeerId) -> Option<OnlineId> {
        self.players
            .values()
            .find(|player| player.peer_id == peer)
            .map(|player| player.online_id)
    }

    pub(crate) fn restore_weapon_part(
        &mut self,
        part: super::life::SavedPart,
        actor: OnlineId,
    ) -> Result<(), WorldError> {
        let location = ContainerKey::PlayerInventory(actor);
        self.validate_destination(location)?;
        self.insert_item(super::ItemRecord {
            id: ItemId(part.id as u64),
            full_type: part.ty,
            condition: part.condition,
            location,
            food_fraction: 1.0,
        })?;
        self.changed();
        Ok(())
    }

    /// The stock bag reference names an item, never a path supplied by a client.
    pub(crate) fn container_root(&self, mut key: ContainerKey) -> Option<ContainerKey> {
        for _ in 0..8 {
            let ContainerKey::Bag(id) = key else {
                return Some(key);
            };
            key = self.get_item(id)?.location;
        }
        (!matches!(key, ContainerKey::Bag(_))).then_some(key)
    }

    /// A live vehicle contributes only the named item-bearing cargo parts at its current square.
    /// A legacy v5 standalone inventory is handled by the existing container index.
    pub(crate) fn vehicle_cargo_capacity(&self, key: ContainerKey) -> Option<i32> {
        let ContainerKey::VehiclePart {
            square,
            vehicle_id,
            part_index,
        } = key
        else {
            return None;
        };
        let vehicle = self.vehicle(vehicle_id)?;
        if !self.vehicles_enabled() || square != vehicle.square() {
            return None;
        }
        let def = self.vehicle_def(vehicle_id)?;
        let index = usize::try_from(part_index).ok()?;
        let capacity = super::vehicles::cargo_part_capacity(def, index)?;
        let part = def.parts.get(index)?;
        if matches!(part.id.as_str(), "TruckBed" | "TruckBedOpen") && !part.item_types.is_empty() {
            // VehiclePart.getNumberByCondition rounds to hundredths before truncating.
            let factor = 0.2 + 0.008 * f32::from(vehicle.condition);
            return Some((((capacity as f32 * factor).max(5.) * 100.).round() / 100.) as i32);
        }
        Some(capacity)
    }

    pub(super) fn live_vehicle_part_known(&self, key: ContainerKey) -> Option<bool> {
        let ContainerKey::VehiclePart { vehicle_id, .. } = key else {
            return None;
        };
        self.vehicle(vehicle_id)?;
        Some(self.vehicle_cargo_capacity(key).is_some())
    }

    pub(crate) fn vehicle_cargo_access(&self, actor: OnlineId, key: ContainerKey) -> bool {
        let ContainerKey::VehiclePart {
            square,
            vehicle_id,
            part_index,
        } = key
        else {
            return false;
        };
        let Some(vehicle) = self.vehicle(vehicle_id) else {
            return self.known_container(key);
        };
        if self.vehicle_cargo_capacity(key).is_none() {
            return false;
        }
        let Some(part) = self
            .vehicle_def(vehicle_id)
            .and_then(|def| def.parts.get(part_index as usize))
        else {
            return false;
        };
        let Some(player) = self.player(actor) else {
            return false;
        };
        let seat = self.vehicle_seat(actor);
        let passenger = part.id.strip_prefix("Seat");
        // The front occupants can reach their own glovebox; an unlocked reachable exterior
        // access point is the headless subset of the native open-door/part-area test.
        if let Some((id, seat)) = seat {
            return id == vehicle_id
                && (passenger.is_some() || (seat <= 1 && part.id == "GloveBox"));
        }
        if vehicle.motion.speed_kmh.abs() > 1.0 {
            return false;
        }
        let dx = f64::from(player.pos.x) - f64::from(vehicle.motion.pos[0]);
        let dy = f64::from(player.pos.y) - f64::from(vehicle.motion.pos[1]);
        if player.pos.z != square.z || dx.hypot(dy) > 4.0 {
            return false;
        }
        match part.id.as_str() {
            "GloveBox" => self.vehicle_door_locked(vehicle_id, "DoorFrontRight") == Some(false),
            "TruckBedOpen" | "TrailerTrunk" | "TrailerAnimalFood" | "TrailerAnimalEggs" => true,
            "TruckBed" => !vehicle.trunk_locked,
            _ => passenger.is_some_and(|name| {
                self.vehicle_door_open(vehicle_id, &format!("Door{name}")) == Some(true)
            }),
        }
    }

    pub(super) fn validate_destination(&self, key: ContainerKey) -> Result<(), WorldError> {
        if self.live_vehicle_part_known(key) == Some(false) {
            return Err(WorldError::InventoryUnavailable);
        }
        match key {
            ContainerKey::Bag(id)
                if self.trade_item_reserved(id) || self.container_root(key).is_none() =>
            {
                Err(WorldError::InventoryUnavailable)
            }
            ContainerKey::VehiclePart {
                square,
                vehicle_id,
                part_index,
            } if vehicle_id < 0 || part_index < 0 || !SquareCoord::is_valid_z(square.z) => {
                Err(WorldError::InventoryUnavailable)
            }
            ContainerKey::PlayerInventory(id) if self.player(id).is_none() => {
                Err(WorldError::UnknownPlayer(id))
            }
            ContainerKey::PlayerInventory(id)
                if self.player_health(id).is_none_or(|hp| hp <= 0.0) =>
            {
                Err(WorldError::InventoryUnavailable)
            }
            ContainerKey::DeadBody { square, index } if self.corpse_at(square, index).is_none() => {
                Err(WorldError::InventoryUnavailable)
            }
            ContainerKey::OfflinePlayer(_) => Err(WorldError::InventoryUnavailable),
            ContainerKey::GroundSquare(square) | ContainerKey::WorldContainer { square, .. }
                if !SquareCoord::is_valid_z(square.z) =>
            {
                Err(WorldError::InvalidSquare(square))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn craft_source_valid(
        &self,
        id: ItemId,
        key: ContainerKey,
        actor: OnlineId,
    ) -> bool {
        !self.trade_item_reserved(id)
            && self.safehouse_can_access(actor, key)
            && self.validate_source(id, key, actor).is_ok()
            && !self.container_index.contains_key(&ContainerKey::Bag(id))
    }

    pub(super) fn validate_source(
        &self,
        item_id: ItemId,
        expected: ContainerKey,
        actor: OnlineId,
    ) -> Result<(), WorldError> {
        let actual = self
            .get_item(item_id)
            .ok_or(WorldError::ItemNotFound(item_id))?
            .location;
        if actual != expected {
            return Err(WorldError::ItemLocationMismatch {
                item_id,
                expected,
                actual,
            });
        }
        let indexed = match actual {
            ContainerKey::OfflinePlayer(_) => return Err(WorldError::InventoryUnavailable),
            ContainerKey::PlayerInventory(id) if id != actor => {
                return Err(WorldError::InventoryUnavailable);
            }
            ContainerKey::PlayerInventory(_) => self
                .inventory_owner(actual)
                .and_then(|name| self.profile(name))
                .is_some_and(|profile| profile.inventory_items.contains(&item_id)),
            ContainerKey::GroundSquare(square) => self
                .ground_object(item_id)
                .is_some_and(|m| m.square == square),
            ContainerKey::DeadBody { square, index } => self
                .corpse_at(square, index)
                .is_some_and(|body| body.container_items.contains(&item_id)),
            ContainerKey::Bag(_) => {
                matches!(self.container_root(actual),Some(ContainerKey::PlayerInventory(id)) if actor == id)
                    || matches!(
                        self.container_root(actual),
                        Some(ContainerKey::VehiclePart { .. })
                    )
            }
            ContainerKey::WorldContainer { .. } | ContainerKey::VehiclePart { .. } => true,
        };
        if !indexed
            || !self
                .container_index
                .get(&actual)
                .is_some_and(|ids| ids.contains(&item_id))
        {
            return Err(WorldError::ItemNotFound(item_id));
        }
        Ok(())
    }

    pub(super) fn unindex_item(&mut self, item_id: ItemId, from: ContainerKey) {
        if let Some(ids) = self.container_index.get_mut(&from) {
            ids.remove(&item_id);
            if ids.is_empty() {
                self.container_index.remove(&from);
            }
        }
        if let Some(body) = self.corpse_mut(from) {
            body.container_items.retain(|&id| id != item_id);
        }
        if matches!(from, ContainerKey::GroundSquare(_)) {
            self.detach_ground_object(item_id);
        }
        if let Some(profile) = self.inventory_profile_mut(from) {
            profile.remove_item(item_id);
        }
    }

    /// Validate the complete transaction against a single world revision, then commit in order.
    pub(crate) fn transfer_batch(
        &mut self,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        actor: OnlineId,
    ) -> Result<(), WorldError> {
        self.validate_batch(moves, actor)?;
        for &(id, from, to) in moves {
            self.move_item(id, from, to);
        }
        Ok(())
    }

    pub(crate) fn validate_batch(
        &self,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        actor: OnlineId,
    ) -> Result<(), WorldError> {
        self.validate_destination(ContainerKey::PlayerInventory(actor))?;
        self.world_revision
            .checked_add(moves.len() as u64)
            .ok_or(WorldError::CounterExhausted)?;
        let mut seen = HashSet::new();
        for &(id, from, to) in moves {
            if moves.len() > 1 && !seen.insert(id) {
                return Err(WorldError::InvalidItemId(id));
            }
            self.validate_source(id, from, actor)?;
            if self.trade_item_reserved(id) {
                return Err(WorldError::InventoryUnavailable);
            }
            for key in [from, to] {
                if !self.safehouse_can_access(actor, key) {
                    return Err(WorldError::InventoryUnavailable);
                }
                let mut ancestor = key;
                for _ in 0..8 {
                    let ContainerKey::Bag(bag_id) = ancestor else {
                        break;
                    };
                    if self.trade_item_reserved(bag_id) {
                        return Err(WorldError::InventoryUnavailable);
                    }
                    ancestor = self
                        .get_item(bag_id)
                        .ok_or(WorldError::InventoryUnavailable)?
                        .location;
                }
                if let Some(root @ ContainerKey::VehiclePart { .. }) = self.container_root(key)
                    && !self.vehicle_cargo_access(actor, root)
                {
                    return Err(WorldError::InventoryUnavailable);
                }
            }
            if from == to {
                return Err(WorldError::SameContainer);
            }
            self.validate_destination(to)?;
            // Loot only. A retired slot may be occupied by another body before a deposit commits.
            if matches!(to, ContainerKey::DeadBody { .. })
                || matches!(
                    to,
                    ContainerKey::WorldContainer { .. } | ContainerKey::VehiclePart { .. }
                ) && !self.known_container(to)
                || self
                    .container_index
                    .get(&to)
                    .is_some_and(|ids| ids.contains(&id))
            {
                return Err(WorldError::InventoryUnavailable);
            }
            self.validate_bag_move(moves, from, to, actor)?;
        }
        Ok(())
    }

    // Never move an ancestor in the same transaction that uses it as an endpoint.
    fn validate_bag_move(
        &self,
        moves: &[(ItemId, ContainerKey, ContainerKey)],
        from: ContainerKey,
        to: ContainerKey,
        actor: OnlineId,
    ) -> Result<(), WorldError> {
        for mut key in [from, to] {
            if !matches!(key, ContainerKey::Bag(_)) {
                continue;
            }
            match self.container_root(key) {
                Some(ContainerKey::PlayerInventory(owner)) if owner == actor => (),
                Some(ContainerKey::VehiclePart { .. }) => (),
                _ => return Err(WorldError::InventoryUnavailable),
            }
            while let ContainerKey::Bag(id) = key {
                if moves.iter().any(|m| m.0 == id) {
                    return Err(WorldError::InventoryUnavailable);
                }
                key = self
                    .get_item(id)
                    .ok_or(WorldError::ItemNotFound(id))?
                    .location;
            }
        }
        Ok(())
    }

    pub(super) fn move_item(&mut self, id: ItemId, from: ContainerKey, to: ContainerKey) {
        self.unindex_item(id, from);
        if let Some(item) = self.items.get_mut(&id) {
            item.location = to;
        }
        if let ContainerKey::GroundSquare(square) = to {
            self.attach_ground_object(id, square);
        }
        self.index_item(id, to);
        self.changed();
    }
}
