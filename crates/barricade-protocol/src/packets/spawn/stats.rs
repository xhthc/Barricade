//! Statistics shared by character saves and 0x00A8 updates.
use crate::packets::{PacketDecode, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};
use barricade_core::OnlineId;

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
        }
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "player stats online ID")?;
        require(self.time_since_last_smoke.is_finite(), "timeSinceLastSmoke")?;
        require(
            self.health_from_food_timer.is_finite(),
            "healthFromFoodTimer",
        )?;
        let mut w = PacketWriter::with_capacity(Self::PAYLOAD_LEN);
        w.write_i16_be(self.online_id.0);
        for &v in &self.stats {
            require(v.is_finite(), "player stat float")?;
            w.write_f32_be(v);
        }
        for &v in &self.nutrition {
            require(v.is_finite(), "player nutrition float")?;
            w.write_f32_be(v);
        }
        w.write_f32_be(self.time_since_last_smoke);
        // 38-byte BodyDamage Main defaults (04-player-state-sync.md).
        w.write_f32_be(0.0); // catchACold
        w.write_bool(false); // hasACold
        w.write_f32_be(0.0); // coldStrength
        w.write_i32_be(0); // timeToSneezeOrCough
        w.write_bool(false); // reduceFakeInfection
        w.write_f32_be(self.health_from_food_timer); // healthFromFoodTimer
        w.write_f32_be(0.0); // painReduction
        w.write_f32_be(0.0); // coldReduction
        w.write_f32_be(-1.0); // infectionTime
        w.write_f32_be(-1.0); // infectionMortalityDuration
        w.write_f32_be(0.0); // coldDamageStage
        Ok(frame(packet_id::PLAYER_STATS, w))
    }
}

impl PacketDecode for PlayerStatsPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        require(online_id.0 >= 0, "player stats online ID")?;
        let mut stats = [0.0f32; 24];
        for v in &mut stats {
            *v = r.read_f32_be()?;
            require(v.is_finite(), "player stat float")?;
        }
        let mut nutrition = [0.0f32; 5];
        for v in &mut nutrition {
            *v = r.read_f32_be()?;
            require(v.is_finite(), "player nutrition float")?;
        }
        let time_since_last_smoke = r.read_f32_be()?;
        require(time_since_last_smoke.is_finite(), "timeSinceLastSmoke")?;
        // 38-byte BodyDamage Main block.
        let _catch_cold = r.read_f32_be()?;
        let _has_cold = r.read_bool()?;
        let _cold_str = r.read_f32_be()?;
        let _sneeze = r.read_i32_be()?;
        let _reduce_fake = r.read_bool()?;
        let health_from_food_timer = r.read_f32_be()?;
        require(health_from_food_timer.is_finite(), "healthFromFoodTimer")?;
        for _ in 0..5 {
            require(r.read_f32_be()?.is_finite(), "body main float")?;
        }
        r.ensure_eof()?;
        Ok(Self {
            online_id,
            stats,
            nutrition,
            time_since_last_smoke,
            health_from_food_timer,
        })
    }
}
