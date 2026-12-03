use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::bail;

use crate::names::MachineId;

/// What a worker whose stop has begun leaves as it is. From the moment the
/// gate is closed the worker ends no vmm and holds no machine still anew; its
/// stop waits, bounded, for the work that holds a machine still to end.
#[derive(Default)]
pub(super) struct Gate {
    inner: Mutex<Inner>,
    released: tokio::sync::Notify,
}

#[derive(Default)]
struct Inner {
    closed: bool,
    still: BTreeMap<MachineId, usize>,
}

/// Held by a machine's work from the moment it holds the machine still to
/// the end of that work (or of the round that held it still).
pub(super) struct Still {
    gate: Arc<Gate>,
    id: MachineId,
    ran_there: bool,
}

impl Gate {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds `id` still for the work that asks, until the answer is dropped;
    /// refused once the stop has begun, so that nothing is held still that
    /// the stop would not wait for.
    pub(super) fn hold(self: &Arc<Self>, id: &MachineId) -> anyhow::Result<Still> {
        let mut inner = self.inner();
        if inner.closed {
            bail!("this worker is stopping: it holds no machine still anew");
        }
        *inner.still.entry(id.clone()).or_default() += 1;
        Ok(Still {
            gate: Arc::clone(self),
            id: id.clone(),
            ran_there: false,
        })
    }

    /// Begins the stop: answers the machines held still at this moment.
    pub(super) fn close(&self) -> Vec<MachineId> {
        let mut inner = self.inner();
        inner.closed = true;
        inner.still.keys().cloned().collect()
    }

    pub(super) fn closed(&self) -> bool {
        self.inner().closed
    }

    /// Refused once the stop has begun: a stopping worker ends no vmm, and
    /// the next worker's inventory decides what becomes of it.
    pub(super) fn may_end(&self) -> anyhow::Result<()> {
        if self.closed() {
            bail!(
                "this worker is stopping: it ends no vmm, and the next worker decides what becomes of it"
            );
        }
        Ok(())
    }

    /// Waits until no machine is held still, or until `until`: whether none is.
    pub(super) async fn released_by(&self, until: tokio::time::Instant) -> bool {
        loop {
            let notified = self.released.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.inner().still.is_empty() {
                return true;
            }
            if tokio::time::timeout_at(until, notified).await.is_err() {
                return self.inner().still.is_empty();
            }
        }
    }
}

impl Still {
    /// The move this work holds the machine still for is agreed and the other
    /// worker said the machine runs there: ending its vmm here is the move's
    /// last step, allowed even once the stop has begun.
    pub(super) fn ran_there(&mut self) {
        self.ran_there = true;
    }

    /// Whether this work may end the machine's vmm here.
    pub(super) fn may_end(&self) -> anyhow::Result<()> {
        if self.ran_there {
            return Ok(());
        }
        self.gate.may_end()
    }
}

impl Drop for Still {
    fn drop(&mut self) {
        let mut inner = self.gate.inner();
        if let Some(count) = inner.still.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                inner.still.remove(&self.id);
            }
        }
        drop(inner);
        self.gate.released.notify_waiters();
    }
}
