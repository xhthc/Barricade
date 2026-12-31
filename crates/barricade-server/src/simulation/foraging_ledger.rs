//! Durable server-owned forage depletion: a resource slot can be claimed once until the
//! zone's stock daily refill budget makes it available again.
use super::{ContainerKey, ItemId, OnlineId, WorldState};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};
use std::collections::BTreeMap;

const TAG: &[u8; 4] = b"FOR1";
const MAX_ZONES: usize = 32768;
const MAX_SPENT: usize = 2000;
const MAX_LEDGER_SLOTS: usize = 250_000;

#[derive(Debug, Default)]
pub(super) struct ForageLedger {
    zones: BTreeMap<u64, Depletion>,
    spent_count: usize,
}
#[derive(Debug)]
struct Depletion {
    last_refill: i32,
    spent: BTreeMap<u64, i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ForageSlot {
    pub zone: u64,
    pub slot: u64,
    pub day: i32,
    pub total: u32,
    pub refill_percent: u32,
}

impl WorldState {
    pub(crate) fn forage_day(&self) -> i32 {
        self.clock_packet().nights_survived
    }

    pub(crate) fn prepare_forage(&mut self, zone: u64, total: u32, percent: u32) -> u32 {
        let day = self.forage_day();
        let Some(entry) = self.foraging.zones.get_mut(&zone) else {
            return total;
        };
        let days = day.saturating_sub(entry.last_refill).max(0) as u64;
        let budget = (u64::from(total) * u64::from(percent) * days / 100)
            .min(entry.spent.len() as u64) as usize;
        if budget > 0 {
            let mut used: Vec<_> = entry
                .spent
                .iter()
                .map(|(slot, when)| (*when, *slot))
                .collect();
            used.sort_unstable();
            for (_, slot) in used.into_iter().take(budget) {
                entry.spent.remove(&slot);
            }
            self.foraging.spent_count = self.foraging.spent_count.saturating_sub(budget);
            entry.last_refill = day;
            let left = total.saturating_sub(entry.spent.len() as u32);
            if entry.spent.is_empty() {
                self.foraging.zones.remove(&zone);
            }
            self.changed();
            left
        } else {
            total.saturating_sub(entry.spent.len() as u32)
        }
    }

    pub(crate) fn forage_available(&self, claim: ForageSlot) -> bool {
        self.foraging.spent_count < MAX_LEDGER_SLOTS
            && claim.day == self.forage_day()
            && claim.total > 0
            && claim.total as usize <= MAX_SPENT
            && self.foraging.zones.get(&claim.zone).map_or(
                self.foraging.zones.len() < MAX_ZONES,
                |entry| {
                    !entry.spent.contains_key(&claim.slot)
                        && entry.spent.len() < claim.total as usize
                },
            )
    }

    /// The main simulation thread owns both slot claim and item mint. All checks
    /// precede mutation; any unexpected mint error rolls back newly created items.
    pub(crate) fn take_forage(
        &mut self,
        claim: ForageSlot,
        actor: OnlineId,
        kind: &str,
        condition: u16,
        count: u8,
        destination: ContainerKey,
    ) -> Option<Vec<ItemId>> {
        if !self.forage_available(claim)
            || !(1..=16).contains(&count)
            || !self.can_mint_house(usize::from(count))
            || self.validate_destination(destination).is_err()
        {
            return None;
        }
        let mut ids = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            match self.mint_item(kind, condition, destination) {
                Ok(id) => ids.push(id),
                Err(error) => {
                    tracing::warn!(?error, "forage item mint failed");
                    let mut rollback_complete = true;
                    for id in ids {
                        if let Err(error) = self.delete_item(id, destination, actor) {
                            tracing::error!(?id, ?error, "forage mint rollback failed");
                            rollback_complete = false;
                        }
                    }
                    if !rollback_complete {
                        self.record_forage_claim(claim);
                    }
                    return None;
                }
            }
        }
        self.record_forage_claim(claim);
        Some(ids)
    }

    fn record_forage_claim(&mut self, claim: ForageSlot) {
        let entry = self
            .foraging
            .zones
            .entry(claim.zone)
            .or_insert_with(|| Depletion {
                last_refill: claim.day,
                spent: BTreeMap::new(),
            });
        entry.spent.insert(claim.slot, claim.day);
        self.foraging.spent_count += 1;
        self.changed();
    }

    pub(super) fn write_forage(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if self.foraging.zones.is_empty() {
            return Ok(());
        }
        if self.foraging.zones.len() > MAX_ZONES {
            return Err(ProtocolError::InvalidField("forage snapshot size"));
        }
        w.write_bytes(TAG);
        w.write_u32_be(self.foraging.zones.len() as u32);
        for (zone, entry) in &self.foraging.zones {
            if entry.spent.len() > MAX_SPENT {
                return Err(ProtocolError::InvalidField("forage snapshot size"));
            }
            w.write_u64_be(*zone);
            w.write_i32_be(entry.last_refill);
            w.write_u32_be(entry.spent.len() as u32);
            for (slot, day) in &entry.spent {
                w.write_u64_be(*slot);
                w.write_i32_be(*day);
            }
        }
        Ok(())
    }
    pub(super) fn read_forage(&mut self, r: &mut PacketReader<'_>) -> Result<(), ProtocolError> {
        if r.read_bytes_exact(TAG.len())? != TAG {
            return Err(ProtocolError::InvalidField("forage tag"));
        }
        let n = r.read_u32_be()? as usize;
        if n > MAX_ZONES || n > r.remaining() / 16 {
            return Err(ProtocolError::InvalidField("forage snapshot size"));
        }
        let day = self.forage_day();
        let mut zones = BTreeMap::new();
        let mut spent_count = 0_usize;
        for _ in 0..n {
            let zone = r.read_u64_be()?;
            let last_refill = r.read_i32_be()?;
            let m = r.read_u32_be()? as usize;
            spent_count = spent_count.saturating_add(m);
            if spent_count > MAX_LEDGER_SLOTS {
                return Err(ProtocolError::InvalidField("forage snapshot size"));
            }
            if last_refill < 0 || last_refill > day || m > MAX_SPENT || m > r.remaining() / 12 {
                return Err(ProtocolError::InvalidField("forage depletion"));
            }
            let mut spent = BTreeMap::new();
            for _ in 0..m {
                let slot = r.read_u64_be()?;
                let when = r.read_i32_be()?;
                if when < 0 || when > day || spent.insert(slot, when).is_some() {
                    return Err(ProtocolError::InvalidField("forage slot"));
                }
            }
            if spent.is_empty()
                || zones
                    .insert(zone, Depletion { last_refill, spent })
                    .is_some()
            {
                return Err(ProtocolError::InvalidField("forage zone"));
            }
        }
        self.foraging = ForageLedger { zones, spent_count };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::{PeerId, WorldPos};
    #[test]
    fn spent_forage_slot_survives_snapshot_and_refills_by_day() {
        let mut world = WorldState::default();
        let actor = OnlineId(0);
        let pos = WorldPos {
            x: 10.0,
            y: 10.0,
            z: 0,
        };
        assert!(world.spawn_player(actor, PeerId(1), "forager".into(), pos));
        let claim = ForageSlot {
            zone: 13,
            slot: 21,
            day: 0,
            total: 20,
            refill_percent: 7,
        };
        assert_eq!(
            world
                .take_forage(
                    claim,
                    actor,
                    "Base.TreeBranch2",
                    5,
                    1,
                    ContainerKey::PlayerInventory(actor)
                )
                .unwrap()
                .len(),
            1
        );
        assert!(
            world
                .take_forage(
                    claim,
                    actor,
                    "Base.TreeBranch2",
                    5,
                    1,
                    ContainerKey::PlayerInventory(actor)
                )
                .is_none()
        );
        let mut w = PacketWriter::new();
        world.write_forage(&mut w).unwrap();
        let raw = w.finish();
        let mut loaded = WorldState::default();
        loaded.read_forage(&mut PacketReader::new(&raw)).unwrap();
        assert!(!loaded.forage_available(claim));
        assert_eq!(loaded.prepare_forage(13, 20, 7), 19);
        loaded.life.hours = 24.0;
        assert_eq!(loaded.prepare_forage(13, 20, 7), 20);
        assert!(loaded.forage_available(ForageSlot { day: 1, ..claim }));
        assert!(!loaded.forage_available(claim));
    }
}
