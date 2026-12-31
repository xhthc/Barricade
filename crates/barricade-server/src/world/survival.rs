//! State not present in the server's original v5 character prefix.
use std::collections::{BTreeMap, BTreeSet};

use super::CharacterSnapshot;
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::{CreatePlayerResponse, PlayerEffectsPacket, PlayerStatsPacket};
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
    pub(crate) physiology: CharacterPhysiology,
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
            physiology: Default::default(),
        }
    }
}

impl SurvivalState {
    /// Character physiology travels in PlayerStats; it is not a reason to send
    /// the pre-CHR1 effects/readings hydration sequence on a fresh join.
    pub(crate) fn needs_legacy_hydration(&self) -> bool {
        self.effects != PillEffects::default()
            || self.endurance != 1.0
            || self.fatigue != 0.0
            || self.stress != 0.0
            || self.intoxication != 0.0
            || !self.pages.is_empty()
            || !self.recipes.is_empty()
            || !self.read_books.is_empty()
    }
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
        self.physiology.encode(w)?;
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
            physiology: CharacterPhysiology::decode(r)?,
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
    fn physiology_alone_does_not_trigger_legacy_join_hydration() {
        let mut state = SurvivalState::default();
        state.physiology.weight = 95.0;
        assert_ne!(state, SurvivalState::default());
        assert!(!state.needs_legacy_hydration());
        state.effects.take(Pill::Pain, 0.0);
        assert!(state.needs_legacy_hydration());
        state.effects = PillEffects::default();
        assert!(!state.needs_legacy_hydration());
        state.pages.insert("Base.BookCarpentry1".into(), 22);
        assert!(state.needs_legacy_hydration());
    }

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

/// Server-owned profile and physiology retained independently of the native save stream.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CharacterPhysiology {
    occupation: String,
    traits: BTreeSet<String>,
    boosts: BTreeMap<String, i32>,
    pub(crate) weight: f32,
    temperature: f32,
    wetness: f32,
    catch_cold: f32,
    cold_strength: f32,
}

impl Default for CharacterPhysiology {
    fn default() -> Self {
        Self {
            occupation: String::new(),
            traits: BTreeSet::new(),
            boosts: BTreeMap::new(),
            weight: 80.0,
            temperature: 37.0,
            wetness: 0.0,
            catch_cold: 0.0,
            cold_strength: 0.0,
        }
    }
}

fn base_id(id: &str) -> String {
    if id.contains(':') {
        id.to_ascii_lowercase()
    } else {
        format!("base:{}", id.to_ascii_lowercase())
    }
}

impl CharacterPhysiology {
    pub(crate) fn encode(
        &self,
        w: &mut barricade_protocol::PacketWriter,
    ) -> Result<(), barricade_protocol::ProtocolError> {
        use barricade_protocol::ProtocolError;
        if !self.valid() {
            return Err(ProtocolError::InvalidField("character physiology"));
        }
        // The enclosing survival section is length-prefixed. Old saves have no suffix.
        w.write_bytes(b"CHR1");
        w.write_pz_string_i16(&self.occupation)?;
        w.write_u16_be(
            u16::try_from(self.traits.len())
                .map_err(|_| ProtocolError::InvalidField("trait count"))?,
        );
        for id in &self.traits {
            w.write_pz_string_i16(id)?;
        }
        w.write_u16_be(
            u16::try_from(self.boosts.len())
                .map_err(|_| ProtocolError::InvalidField("perk count"))?,
        );
        for (perk, boost) in &self.boosts {
            w.write_pz_string_i16(perk)?;
            w.write_i32_be(*boost);
        }
        for n in [
            self.weight,
            self.temperature,
            self.wetness,
            self.catch_cold,
            self.cold_strength,
        ] {
            w.write_f32_be(n);
        }
        Ok(())
    }

    pub(crate) fn decode(
        r: &mut barricade_protocol::PacketReader<'_>,
    ) -> Result<Self, barricade_protocol::ProtocolError> {
        use barricade_protocol::ProtocolError;
        if r.remaining() == 0 {
            return Ok(Self::default());
        }
        let invalid = || ProtocolError::InvalidField("character physiology");
        if r.read_bytes_exact(4)? != b"CHR1" {
            return Err(invalid());
        }
        let occupation = r.read_pz_string_i16()?;
        let n = r.read_u16_be()?;
        if n > 127 {
            return Err(invalid());
        }
        let mut traits = BTreeSet::new();
        for _ in 0..n {
            if !traits.insert(r.read_pz_string_i16()?) {
                return Err(invalid());
            }
        }
        let n = r.read_u16_be()?;
        if n > 35 {
            return Err(invalid());
        }
        let mut boosts = BTreeMap::new();
        for _ in 0..n {
            let perk = r.read_pz_string_i16()?;
            let boost = r.read_i32_be()?;
            if boosts.insert(perk, boost).is_some() {
                return Err(invalid());
            }
        }
        let result = Self {
            occupation,
            traits,
            boosts,
            weight: r.read_f32_be()?,
            temperature: r.read_f32_be()?,
            wetness: r.read_f32_be()?,
            catch_cold: r.read_f32_be()?,
            cold_strength: r.read_f32_be()?,
        };
        if !result.valid() {
            return Err(invalid());
        }
        Ok(result)
    }

    fn valid(&self) -> bool {
        self.occupation.len() <= 255
            && self.traits.len() <= 127
            && self
                .traits
                .iter()
                .all(|id| !id.is_empty() && id.len() <= 255)
            && self.boosts.len() <= 35
            && self.boosts.iter().all(|(id, boost)| {
                barricade_formats::CharacterCatalog::perk(id).is_some() && (0..=10).contains(boost)
            })
            && self.weight.is_finite()
            && self.weight >= 35.0
            && (20.0..=40.0).contains(&self.temperature)
            && (0.0..=100.0).contains(&self.wetness)
            && (0.0..=100.0).contains(&self.catch_cold)
            && (0.0..=100.0).contains(&self.cold_strength)
    }

    pub(super) fn apply_stats(&self, stats: &mut barricade_protocol::packets::PlayerStatsPacket) {
        stats.stats[18] = self.temperature;
        stats.stats[21] = self.wetness;
        stats.nutrition[4] = self.weight;
        stats.catch_a_cold = self.catch_cold;
        stats.has_a_cold = self.cold_strength > 0.0;
        stats.cold_strength = self.cold_strength;
    }

    fn has(&self, trait_id: &str) -> bool {
        self.traits.contains(&base_id(trait_id))
    }
}

/// Aggregate environmental values from server-owned position, climate and worn item definitions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PhysiologyInput {
    pub(crate) seconds: f32,
    pub(crate) game_seconds: f32,
    pub(crate) activity: f32,
    pub(crate) ambient: f32,
    pub(crate) rain: f32,
    pub(crate) wind: f32,
    pub(crate) indoors: bool,
    pub(crate) insulation: f32,
    pub(crate) water_resistance: f32,
}

impl CharacterSnapshot {
    /// Normalize and validate catalog-derived choices. Client perk boosts are never authoritative.
    pub(crate) fn initialize_traits(
        &mut self,
        catalog: Option<&barricade_formats::CharacterCatalog>,
        request: &mut barricade_protocol::packets::CreatePlayerRequest,
    ) -> Result<(), barricade_protocol::ProtocolError> {
        use barricade_protocol::ProtocolError;
        let invalid = || ProtocolError::InvalidField("character occupation or trait selection");
        let Some(catalog) = catalog else {
            // Headless fixture servers may have no native data catalog.
            self.survival.physiology.occupation = base_id(&request.descriptor.profession);
            self.survival.physiology.traits = request.traits.iter().map(|id| base_id(id)).collect();
            return Ok(());
        };
        let occupation = base_id(&request.descriptor.profession);
        let profession = catalog.occupation(&occupation).ok_or_else(invalid)?;
        let mut traits: BTreeSet<String> = request.traits.iter().map(|id| base_id(id)).collect();
        if traits.len() != request.traits.len() || traits.len() > 127 {
            return Err(invalid());
        }
        let mut granted: BTreeSet<String> = profession
            .granted_traits
            .iter()
            .map(|id| base_id(id))
            .collect();
        // Grants may themselves grant traits. The catalog is bounded and sets break cycles.
        loop {
            let mut next = granted.clone();
            for id in traits.iter().chain(granted.iter()) {
                let def = catalog.trait_def(id).ok_or_else(invalid)?;
                if def.disabled_in_multiplayer {
                    return Err(invalid());
                }
                next.extend(def.granted_traits.iter().map(|id| base_id(id)));
            }
            if next == granted {
                break;
            }
            if next.len() > 127 {
                return Err(invalid());
            }
            granted = next;
        }
        traits.extend(granted.iter().cloned());
        let mut boosts = BTreeMap::new();
        let mut recipes = self.survival.recipes.clone();
        let mut add_boost = |values: &[(String, i32)]| -> Result<(), ProtocolError> {
            for (id, value) in values {
                let perk = barricade_formats::CharacterCatalog::perk(id).ok_or_else(invalid)?;
                let sum = boosts.entry(perk.id.to_owned()).or_insert(0i32);
                *sum = sum.saturating_add(*value);
            }
            Ok(())
        };
        add_boost(&profession.xp_boosts)?;
        recipes.extend(profession.free_recipes.iter().cloned());
        for id in &traits {
            let def = catalog.trait_def(id).ok_or_else(invalid)?;
            if (def.is_profession_trait && !granted.contains(id))
                || def
                    .exclusions
                    .iter()
                    .any(|other| traits.contains(&base_id(other)))
            {
                return Err(invalid());
            }
            add_boost(&def.xp_boosts)?;
            recipes.extend(def.free_recipes.iter().cloned());
        }
        // Fitness and Strength start at level five; modifiers can reduce or raise that level.
        for perk in ["Fitness", "Strength"] {
            let boost = boosts.entry(perk.into()).or_insert(0);
            *boost = (5 + *boost).clamp(0, 10);
        }
        for boost in boosts.values_mut() {
            *boost = (*boost).clamp(0, 10);
        }
        let p = &mut self.survival.physiology;
        p.occupation = occupation.clone();
        p.traits = traits;
        p.boosts = boosts;
        p.weight = if p.has("emaciated") {
            50.0
        } else if p.has("very underweight") {
            60.0
        } else if p.has("underweight") {
            70.0
        } else if p.has("overweight") {
            95.0
        } else if p.has("obese") {
            105.0
        } else {
            80.0
        };
        self.calories = 800.0;
        self.survival.recipes = recipes;
        request.descriptor.profession = occupation;
        request.traits = p.traits.iter().cloned().collect();
        request.descriptor.xp_boosts = p
            .boosts
            .iter()
            .map(|(id, boost)| (id.clone(), *boost))
            .collect();
        Ok(())
    }

    pub(crate) fn initialize_perks(
        &self,
        player: &mut CreatePlayerResponse,
    ) -> Result<(), barricade_protocol::ProtocolError> {
        if self.survival.physiology.boosts.is_empty() {
            return Ok(());
        }
        player.set_starting_perk_levels(&self.survival.physiology.boosts)
    }

    pub(crate) fn restore_traits(
        &mut self,
        catalog: Option<&barricade_formats::CharacterCatalog>,
        player: &CreatePlayerResponse,
    ) -> Result<(), barricade_protocol::ProtocolError> {
        // Old saves had profile choices in the native character blob only. Their XP has
        // already been checkpointed; do not reset it or grant recipes again on reconnect.
        let p = &mut self.survival.physiology;
        if p.occupation.is_empty() {
            let (profession, traits, boosts) = player.saved_trait_selection();
            p.occupation = base_id(profession);
            p.traits = traits.iter().map(|id| base_id(id)).collect();
            if catalog.is_some() {
                for (id, boost) in boosts {
                    if let Some(perk) = barricade_formats::CharacterCatalog::perk(id) {
                        p.boosts.insert(perk.id.into(), (*boost).clamp(0, 10));
                    }
                }
                // Native neutral profiles also activate physiology. Legacy fixture
                // descriptors contained default passive boosts; those do not imply
                // that a native catalog was installed.
                for perk in ["Fitness", "Strength"] {
                    p.boosts.entry(perk.into()).or_insert(5);
                }
            }
        }
        if !p.valid() {
            return Err(barricade_protocol::ProtocolError::InvalidField(
                "saved character physiology",
            ));
        }
        Ok(())
    }

    pub(crate) fn has_catalog_profile(&self) -> bool {
        !self.survival.physiology.boosts.is_empty()
    }

    /// Headless neutral fixtures without the native catalog retain the legacy
    /// stat model; native profiles and explicitly configured characters opt in.
    pub(crate) fn has_live_physiology(&self) -> bool {
        let p = &self.survival.physiology;
        self.has_catalog_profile()
            || !p.traits.is_empty()
            || (!p.occupation.is_empty()
                && p.occupation != "base:unemployed"
                && p.occupation != "base:")
    }

    pub(crate) fn has_trait(&self, id: &str) -> bool {
        self.survival.physiology.has(id)
    }

    pub(crate) fn transfer_duration_ms(&self, base: i64) -> i64 {
        if base <= 0 {
            return base;
        }
        if self.has_trait("dextrous") {
            (base / 2).max(1)
        } else if self.has_trait("allthumbs") {
            base.saturating_mul(2)
        } else {
            base
        }
    }

    pub(crate) fn carry_capacity(&self, base: f32) -> f32 {
        base * if self.has_trait("strong") {
            1.5
        } else if self.has_trait("stout") {
            1.25
        } else if self.has_trait("feeble") {
            0.9
        } else if self.has_trait("weak") {
            0.75
        } else {
            1.0
        }
    }

    pub(crate) fn container_capacity(&self, base: f32) -> f32 {
        if self.has_trait("organized") {
            (base * 1.3).max(base + 1.0).trunc()
        } else if self.has_trait("disorganized") {
            (base * 0.7).max(1.0).trunc()
        } else {
            base
        }
    }

    pub(crate) fn xp_multiplier(&self, perk: &str) -> f32 {
        let passive = matches!(perk, "Fitness" | "Strength");
        let no_slow = passive || perk == "Sprinting";
        let boost = self
            .survival
            .physiology
            .boosts
            .get(perk)
            .copied()
            .unwrap_or(0);
        let mut factor = if passive {
            1.0
        } else {
            match boost {
                0 if no_slow => 1.0,
                0 => 0.25,
                1 if perk == "Sprinting" => 1.25,
                1 => 1.0,
                2 => 1.33,
                _ => 1.66,
            }
        };
        // Non-native fixtures historically award raw XP; profile initialization is absent.
        if self.survival.physiology.occupation.is_empty() {
            factor = 1.0;
        }
        if !passive && self.has_trait("fastlearner") {
            factor *= 1.3;
        }
        if !no_slow && self.has_trait("slowlearner") {
            factor *= 0.7;
        }
        if self.has_trait("pacifist")
            && matches!(
                perk,
                "SmallBlade" | "LongBlade" | "SmallBlunt" | "Spear" | "Blunt" | "Axe" | "Aiming"
            )
        {
            factor *= 0.75;
        }
        if self.has_trait("crafty")
            && barricade_formats::CharacterCatalog::perk(perk)
                .is_some_and(|p| p.category == barricade_formats::PerkCategory::Crafting)
        {
            factor *= 1.3;
        }
        factor
    }

    pub(crate) fn apply_physiology(
        &self,
        stats: &mut barricade_protocol::packets::PlayerStatsPacket,
    ) {
        if self.has_live_physiology() {
            self.survival.physiology.apply_stats(stats);
        }
    }

    pub(crate) fn advance_physiology(&mut self, input: PhysiologyInput) -> bool {
        if self.dead
            || input.seconds <= 0.0
            || !input.seconds.is_finite()
            || input.game_seconds <= 0.0
            || !input.game_seconds.is_finite()
        {
            return false;
        }
        let dt = input.game_seconds;
        let old = (
            self.calories,
            self.thirst,
            self.survival.physiology.weight,
            self.survival.physiology.temperature,
            self.survival.physiology.wetness,
        );
        let thirst_factor = if self.has_trait("highthirst") {
            2.0
        } else if self.has_trait("lowthirst") {
            0.5
        } else {
            1.0
        };
        self.thirst = (self.thirst + input.seconds * 48.0 * 0.000_008 * thirst_factor).min(1.0);
        let slow_metabolism = self.has_trait("weightgain");
        let fast_metabolism = self.has_trait("weightloss");
        let resilient = self.has_trait("resilient");
        let illness = self.has_trait("pronetoillness");
        let p = &mut self.survival.physiology;
        let rate = if input.activity >= 3.0 {
            0.169
        } else if input.activity >= 2.0 {
            0.130
        } else if input.activity >= 1.0 {
            0.078
        } else {
            0.016
        };
        let insulation = input.insulation.clamp(0.0, 5.0) * (1.0 - 0.75 * p.wetness / 100.0);
        let air = if input.indoors {
            input.ambient.max(18.0)
        } else {
            input.ambient - input.wind.clamp(0.0, 1.0) * 5.0
        };
        let cold = ((25.0 - air) / 25.0).clamp(0.0, 2.0) / (1.0 + insulation);
        let thermo_energy = if input.activity < 1.0 {
            1.0 + 0.15 * cold * cold
        } else {
            1.0
        };
        self.calories =
            (self.calories - rate * thermo_energy * (p.weight / 80.0) * dt).clamp(-2200.0, 3700.0);
        self.proteins = (self.proteins - 0.00086 * dt).clamp(-500.0, 1000.0);
        self.lipids = (self.lipids - 0.00113 * dt).clamp(-500.0, 1000.0);
        self.carbohydrates = (self.carbohydrates - 0.0035 * dt).clamp(-500.0, 1000.0);
        let gain_base = if slow_metabolism && p.weight < 90.0 {
            700.0
        } else if fast_metabolism && p.weight > 70.0 {
            1800.0
        } else {
            1000.0
        };
        let gain = gain_base + (p.weight - 80.0) * 40.0;
        let loss = ((p.weight - 70.0) * 30.0).min(0.0);
        if self.calories > gain {
            let macros = self.carbohydrates.max(self.lipids);
            let multiplier = if macros > 700.0 {
                3.0
            } else if macros > 400.0 {
                2.0
            } else {
                1.0
            };
            p.weight += 0.000_013 * (self.calories / 4000.0).clamp(0.0, 1.0) * multiplier * dt;
        } else if self.calories < loss {
            p.weight = (p.weight - 0.000_008_5 * (-self.calories / 2500.0).min(1.0) * dt).max(35.0);
        }
        let rain = if input.indoors {
            0.0
        } else {
            input.rain.clamp(0.0, 1.0)
        };
        let wet_rate = if rain > 0.0 {
            0.015 * rain * (1.0 - input.water_resistance.clamp(0.0, 1.0))
        } else {
            -0.01
        };
        p.wetness = (p.wetness + input.seconds * 48.0 * wet_rate).clamp(0.0, 100.0);
        // Reduced core heat-balance model. This deliberately does not claim per-node parity.
        // Cold conduction is attenuated by the measured worn insulation; rain increases it.
        let target = (37.0 - cold * (7.0 + p.wetness * 0.045)
            + (air - 30.0).max(0.0) * 0.2
            + input.activity * 0.3)
            .clamp(20.0, 40.0);
        let response = 1.0 - (-dt / 3600.0).exp();
        p.temperature = (p.temperature + (target - p.temperature) * response).clamp(20.0, 40.0);
        if !input.indoors && p.wetness > 15.0 && p.temperature < 36.0 {
            let catch_factor = if resilient {
                0.45
            } else if illness {
                1.7
            } else {
                1.0
            };
            p.catch_cold = (p.catch_cold + input.seconds * 48.0 * 0.003 * catch_factor).min(100.0);
            if p.catch_cold >= 100.0 {
                let worse = if resilient {
                    0.8
                } else if illness {
                    1.2
                } else {
                    1.0
                };
                p.cold_strength = (p.cold_strength + input.seconds * 0.1 * worse).min(100.0);
            }
        } else if input.indoors {
            let cure = if resilient {
                1.5
            } else if illness {
                0.5
            } else {
                1.0
            };
            p.catch_cold = (p.catch_cold - input.seconds * 0.175 * cure).max(0.0);
            p.cold_strength = (p.cold_strength - input.seconds * 0.1 * cure).max(0.0);
        }
        old != (
            self.calories,
            self.thirst,
            p.weight,
            p.temperature,
            p.wetness,
        )
    }
}

#[cfg(test)]
mod physiology_tests {
    use super::*;
    use barricade_core::OnlineId;
    #[test]
    fn neutral_headless_character_keeps_legacy_physiology() {
        let mut character = CharacterSnapshot::default();
        character.survival.physiology.occupation = "base:unemployed".into();
        assert!(!character.has_live_physiology());
        let mut packet =
            barricade_protocol::packets::PlayerStatsPacket::healthy_default(OnlineId(0));
        packet.stats[18] = 35.0;
        packet.nutrition[4] = 90.0;
        character.apply_physiology(&mut packet);
        assert_eq!(packet.stats[18], 35.0);
        assert_eq!(packet.nutrition[4], 90.0);
        character
            .survival
            .physiology
            .traits
            .insert("base:fastlearner".into());
        assert!(character.has_live_physiology());
        character.survival.physiology.traits.clear();
        character
            .survival
            .physiology
            .boosts
            .insert("Fitness".into(), 5);
        assert!(character.has_live_physiology());
    }

    #[test]
    fn trait_modifiers_and_native_capacity_rounding() {
        let mut character = CharacterSnapshot::default();
        character.survival.physiology.traits.extend([
            "base:allthumbs".into(),
            "base:organized".into(),
            "base:strong".into(),
            "base:fastlearner".into(),
        ]);
        character.survival.physiology.occupation = "base:unemployed".into();
        assert_eq!(character.transfer_duration_ms(2000), 4000);
        assert_eq!(character.container_capacity(10.0), 13.0);
        assert_eq!(character.carry_capacity(10.0), 15.0);
        assert!((character.xp_multiplier("Woodwork") - 0.325).abs() < 0.001);
        assert_eq!(character.xp_multiplier("Strength"), 1.0);
        character
            .survival
            .physiology
            .traits
            .remove("base:allthumbs");
        character
            .survival
            .physiology
            .traits
            .insert("base:dextrous".into());
        assert_eq!(character.transfer_duration_ms(2000), 1000);
    }

    #[test]
    fn calorie_burn_weight_and_clothing_weather() {
        let mut naked = CharacterSnapshot {
            calories: -1000.0,
            ..Default::default()
        };
        let mut jacket = naked.clone();
        let mut input = PhysiologyInput {
            seconds: 100.0,
            game_seconds: 3600.0,
            activity: 1.0,
            ambient: 1.0,
            rain: 1.0,
            wind: 0.5,
            indoors: false,
            insulation: 0.0,
            water_resistance: 0.0,
        };
        assert!(naked.advance_physiology(input));
        input.insulation = 2.5;
        input.water_resistance = 0.9;
        assert!(jacket.advance_physiology(input));
        let p = &naked.survival.physiology;
        let q = &jacket.survival.physiology;
        assert!(naked.calories < -1000.0 && p.weight < 80.0);
        assert!(p.temperature < q.temperature);
        assert!(p.wetness > q.wetness);
        let mut writer = barricade_protocol::PacketWriter::new();
        p.encode(&mut writer).unwrap();
        assert_eq!(
            CharacterPhysiology::decode(&mut barricade_protocol::PacketReader::new(
                writer.as_slice()
            ))
            .unwrap(),
            *p
        );
        assert_eq!(
            CharacterPhysiology::decode(&mut barricade_protocol::PacketReader::new(&[])).unwrap(),
            CharacterPhysiology::default()
        );
    }
}
