//! Statistics shared by character saves and 0x00A8 updates.
use crate::packets::{PacketDecode, PacketEncode, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
use barricade_core::OnlineId;

/// Mutable wound fields shared by the v253 character blob and BodyPartSync.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyPartState {
    pub stiffness: f32,
    pub fracture_time: f32,
    pub splint_factor: f32,
    pub have_bullet: bool,
    pub burn_time: f32,
    pub health: f32,
    pub cut: bool,
    pub bitten: bool,
    pub scratched: bool,
    pub bleeding: bool,
    pub infected: bool,
    pub bandaged: bool,
    pub bandage_life: f32,
    pub bandage_type: Option<std::sync::Arc<str>>,
    pub alcoholic_bandage: bool,
    pub deep_wounded: bool,
    pub deep_wound_time: f32,
    pub infected_wound: bool,
    pub wound_infection_level: f32,
    pub have_glass: bool,
    pub stitched: bool,
    pub stitch_time: f32,
    pub alcohol_level: f32,
    pub additional_pain: f32,
    pub bandage_xp: bool,
    pub cut_time: f32,
    pub bite_time: f32,
    pub scratch_time: f32,
    pub bleeding_time: f32,
}

impl Default for BodyPartState {
    fn default() -> Self {
        Self {
            health: 100.0,
            stiffness: 0.0,
            fracture_time: 0.0,
            splint_factor: 0.0,
            have_bullet: false,
            burn_time: 0.0,
            cut: false,
            bitten: false,
            scratched: false,
            bleeding: false,
            infected: false,
            bandaged: false,
            bandage_life: 0.0,
            bandage_type: None,
            alcoholic_bandage: false,
            deep_wounded: false,
            deep_wound_time: 0.0,
            infected_wound: false,
            wound_infection_level: 0.0,
            have_glass: false,
            stitched: false,
            stitch_time: 0.0,
            alcohol_level: 0.0,
            additional_pain: 0.0,
            bandage_xp: true,
            cut_time: 0.0,
            bite_time: 0.0,
            scratch_time: 0.0,
            bleeding_time: 0.0,
        }
    }
}

impl BodyPartState {
    pub fn bandage_model_changed(&self, before: &Self) -> bool {
        self.bandaged != before.bandaged
            || (self.bandaged && (self.bandage_life <= 0.0) != (before.bandage_life <= 0.0))
    }

    pub fn needs_wound_tick(&self) -> bool {
        self.health < 100.0
            || self.have_bullet
            || self.have_glass
            || ((self.bleeding || self.bandaged) && self.bleeding_time > 0.0)
            || self.scratch_time > 0.0
            || self.cut_time > 0.0
            || self.bite_time > 0.0
            || self.deep_wound_time > 0.0
            || self.fracture_time > 0.0
            || self.burn_time > 0.0
            || self.additional_pain > 0.0
            || self.stiffness > 0.0
            || self.wound_infection_level > 0.0
            || (self.stitch_time > 0.0 && self.stitch_time < 50.0)
    }

    /// Only changed fields from a natural wound tick, in stock BodyPartSync wire order.
    /// Changes to health travel via the separate seventeen-part PlayerHealth packet.
    pub fn wound_tick_mask(&self, before: &Self) -> i64 {
        let changes = [
            (2, self.bitten != before.bitten),
            (3, self.bleeding != before.bleeding),
            (
                6,
                self.scratched != before.scratched
                    || (before.scratch_time > 0.0 && self.scratch_time == 0.0),
            ),
            (
                8,
                self.deep_wounded != before.deep_wounded
                    || (before.deep_wound_time > 0.0 && self.deep_wound_time == 0.0),
            ),
            (11, self.bandage_life != before.bandage_life),
            (12, self.scratch_time != before.scratch_time),
            (13, self.bite_time != before.bite_time),
            (14, self.alcoholic_bandage != before.alcoholic_bandage),
            (
                15,
                self.wound_infection_level != before.wound_infection_level,
            ),
            (16, self.infected_wound != before.infected_wound),
            (17, self.bleeding_time != before.bleeding_time),
            (18, self.deep_wound_time != before.deep_wound_time),
            (20, self.stitch_time != before.stitch_time),
            (21, self.alcohol_level != before.alcohol_level),
            (22, self.additional_pain != before.additional_pain),
            (24, self.bandage_xp != before.bandage_xp),
            (27, self.fracture_time != before.fracture_time),
            (31, self.burn_time != before.burn_time),
            (
                38,
                self.cut != before.cut || (before.cut_time > 0.0 && self.cut_time == 0.0),
            ),
            (39, self.cut_time != before.cut_time),
            (40, self.stiffness != before.stiffness),
        ];
        changes
            .into_iter()
            .fold(0, |mask, (bit, changed)| mask | (i64::from(changed) << bit))
    }

    pub(super) fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0.0..=100.0).contains(&self.health)
                && (0.0..=100.0).contains(&self.stiffness)
                && [
                    self.cut_time,
                    self.bite_time,
                    self.scratch_time,
                    self.bleeding_time,
                    self.stitch_time,
                    self.bandage_life,
                    self.wound_infection_level,
                    self.deep_wound_time,
                    self.alcohol_level,
                    self.additional_pain,
                    self.fracture_time,
                    self.splint_factor,
                    self.burn_time,
                ]
                .iter()
                .all(|n| n.is_finite()),
            "body part",
        )
    }

    /// BodyPartSyncPacket.write iterates the one-based BodyPart.syncWrite fields.
    pub fn sync_treatment(
        &self,
        player: OnlineId,
        part: u8,
        mask: i64,
    ) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        require(
            (0..1024).contains(&player.0) && part < 17 && mask != 0,
            "body part reference",
        )?;
        let mut w = PacketWriter::new();
        w.write_i16_be(player.0);
        w.write_u8(part);
        w.write_i64_be(mask);
        for id in 1..=64 {
            if mask & (1i64 << (id - 1)) == 0 {
                continue;
            }
            match id {
                2 => w.write_bool(self.bandaged),
                3 => w.write_bool(self.bitten),
                4 => w.write_bool(self.bleeding),
                7 => w.write_bool(self.scratched),
                8 => w.write_bool(self.stitched),
                9 => w.write_bool(self.deep_wounded),
                10 => w.write_bool(self.infected),
                12 => w.write_f32_be(self.bandage_life),
                13 => w.write_f32_be(self.scratch_time),
                14 => w.write_f32_be(self.bite_time),
                15 => w.write_bool(self.alcoholic_bandage),
                16 => w.write_f32_be(self.wound_infection_level),
                17 => w.write_bool(self.infected_wound),
                18 => w.write_f32_be(self.bleeding_time),
                19 => w.write_f32_be(self.deep_wound_time),
                20 => w.write_bool(self.have_glass),
                21 => w.write_f32_be(self.stitch_time),
                22 => w.write_f32_be(self.alcohol_level),
                23 => w.write_f32_be(self.additional_pain),
                24 => super::write_text(&mut w, self.bandage_type.as_deref().unwrap_or(""))?,
                25 => w.write_bool(self.bandage_xp),
                28 => w.write_f32_be(self.fracture_time),
                31 => w.write_bool(self.have_bullet),
                32 => w.write_f32_be(self.burn_time),
                39 => w.write_bool(self.cut),
                40 => w.write_f32_be(self.cut_time),
                41 => w.write_f32_be(self.stiffness),
                _ => return Err(ProtocolError::InvalidField("unsupported medical field")),
            }
        }
        Ok(frame(packet_id::BODY_PART_SYNC, w))
    }

    /// One-based field 41 in BodyPart.syncWrite (stiffness, distinct from additional pain).
    pub fn sync_stiffness(
        &self,
        player: OnlineId,
        part: u8,
    ) -> Result<GamePacketFrame, ProtocolError> {
        self.sync_treatment(player, part, 1 << 40)
    }

    /// Send only wound fields; ordered PlayerHealth owns the 17 health values.
    pub fn sync(&self, player: OnlineId, part: u8) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        require(
            (0..1024).contains(&player.0) && part < 17,
            "body part reference",
        )?;
        let mut w = PacketWriter::new();
        w.write_i16_be(player.0);
        w.write_u8(part);
        // BodyPart.sync field IDs 3, 4, 7, 10, 13, 14, 18, 39, 40 (one-based).
        w.write_i64_be(
            (1 << 2)
                | (1 << 3)
                | (1 << 6)
                | (1 << 9)
                | (1 << 12)
                | (1 << 13)
                | (1 << 17)
                | (1 << 38)
                | (1 << 39),
        );
        for flag in [self.bitten, self.bleeding, self.scratched, self.infected] {
            w.write_bool(flag);
        }
        for timer in [self.scratch_time, self.bite_time, self.bleeding_time] {
            w.write_f32_be(timer);
        }
        w.write_bool(self.cut);
        w.write_f32_be(self.cut_time);
        Ok(frame(packet_id::BODY_PART_SYNC, w))
    }
}

/// `0x00a9` in BodyPartType ordinal order, excluding MAX.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHealthPacket {
    pub player_ref: i16,
    pub health: [f32; 17],
}

impl PlayerHealthPacket {
    pub(crate) const PAYLOAD_LEN: usize = 70;

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..1024).contains(&self.player_ref)
                && self.health.iter().all(|v| (0.0..=100.0).contains(v)),
            "player health",
        )
    }
}

impl PacketDecode for PlayerHealthPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player_ref = r.read_i16_be()?;
        let health = super::read_floats(&mut r)?;
        r.ensure_eof()?;
        let packet = Self { player_ref, health };
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for PlayerHealthPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(Self::PAYLOAD_LEN);
        w.write_i16_be(self.player_ref);
        for value in self.health {
            w.write_f32_be(value);
        }
        Ok(frame(packet_id::PLAYER_HEALTH, w))
    }
}

/// `0x00A8 PlayerStats` (S->C, exact 160 B payload):
/// `CP (i16), Stats (24×f32 = 96B), Nutrition (5×f32 = 20B), f32 timeSinceLastSmoke, Main (38B)`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerStatsPacket {
    pub online_id: OnlineId,
    /// 24 `CharacterStat.ORDERED_STATS` floats (index `7` = hunger, `19` = thirst, `1` = boredom, `20` = unhappiness).
    pub stats: [f32; 24],
    /// `[calories, proteins, lipids, carbohydrates, weight]`.
    pub nutrition: [f32; 5],
    pub time_since_last_smoke: f32,
    /// `BodyDamage.HealthFromFoodTimer` (triggers vanilla "Well Fed" moodle when `> 0.0`).
    pub health_from_food_timer: f32,
    pub catch_a_cold: f32,
    pub has_a_cold: bool,
    pub cold_strength: f32,
    pub time_to_sneeze_or_cough: i32,
    pub reduce_fake_infection: bool,
    pub pain_reduction: f32,
    pub cold_reduction: f32,
    pub infection_time: f32,
    pub infection_mortality_duration: f32,
    pub cold_damage_stage: f32,
}

impl PlayerStatsPacket {
    pub const PAYLOAD_LEN: usize = 160;
    pub(super) fn carry_body_stats(&mut self, fields: &[f32; 24]) {
        for (i, (slot, &value)) in self.stats.iter_mut().zip(fields).enumerate() {
            if matches!(i, 0 | 2 | 5 | 6 | 8 | 10..=16 | 18 | 21..=23) {
                *slot = value;
            }
        }
    }

    /// Retain the body and environmental stats not replaced by a food, rest or dose update.
    pub fn carry_moodles(&mut self, src: &Self) {
        self.carry_body_stats(&src.stats);
        self.pain_reduction = src.pain_reduction;
        self.infection_time = src.infection_time;
        self.infection_mortality_duration = src.infection_mortality_duration;
    }

    /// Constructs healthy Build `42.23.0` default player stats (`endurance/morale/sanity=1.0`,
    /// `temperature=37.0`, `calories=1600.0`, `weight=80.0`).
    #[must_use]
    pub fn healthy_default(online_id: OnlineId) -> Self {
        let mut stats = [0.0f32; 24];
        stats[3] = 1.0; // endurance
        stats[10] = 1.0; // morale
        stats[15] = 1.0; // sanity
        stats[18] = 37.0; // temperature
        Self {
            online_id,
            stats,
            nutrition: [1600.0, 0.0, 0.0, 0.0, 80.0],
            time_since_last_smoke: 0.0,
            health_from_food_timer: 0.0,
            catch_a_cold: 0.0,
            has_a_cold: false,
            cold_strength: 0.0,
            time_to_sneeze_or_cough: -1,
            reduce_fake_infection: false,
            pain_reduction: 0.0,
            cold_reduction: 0.0,
            infection_time: -1.0,
            infection_mortality_duration: -1.0,
            cold_damage_stage: 0.0,
        }
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            (0..1024).contains(&self.online_id.0),
            "player stats online ID",
        )?;
        let mut w = PacketWriter::with_capacity(Self::PAYLOAD_LEN);
        w.write_i16_be(self.online_id.0);
        super::floats(&mut w, &self.stats)?;
        super::floats(&mut w, &self.nutrition)?;
        super::floats(&mut w, &[self.time_since_last_smoke])?;
        self.write_main(&mut w)?;
        Ok(frame(packet_id::PLAYER_STATS, w))
    }

    pub(super) fn write_main(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        super::floats(w, &[self.catch_a_cold])?;
        w.write_bool(self.has_a_cold);
        super::floats(w, &[self.cold_strength])?;
        w.write_i32_be(self.time_to_sneeze_or_cough);
        w.write_bool(self.reduce_fake_infection);
        super::floats(
            w,
            &[
                self.health_from_food_timer,
                self.pain_reduction,
                self.cold_reduction,
                self.infection_time,
                self.infection_mortality_duration,
                self.cold_damage_stage,
            ],
        )
    }
}

impl PacketDecode for PlayerStatsPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require((0..1024).contains(&online_id.0), "player stats online ID")?;
        let stats = super::read_floats(&mut r)?;
        let nutrition = super::read_floats(&mut r)?;
        let [time_since_last_smoke, catch_a_cold] = super::read_floats(&mut r)?;
        let has_a_cold = r.read_bool()?;
        let [cold_strength] = super::read_floats(&mut r)?;
        let time_to_sneeze_or_cough = r.read_i32_be()?;
        let reduce_fake_infection = r.read_bool()?;
        let [
            health_from_food_timer,
            pain_reduction,
            cold_reduction,
            infection_time,
            infection_mortality_duration,
            cold_damage_stage,
        ] = super::read_floats(&mut r)?;
        r.ensure_eof()?;
        Ok(Self {
            online_id,
            stats,
            nutrition,
            time_since_last_smoke,
            health_from_food_timer,
            catch_a_cold,
            has_a_cold,
            cold_strength,
            time_to_sneeze_or_cough,
            reduce_fake_infection,
            pain_reduction,
            cold_reduction,
            infection_time,
            infection_mortality_duration,
            cold_damage_stage,
        })
    }
}
