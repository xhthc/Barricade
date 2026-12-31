//! Fitness state uses the native v253 player trailer and SyncPlayerFields mask 32.
use super::{CreatePlayerResponse, PlayerFitness, frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError, packets::PacketDecode};
use barricade_core::OnlineId;
use std::collections::BTreeSet;

impl PlayerFitness {
    pub(super) fn validate(&self) -> Result<(), ProtocolError> {
        fn group(name: &str) -> bool {
            matches!(name, "arms" | "legs" | "chest" | "abs")
        }
        fn exercise(name: &str) -> bool {
            matches!(
                name,
                "squats"
                    | "pushups"
                    | "situp"
                    | "burpees"
                    | "barbellcurl"
                    | "dumbbellpress"
                    | "bicepscurl"
            )
        }
        let mut keys = BTreeSet::new();
        for (name, value) in &self.pending_stiffness {
            require(
                group(name) && keys.insert(name) && (0.0..=150.0).contains(value),
                "fitness pending stiffness",
            )?;
        }
        keys.clear();
        for (name, timer) in &self.stiffness_timer {
            require(
                group(name) && keys.insert(name) && (1..=72).contains(timer),
                "fitness stiffness timer",
            )?;
        }
        keys.clear();
        for name in &self.bodypart_to_inc_stiffness {
            require(group(name) && keys.insert(name), "fitness active group")?;
        }
        keys.clear();
        for (name, value) in &self.regularity {
            require(
                exercise(name) && keys.insert(name) && (0.0..=100.0).contains(value),
                "fitness regularity",
            )?;
        }
        keys.clear();
        for (name, value) in &self.exe_timer {
            require(
                exercise(name) && keys.insert(name) && *value >= 0,
                "fitness exercise timer",
            )?;
        }
        Ok(())
    }
}
impl CreatePlayerResponse {
    pub fn fitness_snapshot(&self) -> PlayerFitness {
        self.fitness.clone()
    }
    pub fn set_fitness(&mut self, state: PlayerFitness) -> Result<bool, ProtocolError> {
        state.validate()?;
        if self.fitness == state {
            return Ok(false);
        }
        self.fitness = state;
        Ok(true)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncFitnessPacket {
    pub player_id: OnlineId,
    pub fitness: PlayerFitness,
}
impl SyncFitnessPacket {
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require((0..1024).contains(&self.player_id.0), "fitness player")?;
        self.fitness.validate()?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id.0);
        w.write_u8(32);
        self.fitness.write(&mut w)?;
        Ok(frame(packet_id::SYNC_PLAYER_FIELDS, w))
    }
}
impl PacketDecode for SyncFitnessPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(body);
        let player_id = OnlineId(r.read_i16_be()?);
        require(
            (0..1024).contains(&player_id.0) && r.read_u8()? == 32,
            "fitness fields",
        )?;
        let fitness = PlayerFitness::read(&mut r)?;
        fitness.validate()?;
        r.ensure_eof()?;
        Ok(Self { player_id, fitness })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stock_fitness_field_mask_and_state() {
        let fitness = PlayerFitness {
            pending_stiffness: vec![("legs".into(), 4.25)],
            stiffness_timer: vec![("legs".into(), 72)],
            regularity: vec![("burpees".into(), 0.8)],
            exe_timer: vec![("burpees".into(), 741000000000)],
            ..Default::default()
        };
        let p = SyncFitnessPacket {
            player_id: OnlineId(42),
            fitness,
        };
        let frame = p.encode().unwrap();
        assert_eq!(&frame.payload[..7], &[0, 42, 32, 0, 0, 0, 1]);
        assert_eq!(SyncFitnessPacket::decode(&frame.payload).unwrap(), p);
        for len in 0..frame.payload.len() {
            assert!(SyncFitnessPacket::decode(&frame.payload[..len]).is_err());
        }
    }
}
