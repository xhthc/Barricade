//! Authoritative stock timed actions: only items found in the actor's current inventory can be spent.
use super::{ProtocolHandler, ServerCommand, game, tagged};
use crate::session::{PeerSession, SessionManager};
use crate::world::{
    ContainerKey, ItemId, WorldState,
    life::{GunState, SavedPart},
};
use MaintenanceKind as K;
use barricade_core::OnlineId;
use barricade_formats::ItemClass;
use barricade_protocol::{ProtocolError, packets::*};

fn ammo_type(key: &str) -> Option<&'static str> {
    Some(match key {
        "base:bullets_3030" => "Base.3030Bullets",
        "base:bullets_308" => "Base.308Bullets",
        "base:bullets_556" => "Base.556Bullets",
        "base:bullets_357" => "Base.Bullets357",
        "base:bullets_38" => "Base.Bullets38",
        "base:bullets_44" => "Base.Bullets44",
        "base:bullets_45" => "Base.Bullets45",
        "base:bullets_9mm" => "Base.Bullets9mm",
        "base:shotgun_shells" => "Base.ShotgunShells",
        "base:cap_gun_cap" => "Base.CapGunCap",
        _ => return None,
    })
}
struct Operations {
    target: ItemId,
    rounds: u16,
    gun: Option<GunState>,
    consume: Option<ItemId>,
    add: Option<(SavedPart, u16)>,
}
fn target(kind: &K) -> Option<&HouseItem> {
    match kind {
        K::Reload(i) | K::Rack(i) | K::EjectMagazine(i) | K::UnloadMagazine(i) => Some(i),
        K::InsertMagazine { gun, .. } => Some(gun),
        K::LoadMagazine { magazine, .. } => Some(magazine),
        K::Upgrade { weapon, .. } | K::RemoveUpgrade { weapon, .. } => Some(weapon),
        _ => None,
    }
}
impl ProtocolHandler {
    pub(super) fn sync_hotbar_fields(s: &PeerSession, id: ItemId, pkt: &mut SyncItemFieldsPacket) {
        if let Some((&slot, t)) = s.character.hotbar.iter().find(|(_, a)| a.item == id) {
            pkt.attached_slot = i32::from(slot);
            pkt.attached_slot_type.clone_from(&t.slot_type);
            pkt.attached_to_model.clone_from(&t.model);
        }
    }
    fn owned_item(&self, world: &WorldState, who: OnlineId, item: &HouseItem) -> Option<ItemId> {
        let id = ItemId(u64::try_from(item.item_id).ok()?);
        let inv = ContainerKey::PlayerInventory(who);
        (self.container_key(world, &item.container, who) == Some(inv)
            && world.get_item(id)?.location == inv)
            .then_some(id)
    }
    fn can_change_part(&self, world: &WorldState, actor: OnlineId, ty: &str, rule: &str) -> bool {
        let Some(def) = self.items.catalog().get(ty) else {
            return false;
        };
        match def.property(rule) {
            None => true,
            Some("ItemCodeOnTest.hasScrewdriver") => world
                .container_items(ContainerKey::PlayerInventory(actor))
                .any(|i| {
                    i.condition > 0
                        && self
                            .items
                            .catalog()
                            .get(&i.full_type)
                            .is_some_and(|d| tagged(d, "Screwdriver"))
                }),
            Some(_) => false,
        }
    }
    fn maintenance_ops(
        &self,
        world: &WorldState,
        actor: OnlineId,
        kind: &K,
    ) -> Option<(i64, Operations)> {
        let id = self.owned_item(world, actor, target(kind)?)?;
        let rec = world.get_item(id)?;
        let def = self.items.catalog().get(&rec.full_type)?;
        let stats = def.typed_stats();
        let inv = ContainerKey::PlayerInventory(actor);
        let ammo = world.ammo(id);
        let mut state = world.gun_state(id).cloned().unwrap_or_default();
        let limit = u16::try_from(stats.max_ammo).ok()?;
        let bullet = || ammo_type(stats.ammo_type.as_deref()?);
        if ammo > limit {
            return None;
        }
        let mut ops = Operations {
            target: id,
            rounds: ammo,
            gun: None,
            consume: None,
            add: None,
        };
        let give = |ty: &str, ammo| {
            let condition = self.items.default_condition(ty);
            let r = world.preview_house_item(0, ty, condition, inv)?;
            Some((
                SavedPart {
                    id: i32::try_from(r.id.0).ok()?,
                    ty: r.full_type,
                    condition,
                },
                ammo,
            ))
        };
        let next_bullet = || {
            world
                .container_items(inv)
                .find(|r| {
                    Some(r.full_type.as_str()) == bullet() && !self.reserved_items.contains(&r.id)
                })
                .map(|r| r.id)
        };
        let mag = stats.class == ItemClass::Normal && limit > 0 && bullet().is_some();
        let gun = stats.class == ItemClass::Weapon;
        let reload = def.property("WeaponReloadType").unwrap_or("");
        let duration = match kind {
            K::Reload(_) if gun && stats.magazine_type.is_none() && ammo < limit => {
                ops.consume = Some(next_bullet()?);
                ops.rounds = ammo + 1;
                match reload {
                    "doublebarrelshotgun" => 2500,
                    "boltactionnomag" => 590,
                    "revolver" => 950,
                    "shotgun" => 833,
                    _ => 1000,
                }
            }
            K::Rack(_) if gun && bullet().is_some() => {
                let chamber = def
                    .property("HaveChamber")
                    .is_none_or(|v| !v.eq_ignore_ascii_case("false"));
                let cost = def
                    .property("AmmoPerShoot")
                    .and_then(|v| v.parse::<u16>().ok())
                    .unwrap_or(1)
                    .max(1);
                if chamber {
                    if state.chamber && !state.jammed {
                        ops.add = Some(give(bullet()?, 0)?);
                    }
                    state.chamber = false;
                    if ammo >= cost && (stats.magazine_type.is_none() || state.clip) {
                        ops.rounds = ammo - cost;
                        state.chamber = true;
                    }
                } else if !state.jammed && ammo >= cost {
                    ops.add = Some(give(bullet()?, 0)?);
                    ops.rounds = ammo - cost;
                }
                state.jammed = false;
                ops.gun = Some(state);
                if reload == "shotgun" { 600 } else { 1200 }
            }
            K::InsertMagazine { magazine, .. } if gun && !state.clip && ammo == 0 => {
                let other = self.owned_item(world, actor, magazine)?;
                let m = world.get_item(other)?;
                if stats.magazine_type.as_deref() != Some(m.full_type.as_str())
                    || self.reserved_items.contains(&other)
                    || world.ammo(other) > limit
                {
                    return None;
                }
                ops.rounds = world.ammo(other);
                ops.consume = Some(other);
                state.clip = true;
                ops.gun = Some(state);
                1500
            }
            K::EjectMagazine(_) if gun && state.clip => {
                ops.add = Some(give(stats.magazine_type.as_deref()?, ammo)?);
                ops.rounds = 0;
                state.clip = false;
                ops.gun = Some(state);
                1200
            }
            K::LoadMagazine { count, .. } if *count > 0 && mag && ammo < limit => {
                ops.consume = Some(next_bullet()?);
                ops.rounds = ammo + 1;
                500
            }
            K::UnloadMagazine(_) if mag && ammo > 0 => {
                ops.add = Some(give(bullet()?, 0)?);
                ops.rounds = ammo - 1;
                500
            }
            K::Upgrade { part, .. } if gun => {
                let other = self.owned_item(world, actor, part)?;
                let p = world.get_item(other)?;
                let pd = self.items.catalog().get(&p.full_type)?;
                let slot = pd.property("PartType")?;
                if pd.typed_stats().class != ItemClass::WeaponPart
                    || self.reserved_items.contains(&other)
                    || !pd
                        .property("MountOn")?
                        .split(';')
                        .any(|v| v.trim() == rec.full_type)
                    || state.parts.contains_key(slot)
                    || !self.can_change_part(world, actor, &p.full_type, "CanAttach")
                {
                    return None;
                }
                state.parts.insert(
                    slot.to_owned(),
                    SavedPart {
                        id: part.item_id,
                        ty: p.full_type.clone(),
                        condition: p.condition,
                    },
                );
                ops.consume = Some(other);
                ops.gun = Some(state);
                1000
            }
            K::RemoveUpgrade { slot, .. } if gun => {
                let p = state.parts.remove(slot)?;
                if !self.can_change_part(world, actor, &p.ty, "CanDetach") {
                    return None;
                }
                ops.add = Some((p, 0));
                ops.gun = Some(state);
                1000
            }
            _ => return None,
        };
        if let Some((part, _)) = &ops.add
            && (!self.items.is_mintable(&part.ty) || part.id >= STARTER_ITEM_BASE)
        {
            return None;
        }
        let duration = if matches!(kind, K::Upgrade { .. } | K::RemoveUpgrade { .. }) {
            duration
        } else {
            duration * 5 / 4
        };
        Some((duration, ops))
    }
    pub(super) fn plan_maintenance(
        &self,
        world: &WorldState,
        actor: OnlineId,
        a: &MaintenanceAction,
    ) -> Option<(i64, Option<ItemId>)> {
        if actor.0 != a.character_id {
            return None;
        }
        if target(&a.kind).is_none() {
            return self.plan_utility(world, actor, &a.kind);
        }
        let (duration, ops) = self.maintenance_ops(world, actor, &a.kind)?;
        Some((duration, Some(ops.target)))
    }
    pub(super) fn commit_maintenance(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        a: &MaintenanceAction,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        if a.character_id != actor.0 {
            return Ok(false);
        }
        if target(&a.kind).is_none() {
            return self.commit_utility(sessions, world, actor, &a.kind, out);
        }
        let Some((_, ops)) = self.maintenance_ops(world, actor, &a.kind) else {
            return Ok(false);
        };
        let id = ops.target;
        let Some(peer) = world.player(actor).map(|p| p.peer_id) else {
            return Ok(false);
        };
        let Some(s) = sessions.get_mut(peer) else {
            return Ok(false);
        };
        if matches!(
            &a.kind,
            K::Reload(_) | K::EjectMagazine(_) | K::InsertMagazine { .. }
        ) && s.character.primary_hand != Some(id)
        {
            return Ok(false);
        }
        let inv = ContainerKey::PlayerInventory(actor);
        let container = ContainerId::PlayerInventory(actor.0);
        let err = || ProtocolError::InvalidField("maintenance target changed");
        let r = world.get_item(id).ok_or_else(err)?;
        let wire_id = i32::try_from(id.0).map_err(|_| err())?;
        let mut spec = self
            .items
            .build_wire_spec(&r.full_type, wire_id, r.condition)
            .ok_or_else(err)?;
        spec.current_ammo = i32::from(ops.rounds);
        let update = if spec.class == WireItemClass::Weapon {
            if let Some(g) = ops.gun.as_ref().or_else(|| world.gun_state(id)) {
                self.items.apply_weapon_state(&mut spec, g)?;
            }
            hand_weapon_fields(&spec, actor.0)?
        } else {
            let mut pkt = SyncItemFieldsPacket::plain(
                actor.0,
                container.clone(),
                wire_id,
                i32::from(r.condition),
                spec.weight,
            );
            pkt.current_ammo_count = spec.current_ammo;
            Self::sync_hotbar_fields(s, id, &mut pkt);
            pkt.encode()?
        };
        if let Some(other) = ops.consume {
            let deleted = RemoveInventoryItemFromContainerPacket {
                container: container.clone(),
                item_ids: vec![i32::try_from(other.0).map_err(|_| err())?],
            }
            .encode()?;
            if world.delete_item(other, inv, actor).is_err() {
                return Ok(false);
            }
            s.character.detach_item(other);
            out.push(game(peer, deleted));
        }
        if let Some((part, rounds)) = ops.add {
            let mut added = self
                .items
                .build_wire_spec(&part.ty, part.id, part.condition)
                .ok_or_else(err)?;
            added.current_ammo = i32::from(rounds);
            let frame = AddInventoryItemToContainerPacket {
                container: Some(container),
                items: vec![InventoryItem::from_wire_spec(&added)?],
            }
            .encode()?;
            if matches!(a.kind, K::RemoveUpgrade { .. }) {
                world.restore_weapon_part(part, actor).map_err(|_| err())?;
            } else {
                let new = world
                    .mint_item(part.ty, part.condition, inv)
                    .map_err(|_| err())?;
                world.set_ammo(new, rounds).map_err(|_| err())?;
            }
            out.push(game(peer, frame));
        }
        if let Some(g) = ops.gun {
            world.set_gun_state(id, g);
        }
        world.set_ammo(id, ops.rounds).map_err(|_| err())?;
        out.push(game(peer, update));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_factory::ItemFactory;
    use barricade_formats::ItemCatalog;
    #[test]
    fn attachment_modifiers_are_included_in_saved_weapon_projection() {
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str("module Base { item Pistol { ItemType = base:weapon, AimingTime = 25, HitChance = 50, } item Laser { ItemType = base:weaponpart, PartType = Canon, AimingTimeModifier = -10, HitChanceModifier = 5, } }").unwrap();
        let items = ItemFactory::from_catalog(catalog).unwrap();
        let mut world = WorldState::default();
        let id = world
            .mint_item(
                "Base.Pistol",
                10,
                ContainerKey::GroundSquare(barricade_core::SquareCoord { x: 1, y: 1, z: 0 }),
            )
            .unwrap();
        let mut gun = GunState {
            chamber: true,
            ..Default::default()
        };
        gun.parts.insert(
            "Canon".into(),
            SavedPart {
                id: 40,
                ty: "Base.Laser".into(),
                condition: 8,
            },
        );
        world.set_gun_state(id, gun);
        let spec = items
            .projected_spec(world.get_item(id).unwrap(), &world, &[], 0)
            .unwrap()
            .unwrap();
        assert_eq!((spec.aiming_time, spec.hit_chance), (15, 55));
        assert!(spec.weapon_state.chamber);
        assert_eq!(spec.weapon_state.parts.len(), 1);
    }
}
