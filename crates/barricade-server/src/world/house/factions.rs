//! Server-owned faction membership, invitations, preferences and snapshot extension.

use std::collections::{BTreeMap, BTreeSet};

use barricade_core::OnlineId;
use barricade_protocol::packets::{
    FactionAcceptPacket, FactionChangeTagPacket, FactionChangeTitlePacket, FactionCreatePacket,
    FactionDisbandPacket, FactionInvitePacket, FactionPlayerPacket, FactionSyncPacket, FactionTag,
    MAX_FACTION_MEMBERS,
};
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

use super::{WorldState, profile_key};

const TAG: &[u8; 4] = b"FAC1";
const MAX_FACTIONS: usize = 4096;
const MAX_INVITES: usize = 4096;
const MAX_STATS: usize = 65_536;
pub(crate) const FIRST_FACTION_CHAT: i32 = 1_000_000_000;

fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FactionPreferences {
    pub show_tag: bool,
    pub faction_pvp: bool,
}

impl Default for FactionPreferences {
    fn default() -> Self {
        Self {
            show_tag: true,
            faction_pvp: false,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FactionRecord {
    pub sync: FactionSyncPacket,
    pub chat_id: i32,
}

impl FactionRecord {
    pub(crate) fn contains(&self, username: &str) -> bool {
        same_name(&self.sync.owner, username)
            || self
                .sync
                .members
                .iter()
                .any(|member| same_name(member, username))
    }

    fn authorized(&self, actor: &str, admin: bool) -> bool {
        admin || same_name(&self.sync.owner, actor)
    }
}

#[derive(Debug)]
pub(crate) struct Factions {
    records: BTreeMap<String, FactionRecord>,
    invites: Vec<FactionInvitePacket>,
    preferences: BTreeMap<String, FactionPreferences>,
    next_chat_id: i32,
}

impl Default for Factions {
    fn default() -> Self {
        Self {
            records: BTreeMap::new(),
            invites: Vec::new(),
            preferences: BTreeMap::new(),
            next_chat_id: FIRST_FACTION_CHAT,
        }
    }
}

type FactionResult<T> = Result<T, &'static str>;

/// Authenticated faction commands. Only this boundary may mutate the registry.
pub(crate) enum FactionMutation {
    Create(FactionCreatePacket),
    Invite(FactionInvitePacket),
    Respond(FactionAcceptPacket),
    RemoveMember(FactionPlayerPacket),
    ChangeOwner(FactionPlayerPacket),
    ChangeTag(FactionChangeTagPacket),
    Rename(FactionChangeTitlePacket),
    Disband(FactionDisbandPacket),
    SetPreferences(FactionPreferences),
}

/// Authoritative domain events, including the previous identity for a rename
/// and the removed member for chat revocation.
pub(crate) enum FactionOutcome {
    Created(FactionRecord),
    Invited(FactionInvitePacket),
    Responded {
        response: FactionAcceptPacket,
        faction: Option<FactionRecord>,
    },
    MemberRemoved {
        faction: FactionRecord,
        username: String,
    },
    Updated(FactionRecord),
    Renamed {
        faction: FactionRecord,
        request: FactionChangeTitlePacket,
    },
    Disbanded(FactionRecord),
    PreferencesChanged(FactionPreferences),
}

impl FactionOutcome {
    fn persistent(&self) -> bool {
        !matches!(
            self,
            Self::Invited(_) | Self::Responded { faction: None, .. }
        )
    }
}

impl Factions {
    fn apply(
        &mut self,
        actor: &str,
        admin: bool,
        command: FactionMutation,
    ) -> FactionResult<FactionOutcome> {
        use FactionMutation::*;
        let outcome = match command {
            Create(request) => {
                if !same_name(actor, &request.username) {
                    return Err("spoofed faction founder");
                }
                FactionOutcome::Created(self.create(actor, &request.title)?)
            }
            Invite(request) => {
                self.invite(actor, admin, request.clone())?;
                FactionOutcome::Invited(request)
            }
            Respond(mut request) => {
                let faction = self.respond(actor, &request.invite, request.accepted)?;
                request.invite.invited = actor.to_owned();
                FactionOutcome::Responded {
                    response: request,
                    faction,
                }
            }
            RemoveMember(request) => {
                let faction =
                    self.remove_member(actor, admin, &request.faction, &request.username)?;
                FactionOutcome::MemberRemoved {
                    faction,
                    username: request.username,
                }
            }
            ChangeOwner(request) => FactionOutcome::Updated(self.change_owner(
                actor,
                admin,
                &request.faction,
                &request.username,
            )?),
            ChangeTag(request) => FactionOutcome::Updated(self.change_tag(
                actor,
                admin,
                &request.faction,
                request.tag,
            )?),
            Rename(request) => {
                let faction = self.rename(actor, admin, &request.faction, &request.new_title)?;
                FactionOutcome::Renamed { faction, request }
            }
            Disband(request) => {
                FactionOutcome::Disbanded(self.disband(actor, admin, &request.faction)?)
            }
            SetPreferences(flags) => {
                self.set_preferences(actor, flags)?;
                FactionOutcome::PreferencesChanged(flags)
            }
        };
        Ok(outcome)
    }
    pub(crate) fn records(&self) -> impl Iterator<Item = &FactionRecord> {
        self.records.values()
    }

    pub(crate) fn invitations(&self, username: &str) -> impl Iterator<Item = &FactionInvitePacket> {
        self.invites
            .iter()
            .filter(move |invite| same_name(&invite.invited, username))
    }

    pub(crate) fn for_player(&self, username: &str) -> Option<&FactionRecord> {
        self.records().find(|faction| faction.contains(username))
    }

    fn get(&self, title: &str) -> Option<&FactionRecord> {
        self.records.get(title)
    }

    fn get_mut(&mut self, title: &str) -> FactionResult<&mut FactionRecord> {
        self.records.get_mut(title).ok_or("unknown faction")
    }

    pub(crate) fn preferences(&self, player: &str) -> FactionPreferences {
        self.preferences
            .get(&profile_key(player))
            .copied()
            .unwrap_or_default()
    }

    fn set_preferences(
        &mut self,
        player: &str,
        preferences: FactionPreferences,
    ) -> FactionResult<()> {
        let key = profile_key(player);
        if preferences == FactionPreferences::default() {
            self.preferences.remove(&key);
        } else {
            if self.preferences.len() >= MAX_STATS && !self.preferences.contains_key(&key) {
                return Err("faction preference capacity");
            }
            self.preferences.insert(key, preferences);
        }
        Ok(())
    }

    fn create(&mut self, actor: &str, title: &str) -> FactionResult<FactionRecord> {
        if self.records.contains_key(title) || self.for_player(actor).is_some() {
            return Err("duplicate faction or current member");
        }
        if self.records.len() >= MAX_FACTIONS {
            return Err("faction capacity");
        }
        let sync = FactionSyncPacket {
            title: title.into(),
            owner: actor.into(),
            members: Vec::new(),
            tag: None,
        };
        sync.encode().map_err(|_| "invalid faction")?;
        let chat_id = self.next_chat_id;
        self.next_chat_id = chat_id.checked_add(1).ok_or("faction chat capacity")?;
        let faction = FactionRecord { sync, chat_id };
        self.records.insert(title.into(), faction.clone());
        self.invites
            .retain(|invite| !same_name(&invite.invited, actor));
        Ok(faction)
    }

    fn invite(&mut self, actor: &str, admin: bool, req: FactionInvitePacket) -> FactionResult<()> {
        let faction = self.get(&req.faction).ok_or("unknown faction")?;
        if !faction.authorized(actor, admin) || !same_name(&req.host, actor) {
            return Err("faction invitation not authorized");
        }
        if self.for_player(&req.invited).is_some()
            || faction.sync.members.len() >= MAX_FACTION_MEMBERS
        {
            return Err("faction invitee unavailable");
        }
        let existing = self
            .invites
            .iter()
            .position(|old| old.faction == req.faction && same_name(&old.invited, &req.invited));
        if let Some(index) = existing {
            self.invites[index] = req;
        } else {
            if self.invites.len() >= MAX_INVITES {
                return Err("faction invitation capacity");
            }
            self.invites.push(req);
        }
        Ok(())
    }

    fn respond(
        &mut self,
        actor: &str,
        invite: &FactionInvitePacket,
        accepted: bool,
    ) -> FactionResult<Option<FactionRecord>> {
        if !same_name(actor, &invite.invited) {
            return Err("spoofed faction response");
        }
        let index = self
            .invites
            .iter()
            .position(|pending| {
                pending.faction == invite.faction
                    && same_name(&pending.host, &invite.host)
                    && same_name(&pending.invited, actor)
            })
            .ok_or("no matching faction invitation")?;
        if !accepted {
            self.invites.remove(index);
            return Ok(None);
        }
        if self.for_player(actor).is_some() {
            return Err("already in faction");
        }
        let faction = self.get_mut(&invite.faction)?;
        if faction.sync.members.len() >= MAX_FACTION_MEMBERS {
            return Err("faction member capacity");
        }
        faction.sync.members.push(actor.into());
        let result = faction.clone();
        self.invites
            .retain(|pending| !same_name(&pending.invited, actor));
        Ok(Some(result))
    }

    fn remove_member(
        &mut self,
        actor: &str,
        admin: bool,
        title: &str,
        member: &str,
    ) -> FactionResult<FactionRecord> {
        let faction = self.get_mut(title)?;
        if !faction.authorized(actor, admin) && !same_name(actor, member) {
            return Err("faction removal not authorized");
        }
        let index = faction
            .sync
            .members
            .iter()
            .position(|name| same_name(name, member))
            .ok_or("not a removable faction member")?;
        faction.sync.members.remove(index);
        Ok(faction.clone())
    }

    fn change_owner(
        &mut self,
        actor: &str,
        admin: bool,
        title: &str,
        member: &str,
    ) -> FactionResult<FactionRecord> {
        let faction = self.get_mut(title)?;
        if !faction.authorized(actor, admin) {
            return Err("faction ownership change not authorized");
        }
        let index = faction
            .sync
            .members
            .iter()
            .position(|name| same_name(name, member))
            .ok_or("new owner is not a faction member")?;
        let old_owner =
            std::mem::replace(&mut faction.sync.owner, faction.sync.members.remove(index));
        faction.sync.members.push(old_owner);
        let result = faction.clone();
        self.invites.retain(|invite| invite.faction != title);
        Ok(result)
    }

    fn change_tag(
        &mut self,
        actor: &str,
        admin: bool,
        title: &str,
        tag: FactionTag,
    ) -> FactionResult<FactionRecord> {
        if self.records().any(|faction| {
            faction.sync.title != title
                && faction
                    .sync
                    .tag
                    .as_ref()
                    .is_some_and(|other| other.text == tag.text)
        }) {
            return Err("duplicate faction tag");
        }
        let faction = self.get_mut(title)?;
        if !faction.authorized(actor, admin) {
            return Err("faction tag change not authorized");
        }
        // Stock FactionPlayersRequiredForTag defaults to one: the owner suffices.
        faction.sync.tag = Some(tag);
        Ok(faction.clone())
    }

    fn rename(
        &mut self,
        actor: &str,
        admin: bool,
        title: &str,
        new_title: &str,
    ) -> FactionResult<FactionRecord> {
        if self.records.contains_key(new_title) {
            return Err("duplicate faction title");
        }
        if !self
            .get(title)
            .is_some_and(|faction| faction.authorized(actor, admin))
        {
            return Err("faction rename not authorized");
        }
        let mut faction = self.records.remove(title).ok_or("unknown faction")?;
        faction.sync.title = new_title.into();
        self.records.insert(new_title.into(), faction.clone());
        // The client's pending invitation refers to the previous wire FID.
        self.invites.retain(|invite| invite.faction != title);
        Ok(faction)
    }

    fn disband(&mut self, actor: &str, admin: bool, title: &str) -> FactionResult<FactionRecord> {
        if !self
            .get(title)
            .is_some_and(|faction| faction.authorized(actor, admin))
        {
            return Err("faction disband not authorized");
        }
        let result = self.records.remove(title).ok_or("unknown faction")?;
        self.invites.retain(|invite| invite.faction != title);
        Ok(result)
    }

    fn pvp_allowed(&self, actor: &str, target: &str, melee: bool) -> bool {
        !self
            .for_player(actor)
            .is_some_and(|faction| faction.contains(target))
            || (melee
                && (self.preferences(actor).faction_pvp || self.preferences(target).faction_pvp))
    }

    fn encode(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        if self.records.is_empty() && self.preferences.is_empty() {
            return Ok(());
        }
        w.write_bytes(TAG);
        w.write_i32_be(self.next_chat_id);
        w.write_u32_be(self.records.len() as u32);
        for faction in self.records() {
            w.write_i32_be(faction.chat_id);
            let frame = faction.sync.encode()?;
            w.write_u32_be(frame.payload.len() as u32);
            w.write_bytes(&frame.payload);
        }
        w.write_u32_be(self.preferences.len() as u32);
        for (name, flags) in &self.preferences {
            w.write_pz_string_i16(name)?;
            w.write_bool(flags.show_tag);
            w.write_bool(flags.faction_pvp);
        }
        Ok(())
    }

    fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let invalid = || ProtocolError::InvalidField("invalid faction extension");
        if r.read_bytes_exact(TAG.len())? != TAG {
            return Err(invalid());
        }
        let next_chat_id = r.read_i32_be()?;
        if next_chat_id < FIRST_FACTION_CHAT {
            return Err(invalid());
        }
        let count = r.read_u32_be()? as usize;
        if count > MAX_FACTIONS {
            return Err(invalid());
        }
        let mut records = BTreeMap::new();
        let mut names = BTreeSet::new();
        let mut tags = BTreeSet::new();
        let mut chat_ids = BTreeSet::new();
        for _ in 0..count {
            let chat_id = r.read_i32_be()?;
            let payload = r.read_bytes_u32_be()?;
            let sync = FactionSyncPacket::decode(payload)?;
            if !(FIRST_FACTION_CHAT..next_chat_id).contains(&chat_id)
                || !chat_ids.insert(chat_id)
                || !std::iter::once(&sync.owner)
                    .chain(&sync.members)
                    .all(|name| names.insert(profile_key(name)))
                || sync
                    .tag
                    .as_ref()
                    .is_some_and(|tag| !tags.insert(tag.text.clone()))
            {
                return Err(invalid());
            }
            let key = sync.title.clone();
            if records
                .insert(key, FactionRecord { sync, chat_id })
                .is_some()
            {
                return Err(invalid());
            }
        }
        let count = r.read_u32_be()? as usize;
        if count > MAX_STATS {
            return Err(invalid());
        }
        let mut preferences = BTreeMap::new();
        for _ in 0..count {
            let name = r.read_pz_string_i16()?;
            let flags = FactionPreferences {
                show_tag: r.read_bool()?,
                faction_pvp: r.read_bool()?,
            };
            if name.is_empty()
                || name.len() > 128
                || profile_key(&name) != name
                || preferences.insert(name, flags).is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Self {
            records,
            invites: Vec::new(),
            preferences,
            next_chat_id,
        })
    }
}

impl WorldState {
    pub(crate) fn factions(&self) -> &Factions {
        &self.factions
    }

    pub(crate) fn apply_faction(
        &mut self,
        actor: &str,
        admin: bool,
        command: FactionMutation,
    ) -> FactionResult<FactionOutcome> {
        let outcome = self.factions.apply(actor, admin, command)?;
        if outcome.persistent() {
            self.mark_dirty();
        }
        Ok(outcome)
    }

    pub(crate) fn write_factions(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.factions.encode(w)
    }

    pub(crate) fn read_factions(&mut self, r: &mut PacketReader<'_>) -> Result<(), ProtocolError> {
        self.factions = Factions::decode(r)?;
        Ok(())
    }

    pub(crate) fn faction_pvp_allowed(
        &self,
        actor: OnlineId,
        target: OnlineId,
        melee: bool,
    ) -> bool {
        match (self.player(actor), self.player(target)) {
            (Some(source), Some(target)) => {
                self.factions
                    .pvp_allowed(&source.username, &target.username, melee)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invite(factions: &mut Factions, user: &str) -> FactionInvitePacket {
        let invite = FactionInvitePacket {
            faction: "Fox".into(),
            host: "alice".into(),
            invited: user.into(),
        };
        factions.invite("alice", false, invite.clone()).unwrap();
        invite
    }

    #[test]
    fn command_boundary_authorizes_and_checkpoints_only_persistent_events() {
        let mut world = WorldState::default();
        let create = FactionCreatePacket {
            title: "Fox".into(),
            username: "alice".into(),
        };
        assert!(
            world
                .apply_faction("bob", false, FactionMutation::Create(create.clone()))
                .is_err()
        );
        assert!(!world.is_dirty());
        assert!(matches!(
            world.apply_faction("alice", false, FactionMutation::Create(create)),
            Ok(FactionOutcome::Created(_))
        ));
        assert!(world.is_dirty());
        world.mark_saved();

        let invitation = FactionInvitePacket {
            faction: "Fox".into(),
            host: "alice".into(),
            invited: "bob".into(),
        };
        assert!(matches!(
            world.apply_faction("alice", false, FactionMutation::Invite(invitation.clone())),
            Ok(FactionOutcome::Invited(_))
        ));
        assert!(!world.is_dirty());
        let reply = FactionAcceptPacket {
            invite: invitation,
            accepted: true,
        };
        assert!(
            world
                .apply_faction("charlie", false, FactionMutation::Respond(reply.clone()))
                .is_err()
        );
        assert!(!world.is_dirty());
        assert!(matches!(
            world.apply_faction("bob", false, FactionMutation::Respond(reply)),
            Ok(FactionOutcome::Responded {
                faction: Some(_),
                ..
            })
        ));
        assert!(world.is_dirty());
    }

    #[test]
    fn membership_authorization_and_faction_pvp() {
        let mut factions = Factions::default();
        factions.create("alice", "Fox").unwrap();
        assert!(factions.create("ALICE", "Three").is_err());
        assert!(factions.create("charlie", "Fox").is_err());
        let request = invite(&mut factions, "bob");
        assert!(factions.respond("charlie", &request, true).is_err());
        factions.respond("bob", &request, false).unwrap();
        assert!(factions.respond("bob", &request, true).is_err());
        let request = invite(&mut factions, "bob");
        factions.respond("bob", &request, true).unwrap();
        assert!(factions.create("bob", "Three").is_err());
        assert!(factions.disband("bob", false, "Fox").is_err());
        assert!(
            factions
                .remove_member("charlie", false, "Fox", "bob")
                .is_err()
        );
        assert!(!factions.pvp_allowed("alice", "bob", true));
        factions
            .set_preferences(
                "bob",
                FactionPreferences {
                    faction_pvp: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(factions.pvp_allowed("alice", "bob", true));
        assert!(!factions.pvp_allowed("alice", "bob", false));
        factions.change_owner("alice", false, "Fox", "bob").unwrap();
        assert_eq!(factions.get("Fox").unwrap().sync.owner, "bob");
        assert!(
            factions
                .remove_member("alice", false, "Fox", "bob")
                .is_err()
        );
        factions
            .remove_member("alice", false, "Fox", "alice")
            .unwrap();
        assert!(factions.for_player("alice").is_none());
        assert!(factions.pvp_allowed("alice", "bob", false));
        factions.disband("bob", false, "Fox").unwrap();
        assert!(factions.for_player("bob").is_none());
    }

    #[test]
    fn tag_uniqueness_and_persistent_tail() {
        let mut factions = Factions::default();
        let created = factions.create("alice", "Fox").unwrap();
        factions.create("charlie", "Owls").unwrap();
        let tag = FactionTag {
            text: "FX".into(),
            abgr: 0xff112233,
        };
        factions
            .change_tag("alice", false, "Fox", tag.clone())
            .unwrap();
        assert!(factions.change_tag("charlie", false, "Owls", tag).is_err());
        let request = invite(&mut factions, "bob");
        factions.respond("bob", &request, true).unwrap();
        factions.rename("alice", false, "Fox", "Foxes").unwrap();
        factions
            .set_preferences(
                "bob",
                FactionPreferences {
                    show_tag: false,
                    faction_pvp: true,
                },
            )
            .unwrap();
        let mut w = PacketWriter::new();
        factions.encode(&mut w).unwrap();
        let bytes = w.finish();
        assert_eq!(&bytes[..4], TAG);
        let mut r = PacketReader::new(&bytes);
        let mut loaded = Factions::decode(&mut r).unwrap();
        r.ensure_eof().unwrap();
        assert_eq!(loaded.for_player("bob").unwrap().sync.title, "Foxes");
        assert_eq!(loaded.for_player("alice").unwrap().chat_id, created.chat_id);
        assert!(loaded.preferences("BOB").faction_pvp);
        assert!(!loaded.preferences("bob").show_tag);
        assert!(loaded.create("someone", "New").unwrap().chat_id > created.chat_id);
        for n in 0..bytes.len() {
            assert!(Factions::decode(&mut PacketReader::new(&bytes[..n])).is_err());
        }
        let mut empty = PacketWriter::new();
        Factions::default().encode(&mut empty).unwrap();
        assert!(empty.is_empty());
    }
}
