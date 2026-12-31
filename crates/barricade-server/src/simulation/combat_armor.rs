//! Stock BloodClothingType coverage projected onto the 17 BodyPartType damage indices.
use super::{ContainerKey, ItemFactory, ItemId, PeerSession, WorldState};

fn coverage(location: &str) -> u32 {
    match location {
        "Hand_L" => 0x00001,
        "Hand_R" => 0x00002,
        "Hands" => 0x00003,
        "ForeArm_L" => 0x00004,
        "ForeArm_R" => 0x00008,
        "LowerArms" => 0x0000c,
        "UpperArm_L" => 0x00010,
        "UpperArm_R" => 0x00020,
        "UpperArms" => 0x00030,
        "UpperBody" => 0x00040,
        "LowerBody" => 0x00080,
        "JumperNoSleeves" | "ShirtNoSleeves" => 0x000c0,
        "Shirt" => 0x000f0,
        "Jumper" | "ShirtLongSleeves" => 0x000fc,
        "FullHelmet" | "Head" => 0x00100,
        "Neck" => 0x00200,
        "Jacket" => 0x002fc,
        "Groin" => 0x00400,
        "UpperLeg_L" => 0x00800,
        "UpperLeg_R" => 0x01000,
        "UpperLegs" => 0x01800,
        "Apron" => 0x018c0,
        "ShortsShort" => 0x01c00,
        "LongJacket" => 0x01efc,
        "LowerLeg_L" => 0x02000,
        "LowerLeg_R" => 0x04000,
        "LowerLegs" => 0x06000,
        "Trousers" => 0x07c00,
        "Foot_L" => 0x08000,
        "Foot_R" => 0x10000,
        "Shoes" => 0x18000,
        _ => 0,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Defense {
    Scratch,
    Bite,
}

fn layer(items: &ItemFactory, ty: &str, part: usize, defense: Defense) -> f32 {
    let Some(def) = items.catalog().get(ty) else {
        return 0.0;
    };
    let stats = def.typed_stats();
    if part >= 17
        || !stats
            .blood_locations
            .iter()
            .any(|loc| coverage(loc) & (1 << part) != 0)
    {
        return 0.0;
    }
    let defense = match defense {
        Defense::Bite => stats.bite_defense,
        Defense::Scratch => stats.scratch_defense,
    };
    let neck = if part == 9 {
        def.property("NeckProtectionModifier")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0)
    } else {
        1.0
    };
    (defense * neck.clamp(0.0, 1.0)).clamp(0.0, 100.0)
}

/// Sum intact covering pieces. Compute the block from server state, never from a hit flag.
pub(super) fn guard(
    items: &ItemFactory,
    world: &WorldState,
    session: &PeerSession,
    part: usize,
    defense: Defense,
    roll: u64,
) -> Option<ItemId> {
    let mut total = 0.0;
    let mut outer = None;
    let mut add = |id: ItemId, ty: &str| {
        let amount = layer(items, ty, part, defense);
        if amount > 0.0 {
            outer = Some(id);
            total += amount;
        }
    };
    if let Some(appearance) = &session.appearance {
        for worn in appearance.starter_outfit().flatten() {
            if session.character.worn_items.contains_key(worn.location)
                || worn.visual.overlays[2].get(part).is_some_and(|&n| n > 0)
            {
                continue;
            }
            if let Some((_, entry)) = appearance.starter_clothing(worn.item_id)
                && items.registry_id(&worn.visual.full_type) == Some(entry.registry_id)
                && let Ok(id) = u64::try_from(worn.item_id)
            {
                add(ItemId(id), &worn.visual.full_type);
            }
        }
    }
    for (id, ty) in session.character.worn_items.values() {
        if world.get_item(*id).is_some_and(|i| {
            i.location == ContainerKey::PlayerInventory(session.online_id)
                && i.condition > 0
                && i.full_type == *ty
        }) {
            add(*id, ty);
        }
    }
    (roll % 10_000 < (total.clamp(0.0, 100.0) * 100.0) as u64)
        .then_some(outer)
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clothing_masks_match_b42_left_right_and_inherited_layers() {
        assert_eq!(coverage("Hand_L"), 1);
        assert_eq!(coverage("Hands"), 3);
        assert_eq!(coverage("Shoes"), (1 << 15) | (1 << 16));
        assert_eq!(
            coverage("Jacket") & coverage("UpperArms"),
            coverage("UpperArms")
        );
        assert_eq!(coverage("Jacket") & coverage("Shoes"), 0);
        assert_eq!(coverage("unknown"), 0);
    }
}
