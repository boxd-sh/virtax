//! A panic anywhere in a bench's own runtime (a worker's task, a storage
//! server's, the control node's) fails the bench at once with its words,
//! never behind a wait's patience and the poisoned locks it leaves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

type Slot = Arc<Mutex<Option<String>>>;

/// Where a panic is a bench's: in the runtime its test runs on, or in a
/// thread of a runtime it made for its control node or a worker, named for
/// that node's address ([`thread_name`]), which no other bench has. The tests
/// of the package run side by side in one process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Whose {
    Runtime(tokio::runtime::Id),
    Thread(String),
}

/// The benches up now, by where their panics are.
fn watched() -> &'static Mutex<HashMap<Whose, Slot>> {
    static WATCHED: OnceLock<Mutex<HashMap<Whose, Slot>>> = OnceLock::new();
    WATCHED.get_or_init(Mutex::default)
}

/// The name of the threads of a runtime a bench makes for the node at `at`.
pub(super) fn thread_name(at: std::net::Ipv4Addr) -> String {
    format!("virtax-bench-{at}")
}

/// Installs, once for the process, a hook that keeps the first panic of each
/// watched runtime and hands every panic on to the hook there was before.
fn hooked() {
    static HOOKED: std::sync::Once = std::sync::Once::new();
    HOOKED.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current()
                .name()
                .map(|name| Whose::Thread(name.to_owned()));
            // In the test's own runtime the bench's stand-ins run too (the
            // guest's writer asserts what it waits for, and a test may mean
            // that to fail): there, only a panic of the product's own code is
            // the bench's. A thread named for a node is that node's alone.
            let a_test_s = info
                .location()
                .is_some_and(|at| at.file().contains("/work/tests/"));
            let runtime = tokio::runtime::Handle::try_current()
                .ok()
                .filter(|_| !a_test_s)
                .map(|handle| Whose::Runtime(handle.id()));
            let slot = {
                let watched = watched().lock().unwrap_or_else(PoisonError::into_inner);
                [thread, runtime]
                    .into_iter()
                    .flatten()
                    .find_map(|whose| watched.get(&whose).cloned())
            };
            if let Some(slot) = slot {
                let mut first = slot.lock().unwrap_or_else(PoisonError::into_inner);
                if first.is_none() {
                    let at = std::thread::current()
                        .name()
                        .unwrap_or("a thread")
                        .to_owned();
                    *first = Some(format!("{info} (in {at})"));
                }
            }
            before(info);
        }));
    });
}

/// The first panic in the runtime a bench came up on, from then on.
pub(super) struct Panics {
    whose: Vec<Whose>,
    first: Slot,
}

impl Panics {
    /// Watches the runtime this is called on, and the threads named for the
    /// nodes at `ats`.
    pub(super) fn watch(ats: &[std::net::Ipv4Addr]) -> Self {
        hooked();
        let whose: Vec<Whose> =
            std::iter::once(Whose::Runtime(tokio::runtime::Handle::current().id()))
                .chain(ats.iter().map(|at| Whose::Thread(thread_name(*at))))
                .collect();
        let first = Slot::default();
        let mut watched = watched().lock().unwrap_or_else(PoisonError::into_inner);
        for whose in &whose {
            watched.insert(whose.clone(), Arc::clone(&first));
        }
        drop(watched);
        Self { whose, first }
    }

    /// The first panic in it so far.
    pub(super) fn first(&self) -> Option<String> {
        self.first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits for a panic in it: its words.
    pub(super) async fn any(&self) -> String {
        loop {
            if let Some(first) = self.first() {
                return first;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Panics {
    fn drop(&mut self) {
        watched()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|whose, _| !self.whose.contains(whose));
    }
}
