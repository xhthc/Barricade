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
        "PlantScavenging" => [50, 100, 200, 500, 1000, 2000, 3000, 4000, 5000, 6000],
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
    fn award(&mut self, perk: &str, amount: f32) -> Result<f32, ProtocolError> {
        require(amount.is_finite() && amount >= 0.0, "experience award")?;
        let limits = thresholds(perk).ok_or(ProtocolError::InvalidField("experience perk"))?;
        let old_level = usize::from(self.perk_level(perk));
        let baseline = old_level
            .checked_sub(1)
            .and_then(|i| limits.get(i))
            .copied()
            .unwrap_or(0.0);
        let old = self.perk_xp(perk).clamp(baseline, limits[9]);
        let new = (old + amount).min(limits[9]);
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
