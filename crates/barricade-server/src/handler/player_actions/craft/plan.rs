use super::{
    ContainerId, ContainerKey, HandcraftAction, ItemId, PeerSession, ProtocolHandler, WorldState,
};
use crate::handler::{can_access, survival, tagged, within_reach};
use barricade_formats::{CraftRecipeInput, ItemCatalog};
use barricade_protocol::packets::FoodThermal;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Use {
    Keep,
    Destroy,
    Fraction(f32),
    Water { cap: f32, left: f32 },
}
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Input {
    pub id: ItemId,
    pub key: ContainerKey,
    pub wire: ContainerId,
    pub use_as: Use,
}
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Plan {
    pub ms: u64,
    pub inputs: Vec<Input>,
    pub outputs: Vec<String>,
    pub inherit: Option<ItemId>,
    pub walking: bool,
}
struct Candidates<'a> {
    catalog: &'a ItemCatalog,
    world: &'a WorldState,
    session: &'a PeerSession,
    action: &'a HandcraftAction,
    items: BTreeMap<ItemId, (ContainerKey, ContainerId)>,
    inputs: Vec<Input>,
}
impl ProtocolHandler {
    fn craft_candidates<'a>(
        &'a self,
        world: &'a WorldState,
        s: &'a PeerSession,
        a: &'a HandcraftAction,
    ) -> Option<Candidates<'a>> {
        let mut allowed = BTreeMap::new();
        let own = ContainerKey::PlayerInventory(s.online_id);
        allowed.insert(own, ContainerId::PlayerInventory(s.online_id.0));
        for wire in &a.containers {
            // The UI can include inaccessible containers; they cannot contribute any input.
            if let Some(key) = self.container_key(world, wire, s.online_id)
                && can_access(world, s.online_id, key)
                && within_reach(world, s.online_id, key)
                && !matches!(
                    world.container_root(key)?,
                    ContainerKey::DeadBody { .. } | ContainerKey::VehiclePart { .. }
                )
            {
                allowed.insert(
                    key,
                    if key == own {
                        ContainerId::PlayerInventory(s.online_id.0)
                    } else {
                        wire.clone()
                    },
                );
            }
        }
        let mut items = BTreeMap::new();
        if a.items.is_empty() && a.manual.values().all(Vec::is_empty) {
            for (key, wire) in &allowed {
                for r in world.container_items(*key) {
                    if items.len() >= 1024 {
                        return None;
                    }
                    items.insert(r.id, (*key, wire.clone()));
                }
            }
        } else {
            for (wire, raw) in a.items.iter().chain(a.manual.values().flatten()) {
                let key = self.container_key(world, wire, s.online_id)?;
                let verified_wire = allowed.get(&key)?.clone();
                let id = ItemId(u64::try_from(*raw).ok()?);
                if world.get_item(id)?.location != key {
                    return None;
                }
                items.insert(id, (key, verified_wire));
            }
        }
        Some(Candidates {
            catalog: self.items.catalog(),
            world,
            session: s,
            action: a,
            items,
            inputs: vec![],
        })
    }
}
impl Candidates<'_> {
    fn matching(&self, index: usize, line: &CraftRecipeInput) -> Vec<ItemId> {
        let manual = self.action.manual.get(&(index as u8));
        let selection = manual.unwrap_or(&self.action.items);
        let mut matched = self
            .items
            .keys()
            .filter_map(|&id| {
                let order = selection.iter().position(|(_, v)| *v as u64 == id.0);
                if manual.is_some() && order.is_none() {
                    return None;
                }
                let r = self.world.get_item(id)?;
                let def = self.catalog.get(&r.full_type)?;
                let ok = line.items.iter().any(|t| t == "*" || t == &r.full_type)
                    || line
                        .tags
                        .iter()
                        .any(|t| tagged(def, t.rsplit(':').next().unwrap_or(t)));
                (ok && !self
                    .session
                    .character
                    .worn_items
                    .values()
                    .any(|(i, _)| i == &id)
                    && self
                        .world
                        .craft_source_valid(id, r.location, self.session.online_id)
                    && (r.condition > 0 || line.flags.iter().any(|f| f == "AllowDestroyedItem")))
                .then_some((order.unwrap_or(usize::MAX), id))
            })
            .collect::<Vec<_>>();
        matched.sort_unstable();
        matched.into_iter().map(|(_, id)| id).collect()
    }
    fn add(&mut self, id: ItemId, use_as: Use) -> Option<()> {
        let (key, wire) = self.items.remove(&id)?;
        self.inputs.push(Input {
            id,
            key,
            wire,
            use_as,
        });
        Some(())
    }
    fn water(
        &mut self,
        index: usize,
        line: &CraftRecipeInput,
        units: f32,
        hot: bool,
    ) -> Option<()> {
        for id in self.matching(index, line) {
            let rec = self.world.get_item(id)?;
            let Some((cap, amount)) = survival::bottle(self.world, rec) else {
                continue;
            };
            if amount >= units && (!hot || self.world.food_thermal(id).heat > 1.6) {
                return self.add(
                    id,
                    Use::Water {
                        cap,
                        left: amount - units,
                    },
                );
            }
        }
        None
    }
    fn food_units(&mut self, index: usize, line: &CraftRecipeInput) -> Option<ItemId> {
        if line.count.fract() != 0. || !(1.0..=96.0).contains(&line.count) {
            return None;
        }
        let mut required = line.count;
        for id in self.matching(index, line) {
            let r = self.world.get_item(id)?;
            let h = self
                .catalog
                .get(&r.full_type)?
                .typed_stats()
                .hunger_change
                .abs();
            if h <= 0. || !h.is_finite() {
                continue;
            }
            let available = (h / 100. * r.food_fraction * 100.).trunc();
            if available == 0. {
                continue;
            }
            let take = required.min(available);
            self.add(
                id,
                if take == available {
                    Use::Destroy
                } else {
                    Use::Fraction(r.food_fraction - take / h)
                },
            )?;
            required -= take;
            if required == 0. {
                return Some(id);
            }
        }
        None
    }
    fn normal(&mut self, index: usize, line: &CraftRecipeInput) -> Option<()> {
        if line.count.fract() != 0.0 || !(1.0..=96.).contains(&line.count) {
            return None;
        }
        let matched = self.matching(index, line);
        let n = line.count as usize;
        if matched.len() < n {
            return None;
        }
        for id in matched.into_iter().take(n) {
            self.add(
                id,
                if line.mode_keep {
                    Use::Keep
                } else {
                    Use::Destroy
                },
            )?;
        }
        Some(())
    }
}
impl ProtocolHandler {
    pub(super) fn prepare_craft(
        &self,
        w: &WorldState,
        s: &PeerSession,
        a: &HandcraftAction,
    ) -> Option<Plan> {
        let name = a.recipe.strip_prefix("Base.").unwrap_or(&a.recipe);
        if a.character_id != s.online_id.0
            || a.variable_ratio != 1.
            || (a.eat_percentage != 0. && name != "OpenCannedFood")
        {
            return None;
        }
        let data = self.crafting.recipes.catalog.get(name)?;
        let rule = self.crafting.recipes.rules.get(name)?;
        if !rule.handcraft
            || !data.skill_required.is_empty()
            || data.inputs.is_empty()
            || data.inputs.len() > 32
            || data.outputs.is_empty()
        {
            return None;
        }
        if !rule.plain
            && !matches!(
                name,
                "MakeMeatPatty"
                    | "RipClothing"
                    | "RipSheets"
                    | "OpenCannedFood"
                    | "DisinfectBandage"
                    | "CleanBandage"
            )
        {
            return None;
        }
        if !data.time.is_finite() || !(0.0..=864.).contains(&data.time) {
            return None;
        }
        let mut c = self.craft_candidates(w, s, a)?;
        let mut inherit = None;
        let mut time = data.time;
        match (name, data.inputs.as_slice()) {
            ("CleanBandage" | "DisinfectBandage", [rag, vessel, fluid]) => {
                if !(fluid.count > 0.0 && fluid.count <= 1.0) || a.manual.contains_key(&2) {
                    return None;
                }
                c.normal(0, rag)?;
                c.water(1, vessel, fluid.count, name == "DisinfectBandage")?;
            }
            ("MakeMeatPatty", [meat]) => {
                c.food_units(0, meat)?;
                inherit = Some(c.inputs.first()?.id);
                let level = s
                    .appearance
                    .as_ref()
                    .and_then(|p| p.perk_level("Cooking").ok())
                    .unwrap_or_default();
                time -= f32::from(level) * (time / 20.).trunc();
            }
            ("CleanBandage" | "DisinfectBandage" | "MakeMeatPatty", _) => return None,
            (_, lines) => {
                for (i, line) in lines.iter().enumerate() {
                    c.normal(i, line)?;
                }
            }
        }
        if a.manual
            .keys()
            .any(|i| usize::from(*i) >= data.inputs.len())
        {
            return None;
        }
        let mut outputs = Vec::new();
        for o in &data.outputs {
            let full = if o.item.starts_with("mapper:") {
                c.inputs
                    .iter()
                    .find_map(|input| rule.mapping.get(&w.get_item(input.id)?.full_type))?
                    .clone()
            } else {
                o.item.clone()
            };
            let n = if name == "RipClothing" {
                c.rip_count()?
            } else {
                if o.count.fract() != 0. || !(1.0..=96.).contains(&o.count) {
                    return None;
                }
                o.count as usize
            };
            if !self.items.is_mintable(&full) || outputs.len() + n > 96 {
                return None;
            }
            outputs.extend(std::iter::repeat_n(full, n));
        }
        if name == "RipClothing" {
            let def = c
                .catalog
                .get(&w.get_item(c.inputs.first()?.id)?.full_type)?;
            if tagged(def, "buckle") {
                if !self.items.is_mintable("Base.Buckle") {
                    return None;
                }
                outputs.push("Base.Buckle".into());
            }
        }
        if !w.outputs_fit(s.online_id, outputs.len()) {
            return None;
        }
        let walking = data.tags.iter().any(|t| t == "CanBeDoneWhileWalking")
            && !s
                .appearance
                .as_ref()
                .is_some_and(|p| p.has_trait("allthumbs"))
            && !s
                .character
                .worn_items
                .get("base:hands")
                .and_then(|(_, ty)| c.catalog.get(ty))
                .is_some_and(|def| tagged(def, "awkwardgloves"));
        Some(Plan {
            ms: (time * 100.).round().max(20.) as u64,
            inputs: c.inputs,
            outputs,
            inherit,
            walking,
        })
    }
}
impl Candidates<'_> {
    fn rip_count(&self) -> Option<usize> {
        let id = self.inputs.first()?.id;
        let rec = self.world.get_item(id)?;
        let def = self.catalog.get(&rec.full_type)?;
        if !def.property("FabricType")?.eq_ignore_ascii_case("Cotton") {
            return None;
        }
        let stats = def.typed_stats();
        // Clothing.getNbrOfCoveredParts sums list lengths, including Back (not a damage part).
        let max = stats
            .blood_locations
            .iter()
            .map(|loc| match loc.as_str() {
                "LongJacket" => 11,
                "Jacket" => 8,
                "Jumper" | "ShirtLongSleeves" => 7,
                "Shirt" | "Trousers" => 5,
                "Apron" => 4,
                "ShirtNoSleeves" | "JumperNoSleeves" | "ShortsShort" => 3,
                "Shoes" | "Hands" | "LowerLegs" | "UpperLegs" | "LowerArms" | "UpperArms" => 2,
                _ => 1,
            })
            .sum::<usize>()
            .clamp(1, 32);
        let lower = if max == 1 { 1 } else { 2 };
        let level = self
            .session
            .appearance
            .as_ref()
            .and_then(|p| p.perk_level("Tailoring").ok())
            .unwrap_or_default();
        let roll = barricade_formats::loot::mix64(self.world.world_seed() ^ id.0);
        Some((lower + (roll as usize % (max - lower + 1)) + usize::from(level / 2)).min(max))
    }
}
pub(super) fn inherited_thermal(
    w: &WorldState,
    plan: &Plan,
    catalog: &ItemCatalog,
) -> Option<FoodThermal> {
    let Some(id) = plan.inherit else {
        return Some(FoodThermal::default());
    };
    let t = w.food_thermal(id);
    let (from_cook, from_burn) =
        WorldState::cooking_thresholds(catalog.get(&w.get_item(id)?.full_type)?);
    let (cook, burn) = WorldState::cooking_thresholds(catalog.get(plan.outputs.first()?)?);
    // Food.copyCookedBurntFrom always scales to the output's cook time, even for burnt food.
    let progress = cook * (t.cooking_time / if t.burnt { from_burn } else { from_cook });
    let copy = if t.burnt {
        progress >= burn
    } else {
        t.cooked == (progress >= cook)
    };
    let out = FoodThermal {
        heat: 1.,
        cooking_time: if copy { progress } else { 0. },
        ..t
    };
    out.valid().then_some(out)
}
