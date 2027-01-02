//! For tests: places in the building of a machine where a test has the
//! worker's program end as a kill ends it, with nothing after them run and
//! nothing kept: the thread that reaches an armed place stops there for
//! good, and the test drops the program's runtime without waiting for it.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::names::MachineId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// A start's regions are made and mapped, before the taps and before
    /// the record of what the worker holds is kept.
    RegionsMade,
    /// A coming machine's regions are made and mapped, before they are kept
    /// as left over.
    ArrivalRegionsMade,
}

static ARMED: Mutex<Vec<(Cut, String, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// Arms `cut` for machine `machine`, once: what it answers is set once the
/// work has reached it.
pub fn arm(cut: Cut, machine: &str) -> Arc<AtomicBool> {
    let reached = Arc::new(AtomicBool::new(false));
    ARMED
        .lock()
        .unwrap()
        .push((cut, machine.to_owned(), Arc::clone(&reached)));
    reached
}

/// Stops the work here for good when `cut` is armed for `id`.
pub fn here(cut: Cut, id: &MachineId) {
    let armed = {
        let mut armed = ARMED.lock().unwrap();
        armed
            .iter()
            .position(|(at, machine, _)| *at == cut && *machine == id.0)
            .map(|found| armed.remove(found).2)
    };
    let Some(reached) = armed else {
        return;
    };
    tracing::warn!(%id, ?cut, "the worker's program is cut here, as a kill would end it");
    reached.store(true, Ordering::SeqCst);
    loop {
        std::thread::park();
    }
}
