//! Build 42.23 PlayerXp (0x00AC) carries the complete v253 XP record.
use super::{CreatePlayerResponse, count, frame, packet_id, require, text, write_text};
use crate::{
    GamePacketFrame, PacketReader, PacketWriter, ProtocolError,
    packets::{PacketDecode, PacketEncode},
};
use barricade_core::OnlineId;
use bytes::Bytes;

type XpPairs = Vec<(String, f32)>;
type Levels = Vec<(String, i32)>;
type Multipliers = Vec<(String, f32, i8, i8)>;

struct Experience {
    total: f32,
    level: i32,
    previous: i32,
    values: XpPairs,
    levels: Levels,
    multipliers: Multipliers,
}

fn number(r: &mut PacketReader<'_>) -> Result<f32, ProtocolError> {
    let v = r.read_f32_be()?;
    require(v.is_finite(), "experience float")?;
    Ok(v)
}

impl Experience {
    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(bytes);
        let total = number(&mut r)?;
        let level = r.read_i32_be()?;
        let previous = r.read_i32_be()?;
        let values = (0..count(r.read_u32_be()? as usize)?)
            .map(|_| Ok((text(&mut r)?, number(&mut r)?)))
            .collect::<Result<_, ProtocolError>>()?;
        let levels = (0..count(r.read_u32_be()? as usize)?)
            .map(|_| Ok((text(&mut r)?, r.read_i32_be()?)))
            .collect::<Result<_, ProtocolError>>()?;
        let multipliers = (0..count(r.read_u32_be()? as usize)?)
            .map(|_| Ok((text(&mut r)?, number(&mut r)?, r.read_i8()?, r.read_i8()?)))
            .collect::<Result<_, ProtocolError>>()?;
        r.ensure_eof()?;
        Ok(Self {
            total,
            level,
            previous,
            values,
            levels,
            multipliers,
        })
    }

    fn encode(&self) -> Result<Bytes, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_f32_be(self.total);
        w.write_i32_be(self.level);
        w.write_i32_be(self.previous);
        w.write_i32_be(i32::from(count(self.values.len())?));
        for (name, xp) in &self.values {
            write_text(&mut w, name)?;
            w.write_f32_be(*xp);
        }
        w.write_i32_be(i32::from(count(self.levels.len())?));
        for (name, level) in &self.levels {
            write_text(&mut w, name)?;
            w.write_i32_be(*level);
        }
        w.write_i32_be(i32::from(count(self.multipliers.len())?));
        for (name, multiplier, low, high) in &self.multipliers {
            write_text(&mut w, name)?;
            w.write_f32_be(*multiplier);
            w.write_i8(*low);
            w.write_i8(*high);
        }
        Ok(w.finish())
    }

    fn perk_xp(&self, perk: &str) -> f32 {
        self.values
            .iter()
            .find(|(name, _)| name == perk)
            .map_or(0.0, |(_, xp)| *xp)
    }

    fn perk_level(&self, perk: &str) -> u8 {
        self.levels
            .iter()
            .find(|(name, _)| name == perk)
            .map_or(0, |(_, level)| (*level).clamp(0, 10) as u8)
    }
}

fn thresholds(perk: &str) -> Option<[f32; 10]> {
    let costs = match perk {
        "Fitness" | "Strength" => [
            1000, 2000, 4000, 6000, 12000, 20000, 40000, 60000, 80000, 100000,
        ],
        "Axe" | "Blunt" | "SmallBlunt" | "LongBlade" | "SmallBlade" | "Spear" | "Maintenance"
        | "Aiming" | "Reloading" | "Woodwork" | "Carving" | "Cooking" | "Electricity"
        | "Glassmaking" | "FlintKnapping" | "Masonry" | "Blacksmith" | "Mechanics" | "Pottery"
        | "Tailoring" | "MetalWelding" | "Doctor" | "Fishing" | "PlantScavenging" | "Tracking"
        | "Trapping" | "Lightfoot" | "Nimble" | "Sprinting" | "Sneak" | "Farming" | "Husbandry"
        | "Butchering" => [50, 100, 200, 500, 1000, 2000, 3000, 4000, 5000, 6000],
        _ => return None,
    };
    let mut total = 0.0;
    Some(costs.map(|n| {
        total += n as f32 * 1.5;
        total
    }))
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerXpPacket {
    pub player_id: i16,
    xp: Bytes,
}

impl PacketDecode for PlayerXpPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        require(payload.len() <= 65536, "experience packet size")?;
        let mut r = PacketReader::new(payload);
        let player_id = r.read_i16_be()?;
        require(player_id >= 0, "experience player")?;
        let xp = Bytes::copy_from_slice(r.read_bytes_exact(r.remaining())?);
        Experience::decode(&xp)?;
        Ok(Self { player_id, xp })
    }
}
impl PacketEncode for PlayerXpPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "experience player")?;
        Experience::decode(&self.xp)?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        w.write_bytes(&self.xp);
        Ok(frame(packet_id::PLAYER_XP, w))
    }
}
impl PlayerXpPacket {
    pub fn perk_xp(&self, perk: &str) -> Result<f32, ProtocolError> {
        Ok(Experience::decode(&self.xp)?.perk_xp(perk))
    }

    pub fn perk_level(&self, perk: &str) -> Result<u8, ProtocolError> {
        Ok(Experience::decode(&self.xp)?.perk_level(perk))
    }
}

impl Experience {
    fn initialize_levels(
        &mut self,
        levels: &std::collections::BTreeMap<String, i32>,
    ) -> Result<(), ProtocolError> {
        self.values.clear();
        self.levels.clear();
        for (perk, level) in levels {
            require((0..=10).contains(level), "starting skill level")?;
            let costs =
                thresholds(perk).ok_or(ProtocolError::InvalidField("starting skill perk"))?;
            if *level > 0 {
                let index = usize::try_from(*level - 1)
                    .map_err(|_| ProtocolError::InvalidField("starting skill level"))?;
                let xp = costs
                    .get(index)
                    .copied()
                    .ok_or(ProtocolError::InvalidField("starting skill level"))?;
                self.values.push((perk.clone(), xp));
                self.levels.push((perk.clone(), *level));
            }
        }
        Ok(())
    }

    fn set_book_multiplier(
        &mut self,
        perk: &str,
        multiplier: f32,
        low: i8,
        high: i8,
    ) -> Result<(), ProtocolError> {
        require(
            thresholds(perk).is_some()
                && (1.0..=16.0).contains(&multiplier)
                && (1..=9).contains(&low)
                && high == low + 1,
            "book multiplier",
        )?;
        self.multipliers.retain(|(id, _, _, _)| id != perk);
        self.multipliers
            .push((perk.to_owned(), multiplier, low, high));
        Ok(())
    }

    fn award(&mut self, perk: &str, amount: f32) -> Result<f32, ProtocolError> {
        require(amount.is_finite() && amount >= 0.0, "experience award")?;
        let limits = thresholds(perk).ok_or(ProtocolError::InvalidField("experience perk"))?;
        let old_level = usize::from(self.perk_level(perk));
        let baseline = old_level
            .checked_sub(1)
            .and_then(|i| limits.get(i))
            .copied()
            .unwrap_or(0.0);
        let cap = limits
            .last()
            .copied()
            .ok_or(ProtocolError::InvalidField("experience perk thresholds"))?;
        let old = self.perk_xp(perk).clamp(baseline, cap);
        let book_factor = self
            .multipliers
            .iter()
            .find(|(id, _, _, _)| id == perk)
            .and_then(|(_, factor, lo, hi)| {
                if (1..=9).contains(lo) && *hi == *lo + 1 && (0.0..=16.0).contains(factor) {
                    let minimum = usize::try_from(*lo)
                        .ok()
                        .and_then(|n| n.checked_sub(2))
                        .and_then(|i| limits.get(i))
                        .copied()
                        .unwrap_or(0.0);
                    let maximum = usize::try_from(*hi)
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .and_then(|i| limits.get(i))
                        .copied()?;
                    (old >= minimum && old < maximum).then_some(factor.max(1.0))
                } else {
                    None
                }
            })
            .unwrap_or(1.0);
        let new = (old + amount * book_factor).min(cap);
        self.multipliers.retain(|(id, _, _, hi)| {
            id != perk
                || usize::try_from(*hi)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|i| limits.get(i))
                    .is_some_and(|maximum| new < *maximum)
        });
        let delta = new - old;
        let new_level = limits.iter().take_while(|n| **n <= new).count() as i32;
        self.total = (self.total + delta).min(f32::MAX);
        if let Some((_, value)) = self.values.iter_mut().find(|(key, _)| key == perk) {
            *value = new;
        } else {
            self.values.push((perk.into(), new));
        }
        if let Some((_, value)) = self.levels.iter_mut().find(|(key, _)| key == perk) {
            *value = new_level;
        } else if new_level > 0 {
            self.levels.push((perk.into(), new_level));
        }
        Ok(delta)
    }
}
impl CreatePlayerResponse {
    /// Set authoritative starting skill levels derived from the server character catalog.
    pub fn set_starting_perk_levels(
        &mut self,
        levels: &std::collections::BTreeMap<String, i32>,
    ) -> Result<(), ProtocolError> {
        let mut state = Experience::decode(&self.xp)?;
        state.initialize_levels(levels)?;
        self.xp = state.encode()?;
        Ok(())
    }

    /// Save a server-verified book reading multiplier in the native XP record.
    pub fn set_skill_book_multiplier(
        &mut self,
        perk: &str,
        multiplier: f32,
        low: i8,
        high: i8,
    ) -> Result<(), ProtocolError> {
        let mut state = Experience::decode(&self.xp)?;
        state.set_book_multiplier(perk, multiplier, low, high)?;
        self.xp = state.encode()?;
        Ok(())
    }

    /// Same native CreatePlayer body, including authoritative initial nutrition and stats.
    pub fn encode_with_stats(
        &self,
        stats: &super::PlayerStatsPacket,
    ) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_u8(self.slot);
        self.write_character(&mut w, stats)?;
        Ok(frame(packet_id::CREATE_PLAYER, w))
    }

    /// Apply server-computed XP to the saved stock XP collections, preserving other perks
    /// and book multipliers. Thresholds include the stock 1.5 registration multiplier.
    pub fn award_perk_xp(&mut self, perk: &str, amount: f32) -> Result<f32, ProtocolError> {
        let mut xp = Experience::decode(&self.xp)?;
        let awarded = xp.award(perk, amount)?;
        self.xp = xp.encode()?;
        Ok(awarded)
    }

    pub fn player_xp_frame(&self, player: OnlineId) -> Result<GamePacketFrame, ProtocolError> {
        PlayerXpPacket {
            player_id: player.0,
            xp: self.xp.clone(),
        }
        .encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_xp_thresholds_and_unrelated_perks_are_preserved() {
        let state = Experience {
            total: 0.0,
            level: 0,
            previous: 0,
            values: vec![
                ("Fitness".into(), 37500.0),
                ("PlantScavenging".into(), 70.0),
            ],
            levels: vec![("Fitness".into(), 5)],
            multipliers: vec![("Cooking".into(), 3.0, 1, 2)],
        };
        let original = state.encode().unwrap();
        let mut data = Experience::decode(&original).unwrap();
        assert_eq!(data.perk_level("Fitness"), 5);
        assert_eq!(thresholds("PlantScavenging").unwrap()[0], 75.0);
        assert_eq!(thresholds("Fitness").unwrap()[4], 37500.0);
        assert_eq!(data.award("PlantScavenging", 5.0).unwrap(), 5.0);
        assert_eq!(data.perk_level("PlantScavenging"), 1);
        assert_eq!(data.perk_xp("Fitness"), 37500.0);
        let packet = PlayerXpPacket {
            player_id: 7,
            xp: data.encode().unwrap(),
        }
        .encode()
        .unwrap();
        assert_eq!(&packet.payload[..2], &7_i16.to_be_bytes());
        let round = PlayerXpPacket::decode(&packet.payload).unwrap();
        assert_eq!(round.perk_xp("PlantScavenging").unwrap(), 75.0);
        assert_eq!(round.perk_level("Fitness").unwrap(), 5);
    }
}
