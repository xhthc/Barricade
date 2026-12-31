//! Optional Wave 2 v5 tail. Legacy payloads end after native interactables.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use barricade_protocol::packets::SyncClothingPacket;
use barricade_protocol::{PacketReader, PacketWriter};

use super::super::barricades::BarricadeStore;
use super::super::curtains::CurtainsState;
use super::super::house_objects::HouseObjects;
use super::super::survival::{SurvivalItem, SurvivalState};
use super::super::{AppendedObject, ItemId, WorldState, profile_key};
use super::{LIMITS, StorageError};

const WAVE2_TAG: &[u8; 4] = b"WV21";

fn section(w: &mut PacketWriter, body: PacketWriter) -> Result<(), StorageError> {
    let len = body.len();
    if len > LIMITS.max_bytes_len
        || w.len()
            .checked_add(len + 4)
            .is_none_or(|n| n > LIMITS.max_bytes_len)
    {
        return Err(StorageError::InvalidLength);
    }
    w.write_u32_be(len as u32);
    w.write_bytes(body.as_slice());
    Ok(())
}

fn read_section<'a>(r: &mut PacketReader<'a>) -> Result<PacketReader<'a>, StorageError> {
    Ok(PacketReader::with_limits(r.read_bytes_u32_be()?, LIMITS))
}

impl WorldState {
    pub(super) fn validate_house_order(&self) -> Result<(), StorageError> {
        let expected = self
            .curtains
            .expected_objects()
            .into_iter()
            .chain(
                self.barricade_expected_objects()
                    .ok_or(StorageError::InvalidData("invalid barricade owner"))?,
            )
            .chain(self.construction.expected_objects())
            .collect::<HashSet<_>>();
        let actual = self
            .appended_objects()
            .filter_map(|(square, entry)| match entry {
                AppendedObject::House(key) => Some((square, key)),
                AppendedObject::Ground(_) => None,
            })
            .collect::<HashSet<_>>();
        if actual != expected {
            return Err(StorageError::InvalidData(
                "house append order/state mismatch",
            ));
        }
        let mut ground = HashSet::new();
        for (square, entry) in self.appended_objects() {
            if let AppendedObject::Ground(id) = entry
                && (self.get_item(id).is_none_or(|item| {
                    item.location != super::super::ContainerKey::GroundSquare(square)
                }) || !ground.insert(id))
            {
                return Err(StorageError::InvalidData("invalid ground append order"));
            }
        }
        if self.ground_objects.keys().any(|id| !ground.contains(id)) {
            return Err(StorageError::InvalidData("missing ground append order"));
        }
        Ok(())
    }

    pub(in crate::world) fn write_house_extension(
        &self,
        w: &mut PacketWriter,
    ) -> Result<(), StorageError> {
        let profiles: Vec<_> = self
            .profiles
            .values()
            .filter_map(|profile| {
                let c = profile.character.as_ref()?;
                (!c.worn_visuals.is_empty() || c.survival != SurvivalState::default())
                    .then_some((&profile.username, c))
            })
            .collect();
        if self.curtains.is_empty()
            && self.barricades.is_empty()
            && !self.house_objects.has_house()
            && profiles.is_empty()
            && self.survival_items.is_empty()
        {
            return Ok(());
        }
        self.validate_house_order()?;
        w.write_bytes(WAVE2_TAG);
        let mut curtains = PacketWriter::new();
        self.curtains.encode(&mut curtains);
        section(w, curtains)?;
        let mut barricades = PacketWriter::new();
        self.barricades.encode(&mut barricades)?;
        section(w, barricades)?;
        let mut order = PacketWriter::new();
        self.house_objects
            .encode(&self.square_object_counts, &mut order)?;
        section(w, order)?;
        let mut characters = PacketWriter::new();
        if profiles.len() > LIMITS.max_collection_len {
            return Err(StorageError::InvalidLength);
        }
        characters.write_u32_be(profiles.len() as u32);
        for (name, c) in profiles {
            characters.write_pz_string(name)?;
            let visuals = SyncClothingPacket {
                player_id: 0,
                items: c.worn_visuals.values().cloned().collect(),
            }
            .encode()?;
            characters.write_u32_be(visuals.payload.len() as u32);
            characters.write_bytes(&visuals.payload);
            let mut state = PacketWriter::new();
            c.survival.encode(&mut state)?;
            section(&mut characters, state)?;
        }
        section(w, characters)?;
        let mut items = PacketWriter::new();
        if self.survival_items.len() > LIMITS.max_collection_len {
            return Err(StorageError::InvalidLength);
        }
        items.write_u32_be(self.survival_items.len() as u32);
        for (&id, item) in &self.survival_items {
            if self.get_item(id).is_none() {
                return Err(StorageError::InvalidData("survival item missing"));
            }
            items.write_u64_be(id.0);
            item.encode(&mut items)?;
        }
        section(w, items)?;
        Ok(())
    }

    pub(in crate::world) fn read_house_extension(
        &mut self,
        r: &mut PacketReader<'_>,
    ) -> Result<(), StorageError> {
        let count = r.remaining();
        if count < WAVE2_TAG.len() || r.read_bytes_exact(WAVE2_TAG.len())? != WAVE2_TAG {
            return Err(barricade_protocol::ProtocolError::TrailingBytes { count }.into());
        }
        let mut body = read_section(r)?;
        self.curtains = CurtainsState::decode(&mut body)?;
        body.ensure_eof()?;
        let mut body = read_section(r)?;
        self.barricades = BarricadeStore::decode(&mut body)?;
        body.ensure_eof()?;
        let mut body = read_section(r)?;
        let (order, counts) = HouseObjects::decode(&mut body)?;
        self.house_objects = order;
        self.square_object_counts.extend(counts);
        body.ensure_eof()?;
        let mut body = read_section(r)?;
        let count = body.read_u32_be()? as usize;
        if count > self.profiles.len() || count > LIMITS.max_collection_len {
            return Err(StorageError::InvalidLength);
        }
        let mut names = BTreeSet::new();
        for _ in 0..count {
            let username = body.read_pz_string()?;
            let key = profile_key(&username);
            if !names.insert(key.clone()) {
                return Err(StorageError::InvalidData("duplicate survival profile"));
            }
            let packet = SyncClothingPacket::decode(body.read_bytes_u32_be()?)?;
            if packet.player_id != 0 {
                return Err(StorageError::InvalidData("saved clothing player id"));
            }
            let mut visuals = BTreeMap::new();
            for item in packet.items {
                let id = ItemId(
                    u64::try_from(item.item_id)
                        .map_err(|_| StorageError::InvalidData("saved clothing id"))?,
                );
                if visuals.insert(id, item).is_some() {
                    return Err(StorageError::InvalidData("duplicate saved clothing id"));
                }
            }
            let mut state = read_section(&mut body)?;
            let survival = SurvivalState::decode(&mut state)?;
            state.ensure_eof()?;
            let c = self
                .profiles
                .get_mut(&key)
                .and_then(|p| p.character.as_mut())
                .ok_or(StorageError::InvalidData("missing survival character"))?;
            c.worn_visuals = visuals;
            c.survival = survival;
        }
        body.ensure_eof()?;
        let mut body = read_section(r)?;
        let count = body.read_u32_be()? as usize;
        if count > self.items.len() || count > LIMITS.max_collection_len {
            return Err(StorageError::InvalidLength);
        }
        for _ in 0..count {
            let id = ItemId(body.read_u64_be()?);
            if self.get_item(id).is_none() {
                return Err(StorageError::InvalidData("unknown survival item"));
            }
            let item = SurvivalItem::decode(&mut body)?;
            if self.survival_items.insert(id, item).is_some() {
                return Err(StorageError::InvalidData("duplicate survival item"));
            }
        }
        body.ensure_eof()?;
        Ok(())
    }
}
