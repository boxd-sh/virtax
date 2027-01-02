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

#[cfg(test)]
mod tests {
    use super::*;

    /// In the runtime a bench came up on, a panic of the tests' own code (a
    /// stand-in's) is not the bench's, and one from elsewhere is, by that
    /// runtime's id; in a thread named for one of its nodes, any panic is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_is_a_bench_s_by_its_runtime_outside_the_tests_code_or_by_its_node_s_thread() {
        let at = std::net::Ipv4Addr::new(127, 254, 254, 1);
        let panics = Panics::watch(&[at]);
        let _ = tokio::spawn(async { panic!("a stand-in's own") }).await;
        assert_eq!(
            panics.first(),
            None,
            "a panic of the tests' own code is not the bench's"
        );
        // A panic raised inside the allocator, not at its caller: no code of
        // the tests is where it is.
        let _ = tokio::spawn(async {
            let _: Vec<u8> = Vec::with_capacity(usize::MAX);
        })
        .await;
        let first = panics
            .first()
            .expect("a panic from elsewhere in the bench's runtime is the bench's");
        assert!(first.contains("capacity overflow"), "{first}");

        let other = std::net::Ipv4Addr::new(127, 254, 254, 2);
        let named = Panics::watch(&[other]);
        let _ = std::thread::Builder::new()
            .name(thread_name(other))
            .spawn(|| panic!("a node's own"))
            .expect("a thread")
            .join();
        let said = named
            .first()
            .expect("a panic in a node's thread is the bench's");
        assert!(said.contains("a node's own"), "{said}");
    }
}
