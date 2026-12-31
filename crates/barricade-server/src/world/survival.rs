//! State not present in the server's original v5 character prefix.
use std::collections::{BTreeMap, BTreeSet};

use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{PlayerEffectsPacket, PlayerStatsPacket};
use barricade_protocol::{PacketReader, PacketWriter};

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PillEffects {
    sleeping: [f32; 2],
    sleeping_count: i32,
    beta: [f32; 2],
    depress: [f32; 2],
    pain: [f32; 2],
    first_antidepressant: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pill {
    Sleep,
    Beta,
    Antidepressant,
    Pain,
    Vitamins,
}

impl Pill {
    pub(crate) fn for_type(s: &str) -> Option<Self> {
        match s {
            "Base.PillsSleepingTablets" => Some(Self::Sleep),
            "Base.PillsBeta" => Some(Self::Beta),
            "Base.PillsAntiDep" => Some(Self::Antidepressant),
            "Base.Pills" => Some(Self::Pain),
            "Base.PillsVitamins" => Some(Self::Vitamins),
            _ => None,
        }
    }
}

impl PillEffects {
    // BodyDamage.JustTookPill; IsoGameCharacter.{BetaBlockers,BetaAntiDepress,PainMeds,SleepingTablet}.
    pub(crate) fn take(&mut self, kind: Pill, intoxication: f32) {
        let intoxicated = intoxication > 10.0;
        let (pair, duration, delta) = match kind {
            Pill::Sleep => {
                self.sleeping_count = self.sleeping_count.saturating_add(1);
                (&mut self.sleeping, 6600.0, 0.1)
            }
            Pill::Beta => (
                &mut self.beta,
                6600.0,
                if intoxicated { 0.15 } else { 0.30 },
            ),
            Pill::Antidepressant => {
                if self.depress[0] == 0.0 {
                    self.first_antidepressant = 10000.0;
                }
                (
                    &mut self.depress,
                    6600.0,
                    if intoxicated { 0.15 } else { 0.30 },
                )
            }
            Pill::Pain => (
                &mut self.pain,
                5400.0,
                if intoxicated { 0.15 } else { 0.45 },
            ),
            Pill::Vitamins => return,
        };
        pair[0] = duration;
        pair[1] += delta;
    }

    pub(crate) fn pain_time(&self) -> f32 {
        self.pain[0]
    }

    pub(crate) fn advance_pain(&mut self, frames: f32) -> f32 {
        let active = frames.min(self.pain[0]).max(0.0);
        self.pain[0] -= active;
        if self.pain[0] <= 0.0 {
            self.pain = [0.0; 2];
        }
        active
    }

    pub(crate) fn packet(&self, player_id: i16) -> PlayerEffectsPacket {
        PlayerEffectsPacket {
            player_id,
            sleeping_effect: self.sleeping[0],
            sleeping_delta: self.sleeping[1],
            sleeping_pills_taken: self.sleeping_count,
            beta_effect: self.beta[0],
            beta_delta: self.beta[1],
            depress_effect: self.depress[0],
            depress_delta: self.depress[1],
            pain_effect: self.pain[0],
            pain_delta: self.pain[1],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurvivalState {
    pub(crate) effects: PillEffects,
    pub(crate) endurance: f32,
    pub(crate) fatigue: f32,
    pub(crate) stress: f32,
    pub(crate) intoxication: f32,
    pub(crate) pages: BTreeMap<String, i32>,
    pub(crate) recipes: BTreeSet<String>,
    pub(crate) read_books: BTreeSet<String>,
}

impl Default for SurvivalState {
    fn default() -> Self {
        Self {
            effects: PillEffects::default(),
            endurance: 1.0,
            fatigue: 0.0,
            stress: 0.0,
            intoxication: 0.0,
            pages: BTreeMap::new(),
            recipes: BTreeSet::new(),
            read_books: BTreeSet::new(),
        }
    }
}

impl SurvivalState {
    pub(crate) fn apply_stats(&self, stats: &mut PlayerStatsPacket) {
        stats.stats[3] = self.endurance;
        stats.stats[4] = self.fatigue;
        stats.stats[9] = self.intoxication;
        stats.stats[17] = self.stress;
    }

    pub(crate) fn encode(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        let e = &self.effects;
        for v in [
            self.endurance,
            self.fatigue,
            self.stress,
            self.intoxication,
            e.sleeping[0],
            e.sleeping[1],
            e.beta[0],
            e.beta[1],
            e.depress[0],
            e.depress[1],
            e.pain[0],
            e.pain[1],
            e.first_antidepressant,
        ] {
            w.write_f32_be(v);
        }
        w.write_i32_be(e.sleeping_count);
        w.write_u16_be(
            u16::try_from(self.pages.len())
                .map_err(|_| ProtocolError::InvalidField("survival collection length"))?,
        );
        for (key, n) in &self.pages {
            w.write_pz_string_i16(key)?;
            w.write_i32_be(*n);
        }
        for set in [&self.recipes, &self.read_books] {
            w.write_u16_be(
                u16::try_from(set.len())
                    .map_err(|_| ProtocolError::InvalidField("survival collection length"))?,
            );
            for s in set {
                w.write_pz_string_i16(s)?;
            }
        }
        Ok(())
    }

    pub(crate) fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let invalid = || ProtocolError::InvalidField("invalid survival state");
        let mut v = [0.0; 13];
        for x in &mut v {
            *x = r.read_f32_be()?;
            if !x.is_finite() || *x < 0.0 {
                return Err(invalid());
            }
        }
        let count = r.read_i32_be()?;
        if v[..3].iter().any(|x| *x > 1.0) || v[3] > 100.0 || count < 0 {
            return Err(invalid());
        }
        let mut pages = BTreeMap::new();
        for _ in 0..r.read_u16_be()? {
            let k = r.read_pz_string_i16()?;
            let n = r.read_i32_be()?;
            if k.is_empty() || n < 0 || pages.insert(k, n).is_some() {
                return Err(invalid());
            }
        }
        let mut read_set = || -> Result<_, ProtocolError> {
            let mut set = BTreeSet::new();
            for _ in 0..r.read_u16_be()? {
                let k = r.read_pz_string_i16()?;
                if k.is_empty() || !set.insert(k) {
                    return Err(invalid());
                }
            }
            Ok(set)
        };
        Ok(Self {
            endurance: v[0],
            fatigue: v[1],
            stress: v[2],
            intoxication: v[3],
            effects: PillEffects {
                sleeping: [v[4], v[5]],
                sleeping_count: count,
                beta: [v[6], v[7]],
                depress: [v[8], v[9]],
                pain: [v[10], v[11]],
                first_antidepressant: v[12],
            },
            pages,
            recipes: read_set()?,
            read_books: read_set()?,
        })
    }
}

/// Sparse v5 extension, keyed by stable item id rather than its current owner.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct SurvivalItem {
    pub(crate) water: Option<f32>,
    pub(crate) pages: i32,
}
impl SurvivalItem {
    pub(crate) fn encode(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if self.pages < 0 || self.water.is_some_and(|v| !(0.0..=15.0).contains(&v)) {
            return Err(ProtocolError::InvalidField("invalid item water/pages"));
        }
        w.write_bool(self.water.is_some());
        if let Some(v) = self.water {
            w.write_f32_be(v);
        }
        w.write_i32_be(self.pages);
        Ok(())
    }
    pub(crate) fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let water = if r.read_bool()? {
            Some(r.read_f32_be()?)
        } else {
            None
        };
        let pages = r.read_i32_be()?;
        if pages < 0 || water.is_some_and(|v| !(0.0..=15.0).contains(&v)) {
            return Err(ProtocolError::InvalidField("invalid item water/pages"));
        }
        Ok(Self { water, pages })
    }
}

impl super::WorldState {
    pub(crate) fn survival_item(&self, id: super::ItemId) -> Option<&SurvivalItem> {
        self.survival_items.get(&id)
    }
    pub(crate) fn record_book_pages(&mut self, id: super::ItemId, pages: i32) {
        self.survival_items.entry(id).or_default().pages = pages;
        self.mark_dirty();
    }
    pub(crate) fn record_water(&mut self, id: super::ItemId, amount: f32) {
        self.survival_items.entry(id).or_default().water = Some(amount);
        self.mark_dirty();
    }
}
#[cfg(test)]
mod persistence_tests {
    use super::*;
    #[test]
    fn survival_checkpoint_keeps_effects_pages_and_player_owned_recipe_sets() {
        let mut state = SurvivalState {
            endurance: 0.65,
            fatigue: 0.4,
            stress: 0.02,
            intoxication: 11.0,
            ..Default::default()
        };
        state.effects.take(Pill::Sleep, state.intoxication);
        state.pages.insert("Base.BookCarpentry1".into(), 33);
        state.recipes.insert("Example".into());
        state.read_books.insert("Base.Magazine".into());
        let mut w = PacketWriter::new();
        state.encode(&mut w).unwrap();
        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(SurvivalState::decode(&mut r).unwrap(), state);
        assert_eq!(r.remaining(), 0);
        let mut broken = w.as_slice().to_vec();
        broken[..4].copy_from_slice(&f32::NAN.to_be_bytes());
        assert!(SurvivalState::decode(&mut PacketReader::new(&broken)).is_err());
    }
    #[test]
    fn water_and_page_checkpoint_rejects_negative_or_nonfinite_values() {
        for v in [f32::NAN, -0.01, 15.1] {
            let item = SurvivalItem {
                water: Some(v),
                pages: 0,
            };
            assert!(item.encode(&mut PacketWriter::new()).is_err());
        }
        let item = SurvivalItem {
            water: Some(0.48),
            pages: 0,
        };
        let mut w = PacketWriter::new();
        item.encode(&mut w).unwrap();
        assert_eq!(
            SurvivalItem::decode(&mut PacketReader::new(w.as_slice())).unwrap(),
            item
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pill_doses_follow_threshold_and_accumulate_only_their_own_delta() {
        let mut e = PillEffects::default();
        e.take(Pill::Pain, 10.0);
        e.take(Pill::Pain, 10.1);
        e.take(Pill::Sleep, 20.0);
        let p = e.packet(4);
        assert_eq!((p.pain_effect, p.pain_delta), (5400.0, 0.6));
        assert_eq!(
            (p.sleeping_effect, p.sleeping_delta, p.sleeping_pills_taken),
            (6600.0, 0.1, 1)
        );
        assert_eq!(p.beta_effect, 0.0);
        e.take(Pill::Antidepressant, 30.0);
        assert_eq!(e.first_antidepressant, 10000.0);
        assert_eq!(e.depress, [6600.0, 0.15]);
    }
}
