//! First aid: resolve the patient and inventory again at completion.
use super::player_relevant;
use super::{ProtocolHandler, ServerCommand, game, tagged};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};
use barricade_core::OnlineId;
use barricade_formats::ItemClass;
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::*;

pub(super) struct MedicalPlan {
    pub duration_ms: i64,
    pub patient_generation: u64,
    pub start: [f32; 2],
    level: u8,
    power: f32,
    alcoholic: bool,
    short_stitch: bool,
    use_delta: Option<f32>,
}

impl ProtocolHandler {
    pub(super) fn plan_medical(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        a: &MedicalAction,
    ) -> Option<MedicalPlan> {
        if actor.0 != a.character_id {
            return None;
        }
        let doc = world.player(actor)?;
        let patient = world.player(OnlineId(a.patient_id))?;
        let doctor = sessions.get(doc.peer_id)?;
        let target = sessions.get(patient.peer_id)?;
        if a.patient_slot != 0
            || target.state != SessionState::InWorld
            || target.character.dead
            || doctor.character.dead
            || doc.pos.z != patient.pos.z
            || (doc.pos.x - patient.pos.x).abs() > 1.0
            || (doc.pos.y - patient.pos.y).abs() > 1.0
        {
            return None;
        }
        let part = target.parts.get(usize::from(a.part))?;
        let wounded = part.bleeding
            || part.bitten
            || part.cut
            || part.scratched
            || part.have_glass
            || part.deep_wounded
            || part.stitched
            || part.health < 100.0
            || part.infected_wound;
        let level = doctor.appearance.as_ref()?.doctor_level().ok()?;
        let inv = ContainerKey::PlayerInventory(actor);
        let item = match &a.item {
            Some((ContainerId::PlayerInventory(owner), id)) if *owner == 0 => {
                let record = world.get_item(ItemId(*id as u64))?;
                if record.location != inv {
                    return None;
                }
                Some(self.items.catalog().get(&record.full_type)?)
            }
            Some(_) => return None,
            None => None,
        };
        let has_tool = |name: &str, tag: &str| {
            world.items_in_container(inv).into_iter().any(|r| {
                r.full_type == name
                    || self
                        .items
                        .catalog()
                        .get(&r.full_type)
                        .is_some_and(|d| !tag.is_empty() && tagged(d, tag))
            })
        };
        let mut plan = MedicalPlan {
            duration_ms: 0,
            patient_generation: target.session_generation,
            start: [patient.pos.x, patient.pos.y],
            level,
            power: 0.0,
            alcoholic: false,
            short_stitch: false,
            use_delta: None,
        };
        let ticks = match a.treatment {
            Treatment::Bandage { apply: true } if !part.bandaged && wounded => {
                let def = item?;
                if !def.property("CanBandage")?.eq_ignore_ascii_case("true") {
                    return None;
                }
                plan.power = def
                    .property("BandagePower")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
                if !plan.power.is_finite() || plan.power < 0.0 {
                    return None;
                }
                plan.alcoholic = def
                    .property("Alcoholic")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"));
                120
            }
            Treatment::Bandage { apply: false } if part.bandaged => 120,
            Treatment::Disinfect if !part.bandaged && wounded => {
                let def = item?;
                let stats = def.typed_stats();
                if stats.class != ItemClass::Drainable {
                    return None;
                }
                plan.power = def.property("AlcoholPower")?.parse().ok()?;
                if plan.power != 4.0 {
                    return None;
                }
                plan.use_delta = Some(stats.use_delta);
                120
            }
            Treatment::RemoveGlass { hand_pain } if !part.bandaged && part.have_glass => {
                if hand_pain {
                    300
                } else if has_tool("Base.Tweezers", "RemoveGlass")
                    || has_tool("Base.SutureNeedleHolder", "")
                {
                    150
                } else {
                    return None;
                }
            }
            Treatment::Stitch { apply }
                if !part.bandaged
                    && (if apply {
                        part.deep_wounded && !part.have_glass && !part.stitched
                    } else {
                        part.stitched
                    }) =>
            {
                let needle = item.is_some_and(|d| d.full_type == "Base.SutureNeedle");
                if apply && !needle {
                    let def = item?;
                    if !(def.full_type == "Base.Thread" || tagged(def, "Thread"))
                        || !has_tool("Base.Needle", "SewingNeedle")
                    {
                        return None;
                    }
                    plan.use_delta = Some(def.typed_stats().use_delta);
                }
                plan.short_stitch = needle || has_tool("Base.SutureNeedleHolder", "");
                if plan.short_stitch { 150 } else { 200 }
            }
            _ => return None,
        };
        plan.duration_ms = (ticks - i64::from(level) * 4) * 20;
        Some(plan)
    }

    pub(super) fn commit_medical(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        a: &MedicalAction,
        guard: (u64, [f32; 2]),
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let Some(plan) = self.plan_medical(sessions, world, actor, a) else {
            return Ok(false);
        };
        if guard.0 != plan.patient_generation || (a.patient_id != actor.0 && guard.1 != plan.start)
        {
            return Ok(false);
        }
        let patient = OnlineId(a.patient_id);
        let Some(patient_peer) = world.player(patient).map(|p| p.peer_id) else {
            return Ok(false);
        };
        let Some(actor_peer) = world.player(actor).map(|p| p.peer_id) else {
            return Ok(false);
        };
        let Some(target) = sessions.get(patient_peer) else {
            return Ok(false);
        };
        let Some(mut part) = target.parts.get(usize::from(a.part)).cloned() else {
            return Ok(false);
        };
        let item = a
            .item
            .as_ref()
            .and_then(|(_, id)| world.get_item(ItemId(*id as u64)))
            .map(|r| r.full_type.clone());
        let seed = barricade_formats::loot::mix64(
            world.world_seed() ^ world.tick().0 ^ (u64::from(a.part) << 32) ^ actor.0 as u64,
        );
        let random = ((seed >> 40) as f32) / 16_777_216.0;
        let old_bandage = part.bandage_type.clone();
        let old_life = part.bandage_life;
        apply(&mut part, a.treatment, &plan, item.as_deref(), random);
        let sync = part.sync_treatment(patient, a.part, a.treatment.sync_mask())?;
        let visual = if matches!(a.treatment, Treatment::Bandage { .. }) {
            let mut parts = target.parts.clone();
            let Some(candidate) = parts.get_mut(usize::from(a.part)) else {
                return Ok(false);
            };
            *candidate = part.clone();
            Some(Self::clothing_frame(target, &parts)?)
        } else {
            None
        };
        let inv = ContainerKey::PlayerInventory(actor);
        let container = ContainerId::PlayerInventory(actor.0);
        if let Some((_, wire)) = &a.item {
            let id = ItemId(*wire as u64);
            let remaining = plan.use_delta.and_then(|delta| {
                let current = (world.food_fraction(id) / delta).round() as i32;
                (current > 1).then_some((current - 1, (current - 1) as f32 * delta))
            });
            if let Some((uses, left)) = remaining {
                let Some(record) = world.get_item(id) else {
                    return Ok(false);
                };
                let delta = ItemStatsPacket {
                    container: container.clone(),
                    item_id: *wire,
                    condition: i32::from(record.condition),
                    uses,
                    used_delta: left,
                    heat: 1.0,
                    food: None,
                    wet_cooldown: None,
                }
                .encode()?;
                world.set_food_fraction(id, left);
                out.push(game(actor_peer, delta));
            } else {
                let deleted = SyncItemDeletePacket {
                    container: container.clone(),
                    item_ids: vec![*wire],
                }
                .encode()?;
                if world.delete_item(id, inv, actor).is_err() {
                    return Ok(false);
                }
                if let Some(s) = sessions.get_mut(actor_peer) {
                    s.character.detach_item(id);
                }
                out.push(game(actor_peer, deleted));
            }
        } else if a.treatment == (Treatment::Bandage { apply: false })
            && let Some(previous) = old_bandage
        {
            let Some(def) = self.items.catalog().get(&previous) else {
                return Ok(false);
            };
            let returned = if old_life <= 0.0 && !tagged(def, "ReusableBandage") {
                def.property("ReplaceOnUse")
            } else {
                Some(previous.as_ref())
            };
            if let Some(kind) = returned {
                if !self.items.is_mintable(kind) {
                    return Ok(false);
                }
                let Ok(id) = world.mint_item(kind, self.items.default_condition(kind), inv) else {
                    return Ok(false);
                };
                let record = world
                    .get_item(id)
                    .ok_or(ProtocolError::InvalidField("returned bandage"))?;
                let item = self
                    .items
                    .encode_wire_item(record, world)?
                    .ok_or(ProtocolError::InvalidField("returned bandage"))?;
                let added = AddInventoryItemToContainerPacket {
                    container: Some(container),
                    items: vec![item],
                }
                .encode()?;
                out.push(game(actor_peer, added));
            }
        }
        let Some(target) = sessions.get_mut(patient_peer) else {
            return Ok(false);
        };
        let Some(wound) = target.parts.get_mut(usize::from(a.part)) else {
            return Ok(false);
        };
        *wound = part;
        if target.parts.iter().any(BodyPartState::needs_wound_tick) {
            target
                .next_bleed_ms
                .get_or_insert(self.started.elapsed().as_millis() as u64 + 1000);
        }
        let hp = PlayerHealthPacket {
            player_ref: patient.0,
            health: target.parts.each_ref().map(|part| part.health),
        }
        .encode()?;
        for s in sessions.in_world().filter(|s| {
            s.online_id == patient
                || s.online_id == actor
                || player_relevant(world, s.online_id, patient)
        }) {
            out.push(game(s.peer_id, sync.clone()));
            out.push(game(s.peer_id, hp.clone()));
            if let Some(frame) = &visual {
                out.push(game(s.peer_id, frame.clone()));
            }
        }
        Ok(true)
    }
}

fn apply(
    p: &mut BodyPartState,
    treatment: Treatment,
    plan: &MedicalPlan,
    item: Option<&str>,
    r: f32,
) {
    let level = f32::from(plan.level);
    match treatment {
        Treatment::Bandage { apply } => {
            p.bandaged = apply;
            p.bandage_type = if apply { item.map(Into::into) } else { None };
            p.bandage_life = if apply && !item.is_some_and(|s| s.contains("Dirty")) {
                (level + 1.0) * (0.5 + 0.5 * r) + plan.power
            } else {
                0.0
            };
            p.alcoholic_bandage = apply && plan.alcoholic;
            p.bleeding = !apply && p.bleeding_time > 0.0;
            p.scratched = !apply && p.scratch_time > 0.0;
            p.cut = !apply && p.cut_time > 0.0;
            p.bitten = !apply && p.bite_time > 0.0;
            p.stitched = !apply && p.stitch_time > 0.0;
            p.deep_wounded = !apply && p.deep_wound_time > 0.0;
            if apply {
                p.bandage_xp = false;
            }
        }
        Treatment::Disinfect => {
            p.alcohol_level += plan.power;
            p.additional_pain += plan.power * 13.0 - level / 2.0;
        }
        Treatment::RemoveGlass { hand_pain } => {
            p.have_glass = false;
            p.additional_pain += 30.0 - level + if hand_pain { 30.0 } else { 0.0 };
        }
        Treatment::Stitch { apply } => {
            let pain = if !apply {
                5.0
            } else if plan.short_stitch {
                10.0
            } else {
                20.0
            };
            p.additional_pain += (pain - level).max(0.0);
            p.stitched = apply;
            if apply {
                p.bleeding = false;
                p.bleeding_time = 0.0;
                p.deep_wounded = false;
                p.deep_wound_time = 0.0;
                p.stitch_time = (1.0 + level) * 0.5 * (2.0 + 3.0 * r);
            } else if p.stitch_time < 40.0 {
                p.deep_wound_time = 10.0 + (p.stitch_time - 10.0) * r;
                p.bleeding_time = p.deep_wound_time;
                p.deep_wounded = true;
                p.bleeding = true;
                p.stitch_time = 0.0;
            } else {
                p.scratch_time = (2.0 + (p.stitch_time - 42.0) * r).max(0.0);
                p.stitch_time = 0.0;
                p.scratched = true;
            }
            if r < 1.0 / (5.0 + level * 2.5) {
                p.infected_wound = true;
            }
        }
    }
}
