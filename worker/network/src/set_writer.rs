//! The one writer of the outside table's set of nets, which no rule of this
//! build names and an earlier build given again does: the worker's look, the
//! write after an apply that adds a net, and the worker's stop each write it
//! through here, one at a time, off the network's lock.

#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{Error, Network, outside};

/// How long the stop waits for a write already running before it kills that
/// write's nft and writes the set itself: with the stop's own write bound
/// ([`outside::SET_WRITTEN_WITHIN`]), the stop is held 5 s at the most.
pub const STOP_WAITS: Duration = Duration::from_secs(2);

/// Where a test holds a write: before its nft runs, or after it, before what
/// it wrote is recorded.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    BeforeNft,
    BeforeRecord,
}

#[cfg(test)]
pub(crate) type Hook = std::sync::Arc<dyn Fn(Stage, &BTreeSet<Ipv4Addr>) + Send + Sync>;

#[derive(Default)]
pub struct OutsideSetWriter {
    /// Held by a write from its read of what is due, through its nft, to its
    /// record of it: two writes never cross, so the set on the host is always
    /// what was recorded last. Never the network's lock, and never taken
    /// under it: no apply and no wake waits for it.
    writing: Mutex<()>,
    /// The pid of the nft a write runs now, for the stop to kill.
    running: Mutex<Option<u32>>,
    /// Set as the stop begins: no write after the stop's own.
    stopped: AtomicBool,
    #[cfg(test)]
    hook: Mutex<Option<Hook>>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OutsideSetWriter {
    /// Writes the set to hold the nets `network`'s last apply named, when it
    /// is due (or `always`): whether it was written. Nothing once the stop has
    /// begun.
    ///
    /// # Errors
    ///
    /// When nft refuses the write, or does not end within its bound.
    pub fn keep(&self, network: &Mutex<Network>, always: bool) -> Result<bool, Error> {
        let _writing = held(&self.writing);
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.write(network, always)
    }

    /// The write of the worker's stop: it waits [`STOP_WAITS`] at most for a
    /// write already running, kills that write's nft if it has not ended by
    /// then, and writes the set as the last apply named it, whatever was
    /// written. No write comes after it. Whether it was written.
    ///
    /// # Errors
    ///
    /// When nft refuses the write, or does not end within its bound.
    pub fn keep_at_the_stop(&self, network: &Mutex<Network>) -> Result<bool, Error> {
        self.stopped.store(true, Ordering::SeqCst);
        let began = Instant::now();
        let writing = loop {
            match self.writing.try_lock() {
                Ok(writing) => break writing,
                Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) if began.elapsed() >= STOP_WAITS => {
                    // Held across the kill, so that the write cannot wait for
                    // its nft (and its pid be given to another) meanwhile.
                    let running = held(&self.running);
                    if let Some(pid) = *running {
                        tracing::warn!(
                            pid,
                            waited_ms = STOP_WAITS.as_millis(),
                            "a write of the outside card's set did not end before the worker's stop: its nft is killed"
                        );
                        // SAFETY: kill takes no memory; the pid is the nft that
                        // write runs, not yet waited for while it is named here.
                        unsafe {
                            libc::kill(i32::try_from(pid).unwrap_or(i32::MAX), libc::SIGKILL)
                        };
                    }
                    drop(running);
                    break held(&self.writing);
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let written = self.write(network, true);
        drop(writing);
        written
    }

    fn write(&self, network: &Mutex<Network>, always: bool) -> Result<bool, Error> {
        let due = {
            let network = held(network);
            match always {
                true => network.outside_set_meant(),
                false => network.outside_set_due(),
            }
        };
        let Some(nets) = due else {
            return Ok(false);
        };
        #[cfg(test)]
        self.hooked(Stage::BeforeNft, &nets);
        outside::keep_set(&nets, outside::SET_WRITTEN_WITHIN, &self.running)?;
        #[cfg(test)]
        self.hooked(Stage::BeforeRecord, &nets);
        held(network).outside_set_kept(nets);
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn hold_at(&self, hook: Hook) {
        *held(&self.hook) = Some(hook);
    }

    #[cfg(test)]
    fn hooked(&self, stage: Stage, nets: &BTreeSet<Ipv4Addr>) {
        let hook = held(&self.hook).clone();
        if let Some(hook) = hook {
            hook(stage, nets);
        }
    }
}
