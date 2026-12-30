use std::collections::VecDeque;

use barricade_raknet::RakNetHandle;
use tokio::sync::mpsc;

use super::direct::{Direct, DispatchStats};
use crate::handler::ServerCommand;
use crate::world::WorldState;

/// Output for a server engine: pass a live RakNet handle or a channel for recording commands.
pub struct Outlet(Backend);

enum Backend {
    Channel {
        sender: mpsc::Sender<ServerCommand>,
        waiting: VecDeque<ServerCommand>,
    },
    Direct(Box<Direct>),
}

impl From<mpsc::Sender<ServerCommand>> for Outlet {
    fn from(sender: mpsc::Sender<ServerCommand>) -> Self {
        Self(Backend::Channel {
            sender,
            waiting: VecDeque::new(),
        })
    }
}

impl From<RakNetHandle> for Outlet {
    fn from(handle: RakNetHandle) -> Self {
        Self(Backend::Direct(Box::new(Direct::new(handle))))
    }
}

impl Outlet {
    pub(crate) fn accepts_input(&self, event_slots: usize) -> bool {
        match &self.0 {
            Backend::Channel { waiting, .. } => waiting.is_empty(),
            Backend::Direct(direct) => direct.accepts_input(event_slots),
        }
    }

    pub(crate) fn pending(&self) -> usize {
        match &self.0 {
            Backend::Channel { waiting, .. } => waiting.len(),
            Backend::Direct(direct) => direct.pending(),
        }
    }

    pub(crate) fn extend(
        &mut self,
        commands: Vec<ServerCommand>,
        motion_world: Option<&WorldState>,
    ) {
        match &mut self.0 {
            Backend::Channel { waiting, .. } => waiting.extend(commands),
            Backend::Direct(direct) => direct.extend(commands, motion_world),
        }
    }

    pub(crate) async fn progress(&mut self) -> bool {
        match &mut self.0 {
            Backend::Channel { sender, waiting } => {
                if waiting.is_empty() {
                    sender.closed().await;
                    return false;
                }
                let Ok(permit) = sender.reserve().await else {
                    return false;
                };
                if let Some(command) = waiting.pop_front() {
                    permit.send(command);
                }
                true
            }
            Backend::Direct(direct) => direct.progress().await,
        }
    }

    pub(crate) fn into_stats(self) -> DispatchStats {
        match self.0 {
            Backend::Direct(direct) => direct.into_stats(),
            Backend::Channel { .. } => DispatchStats::default(),
        }
    }
}
