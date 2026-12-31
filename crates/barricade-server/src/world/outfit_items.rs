//! The authoritative item ID owns its visual, including after a corpse has been looted.
use super::{ContainerKey, ItemId, WorldError, WorldState};
use barricade_formats::ResolvedOutfitItem;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError, packets::ItemAppearanceWire};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OutfitVisual {
    pub slot: String,
    pub textures: [Option<u8>; 2],
    pub tint: Option<[u8; 3]>,
}

impl WorldState {
    pub(crate) fn remember_worn(&mut self, character: &super::CharacterSnapshot) {
        for (slot, (id, _)) in &character.worn_items {
            if !self.items.contains_key(id) {
                continue;
            }
            if let Some(visual) = character.worn_visuals.get(id) {
                let rgba = visual.tint.map(|x| (255. * x).round() as u8);
                let outfit = OutfitVisual {
                    slot: slot.clone(),
                    textures: [visual.base_texture, visual.texture_choice]
                        .map(|n| u8::try_from(n).ok().filter(|n| *n <= 127)),
                    tint: Some([rgba[0], rgba[1], rgba[2]]),
                };
                if self.outfit_items.get(id) != Some(&outfit) {
                    self.outfit_items.insert(*id, outfit);
                    self.changed();
                }
                let mut appearance = self.item_appearance(*id);
                appearance.custom_color = Some(rgba);
                self.set_item_appearance(*id, appearance);
            } else if let std::collections::btree_map::Entry::Vacant(slot_entry) =
                self.outfit_items.entry(*id)
            {
                slot_entry.insert(OutfitVisual {
                    slot: slot.clone(),
                    textures: [None; 2],
                    tint: None,
                });
                self.changed();
            }
        }
    }

    pub(crate) fn outfit_visual(&self, id: ItemId) -> Option<&OutfitVisual> {
        self.outfit_items.get(&id)
    }

    pub(crate) fn item_appearance(&self, id: ItemId) -> ItemAppearanceWire {
        self.item_appearances.get(&id).copied().unwrap_or_default()
    }

    pub(crate) fn set_item_appearance(&mut self, id: ItemId, appearance: ItemAppearanceWire) {
        if !self.items.contains_key(&id)
            || !appearance.valid()
            || self.item_appearance(id) == appearance
        {
            return;
        }
        if appearance == ItemAppearanceWire::default() {
            self.item_appearances.remove(&id);
        } else {
            self.item_appearances.insert(id, appearance);
        }
        self.changed();
    }

    pub(super) fn write_item_appearances(
        &self,
        w: &mut PacketWriter,
        max_bytes: usize,
    ) -> Result<(), ProtocolError> {
        if self.item_appearances.is_empty() {
            return Ok(());
        }
        if self.item_appearances.len() > self.items.len() {
            return Err(ProtocolError::InvalidField("item appearance count"));
        }
        w.write_bytes(b"ITV1");
        w.write_u32_be(self.item_appearances.len() as u32);
        for (&id, a) in &self.item_appearances {
            if !self.items.contains_key(&id) || !a.valid() {
                return Err(ProtocolError::InvalidField("item appearance"));
            }
            w.write_u64_be(id.0);
            for arr in &a.overlays {
                w.write_bytes(arr);
            }
            for x in [a.clothing_dirt, a.clothing_blood, a.weapon_blood] {
                w.write_f32_be(x);
            }
            w.write_bool(a.custom_color.is_some());
            if let Some(rgba) = a.custom_color {
                w.write_bytes(&rgba);
            }
            if w.len() > max_bytes {
                return Err(ProtocolError::LimitExceeded {
                    kind: "item appearance snapshot",
                    len: w.len(),
                    max: max_bytes,
                });
            }
        }
        Ok(())
    }

    pub(super) fn read_item_appearances(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), ProtocolError> {
        let invalid = || ProtocolError::InvalidField("item appearance snapshot");
        if r.read_bytes_exact(4)? != b"ITV1" {
            return Err(invalid());
        }
        let count = super::storage_codec::count(r, 129, invalid())?;
        if count > self.items.len() {
            return Err(invalid());
        }
        for _ in 0..count {
            let id = ItemId(r.read_u64_be()?);
            let mut a = ItemAppearanceWire::default();
            for arr in &mut a.overlays {
                *arr = r.read_bytes_exact(18)?.try_into().map_err(|_| invalid())?;
            }
            a.clothing_dirt = r.read_f32_be()?;
            a.clothing_blood = r.read_f32_be()?;
            a.weapon_blood = r.read_f32_be()?;
            a.custom_color = if r.read_bool()? {
                Some([r.read_u8()?, r.read_u8()?, r.read_u8()?, r.read_u8()?])
            } else {
                None
            };
            if !self.items.contains_key(&id)
                || !a.valid()
                || self.item_appearances.insert(id, a).is_some()
            {
                return Err(invalid());
            }
        }
        Ok(())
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
        if let Some(appearance) = self.item_appearances.remove(&old) {
            self.item_appearances.insert(fresh, appearance);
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

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::{OnlineId, PeerId, SquareCoord, WorldPos};

    #[test]
    fn appearance_extension_survives_transfer_and_keeps_stable_native_bytes() {
        let mut world = WorldState::default();
        let actor = OnlineId(1);
        assert!(world.spawn_player(
            actor,
            PeerId(1),
            "owner".into(),
            WorldPos {
                x: 5.5,
                y: 5.5,
                z: 0
            }
        ));
        let key = ContainerKey::WorldContainer {
            square: SquareCoord { x: 5, y: 5, z: 0 },
            index: 0,
        };
        let inv = ContainerKey::PlayerInventory(actor);
        let id = world.mint_item("Base.Screwdriver", 7, key).unwrap();
        let stains = ItemAppearanceWire {
            weapon_blood: 0.5,
            ..Default::default()
        };
        world.set_item_appearance(id, stains);
        let factory = crate::item_factory::ItemFactory::fallback_minimal().unwrap();
        let first = factory
            .encode_wire_item_blob(world.get_item(id).unwrap(), &world)
            .unwrap()
            .unwrap();
        world.transfer_item(id, key, inv, actor).unwrap();
        let after = factory
            .encode_wire_item_blob(world.get_item(id).unwrap(), &world)
            .unwrap()
            .unwrap();
        assert_eq!(first, after);
        let mut w = PacketWriter::new();
        world.write_item_appearances(&mut w, 65536).unwrap();
        let mut restored = WorldState::default();
        assert_eq!(restored.mint_item("Base.Screwdriver", 7, key).unwrap(), id);
        let mut reader = PacketReader::new(w.as_slice());
        restored.read_item_appearances(&mut reader).unwrap();
        reader.ensure_eof().unwrap();
        assert_eq!(restored.item_appearance(id), stains);
        let reloaded = factory
            .encode_wire_item_blob(restored.get_item(id).unwrap(), &restored)
            .unwrap()
            .unwrap();
        assert_eq!(first, reloaded);
        assert_eq!(world.get_item(id).unwrap().condition, 7);
    }
}
