//! What a device does with a ring the guest wrote that it cannot follow.

use std::num::Wrapping;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use virtio_queue::{DescriptorChain, Queue, QueueT};
use vm_memory::GuestMemory;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

/// Whether the queue can take requests from the ring the guest wrote: no more
/// of them said to wait than the ring holds. A ring that says more is broken:
/// that is said once, the queue is made not ready, and it takes nothing more
/// until the driver sets the device up again, so that a guest cannot have the
/// vmm spin on it.
pub fn reachable<M: GuestMemory + ?Sized>(queue: &mut Queue, memory: &M) -> bool {
    if !queue.ready() {
        return false;
    }
    let Ok(Wrapping(available)) = queue.avail_idx(memory, Ordering::Acquire) else {
        return true;
    };
    let next = queue.next_avail();
    let waiting = available.wrapping_sub(next);
    let size = queue.size();
    if waiting <= size {
        return true;
    }
    virtax_program::sparingly!(
        error,
        available,
        next,
        waiting,
        size,
        "a queue's ring says more requests wait than it holds; the queue takes nothing more until the device is set up again"
    );
    queue.set_ready(false);
    false
}

/// Stops `queue` as a ring written wrong does: said once, the queue made not
/// ready, nothing more taken from it until the driver sets the device up
/// again. `why` says what of the ring cannot be followed.
pub fn wrong(queue: &mut Queue, why: &str) {
    if !queue.ready() {
        return;
    }
    virtax_program::sparingly!(
        error,
        size = queue.size(),
        why,
        "a queue's ring cannot be followed; the queue takes nothing more until the device is set up again"
    );
    queue.set_ready(false);
}

/// What a device's thread is told to end by: its flag is read between
/// requests, and its event wakes the thread where it waits for a kick.
#[derive(Clone)]
pub struct Stop(Arc<(AtomicBool, EventFd)>);

impl Stop {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self(Arc::new((
            AtomicBool::new(false),
            EventFd::new(EFD_NONBLOCK)?,
        ))))
    }

    /// Tells the thread to end: it takes no request after the one it is in.
    pub fn set(&self) {
        self.0.0.store(true, Ordering::Release);
        let _ = self.0.1.write(1);
    }

    pub fn is_set(&self) -> bool {
        self.0.0.load(Ordering::Acquire)
    }

    /// The event to wait on beside a queue's kick.
    pub fn fd(&self) -> RawFd {
        self.0.1.as_raw_fd()
    }
}

/// One pass of a device's thread over a queue's ring: it takes no request
/// once the device is told to stop, so that a machine that keeps the ring
/// full cannot keep the thread from its stop. A thread that serves several
/// queues takes no more requests of one in a pass than it has places, so
/// that none of them waits behind another kept full; a pass whose budget is
/// spent is gone around again at once.
pub struct Pass<'a> {
    stop: &'a Stop,
    left: Option<u16>,
    spent: bool,
}

impl<'a> Pass<'a> {
    /// A pass of a thread that serves one queue: it ends at its stop or when
    /// the ring is empty.
    pub fn new(stop: &'a Stop) -> Self {
        Self {
            stop,
            left: None,
            spent: false,
        }
    }

    /// A pass of a thread that serves several queues: it also ends once it
    /// took as many requests as `queue` has places.
    pub fn budgeted(stop: &'a Stop, queue: &Queue) -> Self {
        Self {
            stop,
            left: Some(queue.size()),
            spent: false,
        }
    }

    /// The next request of `queue`, if the pass takes one more.
    pub fn next<M>(&mut self, queue: &mut Queue, memory: M) -> Option<DescriptorChain<M>>
    where
        M: Clone + std::ops::Deref,
        M::Target: GuestMemory,
    {
        if self.stop.is_set() {
            return None;
        }
        if self.left == Some(0) {
            self.spent = queue
                .avail_idx(&*memory, Ordering::Acquire)
                .map_or(true, |available| available.0 != queue.next_avail());
            return None;
        }
        let chain = queue.pop_descriptor_chain(memory)?;
        if let Some(left) = &mut self.left {
            *left -= 1;
        }
        Some(chain)
    }

    /// Whether the pass ended on its budget, with requests maybe left: the
    /// thread goes around again without waiting for a kick.
    pub fn spent(&self) -> bool {
        self.spent
    }
}

/// The parts of a request, read up to one past as many as its queue has
/// places: `None` when it links more, a ring written wrong, with nothing past
/// that one read. Parts reached through an indirect table count as any
/// other: a driver links no more parts than its queue has places, whichever
/// way (the virtio rules), so a driver that sets a queue smaller than what it
/// then links, such as a block's queue below its seg_max and two, is refused.
pub fn parts<I: Iterator>(chain: I, size: u16) -> Option<Vec<I::Item>> {
    let parts: Vec<I::Item> = chain.take(usize::from(size) + 1).collect();
    (parts.len() <= usize::from(size)).then_some(parts)
}

/// What a device's reset or removal leaves to end once no lock is held:
/// each thread it told to stop, joined. Ended when dropped, wherever that is:
/// it is dropped where no lock is held.
#[derive(Default)]
#[must_use = "what ends is ended where no lock is held"]
pub struct Ending(Vec<Box<dyn FnOnce() + Send>>);

impl Ending {
    /// Joins `thread` when this ends.
    pub fn join<T: Send + 'static>(&mut self, thread: std::thread::JoinHandle<T>) {
        self.0.push(Box::new(move || {
            let _ = thread.join();
        }));
    }

    /// Runs `then` when this ends, after what was put in before it.
    pub fn then(&mut self, then: impl FnOnce() + Send + 'static) {
        self.0.push(Box::new(then));
    }

    pub fn and(mut self, other: Ending) -> Self {
        self.0.extend(std::mem::take(&mut { other }.0));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Ends everything now.
    pub fn end(self) {
        drop(self);
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        for end in self.0.drain(..) {
            end();
        }
    }
}

#[cfg(test)]
#[path = "ring_tests.rs"]
mod tests;
