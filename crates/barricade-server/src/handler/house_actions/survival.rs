//! Server-side dose, reading, fluid and rest actions. Never use client-reported doses or water state.
use super::{ProtocolHandler, ServerCommand, game, tagged};
use crate::session::{SessionManager, SessionState};
use crate::world::survival::Pill;
use crate::world::{ContainerKey, ItemId, ItemRecord, WorldState};
use barricade_core::OnlineId;
use barricade_formats::{ItemClass, ItemDef};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError};
#[path = "survival/pills.rs"]
mod pills;
#[path = "survival/reading.rs"]
mod reading;
use pills::dose;
use reading::{Book, fields_for};
use std::time::Duration;

pub(super) struct SurvivalPlan {
    pub wire_duration_ms: i64,
    pub first_delay: Duration,
    pub reserved_items: Vec<ItemId>,
    pub active: SurvivalAction,
}

pub(super) enum SurvivalTick {
    Continue(Duration),
    Done,
    Reject,
}

pub(super) struct SurvivalAction {
    task: HouseActionKind,
    began: std::time::Instant,
    elapsed_ms: u64,
    duration_ms: u64,
    step_ms: u64,
    progress: f32,
    start: barricade_core::WorldPos,
}

fn owned<'a>(world: &'a WorldState, actor: OnlineId, item: &HouseItem) -> Option<&'a ItemRecord> {
    if item.container != ContainerId::PlayerInventory(0) {
        return None;
    }
    let record = world.get_item(ItemId(item.item_id as u64))?;
    (record.location == ContainerKey::PlayerInventory(actor)).then_some(record)
}

struct SurvivalRules<'a> {
    items: &'a crate::item_factory::ItemFactory,
    character_catalog: Option<&'a barricade_formats::CharacterCatalog>,
    chunks: &'a dyn crate::chunks::ChunkProvider,
    day_seconds: u32,
    minutes_per_page: f32,
}

impl ProtocolHandler {
    fn survival_rules(&self) -> SurvivalRules<'_> {
        SurvivalRules {
            items: &self.items,
            character_catalog: self.character_catalog.as_ref(),
            chunks: self.chunks.as_ref(),
            day_seconds: self.day_seconds,
            minutes_per_page: self.minutes_per_page,
        }
    }

    pub(super) fn plan_survival(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        a: &HouseAction,
    ) -> Option<SurvivalPlan> {
        SurvivalPlan::prepare(&self.survival_rules(), sessions, world, actor, a)
    }

    pub(super) fn tick_survival(
        &self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        a: &mut SurvivalAction,
        out: &mut Vec<ServerCommand>,
    ) -> Result<SurvivalTick, ProtocolError> {
        a.advance(&self.survival_rules(), sessions, world, actor, out)
    }
}

impl SurvivalAction {
    pub(super) fn rest_target(&self) -> Option<HouseTarget> {
        if let HouseActionKind::Rest { target, .. } = self.task {
            Some(target)
        } else {
            None
        }
    }

    fn next_tick(&mut self, step: u64) -> SurvivalTick {
        self.step_ms = step
            .min(self.duration_ms.saturating_sub(self.elapsed_ms))
            .max(1);
        SurvivalTick::Continue(Duration::from_millis(self.step_ms))
    }
}

fn has_trait(s: &crate::session::PeerSession, name: &str) -> bool {
    s.appearance.as_ref().is_some_and(|p| p.has_trait(name))
}

impl SurvivalPlan {
    fn prepare(
        h: &SurvivalRules<'_>,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        a: &HouseAction,
    ) -> Option<SurvivalPlan> {
        let player = world.player(actor)?;
        let s = sessions.get(player.peer_id)?;
        if a.character_id != actor.0 || s.state != SessionState::InWorld || s.character.dead {
            return None;
        }
        let (duration_ms, step_ms, progress, id) = match &a.kind {
            HouseActionKind::TakePill(item) => {
                let r = owned(world, actor, item)?;
                let def = h.items.catalog().get(&r.full_type)?;
                let (_, delta, time) = dose(def)?;
                if (r.food_fraction / delta).round() < 1.0 {
                    return None;
                }
                (time as u64, time as u64, 0.0, Some(r.id))
            }

            HouseActionKind::WashDressing { sink, item, .. }
                if h.tap_available(world, actor, *sink) =>
            {
                let r = owned(world, actor, item)?;
                h.clean_dressing(r)?;
                (2000, 2000, 0.0, Some(r.id))
            }
            HouseActionKind::ReadBook(item) => {
                let r = owned(world, actor, item)?;
                let def = h.items.catalog().get(&r.full_type)?;
                let b = Book::from_catalog_def(def, h.character_catalog)?;
                if !b.eligible(s) {
                    return None;
                }
                let minutes = h.minutes_per_page;
                let mut ticks = if tagged(def, "fastread") {
                    50.0
                } else {
                    (b.pages.max(1) as f32) * minutes * (h.day_seconds as f32 / 60.0) * 2.0
                };
                if has_trait(s, "fastreader") || has_trait(s, "fast_reader") {
                    ticks *= 0.7;
                }
                if has_trait(s, "slowreader") || has_trait(s, "slow_reader") {
                    ticks *= 1.3;
                }
                if s.character
                    .worn_items
                    .values()
                    .any(|(_, t)| t == "Base.Glasses_Reading")
                {
                    ticks *= 0.9;
                }
                let duration = (ticks.max(1.0) * 20.0).ceil() as u64;
                let step = (ticks.max(1.0) * 8.0 / b.pages as f32).ceil().max(1.0) as u64;
                let start = s
                    .character
                    .survival
                    .pages
                    .get(&r.full_type)
                    .copied()
                    .unwrap_or(0);
                (duration, step.min(duration), start as f32, Some(r.id))
            }
            HouseActionKind::Rest { target, .. }
                if h.fixture(world, actor, *target, Fixture::Seat) =>
            {
                (200000, 100, 0.0, None)
            }
            HouseActionKind::TakeWater { item, target, .. }
                if h.tap_available(world, actor, *target) =>
            {
                let (units, id, base) = if let Some(h) = item {
                    let r = owned(world, actor, h)?;
                    let (cap, amount) = bottle(world, r)?;
                    let free = cap - amount;
                    if free <= 0.0 {
                        return None;
                    }
                    (free, Some(r.id), 30.0)
                } else {
                    (s.character.thirst * 2.0, None, 15.0)
                };
                if units <= 0.0 {
                    return None;
                }
                (((units * 100.0 + base) * 20.0).ceil() as u64, 100, 0.0, id)
            }
            HouseActionKind::DrinkFromBottle { item, uses } => {
                let r = owned(world, actor, item)?;
                let (_, vol) = bottle(world, r)?;
                if *uses == 0
                    || u32::from(u16::MAX) < *uses
                    || vol <= 0.0
                    || s.character.thirst <= 0.0
                {
                    return None;
                }
                let n = (*uses)
                    .min((vol / 0.12).ceil() as u32)
                    .min((s.character.thirst / 0.1).ceil() as u32);
                let ms = if n < 4 { 2400 } else { u64::from(n) * 600 };
                (ms, ms, n as f32, Some(r.id))
            }
            _ => return None,
        };
        Some(SurvivalPlan {
            wire_duration_ms: duration_ms as i64,
            first_delay: Duration::from_millis(step_ms),
            reserved_items: id.into_iter().collect(),
            active: SurvivalAction {
                task: a.kind.clone(),
                began: std::time::Instant::now(),
                elapsed_ms: 0,
                duration_ms,
                step_ms,
                progress,
                start: player.pos,
            },
        })
    }
}

impl SurvivalAction {
    fn advance(
        &mut self,
        h: &SurvivalRules<'_>,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        out: &mut Vec<ServerCommand>,
    ) -> Result<SurvivalTick, ProtocolError> {
        let Some(player) = world.player(actor) else {
            return Ok(SurvivalTick::Reject);
        };
        let peer = player.peer_id;
        let Some(s) = sessions.get_mut(peer) else {
            return Ok(SurvivalTick::Reject);
        };
        if s.state != SessionState::InWorld || s.character.dead {
            return Ok(SurvivalTick::Reject);
        }
        let now = u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let old = self.elapsed_ms;
        self.elapsed_ms = now
            .max(self.elapsed_ms.saturating_add(self.step_ms))
            .min(self.duration_ms);
        self.step_ms = self.elapsed_ms - old;
        match self.task.clone() {
            HouseActionKind::TakePill(item) => h.take_pill(sessions, world, actor, &item, out),
            HouseActionKind::ReadBook(item) => self.read_page(h, s, world, actor, &item, out),
            HouseActionKind::Rest {
                target,
                use_animations,
            } => {
                if !h.fixture(world, actor, target, Fixture::Seat) || player.pos != self.start {
                    out.push(game(peer, ServerLuaCommandPacket::Rested.encode()?));
                    return Ok(SurvivalTick::Reject);
                }
                if !use_animations {
                    let rate = recovery_per_second(s, world)?;
                    s.character.survival.endurance = (s.character.survival.endurance
                        + rate * self.step_ms as f32 / 1000.0)
                        .min(1.0);
                    out.push(game(peer, s.player_stats_packet().encode()?));
                }
                if use_animations
                    || s.character.survival.endurance >= 1.0
                    || self.elapsed_ms == self.duration_ms
                {
                    out.push(game(peer, ServerLuaCommandPacket::Rested.encode()?));
                    return Ok(SurvivalTick::Done);
                }
                Ok(self.next_tick(100))
            }
            HouseActionKind::WashDressing { sink, item, .. } => {
                if player.pos != self.start || !h.tap_available(world, actor, sink) {
                    return Ok(SurvivalTick::Reject);
                }
                let Some((id, kind)) =
                    owned(world, actor, &item).and_then(|r| h.clean_dressing(r).map(|k| (r.id, k)))
                else {
                    return Ok(SurvivalTick::Reject);
                };
                let inv = ContainerKey::PlayerInventory(actor);
                let container = ContainerId::PlayerInventory(actor.0);
                let deleted = SyncItemDeletePacket {
                    container: container.clone(),
                    item_ids: vec![item.item_id],
                }
                .encode()?;
                let Ok(clean) = world.mint_item(&kind, h.items.default_condition(&kind), inv)
                else {
                    return Ok(SurvivalTick::Reject);
                };
                let result = (|| {
                    let r = world
                        .get_item(clean)
                        .ok_or(ProtocolError::InvalidField("clean dressing"))?;
                    let wire = h
                        .items
                        .encode_wire_item(r, world)?
                        .ok_or(ProtocolError::InvalidField("clean dressing"))?;
                    AddInventoryItemToContainerPacket {
                        container: Some(container),
                        items: vec![wire],
                    }
                    .encode()
                })();
                let added = match result {
                    Ok(added) if world.delete_item(id, inv, actor).is_ok() => added,
                    failure => {
                        world
                            .delete_item(clean, inv, actor)
                            .map_err(|_| ProtocolError::InvalidField("dressing rollback"))?;
                        failure?;
                        return Ok(SurvivalTick::Reject);
                    }
                };
                s.character.detach_item(id);
                out.push(game(peer, deleted));
                out.push(game(peer, added));
                Ok(SurvivalTick::Done)
            }
            HouseActionKind::DrinkFromBottle { item, .. } => {
                let Some(r) = owned(world, actor, &item) else {
                    return Ok(SurvivalTick::Reject);
                };
                let Some((cap, vol)) = bottle(world, r) else {
                    return Ok(SurvivalTick::Reject);
                };
                let n = (self.progress as u32)
                    .min((vol / 0.12).ceil() as u32)
                    .min((s.character.thirst / 0.1).ceil() as u32);
                if n == 0 {
                    return Ok(SurvivalTick::Reject);
                }
                let rem = (vol - n as f32 * 0.12).max(0.0);
                let frame = water_frame(actor, r, cap, rem)?;
                world.record_water(r.id, rem);
                s.character.thirst = (s.character.thirst - n as f32 * 0.1).max(0.0);
                out.push(game(peer, frame));
                out.push(game(peer, s.player_stats_packet().encode()?));
                Ok(SurvivalTick::Done)
            }
            HouseActionKind::TakeWater { item, target, .. } => {
                if !h.tap_available(world, actor, target) {
                    return Ok(SurvivalTick::Reject);
                }
                let base = if item.is_some() { 30.0 } else { 15.0 };
                let max = ((self.duration_ms as f32 / 20.0 - base) / 100.0).max(0.0);
                let target = max * self.elapsed_ms as f32 / self.duration_ms as f32;
                let add = (target - self.progress).max(0.0);
                if let Some(bottle_ref) = item {
                    let Some(r) = owned(world, actor, &bottle_ref) else {
                        return Ok(SurvivalTick::Reject);
                    };
                    let Some((cap, vol)) = bottle(world, r) else {
                        return Ok(SurvivalTick::Reject);
                    };
                    let rem = (vol + add).min(cap);
                    let fields = h.water_fields(actor, r, cap, rem)?;
                    out.push(game(peer, fields));
                    let frame = water_frame(actor, r, cap, rem)?;
                    world.record_water(r.id, rem);
                    out.push(game(peer, frame));
                } else {
                    s.character.thirst = (s.character.thirst - add * 0.5).max(0.0);
                    out.push(game(peer, s.player_stats_packet().encode()?));
                }
                self.progress = target;
                if self.elapsed_ms == self.duration_ms {
                    Ok(SurvivalTick::Done)
                } else {
                    Ok(self.next_tick(100))
                }
            }
            _ => Ok(SurvivalTick::Reject),
        }
    }
}

impl ProtocolHandler {
    pub(super) fn end_survival(
        &self,
        _actor: OnlineId,
        a: &SurvivalAction,
    ) -> Result<Option<GamePacketFrame>, ProtocolError> {
        if a.rest_target().is_some() {
            ServerLuaCommandPacket::Rested.encode().map(Some)
        } else {
            Ok(None)
        }
    }
}

fn recovery_per_second(
    s: &crate::session::PeerSession,
    w: &WorldState,
) -> Result<f32, ProtocolError> {
    // IsoPlayer.updateEnduranceWhileSitting, IsoGameCharacter.getRecoveryMod and shared/defines.lua.
    let p = s
        .appearance
        .as_ref()
        .ok_or(ProtocolError::InvalidField("resting character"))?;
    let fit = usize::from(p.perk_level("Fitness")?).min(10);
    let mut recovery = [0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.55, 1.6][fit];
    for (name, k) in [
        ("obese", 0.4),
        ("overweight", 0.7),
        ("veryunderweight", 0.7),
        ("emaciated", 0.3),
    ] {
        if has_trait(s, name) {
            recovery *= k;
        }
    }
    for n in [s.character.proteins, s.character.lipids] {
        recovery *= if n < -1500.0 {
            0.2
        } else if n < -1000.0 {
            0.5
        } else {
            1.0
        };
    }
    let sandbox = match w.sandbox_f32("EndRegen").map(|v| v as i32) {
        Some(1) => 1.8,
        Some(2) => 1.3,
        Some(4) => 0.7,
        Some(5) => 0.4,
        _ => 1.0,
    };
    Ok(48.0
        * (0.0000930 / 3.0)
        * 5.0
        * sandbox
        * recovery
        * (1.0 - 0.8 * s.character.survival.fatigue))
}

impl ProtocolHandler {
    pub(super) fn resync_survival(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let Some(s) = world.player(actor).and_then(|p| sessions.get(p.peer_id)) else {
            return Ok(());
        };
        let state = &s.character.survival;
        if state.needs_legacy_hydration() {
            out.push(super::game_ordered_ch0(
                s.peer_id,
                state.effects.packet(actor.0).encode()?,
            ));
            out.push(super::game_ordered_ch0(s.peer_id, fields_for(s, state)?));
            for (name, pages) in &state.pages {
                if let Some(b) = self
                    .items
                    .catalog()
                    .get(name)
                    .and_then(|d| Book::from_catalog_def(d, self.character_catalog.as_ref()))
                    && b.eligible(s)
                    && let Some(m) = b.multiplier(actor, *pages)
                {
                    out.push(super::game_ordered_ch0(s.peer_id, m.encode()?));
                }
            }
        }
        for r in world.items_in_container(ContainerKey::PlayerInventory(actor)) {
            for f in self.item_survival_frames(world, actor, r)? {
                out.push(super::game_ordered_ch0(s.peer_id, f));
            }
        }
        Ok(())
    }

    pub(super) fn item_survival_frames(
        &self,
        world: &WorldState,
        actor: OnlineId,
        r: &ItemRecord,
    ) -> Result<Vec<GamePacketFrame>, ProtocolError> {
        let Some(extra) = world.survival_item(r.id) else {
            return Ok(Vec::new());
        };
        if extra.water.is_some()
            && let Some((cap, amount)) = bottle(world, r)
        {
            return Ok(vec![
                self.survival_rules().water_fields(actor, r, cap, amount)?,
                water_frame(actor, r, cap, amount)?,
            ]);
        }
        let mut frames = Vec::new();
        if extra.pages > 0
            && let Some(book) = self
                .items
                .catalog()
                .get(&r.full_type)
                .and_then(|d| Book::from_catalog_def(d, self.character_catalog.as_ref()))
        {
            let mut f = SyncItemFieldsPacket::plain(
                actor.0,
                ContainerId::PlayerInventory(actor.0),
                r.id.0 as i32,
                i32::from(r.condition),
                book.def.typed_stats().weight,
            );
            f.already_read_pages = extra.pages;
            frames.push(f.encode()?);
        }
        Ok(frames)
    }
}

// These exact stock definitions have no random fluids, random fill, or fluid mixture.
// Do not guess the content of Base.WaterBottle: it can spawn with carbonated water.
fn plain_bottle(t: &str) -> Option<(f32, f32)> {
    match t {
        "Base.BottleCrafted" | "Base.FeedingBottle" | "Base.HotWaterBottle" => Some((1.0, 0.0)),
        "Base.WaterRationCanEmpty" => Some((0.3, 0.0)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fixture {
    Tap,
    Seat,
}
impl SurvivalRules<'_> {
    fn fixture(
        &self,
        world: &WorldState,
        actor: OnlineId,
        target: HouseTarget,
        want: Fixture,
    ) -> bool {
        let sq = target.square;
        let container = ContainerKey::GroundSquare(sq);
        if !crate::handler::within_reach(world, actor, container)
            || !crate::handler::can_access(world, actor, container)
        {
            return false;
        }
        let Some(idx) = u8::try_from(target.object_index)
            .ok()
            .and_then(|i| world.base_object_index(sq, i))
        else {
            return false;
        };
        let key = crate::world::ObjectKey {
            square: sq,
            object_index: idx,
        };
        self.chunks.map_object_at(key).is_some_and(|o| {
            let prop = |k| self.chunks.house_tile_property(&o.sprite_name, k);
            match want {
                Fixture::Tap => prop("waterPiped").is_some() && prop("CustomName") == Some("Sink"),
                Fixture::Seat => {
                    prop("bed").is_some()
                        || ["chairN", "chairS", "chairW", "chairE"]
                            .into_iter()
                            .any(|k| prop(k).is_some())
                }
            }
        })
    }

    fn clean_dressing(&self, r: &ItemRecord) -> Option<String> {
        if !matches!(
            r.full_type.as_ref(),
            "Base.BandageDirty"
                | "Base.DenimStripsDirty"
                | "Base.LeatherStripsDirty"
                | "Base.RippedSheetsDirty"
        ) {
            return None;
        }
        let clean = self
            .items
            .catalog()
            .get(&r.full_type)?
            .property("ItemAfterCleaning")?;
        self.items.is_mintable(clean).then(|| clean.to_owned())
    }
    fn tap_available(&self, world: &WorldState, actor: OnlineId, target: HouseTarget) -> bool {
        world.water_grid_available() && self.fixture(world, actor, target, Fixture::Tap)
    }
}
pub(crate) fn bottle(world: &WorldState, r: &ItemRecord) -> Option<(f32, f32)> {
    let (cap, initial) = plain_bottle(&r.full_type)?;
    let amount = world
        .survival_item(r.id)
        .and_then(|i| i.water)
        .unwrap_or(initial);
    (amount <= cap).then_some((cap, amount))
}

pub(crate) fn water_frame(
    actor: OnlineId,
    r: &ItemRecord,
    capacity: f32,
    amount: f32,
) -> Result<GamePacketFrame, ProtocolError> {
    WaterItemStatsPacket {
        stats: ItemStatsPacket {
            container: ContainerId::PlayerInventory(actor.0),
            item_id: r.id.0 as i32,
            condition: i32::from(r.condition),
            uses: 1,
            used_delta: 0.0,
            heat: 1.0,
            food: None,
            wet_cooldown: None,
        },
        fluid: WaterContainerFields {
            capacity,
            amount,
            tainted: false,
        },
    }
    .encode()
}

impl SurvivalRules<'_> {
    fn water_fields(
        &self,
        actor: OnlineId,
        r: &ItemRecord,
        cap: f32,
        amount: f32,
    ) -> Result<GamePacketFrame, ProtocolError> {
        let weight = self.items.item_weight(&r.full_type);
        let mut f = SyncItemFieldsPacket::plain(
            actor.0,
            ContainerId::PlayerInventory(actor.0),
            r.id.0 as i32,
            i32::from(r.condition),
            weight,
        );
        f.fluid = Some(WaterContainerFields {
            capacity: cap,
            amount,
            tainted: false,
        });
        f.encode()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_and_random_bottles_have_no_assumed_water() {
        assert_eq!(plain_bottle("Base.WaterBottle"), None);
        assert_eq!(plain_bottle("Base.Sportsbottle"), None);
        assert_eq!(plain_bottle("Base.BottleCrafted"), Some((1.0, 0.0)));
        assert_eq!(plain_bottle("Mod.BottleCrafted"), None);
    }
}
