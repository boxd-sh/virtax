//! The copies pins keep on this worker's disk, of layers of memory and
//! points' states, across a restart of the storage server.
//!
//! A copy is tied to what it copies by name only: its file is named as the
//! layer of memory, or the point, is. That is enough because a layer of
//! memory, and a point, is named once, with the cluster's counter, which only
//! grows: no other layer or point ever takes the name, so a copy found under
//! it is of that one, written whole before it was renamed into place, and is
//! read back through its own index or checksum before it is served.
//!
//! Pins are kept in memory only, and the worker orders them again on each
//! new conversation. A copy found at start is kept, as fetching a machine's
//! memory again after every restart is what a pin exists to avoid, but only
//! as room that can be freed (`cached`, and the first thing `make_room`
//! lets go of) until a pin claims it. Once the worker's first conversation
//! has ordered its pins (its first pin order, or [`CLAIMED_WITHIN`] after
//! that conversation began, for a worker that pins nothing), what no pin
//! claimed is removed. What a copy in the making left (a crash before its
//! rename) is removed at start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::cluster::{AnyLayer, MemoryLayerName, PointId};
use super::engine::Engine;
use super::store::unescaped;

/// How long after the worker's first conversation began a copy found at
/// start waits to be claimed by a pin, when the worker orders none.
pub(super) const CLAIMED_WITHIN: Duration = Duration::from_secs(60);

/// The copies found at start that no pin has claimed yet, and how far the
/// worker's first conversation is.
#[derive(Debug)]
pub(super) struct Copies {
    unclaimed: Mutex<Vec<(AnyLayer, PathBuf)>>,
    began: Mutex<Option<Instant>>,
    ordered: AtomicBool,
    /// [`CLAIMED_WITHIN`], but for a test.
    claimed_within: Mutex<Duration>,
}

impl Default for Copies {
    fn default() -> Self {
        Self {
            unclaimed: Mutex::default(),
            began: Mutex::default(),
            ordered: AtomicBool::new(false),
            claimed_within: Mutex::new(CLAIMED_WITHIN),
        }
    }
}

impl Copies {
    fn unclaimed(&self) -> std::sync::MutexGuard<'_, Vec<(AnyLayer, PathBuf)>> {
        self.unclaimed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn size(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or(0, |metadata| metadata.blocks().saturating_mul(512))
}

fn remove(path: &Path, what: &str) {
    match std::fs::remove_file(path) {
        Ok(()) => tracing::info!(path = %path.display(), "{what}"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "a pin's copy was not removed")
        }
    }
}

impl Engine {
    pub(super) fn pinned_memory_dir(&self) -> PathBuf {
        self.shared.memory_root.with_file_name("pinned-memory")
    }

    pub(super) fn pinned_states_dir(&self) -> PathBuf {
        self.shared.memory_root.with_file_name("pinned-states")
    }

    /// At start: removes what copies in the making left, and takes every
    /// whole copy as unclaimed.
    pub(super) fn find_copies(&self) {
        let mut found = Vec::new();
        for (directory, memory) in [
            (self.pinned_memory_dir(), true),
            (self.pinned_states_dir(), false),
        ] {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                let Some(file) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if file.starts_with('.') {
                    remove(&path, "what a pin's copy in the making left is removed");
                    continue;
                }
                let copied = unescaped(&file).and_then(|name| match memory {
                    true => MemoryLayerName::try_from(name).ok().map(AnyLayer::Memory),
                    false => Some(AnyLayer::State(PointId::from(name))),
                });
                match copied {
                    Some(layer) => found.push((layer, path)),
                    None => remove(
                        &path,
                        "a file among pins' copies that names nothing is removed",
                    ),
                }
            }
        }
        if !found.is_empty() {
            tracing::info!(
                copies = found.len(),
                "pins' copies are kept from before the start, until the worker's pins claim them"
            );
        }
        *self.copies.unclaimed() = found;
    }

    /// The worker's conversation began: its pins come within it.
    pub fn conversation_began(&self) {
        self.copies
            .began
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(Instant::now);
    }

    /// How long a copy found at start waits to be claimed, for a test.
    #[cfg(feature = "testing")]
    pub fn copies_claimed_within(&self, within: Duration) {
        *self
            .copies
            .claimed_within
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = within;
    }

    /// The worker ordered its pins.
    pub(super) fn pins_ordered(&self) {
        self.copies.ordered.store(true, Ordering::Release);
    }

    /// Removes the copies no pin claimed, once the worker's first
    /// conversation has ordered its pins.
    pub(super) fn sweep_unclaimed(&self) {
        if self.copies.unclaimed().is_empty() {
            return;
        }
        let ordered = self.copies.ordered.load(Ordering::Acquire);
        let within = *self
            .copies
            .claimed_within
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let waited = self
            .copies
            .began
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|began| began.elapsed() >= within);
        if ordered || waited {
            self.free_unclaimed();
        }
    }

    /// Removes every copy found at start that no pin holds now, and takes
    /// those a pin holds as its own; answers the bytes freed.
    pub(super) fn free_unclaimed(&self) -> u64 {
        let found = std::mem::take(&mut *self.copies.unclaimed());
        let mut freed = 0;
        for (layer, path) in found {
            if self.pins.holds(&layer) {
                continue;
            }
            let bytes = size(&path);
            remove(
                &path,
                "a pin's copy from before the start that no pin claimed is removed",
            );
            freed += bytes;
        }
        freed
    }

    /// What the copies no pin has claimed yet take on the disk: room that
    /// can be freed.
    pub(super) fn unclaimed_bytes(&self) -> u64 {
        self.copies
            .unclaimed()
            .iter()
            .filter(|(layer, _)| !self.pins.holds(layer))
            .map(|(_, path)| size(path))
            .sum()
    }
}
