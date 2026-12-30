//! Statistics shared by character saves and 0x00A8 updates.
use crate::packets::{PacketDecode, PacketEncode, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
use barricade_core::OnlineId;

/// Mutable wound fields shared by the v253 character blob and BodyPartSync.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyPartState {
    pub health: f32,
    pub cut: bool,
    pub bitten: bool,
    pub scratched: bool,
    pub bleeding: bool,
    pub infected: bool,
    pub cut_time: f32,
    pub bite_time: f32,
    pub scratch_time: f32,
    pub bleeding_time: f32,
}

impl Default for BodyPartState {
    fn default() -> Self {
        Self {
            health: 100.0,
            cut: false,
            bitten: false,
            scratched: false,
            bleeding: false,
            infected: false,
            cut_time: 0.0,
            bite_time: 0.0,
            scratch_time: 0.0,
            bleeding_time: 0.0,
        }
    }
}

impl BodyPartState {
    pub(super) fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0.0..=100.0).contains(&self.health)
                && [
                    self.cut_time,
                    self.bite_time,
                    self.scratch_time,
                    self.bleeding_time,
                ]
                .iter()
                .all(|n| n.is_finite()),
            "body part",
        )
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
