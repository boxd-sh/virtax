//! The session a guest's request is served in, known to the thread that
//! carries it out: a write that waits in the disk (for room in the pool, or
//! for its live layer to take writes) waits no more once its session has
//! ended, and is not written. Its machine's memory is let go then, so the
//! write is never answered, and it stays in flight for a next session.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static ENDED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// While held, what this thread asks of a disk is asked for a session that
/// has ended once `ended` is set.
pub struct Serving {
    before: Option<Arc<AtomicBool>>,
}

impl Serving {
    pub fn begin(ended: Arc<AtomicBool>) -> Self {
        let before = ENDED.with(|now| now.replace(Some(ended)));
        Self { before }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let before = self.before.take();
        ENDED.with(|now| *now.borrow_mut() = before);
    }
}

/// Whether what this thread asks of a disk is asked for a session that has
/// ended.
pub fn ended() -> bool {
    ENDED.with(|now| {
        now.borrow()
            .as_ref()
            .is_some_and(|ended| ended.load(Ordering::Acquire))
    })
}
