//! Bound expensive password verification independently of the UDP/physics tick.
use super::password;
use super::records::Verifier;
use barricade_core::PeerId;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

const MAX_WORKERS: usize = 4;
pub(super) const INVALID: &str = "InvalidUsernamePassword";
pub(super) const DENIED: &str = "AccessDenied";

pub(super) enum Proof {
    Guest,
    Existing(Verifier),
    New(Verifier),
    Rejected(&'static str),
}
pub(crate) struct Admission(pub(super) Proof);
pub(crate) enum Attempt {
    Ready(Admission),
    Verify(Work),
}
pub(super) enum Check {
    Verify(Verifier),
    Enroll,
    Reject(&'static str),
}
pub(crate) struct Work {
    pub(super) credential: String,
    pub(super) check: Check,
}
impl Work {
    pub(super) fn run(self) -> Admission {
        let proof = match self.check {
            Check::Verify(expected) => {
                if expected.matches(&self.credential) {
                    Proof::Existing(expected)
                } else {
                    Proof::Rejected(INVALID)
                }
            }
            Check::Enroll => match Verifier::new(&self.credential) {
                Ok(new) => Proof::New(new),
                Err(_) => Proof::Rejected(DENIED),
            },
            Check::Reject(reason) => {
                // Unknown/private accounts take the same KDF path as a wrong password.
                std::hint::black_box(password::hash(&self.credential, &[0; 16]));
                Proof::Rejected(reason)
            }
        };
        Admission(proof)
    }
}

struct Pending {
    peer: PeerId,
    generation: u64,
    name: String,
    result: Receiver<Admission>,
}
pub(crate) struct CompletedLogin {
    pub peer: PeerId,
    pub generation: u64,
    pub name: String,
    pub admission: Admission,
}
#[derive(Default)]
pub(crate) struct LoginJobs {
    jobs: Vec<Pending>,
}
impl LoginJobs {
    pub(crate) fn contains(&self, peer: PeerId, generation: u64) -> bool {
        self.jobs
            .iter()
            .any(|j| j.peer == peer && j.generation == generation)
    }
    pub(crate) fn submit(
        &mut self,
        peer: PeerId,
        generation: u64,
        name: String,
        work: Work,
    ) -> Result<(), &'static str> {
        if self.jobs.len() >= MAX_WORKERS || self.contains(peer, generation) {
            return Err("Server is too busy.");
        }
        let (sender, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("account-auth".into())
            .spawn(move || {
                if sender.try_send(work.run()).is_err() {
                    tracing::debug!("login result receiver closed");
                }
            })
            .map_err(|error| {
                tracing::warn!(kind=?error.kind(),"cannot start account worker");
                DENIED
            })?;
        self.jobs.push(Pending {
            peer,
            generation,
            name,
            result,
        });
        Ok(())
    }
    pub(crate) fn finished(&mut self) -> Vec<CompletedLogin> {
        let mut completed = Vec::new();
        self.jobs.retain_mut(|job| {
            let admission = match job.result.try_recv() {
                Ok(proof) => proof,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    tracing::warn!(
                        peer_id = job.peer.0,
                        "account worker stopped without a result"
                    );
                    Admission(Proof::Rejected(DENIED))
                }
            };
            completed.push(CompletedLogin {
                peer: job.peer,
                generation: job.generation,
                name: std::mem::take(&mut job.name),
                admission,
            });
            false
        });
        completed
    }
}
