//! BodyDamage.save/load in the v253 character blob. Only replace medical fields;
//! the variable splint/burn record and unrelated modifiers must survive.
use super::{
    BodyPartState, CreatePlayerResponse, PacketReader, PacketWriter, ProtocolError, read_floats,
    require, text, write_text,
};
use std::ops::Range;

pub(super) struct SavedPart {
    state: BodyPartState,
    fake_infected: bool,
    first_cut_time: f32,
    stitch_xp: bool,
    splint_xp: bool,
    splinted: bool,
    burn_tail: Range<usize>,
    modifiers: Range<usize>,
}

pub(super) fn read_body_part(r: &mut PacketReader<'_>) -> Result<SavedPart, ProtocolError> {
    let mut flags = [false; 8];
    for flag in &mut flags {
        *flag = r.read_bool()?;
    }
    let [
        cut,
        bitten,
        scratched,
        bandaged,
        bleeding,
        deep_wounded,
        fake_infected,
        infected,
    ] = flags;
    let health = r.read_f32_be()?;
    let bandage_life = if bandaged { r.read_f32_be()? } else { 0.0 };
    let infected_wound = r.read_bool()?;
    let wound_infection_level = if infected_wound {
        r.read_f32_be()?
    } else {
        0.0
    };
    let [
        first_cut_time,
        bite_time,
        scratch_time,
        bleeding_time,
        alcohol_level,
        additional_pain,
        deep_wound_time,
    ] = read_floats(r)?;
    let have_glass = r.read_bool()?;
    let bandage_xp = r.read_bool()?;
    let stitched = r.read_bool()?;
    let stitch_time = r.read_f32_be()?;
    let stitch_xp = r.read_bool()?;
    let splint_xp = r.read_bool()?;
    let [fracture_time] = read_floats(r)?;
    let splinted = r.read_bool()?;
    let splint_factor = if splinted {
        read_floats::<1>(r)?[0]
    } else {
        0.0
    };
    let have_bullet = r.read_bool()?;
    let [burn_time] = read_floats(r)?;
    let start = r.position();
    r.read_bool()?; // need burn wash
    read_floats::<1>(r)?;
    text(r)?; // splint item
    let burn_tail = start..r.position();
    let name = text(r)?;
    let bandage_type = (!name.is_empty()).then(|| name.into());
    let cut_time = r.read_f32_be()?;
    let start = r.position();
    let [_, stiffness, ..] = read_floats::<5>(r)?;
    require((0.0..=100.0).contains(&stiffness), "body part stiffness")?;
    let state = BodyPartState {
        stiffness,
        fracture_time,
        splint_factor,
        have_bullet,
        burn_time,
        cut,
        bitten,
        scratched,
        bandaged,
        bleeding,
        deep_wounded,
        infected,
        health,
        bandage_life,
        bandage_type,
        infected_wound,
        wound_infection_level,
        cut_time,
        bite_time,
        scratch_time,
        bleeding_time,
        alcohol_level,
        additional_pain,
        deep_wound_time,
        have_glass,
        bandage_xp,
        stitched,
        stitch_time,
        // BodyDamage.save does not persist the transient alcoholicBandage flag.
        alcoholic_bandage: false,
    };
    state.validate()?;
    Ok(SavedPart {
        state,
        fake_infected,
        first_cut_time,
        stitch_xp,
        splint_xp,
        splinted,
        burn_tail,
        modifiers: start..r.position(),
    })
}

impl SavedPart {
    fn write(
        &self,
        w: &mut PacketWriter,
        p: &BodyPartState,
        source: &[u8],
    ) -> Result<(), ProtocolError> {
        p.validate()?;
        for flag in [
            p.cut,
            p.bitten,
            p.scratched,
            p.bandaged,
            p.bleeding,
            p.deep_wounded,
            self.fake_infected,
            p.infected,
        ] {
            w.write_bool(flag);
        }
        w.write_f32_be(p.health);
        if p.bandaged {
            w.write_f32_be(p.bandage_life);
        }
        w.write_bool(p.infected_wound);
        if p.infected_wound {
            w.write_f32_be(p.wound_infection_level);
        }
        let cut = if p.cut_time == self.state.cut_time {
            self.first_cut_time
        } else {
            p.cut_time
        };
        for time in [
            cut,
            p.bite_time,
            p.scratch_time,
            p.bleeding_time,
            p.alcohol_level,
            p.additional_pain,
            p.deep_wound_time,
        ] {
            w.write_f32_be(time);
        }
        for flag in [p.have_glass, p.bandage_xp, p.stitched] {
            w.write_bool(flag);
        }
        w.write_f32_be(p.stitch_time);
        w.write_bool(self.stitch_xp);
        w.write_bool(self.splint_xp);
        w.write_f32_be(p.fracture_time);
        w.write_bool(self.splinted);
        if self.splinted {
            w.write_f32_be(p.splint_factor);
        }
        w.write_bool(p.have_bullet);
        w.write_f32_be(p.burn_time);
        w.write_bytes(
            source
                .get(self.burn_tail.clone())
                .ok_or(ProtocolError::InvalidField("body part splint and burn"))?,
        );
        write_text(w, p.bandage_type.as_deref().unwrap_or(""))?;
        w.write_f32_be(p.cut_time);
        // [wetness, stiffness, three poultice factors]. Preserve even the raw bits of untouched fields.
        let modifiers = source
            .get(self.modifiers.clone())
            .ok_or(ProtocolError::InvalidField("body part modifiers"))?;
        let (wetness, rest) = modifiers
            .split_at_checked(4)
            .ok_or(ProtocolError::InvalidField("body part wetness"))?;
        w.write_bytes(wetness);
        w.write_f32_be(p.stiffness);
        w.write_bytes(
            rest.get(4..)
                .ok_or(ProtocolError::InvalidField("body part treatments"))?,
        );
        Ok(())
    }
}

/// Only the native stat slots not separately owned by the profile may vary. Check all others
/// (including the entire fixed health/thermoregulator prefix and tail) against the profile.
pub(super) fn read_stats_overlay(
    reader: &mut PacketReader<'_>,
    source: &[u8],
    expected: &super::PlayerStatsPacket,
    retained: &mut super::PlayerStatsPacket,
) -> Result<(), ProtocolError> {
    let mut probe = PacketReader::new(
        source
            .get(reader.position()..)
            .ok_or(ProtocolError::InvalidField("stats"))?,
    );
    probe.read_bytes_exact(10)?;
    let fields = read_floats::<24>(&mut probe)?;
    let mut overlay = expected.clone();
    retained.carry_body_stats(&fields);
    overlay.carry_body_stats(&fields);
    let mut w = PacketWriter::new();
    super::write_stats(&mut w, &overlay)?;
    super::match_fresh(reader, w)
}

pub(super) fn read_main_overlay(
    reader: &mut PacketReader<'_>,
    source: &[u8],
    expected: &super::PlayerStatsPacket,
    retained: &mut super::PlayerStatsPacket,
) -> Result<(), ProtocolError> {
    let mut probe = PacketReader::new(
        source
            .get(reader.position()..)
            .ok_or(ProtocolError::InvalidField("body main"))?,
    );
    // catch a cold (4), cold flag (1), cold strength (4), sneeze timer (4), flag (1), food timer (4).
    probe.read_bytes_exact(18)?;
    let [pain, _, infection, duration] = read_floats(&mut probe)?;
    retained.pain_reduction = pain;
    retained.infection_time = infection;
    retained.infection_mortality_duration = duration;
    let mut overlay = expected.clone();
    overlay.carry_moodles(retained);
    let mut w = PacketWriter::new();
    super::write_main_and_thermo(&mut w, &overlay)?;
    super::match_fresh(reader, w)
}

impl CreatePlayerResponse {
    pub fn restore_moodles(&self, out: &mut super::PlayerStatsPacket) {
        out.carry_moodles(&self.retained_moodles);
    }

    /// Reads the authoritative perk level, not the client's reported action duration.
    pub fn doctor_level(&self) -> Result<u8, ProtocolError> {
        self.perk_level("Doctor")
    }

    /// Persisted character selection and starting skill boosts from the native descriptor.
    #[must_use]
    pub fn saved_trait_selection(&self) -> (&str, &[String], &[(String, i32)]) {
        (
            &self.descriptor.profession,
            &self.traits,
            &self.descriptor.xp_boosts,
        )
    }

    /// Match a stock profession, not a mod's namesake in another namespace.
    #[must_use]
    pub fn has_profession(&self, base_key: &str) -> bool {
        let key = self.descriptor.profession.as_str();
        let (namespace, name) = key.split_once(':').unwrap_or(("base", key));
        namespace.eq_ignore_ascii_case("base") && name.eq_ignore_ascii_case(base_key)
    }

    /// Match stock traits only; a mod may register the same key in a different namespace.
    #[must_use]
    pub fn has_trait(&self, base_key: &str) -> bool {
        self.traits.iter().any(|key| {
            let (namespace, name) = key.split_once(':').unwrap_or(("base", key.as_str()));
            namespace.eq_ignore_ascii_case("base") && name.eq_ignore_ascii_case(base_key)
        })
    }

    pub fn perk_level(&self, perk: &str) -> Result<u8, ProtocolError> {
        let mut r = PacketReader::new(&self.xp);
        r.read_bytes_exact(12)?;
        for _ in 0..super::count(r.read_u32_be()? as usize)? {
            text(&mut r)?;
            r.read_f32_be()?;
        }
        for _ in 0..super::count(r.read_u32_be()? as usize)? {
            let name = text(&mut r)?;
            let level = r.read_i32_be()?;
            if name == perk {
                return Ok(level.clamp(0, 10) as u8);
            }
        }
        Ok(0)
    }

    pub fn body_state(&self) -> Result<[BodyPartState; 17], ProtocolError> {
        let mut parts = std::array::from_fn(|_| BodyPartState::default());
        let mut r = PacketReader::new(&self.body_parts);
        for part in &mut parts {
            *part = read_body_part(&mut r)?.state;
        }
        r.ensure_eof()?;
        Ok(parts)
    }

    pub fn set_body_state(&mut self, parts: &[BodyPartState; 17]) -> Result<(), ProtocolError> {
        let mut r = PacketReader::new(&self.body_parts);
        let mut w = PacketWriter::with_capacity(self.body_parts.len());
        for p in parts {
            let start = r.position();
            let saved = read_body_part(&mut r)?;
            if p == &saved.state {
                w.write_bytes(
                    self.body_parts
                        .get(start..r.position())
                        .ok_or(ProtocolError::InvalidField("body part bytes"))?,
                );
            } else {
                saved.write(&mut w, p, &self.body_parts)?;
            }
        }
        r.ensure_eof()?;
        self.body_parts = w.finish();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::PlayerStatsPacket;
    use barricade_core::OnlineId;

    #[test]
    fn saved_pain_overlays_only_retained_stats() {
        let mut live = PlayerStatsPacket::healthy_default(OnlineId(0));
        live.stats[7] = 0.4;
        live.health_from_food_timer = 240.;
        let mut saved = live.clone();
        saved.stats[12] = 51.;
        saved.pain_reduction = 10.;
        let mut bytes = PacketWriter::new();
        super::super::write_stats(&mut bytes, &saved).unwrap();
        super::super::write_main_and_thermo(&mut bytes, &saved).unwrap();
        let mut reader = PacketReader::new(bytes.as_slice());
        let mut retained = PlayerStatsPacket::healthy_default(OnlineId(0));
        read_stats_overlay(&mut reader, bytes.as_slice(), &live, &mut retained).unwrap();
        read_main_overlay(&mut reader, bytes.as_slice(), &live, &mut retained).unwrap();
        reader.ensure_eof().unwrap();
        live.carry_moodles(&retained);
        assert_eq!(live, saved);
        live.stats[7] = 0.;
        let mut reader = PacketReader::new(bytes.as_slice());
        assert!(read_stats_overlay(&mut reader, bytes.as_slice(), &live, &mut retained).is_err());
    }
}
