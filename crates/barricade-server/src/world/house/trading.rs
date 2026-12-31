//! Trade reservations and the two-owner atomic inventory commit. Transient locks
//! are deliberately not included in persisted world snapshots.

use std::collections::HashSet;

use barricade_core::OnlineId;

use super::{ContainerKey, ItemId, WorldError, WorldState};

impl WorldState {
    /// The stock offer packet names a direct inventory entry. A non-empty bag
    /// would implicitly offer descendants without naming their IDs: reject it.
    pub(crate) fn trade_offer_valid(&self, id: ItemId, actor: OnlineId) -> bool {
        let inv = ContainerKey::PlayerInventory(actor);
        self.validate_destination(inv).is_ok()
            && self.validate_source(id, inv, actor).is_ok()
            && !self.container_index.contains_key(&ContainerKey::Bag(id))
    }

    pub(crate) fn reserve_trade_item(&mut self, id: ItemId, actor: OnlineId) -> bool {
        self.trade_offer_valid(id, actor) && self.trade_reserved_items.insert(id)
    }

    pub(crate) fn release_trade_item(&mut self, id: ItemId) {
        self.trade_reserved_items.remove(&id);
    }

    /// Recheck both offers and every destination before changing either owner.
    /// No fallible operation follows the validation boundary, so all indices,
    /// profiles and item records advance together within a single world tick.
    pub(crate) fn commit_trade(
        &mut self,
        a: OnlineId,
        b: OnlineId,
        a_items: &[ItemId],
        b_items: &[ItemId],
    ) -> Result<(), WorldError> {
        if a == b {
            return Err(WorldError::SameContainer);
        }
        let a_inv = ContainerKey::PlayerInventory(a);
        let b_inv = ContainerKey::PlayerInventory(b);
        self.validate_destination(a_inv)?;
        self.validate_destination(b_inv)?;
        self.world_revision
            .checked_add((a_items.len() + b_items.len()) as u64)
            .ok_or(WorldError::CounterExhausted)?;

        let mut seen = HashSet::new();
        for (actor, items) in [(a, a_items), (b, b_items)] {
            let from = ContainerKey::PlayerInventory(actor);
            let to = if actor == a { b_inv } else { a_inv };
            for &id in items {
                if !seen.insert(id) {
                    return Err(WorldError::InvalidItemId(id));
                }
                if !self.trade_item_reserved(id) || !self.trade_offer_valid(id, actor) {
                    return Err(WorldError::InventoryUnavailable);
                }
                if self
                    .container_index
                    .get(&to)
                    .is_some_and(|ids| ids.contains(&id))
                {
                    return Err(WorldError::InventoryUnavailable);
                }
                self.validate_source(id, from, actor)?;
            }
        }

        for (from, to, items) in [(a_inv, b_inv, a_items), (b_inv, a_inv, b_items)] {
            for &id in items {
                self.move_item(id, from, to);
                self.release_trade_item(id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::{PeerId, WorldPos};

    const ALICE: OnlineId = OnlineId(1);
    const BOB: OnlineId = OnlineId(2);
    const A: ContainerKey = ContainerKey::PlayerInventory(ALICE);
    const B: ContainerKey = ContainerKey::PlayerInventory(BOB);

    fn world_with_players() -> WorldState {
        let mut world = WorldState::default();
        let pos = WorldPos {
            x: 100.5,
            y: 100.5,
            z: 0,
        };
        assert!(world.spawn_player(ALICE, PeerId(1), "alice".into(), pos));
        assert!(world.spawn_player(BOB, PeerId(2), "bob".into(), pos));
        world
    }

    #[test]
    fn swaps_exact_ids_preserving_auxiliary_state_and_releases_locks() {
        let mut world = world_with_players();
        let item_a = world.mint_item("Base.Axe", 72, A).unwrap();
        let item_b = world.mint_item("Base.Bandage", 83, B).unwrap();
        assert!(world.reserve_trade_item(item_a, ALICE));
        assert!(world.reserve_trade_item(item_b, BOB));
        assert!(!world.reserve_trade_item(item_a, ALICE));
        let before = world.world_revision();
        world
            .commit_trade(ALICE, BOB, &[item_a], &[item_b])
            .unwrap();
        assert_eq!(world.get_item(item_a).unwrap().location, B);
        assert_eq!(world.get_item(item_a).unwrap().condition, 72);
        assert_eq!(world.get_item(item_b).unwrap().location, A);
        assert_eq!(world.get_item(item_b).unwrap().condition, 83);
        assert_eq!(world.world_revision(), before + 2);
        assert!(!world.trade_item_reserved(item_a));
        assert!(!world.trade_item_reserved(item_b));
        world.assert_invariants();
    }

    #[test]
    fn stale_offer_or_duplicate_id_does_not_change_any_owner() {
        let mut world = world_with_players();
        let item_a = world.mint_item("Base.Axe", 100, A).unwrap();
        let item_b = world.mint_item("Base.Bandage", 100, B).unwrap();
        assert!(world.reserve_trade_item(item_a, ALICE));
        let revision = world.world_revision();
        assert!(
            world
                .commit_trade(ALICE, BOB, &[item_a], &[item_b])
                .is_err()
        );
        assert!(world.reserve_trade_item(item_b, BOB));
        assert!(
            world
                .commit_trade(ALICE, BOB, &[item_a, item_a], &[item_b])
                .is_err()
        );
        world.world_revision = u64::MAX - 1;
        assert!(
            world
                .commit_trade(ALICE, BOB, &[item_a], &[item_b])
                .is_err()
        );
        assert_eq!(world.world_revision, u64::MAX - 1);
        world.world_revision = revision;
        assert_eq!(world.get_item(item_a).unwrap().location, A);
        assert_eq!(world.get_item(item_b).unwrap().location, B);
        world.release_trade_item(item_a);
        world.release_trade_item(item_b);
        world.assert_invariants();
    }

    #[test]
    fn only_direct_owned_items_can_be_reserved_and_nonempty_bags_are_rejected() {
        let mut world = world_with_players();
        let bag = world.mint_item("Base.Bag_Schoolbag", 100, A).unwrap();
        let child = world
            .mint_item("Base.Bandage", 100, ContainerKey::Bag(bag))
            .unwrap();
        assert!(!world.reserve_trade_item(bag, ALICE));
        assert!(!world.reserve_trade_item(child, ALICE));
        assert!(!world.reserve_trade_item(bag, BOB));
        assert!(
            world
                .transfer_item(child, ContainerKey::Bag(bag), A, ALICE)
                .is_ok()
        );
        assert!(world.reserve_trade_item(bag, ALICE));
        assert!(
            world
                .transfer_item(child, A, ContainerKey::Bag(bag), ALICE)
                .is_err()
        );
        assert!(world.delete_item(bag, A, ALICE).is_err());
        assert!(world.transfer_item(bag, A, B, ALICE).is_err());
        world.release_trade_item(bag);
        world.assert_invariants();
    }
}
