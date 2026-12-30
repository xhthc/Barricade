use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use barricade_core::PeerId;
use barricade_raknet::{DisconnectReason, RakNetError, RakNetHandle};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};
use tracing::{debug, warn};

use crate::handler::ServerCommand;
use crate::world::WorldState;

#[path = "direct/movement.rs"]
mod movement;
#[cfg(test)]
#[path = "direct/tests.rs"]
mod tests;
use movement::{MotionKey, motion_key};

const FLUSH_WIDTH: usize = 128;
const FLUSH_BATCH: usize = 32;
const PEER_HIGH_WATER: usize = 1024;
const PEER_BYTES: usize = 8 * 1024 * 1024;
const DENSE_FLUSH: Duration = Duration::from_millis(32);
const HARD_WATER: usize = 8192;
const INPUT_WATER: usize = 2048;
const EVENT_RESERVE: usize = 64;
const BYTE_WATER: usize = 64 * 1024 * 1024;
const WINDOW_RETRY: Duration = Duration::from_millis(2);
const WINDOW_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct DispatchStats {
    /// Accepted by the RakNet command API (not a remote ACK).
    pub accepted: u64,
    pub window_retries: u64,
    pub pressure_disconnects: u64,
    pub failed_commands: u64,
    pub coalesced_movement: u64,
    pub peak_pending: usize,
    pub peak_pending_bytes: usize,
}

struct Queued {
    command: ServerCommand,
    key: Option<MotionKey>,
}

#[derive(Default)]
struct Lane {
    waiting: VecDeque<Queued>,
    closing: bool,
    bytes: usize,
    dense_flush: Option<Instant>,
}

impl Lane {
    fn superseded(&self, key: MotionKey) -> Option<usize> {
        // Never skip an ordered packet, state change, or a discontinuity for this subject.
        // Look only in a bounded tail of unsent, disposable position samples.
        for (index, item) in self.waiting.iter().enumerate().rev().take(128) {
            let previous = item.key?;
            if previous.source == key.source {
                return (previous == key).then_some(index);
            }
        }
        None
    }
}

pub(super) struct Direct {
    sender: RakNetHandle,
    lanes: HashMap<PeerId, Lane>,
    ready: VecDeque<PeerId>,
    busy: HashSet<PeerId>,
    jobs: JoinSet<Flushed>,
    pending: usize,
    bytes: usize,
    stats: DispatchStats,
}

impl Direct {
    pub(super) fn new(sender: RakNetHandle) -> Self {
        Self {
            sender,
            lanes: HashMap::new(),
            ready: VecDeque::new(),
            busy: HashSet::new(),
            jobs: JoinSet::new(),
            pending: 0,
            bytes: 0,
            stats: DispatchStats::default(),
        }
    }

    pub(super) fn accepts_input(&self, event_slots: usize) -> bool {
        // RakNet's single socket loop waits when its event queue fills. Drain near that
        // point even if outbound work is high so it can process ACKs and send commands.
        (self.pending < INPUT_WATER && self.bytes < BYTE_WATER / 2) || event_slots <= EVENT_RESERVE
    }

    pub(super) fn pending(&self) -> usize {
        self.pending
    }

    pub(super) fn into_stats(self) -> DispatchStats {
        self.stats
    }

    pub(super) fn extend(
        &mut self,
        commands: Vec<ServerCommand>,
        motion_world: Option<&WorldState>,
    ) {
        // A map recenter or another packet at the head makes the whole group ineligible.
        // Relays share the same encoded Bytes; validate one sample per broadcast.
        let sample =
            motion_world.and_then(|world| commands.first().and_then(|c| motion_key(c, world)));
        for cmd in commands {
            let key = sample.as_ref().and_then(|sample| sample.for_command(&cmd));
            self.queue(cmd, key);
        }
    }

    fn queue(&mut self, command: ServerCommand, key: Option<MotionKey>) {
        let peer = command_peer(&command);
        let size = command_size(&command);
        let lane = self.lanes.entry(peer).or_default();
        if lane.closing {
            self.stats.failed_commands += 1;
            return;
        }
        let was_empty = lane.waiting.is_empty();
        if let Some(i) = key.and_then(|k| lane.superseded(k))
            && let Some(old) = lane.waiting.remove(i)
        {
            self.pending -= 1;
            let bytes = command_size(&old.command);
            self.bytes -= bytes;
            lane.bytes -= bytes;
            self.stats.coalesced_movement += 1;
        }
        if lane.waiting.len() >= PEER_HIGH_WATER
            || self.pending >= HARD_WATER
            || lane.bytes.saturating_add(size) > PEER_BYTES
            || self.bytes.saturating_add(size) > BYTE_WATER
        {
            // Reserve a disconnect slot. Never silently omit a reliable transition while
            // leaving the peer connected to an inconsistent world.
            warn!(
                peer_id = peer.0,
                queued = self.pending,
                peer_queued = lane.waiting.len(),
                queued_bytes = self.bytes,
                peer_bytes = lane.bytes,
                incoming_bytes = size,
                "outbound queue limit, closing peer"
            );
            self.stats.pressure_disconnects += 1;
            self.stats.failed_commands += (lane.waiting.len() + 1) as u64;
            self.pending -= lane.waiting.len();
            let discarded = lane
                .waiting
                .drain(..)
                .map(|c| command_size(&c.command))
                .sum::<usize>();
            self.bytes -= discarded;
            lane.bytes -= discarded;
            lane.dense_flush = None;
            lane.closing = true;
            lane.waiting.push_back(Queued {
                command: ServerCommand::Disconnect {
                    peer,
                    reason: DisconnectReason::RateLimited,
                },
                key: None,
            });
        } else {
            if key.is_none() {
                lane.dense_flush = None;
            } else if was_empty {
                lane.dense_flush = Some(Instant::now() + DENSE_FLUSH);
            }
            lane.waiting.push_back(Queued { command, key });
            lane.bytes += size;
            self.bytes += size;
        }
        self.pending += 1;
        if was_empty && !self.busy.contains(&peer) {
            self.ready.push_back(peer);
        }
        self.stats.peak_pending = self.stats.peak_pending.max(self.pending);
        self.stats.peak_pending_bytes = self.stats.peak_pending_bytes.max(self.bytes);
    }

    fn start_ready(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next = None;
        for _ in 0..self.ready.len() {
            if self.jobs.len() >= FLUSH_WIDTH {
                break;
            }
            let Some(peer) = self.ready.pop_front() else {
                break;
            };
            let Some(lane) = self.lanes.get_mut(&peer) else {
                continue;
            };
            if let Some(at) = lane.dense_flush.filter(|&at| at > now) {
                next = Some(next.map_or(at, |old: Instant| old.min(at)));
                self.ready.push_back(peer);
                continue;
            }
            lane.dense_flush = None;
            let limit = lane.waiting.len().min(FLUSH_BATCH);
            let batch = lane.waiting.drain(..limit).map(|q| q.command).collect();
            self.busy.insert(peer);
            self.jobs
                .spawn(flush_peer(self.sender.clone(), peer, batch));
        }
        next
    }

    pub(super) async fn progress(&mut self) -> bool {
        let next = self.start_ready();
        if self.jobs.is_empty() {
            wait_until(next).await;
            return true;
        }
        let joined = tokio::select! {
            done = self.jobs.join_next() => done,
            _ = wait_until(next) => return true,
        };
        let Some(Ok(done)) = joined else {
            warn!("outbound flush task stopped");
            return false;
        };
        self.pending -= done.count;
        self.bytes -= done.bytes;
        self.busy.remove(&done.peer);
        if let Some(lane) = self.lanes.get_mut(&done.peer) {
            lane.bytes -= done.bytes;
        }
        self.stats.accepted += done.accepted as u64;
        self.stats.window_retries += done.retries;
        self.stats.failed_commands += (done.count - done.accepted) as u64;
        self.stats.pressure_disconnects += u64::from(done.pressure_disconnect);
        if done.failed {
            if let Some(lane) = self.lanes.remove(&done.peer) {
                self.pending -= lane.waiting.len();
                self.stats.failed_commands += lane.waiting.len() as u64;
                self.bytes -= lane
                    .waiting
                    .iter()
                    .map(|q| command_size(&q.command))
                    .sum::<usize>();
            }
        } else if self
            .lanes
            .get(&done.peer)
            .is_some_and(|lane| !lane.waiting.is_empty())
        {
            self.ready.push_back(done.peer);
        } else {
            self.lanes.remove(&done.peer);
        }
        true
    }
}

async fn wait_until(next: Option<Instant>) {
    match next {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn command_size(command: &ServerCommand) -> usize {
    match command {
        ServerCommand::Send(packet) => packet.payload.len(),
        ServerCommand::Disconnect { .. } => 0,
    }
}

fn command_peer(command: &ServerCommand) -> PeerId {
    match command {
        ServerCommand::Send(packet) => packet.peer,
        ServerCommand::Disconnect { peer, .. } => *peer,
    }
}

struct Flushed {
    peer: PeerId,
    count: usize,
    bytes: usize,
    accepted: usize,
    retries: u64,
    pressure_disconnect: bool,
    failed: bool,
}

async fn flush_peer(sender: RakNetHandle, peer: PeerId, batch: Vec<ServerCommand>) -> Flushed {
    let mut result = Flushed {
        peer,
        count: batch.len(),
        bytes: batch.iter().map(command_size).sum(),
        accepted: 0,
        retries: 0,
        pressure_disconnect: false,
        failed: false,
    };
    for command in batch {
        let outcome = match command {
            ServerCommand::Send(packet) => {
                let deadline = Instant::now() + WINDOW_DEADLINE;
                loop {
                    match sender.send(packet.clone()).await {
                        Err(RakNetError::RateLimited) if Instant::now() < deadline => {
                            result.retries += 1;
                            sleep(WINDOW_RETRY).await;
                        }
                        outcome => break outcome,
                    }
                }
            }
            ServerCommand::Disconnect { reason, .. } => sender.disconnect(peer, reason).await,
        };
        if let Err(error) = outcome {
            result.failed = true;
            result.pressure_disconnect = matches!(error, RakNetError::RateLimited);
            if !matches!(
                error,
                RakNetError::UnknownPeer(_) | RakNetError::ChannelClosed
            ) && let Err(close_error) = sender.disconnect(peer, DisconnectReason::TimedOut).await
            {
                debug!(peer_id = peer.0, %close_error, "failed to close peer after outbound error");
            }
            debug!(peer_id = peer.0, %error, "outbound batch stopped");
            break;
        }
        result.accepted += 1;
    }
    result
}
