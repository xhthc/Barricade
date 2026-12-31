//! Server-owned trade sessions. The offered items stay in their owner's
//! inventory until both seals authorize a single atomic world commit.

use std::time::{Duration, Instant};

use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, InventoryItem,
    RemoveInventoryItemFromContainerPacket, TradeNotice, TradeNoticeAction, TradeRequest,
    TradeRequestAction, TradeState,
};
use barricade_protocol::{GamePacketFrame, ProtocolError};
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, game, game_ordered_ch0};
use crate::session::{PeerSession, SessionManager, SessionState};
use crate::world::{ItemId, WorldState};

const MAX_OFFER_ITEMS: usize = 20;
const TRADE_REACH: f64 = 4.0;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const ACTIVE_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Trader {
    peer: PeerId,
    online: OnlineId,
    generation: u64,
}

impl Trader {
    fn from_session(session: &PeerSession) -> Self {
        Self {
            peer: session.peer_id,
            online: session.online_id,
            generation: session.session_generation,
        }
    }

    fn session(self, sessions: &SessionManager) -> Option<&PeerSession> {
        sessions.get(self.peer).filter(|s| {
            s.state == SessionState::InWorld
                && s.online_id == self.online
                && s.session_generation == self.generation
                && !s.character.dead
                && s.logout_until.is_none()
        })
    }

    fn available(self, sessions: &SessionManager, world: &WorldState) -> bool {
        self.session(sessions).is_some()
            && world
                .player(self.online)
                .is_some_and(|p| p.peer_id == self.peer)
            && world.player_health(self.online).is_some_and(|hp| hp > 0.0)
    }
}

fn equipped(session: &PeerSession, item: ItemId) -> bool {
    session.character.primary_hand == Some(item)
        || session.character.secondary_hand == Some(item)
        || session
            .character
            .worn_items
            .values()
            .any(|(id, _)| *id == item)
        || session.character.hotbar.values().any(|a| a.item == item)
}

#[derive(Debug)]
struct Offer {
    id: ItemId,
    wire: InventoryItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Requested,
    Active,
    Finalising,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Initiator,
    Responder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfferCheck {
    Ownership,
    ExactWire,
}

#[derive(Debug)]
struct Trade {
    // Index 0 initiated the request. Index 1 may accept or reject it.
    parties: [Trader; 2],
    offers: [Vec<Offer>; 2],
    sealed: [bool; 2],
    phase: Phase,
    updated: Instant,
}

impl Trade {
    fn new(a: Trader, b: Trader, now: Instant) -> Self {
        Self {
            parties: [a, b],
            offers: [Vec::new(), Vec::new()],
            sealed: [false, false],
            phase: Phase::Requested,
            updated: now,
        }
    }

    fn side_of(&self, actor: Trader) -> Option<Side> {
        let [initiator, responder] = self.parties;
        if actor == initiator {
            Some(Side::Initiator)
        } else if actor == responder {
            Some(Side::Responder)
        } else {
            None
        }
    }

    fn parties_for(&self, side: Side) -> (Trader, Trader) {
        let [initiator, responder] = self.parties;
        match side {
            Side::Initiator => (initiator, responder),
            Side::Responder => (responder, initiator),
        }
    }

    fn offers_mut(&mut self, side: Side) -> &mut Vec<Offer> {
        let [initiator, responder] = &mut self.offers;
        match side {
            Side::Initiator => initiator,
            Side::Responder => responder,
        }
    }

    fn sealed_mut(&mut self, side: Side) -> &mut bool {
        let [initiator, responder] = &mut self.sealed;
        match side {
            Side::Initiator => initiator,
            Side::Responder => responder,
        }
    }

    fn reachable(&self, sessions: &SessionManager, world: &WorldState) -> bool {
        let [a, b] = self.parties;
        if !a.available(sessions, world) || !b.available(sessions, world) {
            return false;
        }
        let (Some(a), Some(b)) = (world.player(a.online), world.player(b.online)) else {
            return false;
        };
        let dx = f64::from(a.pos.x) - f64::from(b.pos.x);
        let dy = f64::from(a.pos.y) - f64::from(b.pos.y);
        a.pos.z == b.pos.z && dx.hypot(dy) <= TRADE_REACH
    }

    fn expired(&self, now: Instant) -> bool {
        let timeout = match self.phase {
            Phase::Requested => REQUEST_TIMEOUT,
            Phase::Active | Phase::Finalising => ACTIVE_TIMEOUT,
        };
        now.saturating_duration_since(self.updated) >= timeout
    }
}

#[derive(Debug, Default)]
pub(super) struct Trades(Vec<Trade>);

fn notice(
    sender: Trader,
    to: Trader,
    action: TradeNoticeAction,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let packet = TradeNotice {
        sender: sender.online.0,
        destination: to.online.0,
        action,
    };
    out.push(game_ordered_ch0(to.peer, packet.encode()?));
    Ok(())
}

fn notify_pair(
    trade: &Trade,
    state: TradeState,
    sessions: &SessionManager,
    out: &mut Vec<ServerCommand>,
) -> Result<(), ProtocolError> {
    let [a, b] = trade.parties;
    for (sender, to) in [(a, b), (b, a)] {
        if to.session(sessions).is_some() {
            notice(sender, to, TradeNoticeAction::State(state), out)?;
        }
    }
    Ok(())
}

impl ProtocolHandler {
    fn release_trade(&mut self, trade: &Trade, world: &mut WorldState) {
        for offer in trade.offers.iter().flatten() {
            self.reserved_items.remove(&offer.id);
            world.release_trade_item(offer.id);
        }
    }

    fn close_trade(
        &mut self,
        trade: &Trade,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        self.release_trade(trade, world);
        if let Err(error) = notify_pair(trade, TradeState::Closed, sessions, out) {
            debug!(%error, "trade close notification failed");
        }
    }

    fn trade_items_valid(
        &self,
        trade: &Trade,
        sessions: &SessionManager,
        world: &WorldState,
        check: OfferCheck,
    ) -> bool {
        for (party, offers) in trade.parties.into_iter().zip(&trade.offers) {
            let Some(session) = party.session(sessions) else {
                return false;
            };
            for offer in offers {
                if equipped(session, offer.id)
                    || !self.reserved_items.contains(&offer.id)
                    || !world.trade_item_reserved(offer.id)
                    || !world.trade_offer_valid(offer.id, party.online)
                {
                    return false;
                }
                if check == OfferCheck::ExactWire
                    && !world.get_item(offer.id).is_some_and(|record| {
                        self.items
                            .encode_wire_item(record, world)
                            .is_ok_and(|wire| wire.as_ref() == Some(&offer.wire))
                    })
                {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn handle_trade(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let request = TradeRequest::decode(&frame)?;
        if request.sender_slot != 0 {
            return Err(ProtocolError::InvalidField("trade connection slot").into());
        }
        let Some(actor) = sessions.get(peer).map(Trader::from_session) else {
            return Ok(Vec::new());
        };
        if !actor.available(sessions, world) || actor.online.0 == request.destination {
            return Ok(Vec::new());
        }
        if request.action == TradeRequestAction::Request {
            let existing = self.trades.0.iter().find(|t| t.parties.contains(&actor));
            let Some(target) = sessions
                .in_world()
                .find(|s| s.online_id.0 == request.destination)
                .map(Trader::from_session)
            else {
                return Ok(Vec::new());
            };
            let mut out = Vec::new();
            if existing.is_some_and(|t| t.parties.contains(&target)) {
                return Ok(out);
            }
            let trade = Trade::new(actor, target, Instant::now());
            if existing.is_some()
                || self.trades.0.iter().any(|t| t.parties.contains(&target))
                || !trade.reachable(sessions, world)
            {
                notice(target, actor, TradeNoticeAction::Reject, &mut out)?;
            } else {
                notice(actor, target, TradeNoticeAction::Request, &mut out)?;
                self.trades.0.push(trade);
            }
            return Ok(out);
        }

        let Some(mut trade) = self
            .trades
            .0
            .extract_if(.., |t| t.parties.contains(&actor))
            .next()
        else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let Some(side) = trade.side_of(actor) else {
            self.close_trade(&trade, sessions, world, &mut out);
            return Ok(out);
        };
        let (_, other) = trade.parties_for(side);
        if other.online.0 != request.destination {
            self.trades.0.push(trade);
            return Ok(out);
        }
        if trade.expired(Instant::now())
            || !trade.reachable(sessions, world)
            || !self.trade_items_valid(&trade, sessions, world, OfferCheck::Ownership)
        {
            self.close_trade(&trade, sessions, world, &mut out);
            return Ok(out);
        }
        match self.update_trade(&mut trade, side, request.action, sessions, world, &mut out) {
            Ok(true) => {
                trade.updated = Instant::now();
                self.trades.0.push(trade);
            }
            Ok(false) => self.release_trade(&trade, world),
            Err(error) => {
                debug!(%error, "trade rejected");
                self.close_trade(&trade, sessions, world, &mut out);
            }
        }
        Ok(out)
    }

    /// Returns whether the transaction remains live. Any error closes the
    /// transaction and releases every reservation, including both offers.
    fn update_trade(
        &mut self,
        trade: &mut Trade,
        side: Side,
        action: TradeRequestAction,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<bool, ProtocolError> {
        let (actor, other) = trade.parties_for(side);
        if action == TradeRequestAction::State(TradeState::Closed) {
            notify_pair(trade, TradeState::Closed, sessions, out)?;
            return Ok(false);
        }
        if trade.phase == Phase::Requested {
            return match action {
                TradeRequestAction::Accept if side == Side::Responder => {
                    notice(actor, other, TradeNoticeAction::Accept, out)?;
                    trade.phase = Phase::Active;
                    Ok(true)
                }
                TradeRequestAction::Reject if side == Side::Responder => {
                    notice(actor, other, TradeNoticeAction::Reject, out)?;
                    Ok(false)
                }
                _ => Err(ProtocolError::InvalidField("trade not accepted")),
            };
        }
        if trade.phase == Phase::Finalising {
            // Duplicate finalize packets cannot move any items twice. An
            // attempted change or withdrawal before commit cancels the deal.
            return match action {
                TradeRequestAction::State(TradeState::Finalized) => Ok(true),
                _ => Err(ProtocolError::InvalidField("trade already finalising")),
            };
        }
        match action {
            TradeRequestAction::AddItem(raw) => {
                let id = ItemId(raw as u64);
                let session = actor
                    .session(sessions)
                    .ok_or(ProtocolError::InvalidField("trade actor"))?;
                let offers = trade.offers_mut(side);
                if offers.iter().any(|offer| offer.id == id) {
                    return Ok(true);
                }
                if offers.len() >= MAX_OFFER_ITEMS
                    || equipped(session, id)
                    || self.reserved_items.contains(&id)
                    || !world.trade_offer_valid(id, actor.online)
                {
                    return Err(ProtocolError::InvalidField("trade item unavailable"));
                }
                let record = world
                    .get_item(id)
                    .ok_or(ProtocolError::InvalidField("trade item missing"))?;
                let wire = self
                    .items
                    .encode_wire_item(record, world)?
                    .ok_or(ProtocolError::InvalidField("trade item unsupported"))?;
                let blob = wire.to_raw_blob()?;
                if !world.reserve_trade_item(id, actor.online) {
                    return Err(ProtocolError::InvalidField("trade reservation conflict"));
                }
                self.reserved_items.insert(id);
                offers.push(Offer { id, wire });
                notice(actor, other, TradeNoticeAction::AddItem(blob), out)?;
                trade.sealed = [false, false];
                notify_pair(trade, TradeState::Unsealed, sessions, out)?;
            }
            TradeRequestAction::RemoveItem(raw) => {
                let id = ItemId(raw as u64);
                let offers = trade.offers_mut(side);
                let before = offers.len();
                offers.retain(|offer| offer.id != id);
                if offers.len() == before {
                    return Err(ProtocolError::InvalidField("trade offer missing"));
                }
                self.reserved_items.remove(&id);
                world.release_trade_item(id);
                notice(actor, other, TradeNoticeAction::RemoveItem(raw), out)?;
                trade.sealed = [false, false];
                notify_pair(trade, TradeState::Unsealed, sessions, out)?;
            }
            TradeRequestAction::State(TradeState::Sealed) => {
                if !self.trade_items_valid(trade, sessions, world, OfferCheck::ExactWire) {
                    return Err(ProtocolError::InvalidField("trade offer changed"));
                }
                *trade.sealed_mut(side) = true;
                notice(
                    actor,
                    other,
                    TradeNoticeAction::State(TradeState::Sealed),
                    out,
                )?;
            }
            TradeRequestAction::State(TradeState::Unsealed) => {
                *trade.sealed_mut(side) = false;
                notice(
                    actor,
                    other,
                    TradeNoticeAction::State(TradeState::Unsealed),
                    out,
                )?;
            }
            TradeRequestAction::State(TradeState::Finalized) => {
                // Both players have sealed; the stock UI requires only one
                // finalize click. Commit on the next authoritative tick.
                if trade.sealed != [true, true]
                    || trade.offers.iter().all(Vec::is_empty)
                    || !self.trade_items_valid(trade, sessions, world, OfferCheck::ExactWire)
                {
                    return Err(ProtocolError::InvalidField("trade not sealed"));
                }
                trade.phase = Phase::Finalising;
            }
            _ => return Err(ProtocolError::InvalidField("trade phase")),
        }
        Ok(true)
    }

    pub(super) fn disconnect_trade(
        &mut self,
        peer: PeerId,
        sessions: &SessionManager,
        world: &mut WorldState,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();
        let disconnected = self
            .trades
            .0
            .extract_if(.., |trade| trade.parties.iter().any(|p| p.peer == peer))
            .next();
        if let Some(trade) = disconnected {
            self.release_trade(&trade, world);
            let [a, b] = trade.parties;
            let (sender, other) = if a.peer == peer { (a, b) } else { (b, a) };
            if other.session(sessions).is_some()
                && let Err(error) = notice(
                    sender,
                    other,
                    TradeNoticeAction::State(TradeState::Closed),
                    &mut out,
                )
            {
                debug!(%error, "trade disconnect notification failed");
            }
        }
        out
    }

    pub(super) fn poll_trades(
        &mut self,
        now: Instant,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) {
        for trade in std::mem::take(&mut self.trades.0) {
            if trade.expired(now)
                || !trade.reachable(sessions, world)
                || !self.trade_items_valid(&trade, sessions, world, OfferCheck::Ownership)
            {
                self.close_trade(&trade, sessions, world, out);
            } else if trade.phase == Phase::Finalising {
                if let Err(error) = self.commit_trade(&trade, sessions, world, out) {
                    debug!(%error, "atomic trade cancelled");
                    self.close_trade(&trade, sessions, world, out);
                } else {
                    self.release_trade(&trade, world);
                }
            } else {
                self.trades.0.push(trade);
            }
        }
    }

    fn commit_trade(
        &self,
        trade: &Trade,
        sessions: &SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        if trade.sealed != [true, true]
            || !trade.reachable(sessions, world)
            || !self.trade_items_valid(trade, sessions, world, OfferCheck::ExactWire)
        {
            return Err(ProtocolError::InvalidField("trade no longer valid"));
        }
        // Every encoding is validated before moving a single item. The
        // removal and addition each go only to their respective owner.
        let mut packets = Vec::new();
        let [a, b] = trade.parties;
        let [a_offers, b_offers] = &trade.offers;
        for (actor, offers) in [(a, a_offers), (b, b_offers)] {
            if offers.is_empty() {
                continue;
            }
            let frame = RemoveInventoryItemFromContainerPacket {
                container: ContainerId::PlayerInventory(actor.online.0),
                item_ids: offers.iter().map(|offer| offer.wire.item_id).collect(),
            }
            .encode()?;
            packets.push(game(actor.peer, frame));
        }
        for (receiver, offers) in [(b, a_offers), (a, b_offers)] {
            for offer in offers {
                let frame = AddInventoryItemToContainerPacket {
                    container: Some(ContainerId::PlayerInventory(receiver.online.0)),
                    items: vec![offer.wire.clone()],
                }
                .encode()?;
                let record = world
                    .get_item(offer.id)
                    .ok_or(ProtocolError::InvalidField("trade item missing"))?;
                let hydration = self.item_survival_frames(world, receiver.online, record)?;
                if hydration.is_empty() {
                    packets.push(game(receiver.peer, frame));
                } else {
                    packets.push(game_ordered_ch0(receiver.peer, frame));
                    packets.extend(
                        hydration
                            .into_iter()
                            .map(|frame| game_ordered_ch0(receiver.peer, frame)),
                    );
                }
            }
        }
        notify_pair(trade, TradeState::Finalized, sessions, &mut packets)?;
        let a_items: Vec<_> = a_offers.iter().map(|offer| offer.id).collect();
        let b_items: Vec<_> = b_offers.iter().map(|offer| offer.id).collect();
        world
            .commit_trade(a.online, b.online, &a_items, &b_items)
            .map_err(|_| ProtocolError::InvalidField("atomic trade validation"))?;
        out.extend(packets);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::ContainerKey;
    use crate::{chunks::FlatWorldChunkProvider, config::ServerConfig};
    use barricade_core::WorldPos;
    use barricade_protocol::{PacketWriter, WireEnvelope, packet_id};

    const ALICE: PeerId = PeerId(17);
    const BOB: PeerId = PeerId(18);
    const POS: WorldPos = WorldPos {
        x: 100.5,
        y: 100.5,
        z: 0,
    };

    struct Fixture {
        handler: ProtocolHandler,
        sessions: SessionManager,
        world: WorldState,
        a: OnlineId,
        b: OnlineId,
        item_a: ItemId,
        item_b: ItemId,
    }

    impl Fixture {
        fn new() -> Self {
            let mut world = WorldState::default();
            let handler = ProtocolHandler::new(
                &ServerConfig::default(),
                Box::new(FlatWorldChunkProvider),
                POS,
                &mut world,
            )
            .unwrap();
            let mut sessions = SessionManager::new(2).unwrap();
            let mut add = |peer, name: &str| {
                let actor = sessions
                    .admit_peer(
                        peer,
                        ([127, 0, 0, 1], 42).into(),
                        peer.0,
                        1400,
                        world.tick(),
                        crate::tests::test_limiter(),
                    )
                    .unwrap();
                sessions.get_mut(peer).unwrap().state = SessionState::InWorld;
                assert!(world.spawn_player(actor, peer, name.to_owned(), POS));
                actor
            };
            let a = add(ALICE, "alice");
            let b = add(BOB, "bob");
            let item_a = world
                .mint_item("Base.Axe", 72, ContainerKey::PlayerInventory(a))
                .unwrap();
            let item_b = world
                .mint_item("Base.Bandage", 83, ContainerKey::PlayerInventory(b))
                .unwrap();
            Self {
                handler,
                sessions,
                world,
                a,
                b,
                item_a,
                item_b,
            }
        }

        fn send(&mut self, peer: PeerId, action: TradeRequestAction) -> Vec<ServerCommand> {
            let target = if peer == ALICE { self.b } else { self.a };
            let mut writer = PacketWriter::new();
            writer.write_i16_be(0);
            writer.write_i16_be(target.0);
            let id = match action {
                TradeRequestAction::Request => packet_id::REQUEST_TRADING,
                TradeRequestAction::Accept => packet_id::ACCEPT_TRADING,
                TradeRequestAction::Reject => packet_id::REJECT_TRADING,
                TradeRequestAction::AddItem(item) => {
                    writer.write_i32_be(item);
                    packet_id::TRADING_UI_ADD_ITEM
                }
                TradeRequestAction::RemoveItem(item) => {
                    writer.write_i32_be(item);
                    packet_id::TRADING_UI_REMOVE_ITEM
                }
                TradeRequestAction::State(state) => {
                    writer.write_u8(state as u8);
                    packet_id::TRADING_UI_UPDATE_STATE
                }
            };
            self.handler
                .handle_trade(
                    &self.sessions,
                    &mut self.world,
                    peer,
                    GamePacketFrame {
                        id,
                        payload: writer.finish(),
                    },
                )
                .unwrap()
        }

        fn request_and_accept(&mut self) {
            assert_eq!(self.send(ALICE, TradeRequestAction::Request).len(), 1);
            assert_eq!(self.send(BOB, TradeRequestAction::Accept).len(), 1);
        }

        fn offer_both(&mut self) {
            assert_eq!(
                self.send(ALICE, TradeRequestAction::AddItem(self.item_a.0 as i32))
                    .len(),
                3
            );
            assert_eq!(
                self.send(BOB, TradeRequestAction::AddItem(self.item_b.0 as i32))
                    .len(),
                3
            );
            assert!(self.handler.reserved_items.contains(&self.item_a));
            assert!(self.handler.reserved_items.contains(&self.item_b));
        }

        fn seal_both(&mut self) {
            self.send(ALICE, TradeRequestAction::State(TradeState::Sealed));
            self.send(BOB, TradeRequestAction::State(TradeState::Sealed));
        }

        fn poll(&mut self) -> Vec<ServerCommand> {
            let mut out = Vec::new();
            let now = self.handler.started;
            self.handler
                .poll_trades(now, &self.sessions, &mut self.world, &mut out);
            out
        }

        fn assert_original_owners_and_unlocked(&self) {
            assert_eq!(
                self.world.get_item(self.item_a).unwrap().location,
                ContainerKey::PlayerInventory(self.a)
            );
            assert_eq!(
                self.world.get_item(self.item_b).unwrap().location,
                ContainerKey::PlayerInventory(self.b)
            );
            assert!(self.handler.reserved_items.is_empty());
            assert!(self.handler.trades.0.is_empty());
            assert!(!self.world.trade_item_reserved(self.item_a));
            assert!(!self.world.trade_item_reserved(self.item_b));
            self.world.assert_invariants();
        }
    }

    #[test]
    fn both_seals_and_one_finalize_commit_once_with_exact_owner_deltas() {
        let mut f = Fixture::new();
        f.request_and_accept();
        f.offer_both();
        f.seal_both();
        assert!(
            f.send(ALICE, TradeRequestAction::State(TradeState::Finalized))
                .is_empty()
        );
        assert_eq!(
            f.world.get_item(f.item_a).unwrap().location,
            ContainerKey::PlayerInventory(f.a)
        );
        let out = f.poll();
        let mut ids = Vec::new();
        for cmd in out {
            let ServerCommand::Send(packet) = cmd else {
                panic!("unexpected command")
            };
            let WireEnvelope::Game(frame) = WireEnvelope::decode(packet.payload).unwrap() else {
                panic!("unexpected envelope")
            };
            ids.push((packet.peer, frame.id));
        }
        for peer in [ALICE, BOB] {
            assert!(ids.contains(&(peer, packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)));
            assert!(ids.contains(&(peer, packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)));
            assert!(ids.contains(&(peer, packet_id::TRADING_UI_UPDATE_STATE)));
        }
        assert_eq!(
            f.world.get_item(f.item_a).unwrap().location,
            ContainerKey::PlayerInventory(f.b)
        );
        assert_eq!(
            f.world.get_item(f.item_b).unwrap().location,
            ContainerKey::PlayerInventory(f.a)
        );
        assert_eq!(f.world.get_item(f.item_a).unwrap().condition, 72);
        assert!(f.handler.reserved_items.is_empty());
        assert!(f.handler.trades.0.is_empty());
        assert!(!f.world.trade_item_reserved(f.item_a));
        assert!(!f.world.trade_item_reserved(f.item_b));
        assert!(
            f.send(BOB, TradeRequestAction::State(TradeState::Finalized))
                .is_empty()
        );
        assert!(f.poll().is_empty());
        f.world.assert_invariants();
    }

    #[test]
    fn close_or_disconnect_in_finalising_rolls_back_both_reservations() {
        for disconnect in [false, true] {
            let mut f = Fixture::new();
            f.request_and_accept();
            f.offer_both();
            f.seal_both();
            f.send(BOB, TradeRequestAction::State(TradeState::Finalized));
            if disconnect {
                f.sessions.remove_peer(ALICE);
                let out = f.handler.disconnect_trade(ALICE, &f.sessions, &mut f.world);
                assert_eq!(out.len(), 1);
            } else {
                assert_eq!(
                    f.send(ALICE, TradeRequestAction::State(TradeState::Closed))
                        .len(),
                    2
                );
            }
            assert!(f.poll().is_empty());
            f.assert_original_owners_and_unlocked();
        }
    }

    #[test]
    fn mutation_clears_both_seals_and_out_of_reach_releases_both_offers() {
        let mut f = Fixture::new();
        f.request_and_accept();
        f.offer_both();
        f.seal_both();
        f.send(ALICE, TradeRequestAction::RemoveItem(f.item_a.0 as i32));
        assert_eq!(f.handler.trades.0[0].sealed, [false, false]);
        assert!(!f.world.trade_item_reserved(f.item_a));
        f.send(ALICE, TradeRequestAction::AddItem(f.item_a.0 as i32));
        assert!(f.world.update_player_pos(
            f.b,
            WorldPos {
                x: POS.x + 5.0,
                ..POS
            }
        ));
        assert_eq!(f.poll().len(), 2);
        f.assert_original_owners_and_unlocked();
    }

    #[test]
    fn unowned_equipped_and_already_reserved_offers_cannot_commit() {
        let mut f = Fixture::new();
        f.request_and_accept();
        f.send(ALICE, TradeRequestAction::AddItem(f.item_b.0 as i32));
        f.assert_original_owners_and_unlocked();

        f.request_and_accept();
        f.sessions.get_mut(ALICE).unwrap().character.primary_hand = Some(f.item_a);
        f.send(ALICE, TradeRequestAction::AddItem(f.item_a.0 as i32));
        f.assert_original_owners_and_unlocked();
        f.sessions.get_mut(ALICE).unwrap().character.primary_hand = None;

        f.request_and_accept();
        f.handler.reserved_items.insert(f.item_a);
        f.send(ALICE, TradeRequestAction::AddItem(f.item_a.0 as i32));
        assert!(f.handler.reserved_items.remove(&f.item_a));
        f.assert_original_owners_and_unlocked();
    }
}
