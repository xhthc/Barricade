//! ISReadABook and XPSystem_SkillBook, Build 42.23.0.
use super::*;
pub(super) struct Book<'a> {
    pub(super) def: &'a ItemDef,
    pub(super) pages: i32,
    skill: Option<(&'static str, u8, i32, i32, f32)>,
}
impl<'a> Book<'a> {
    pub(super) fn from_def(d: &'a ItemDef) -> Option<Self> {
        let stats = d.typed_stats();
        if stats.class != ItemClass::Literature || stats.can_be_write || d.module != "Base" {
            return None;
        }
        let skill = if let Some(tag) = d.property("SkillTrained") {
            let (name, index) = match tag {
                "Blacksmith" => ("Blacksmith", 25),
                "Butchering" => ("Butchering", 42),
                "Carpentry" => ("Woodwork", 13),
                "Carving" => ("Carving", 41),
                "Cooking" => ("Cooking", 2),
                "Electricity" => ("Electricity", 24),
                "Farming" => ("Farming", 16),
                "FirstAid" => ("Doctor", 23),
                "Fishing" => ("Fishing", 18),
                "FlintKnapping" => ("FlintKnapping", 38),
                "Foraging" => ("PlantScavenging", 22),
                "Glassmaking" => ("Glassmaking", 43),
                "Husbandry" => ("Husbandry", 37),
                "Masonry" => ("Masonry", 39),
                "Mechanics" => ("Mechanics", 28),
                "MetalWelding" => ("MetalWelding", 26),
                "Pottery" => ("Pottery", 40),
                "Tailoring" => ("Tailoring", 35),
                "Tracking" => ("Tracking", 36),
                "Trapping" => ("Trapping", 19),
                "Aiming" => ("Aiming", 14),
                "Reloading" => ("Reloading", 15),
                "LongBlade" => ("LongBlade", 32),
                "Maintenance" => ("Maintenance", 30),
                _ => return None,
            };
            let min: i32 = d.property("LvlSkillTrained")?.parse().ok()?;
            if !matches!(min, 1 | 3 | 5 | 7 | 9) || stats.num_pages <= 0 {
                return None;
            }
            let n: i32 = d.property("NumLevelsTrained")?.parse().ok()?;
            if n != 2 {
                return None;
            }
            let mut max = *[3.0, 5.0, 8.0, 12.0, 16.0].get(((min - 1) / 2) as usize)?;
            if matches!(tag, "Aiming" | "Reloading" | "LongBlade") {
                max *= 0.5;
            }
            Some((name, index, min, min + n - 1, max))
        } else {
            None
        };
        let pages = if stats.num_pages > 0 {
            stats.num_pages
        } else {
            5
        };
        if pages > 65535 {
            return None;
        }
        Some(Self {
            def: d,
            pages,
            skill,
        })
    }
    pub(super) fn from_catalog_def(
        d: &'a ItemDef,
        catalog: Option<&barricade_formats::CharacterCatalog>,
    ) -> Option<Self> {
        let mut book = Self::from_def(d)?;
        if let (Some(catalog), Some((name, perk, low, high, _))) = (catalog, book.skill) {
            let series = catalog.skill_book_for_perk(name)?;
            let index = usize::try_from((low - 1) / 2).ok()?;
            book.skill = Some((name, perk, low, high, *series.multipliers.get(index)?));
        }
        Some(book)
    }

    pub(super) fn eligible(&self, s: &crate::session::PeerSession) -> bool {
        if has_trait(s, "illiterate") {
            return false;
        }
        self.skill.is_none_or(|(name, _, lo, hi, _)| {
            s.appearance
                .as_ref()
                .and_then(|a| a.perk_level(name).ok())
                .is_some_and(|lvl| (lo..=hi).contains(&(i32::from(lvl) + 1)))
        })
    }

    pub(super) fn multiplier(&self, actor: OnlineId, pages: i32) -> Option<AddXpMultiplierPacket> {
        let (_, perk, min_level, max_level, max) = self.skill?;
        let tenth = pages.clamp(0, self.pages) * 10 / self.pages;
        (tenth > 0).then_some(AddXpMultiplierPacket {
            player_id: actor.0,
            perk,
            min_level,
            max_level,
            multiplier: tenth as f32 * max / 10.0,
        })
    }
}

pub(super) fn fields_for(
    s: &crate::session::PeerSession,
    state: &crate::world::SurvivalState,
) -> Result<GamePacketFrame, ProtocolError> {
    let p = s
        .appearance
        .as_ref()
        .ok_or(ProtocolError::InvalidField("reader appearance"))?;
    SyncPlayerFieldsPacket {
        player_id: s.online_id.0,
        recipes: state.recipes.iter().cloned().collect(),
        traits: p.traits.clone(),
        read_books: state.read_books.iter().cloned().collect(),
    }
    .encode()
}

impl SurvivalAction {
    pub(super) fn read_page(
        &mut self,
        h: &SurvivalRules<'_>,
        s: &mut crate::session::PeerSession,
        world: &mut WorldState,
        actor: OnlineId,
        item: &HouseItem,
        out: &mut Vec<ServerCommand>,
    ) -> Result<SurvivalTick, ProtocolError> {
        let Some(r) = owned(world, actor, item) else {
            return Ok(SurvivalTick::Reject);
        };
        let Some(book) = h
            .items
            .catalog()
            .get(&r.full_type)
            .and_then(|d| Book::from_catalog_def(d, h.character_catalog))
        else {
            return Ok(SurvivalTick::Reject);
        };
        if !book.eligible(s) {
            return Ok(SurvivalTick::Reject);
        }
        let id = r.id;
        let key = r.full_type.as_str();
        let stats = book.def.typed_stats();
        let old = s.character.survival.pages.get(key).copied().unwrap_or(0);
        let done_time = self.elapsed_ms >= self.duration_ms;
        let pages = (self.progress as i32
            + ((u64::from(book.pages as u32) * self.elapsed_ms) / self.duration_ms) as i32)
            .min(book.pages);
        let done = done_time || (stats.num_pages > 0 && pages == book.pages);
        let peer = s.peer_id;
        let mut frames = Vec::new();
        if stats.num_pages > 0 && pages != old {
            let mut f = SyncItemFieldsPacket::plain(
                actor.0,
                ContainerId::PlayerInventory(actor.0),
                item.item_id,
                i32::from(r.condition),
                stats.weight,
            );
            f.already_read_pages = pages;
            frames.push(f.encode()?);
            if let Some(mult) = book.multiplier(actor, pages)
                && (done || old * 10 / book.pages != pages * 10 / book.pages)
            {
                frames.push(mult.encode()?);
                if let Some((name, _, _, _, _)) = book.skill
                    && mult.multiplier > 1.0
                    && let Some(appearance) = s.appearance.as_mut()
                {
                    appearance.set_skill_book_multiplier(
                        name,
                        mult.multiplier,
                        mult.min_level as i8,
                        mult.max_level as i8,
                    )?;
                }
            }
        }
        let mut state = s.character.survival.clone();
        if stats.num_pages > 0 {
            state.pages.insert(key.to_owned(), pages);
        }
        if done {
            if let Some(names) = book.def.property("LearnedRecipes") {
                let mut added = false;
                for name in names.split(';').map(str::trim).filter(|n| !n.is_empty()) {
                    state.recipes.insert(name.to_owned());
                    added = true;
                }
                if added {
                    state.read_books.insert(key.to_owned());
                }
            }
            if book.skill.is_none() {
                frames.push(
                    ServerLuaCommandPacket::ReadLiterature {
                        item_id: item.item_id,
                        player_id: actor.0,
                    }
                    .encode()?,
                );
                state.stress = (state.stress + stats.stress_change / 100.0).clamp(0.0, 1.0);
            }
            frames.push(fields_for(s, &state)?);
        }
        if done && tagged(book.def, "consumeonread") {
            let frame = SyncItemDeletePacket {
                container: ContainerId::PlayerInventory(actor.0),
                item_ids: vec![item.item_id],
            }
            .encode()?;
            if world
                .delete_item(id, ContainerKey::PlayerInventory(actor), actor)
                .is_err()
            {
                return Ok(SurvivalTick::Reject);
            }
            s.character.detach_item(id);
            frames.push(frame);
        } else if stats.num_pages > 0 && pages != old {
            world.record_book_pages(id, pages);
        }
        s.character.survival = state;
        if done && book.skill.is_none() {
            s.character.boredom = (s.character.boredom + stats.boredom_change).clamp(0.0, 100.0);
            s.character.unhappiness =
                (s.character.unhappiness + stats.unhappy_change).clamp(0.0, 100.0);
            frames.push(s.player_stats_packet().encode()?);
        }
        for f in frames {
            out.push(game(peer, f));
        }
        if done {
            Ok(SurvivalTick::Done)
        } else {
            Ok(self.next_tick(
                ((self.duration_ms as f64 * 0.4) / f64::from(book.pages))
                    .ceil()
                    .max(1.0) as u64,
            ))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_factory::ItemFactory;
    #[test]
    fn woodwork_volume_one_grants_multiplier_only_at_each_tenth() {
        let c = ItemFactory::fallback_catalog().unwrap();
        let b = Book::from_def(c.get("Base.BookCarpentry1").unwrap()).unwrap();
        assert_eq!(b.pages, 220);
        assert!(b.multiplier(OnlineId(2), 21).is_none());
        let m = b.multiplier(OnlineId(2), 22).unwrap();
        assert_eq!(
            (m.perk, m.min_level, m.max_level, m.multiplier),
            (13, 1, 2, 0.3)
        );
        assert_eq!(b.multiplier(OnlineId(2), 220).unwrap().multiplier, 3.0);
    }
    #[test]
    fn malformed_catalog_book_never_confers_a_perk_or_multiplier() {
        let c = ItemFactory::fallback_catalog().unwrap();
        let mut d = c.get("Base.BookCarpentry1").unwrap().clone();
        d.properties
            .insert("NumLevelsTrained".into(), "2147483647".into());
        assert!(Book::from_def(&d).is_none());
        assert!(Book::from_def(c.get("Base.Pills").unwrap()).is_none());
    }
}
