//! What a power loss leaves of this worker's files, for tests: each file as
//! it was when it was last made safe (synced), and what was never made safe
//! read back as zeros, at the length the file has. A directory's entries
//! (a rename, a create, a removal) are taken to stay as they are: the model
//! is of the data a power loss takes, the harm the kernel's cache does.
//! Only a removal the code says with [`removed`] is taken back by a power
//! loss, until its directory is said synced with [`dir_synced`].
//!
//! The code that makes a file safe says so with [`synced`]; outside tests it
//! does nothing.

/// Says that `path` was made safe as it is now: synced, or renamed into place
/// after it was synced.
#[cfg(not(feature = "testing"))]
pub fn synced(_path: &std::path::Path) {}

/// Whether a sync of `path` is to fail, as a disk's writeback fails: only
/// where a test asks it.
#[cfg(not(feature = "testing"))]
pub fn sync_fails(_path: &std::path::Path) -> bool {
    false
}

/// Waits as a slow disk does before a sync of `path` answers: only where a
/// test asks it.
#[cfg(not(feature = "testing"))]
pub fn sync_waits(_path: &std::path::Path) {}

/// Waits as a thread slow to start does before it begins to write `path`:
/// only where a test asks it.
#[cfg(not(feature = "testing"))]
pub fn start_waits(_path: &std::path::Path) {}

/// Says that `path` was removed, its directory not synced since: a power
/// loss puts it back as it was last made safe.
#[cfg(not(feature = "testing"))]
pub fn removed(_path: &std::path::Path) {}

/// Says that directory `dir` was synced: the removals in it are for good.
#[cfg(not(feature = "testing"))]
pub fn dir_synced(_dir: &std::path::Path) {}

/// Says that directory `dir` is about to be removed with all it holds, its
/// parent not synced after: a power loss puts it back with each file as it
/// was last made safe.
#[cfg(not(feature = "testing"))]
pub fn dir_removed(_dir: &std::path::Path) {}

/// Whether the write of a layer's record at `path` is to fail: only where a
/// test asks it.
#[cfg(not(feature = "testing"))]
pub fn record_fails(_path: &std::path::Path) -> bool {
    false
}

/// Waits as a slow disk does before the sync of a copy's segment `path`
/// answers: only where a test asks it.
#[cfg(not(feature = "testing"))]
pub fn copy_waits(_path: &std::path::Path) {}

/// A sync of the file at `path` begins: what a sync makes safe is what the
/// file held then, not what was written while it ran.
#[cfg(not(feature = "testing"))]
pub fn sync_begins(_path: &std::path::Path) {}

#[cfg(feature = "testing")]
pub use model::{
    PowerLoss, copy_syncs, copy_waits, dir_removed, dir_synced, fail_records, fail_syncs,
    record_fails, removed, slow_copies, slow_starts, slow_syncs, start_waits, sync_begins,
    sync_fails, sync_waits, synced, watch,
};

#[cfg(feature = "testing")]
mod model {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    #[derive(Default)]
    struct Watched {
        roots: Vec<PathBuf>,
        safe: HashMap<PathBuf, Vec<u8>>,
        /// Where syncs fail, for now.
        failing: Vec<PathBuf>,
        /// Where syncs take this long before they answer, for now.
        slow: Vec<(PathBuf, std::time::Duration)>,
        /// Where a copy's segment's sync answers only after this long.
        slow_copies: Vec<(PathBuf, std::time::Duration)>,
        /// The syncs of copies' segments begun, by the segment's path.
        copy_syncs: Vec<PathBuf>,
        /// Where a write begins only after this long, for now.
        slow_starts: Vec<(PathBuf, std::time::Duration)>,
        /// Files a sync of failed: as the kernel marks the pages of a failed
        /// writeback clean, a later sync answers well and makes nothing of
        /// them safe, so none of the file is counted safe again.
        failed: std::collections::HashSet<PathBuf>,
        /// Files removed whose removal is not safe yet, with what each was
        /// last made safe as, and the directory whose sync makes it safe: a
        /// power loss puts them back.
        unlinked: HashMap<PathBuf, (Vec<u8>, PathBuf)>,
        /// Where the writes of layers' records fail, for now.
        failing_records: Vec<PathBuf>,
        /// What each file held when the sync of it now under way began:
        /// what that sync makes safe, whatever is written while it runs.
        begun: HashMap<PathBuf, Vec<u8>>,
    }

    static WATCHED: Mutex<Option<Watched>> = Mutex::new(None);

    fn watched() -> MutexGuard<'static, Option<Watched>> {
        WATCHED.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes, from now on, what each file under `root` holds whenever it is
    /// made safe.
    pub fn watch(root: &Path) {
        watched()
            .get_or_insert_with(Watched::default)
            .roots
            .push(root.to_path_buf());
    }

    /// Syncs of files under `root` fail from now on, or no more.
    pub fn fail_syncs(root: &Path, failing: bool) {
        let mut watched = watched();
        let watched = watched.get_or_insert_with(Watched::default);
        watched.failing.retain(|under| under != root);
        if failing {
            watched.failing.push(root.to_path_buf());
        }
    }

    /// Syncs of files under `root` take `slow` before they answer from now
    /// on, or no time with zero.
    pub fn slow_syncs(root: &Path, slow: std::time::Duration) {
        let mut watched = watched();
        let watched = watched.get_or_insert_with(Watched::default);
        watched.slow.retain(|(under, _)| under != root);
        if !slow.is_zero() {
            watched.slow.push((root.to_path_buf(), slow));
        }
    }

    /// Writes of files under `root` begin only after `slow` from now on, or
    /// at once with zero.
    pub fn slow_starts(root: &Path, slow: std::time::Duration) {
        let mut watched = watched();
        let watched = watched.get_or_insert_with(Watched::default);
        watched.slow_starts.retain(|(under, _)| under != root);
        if !slow.is_zero() {
            watched.slow_starts.push((root.to_path_buf(), slow));
        }
    }

    /// Syncs of copies' segments under `root` take `slow` from now on, or
    /// no time with zero.
    pub fn slow_copies(root: &Path, slow: std::time::Duration) {
        let mut watched = watched();
        let watched = watched.get_or_insert_with(Watched::default);
        watched.slow_copies.retain(|(under, _)| under != root);
        if !slow.is_zero() {
            watched.slow_copies.push((root.to_path_buf(), slow));
        }
    }

    /// How many syncs of copies' segments under `root` have begun.
    pub fn copy_syncs(root: &Path) -> usize {
        watched().as_ref().map_or(0, |watched| {
            watched
                .copy_syncs
                .iter()
                .filter(|path| path.starts_with(root))
                .count()
        })
    }

    pub fn copy_waits(path: &Path) {
        if let Some(watched) = watched().as_mut()
            && watched.roots.iter().any(|root| path.starts_with(root))
        {
            watched.copy_syncs.push(path.to_path_buf());
        }
        let slow = watched().as_ref().and_then(|watched| {
            watched
                .slow_copies
                .iter()
                .find(|(root, _)| path.starts_with(root))
                .map(|(_, slow)| *slow)
        });
        if let Some(slow) = slow {
            std::thread::sleep(slow);
        }
    }

    pub fn start_waits(path: &Path) {
        let slow = watched().as_ref().and_then(|watched| {
            watched
                .slow_starts
                .iter()
                .find(|(root, _)| path.starts_with(root))
                .map(|(_, slow)| *slow)
        });
        if let Some(slow) = slow {
            std::thread::sleep(slow);
        }
    }

    pub fn sync_waits(path: &Path) {
        let slow = watched().as_ref().and_then(|watched| {
            watched
                .slow
                .iter()
                .find(|(root, _)| path.starts_with(root))
                .map(|(_, slow)| *slow)
        });
        if let Some(slow) = slow {
            std::thread::sleep(slow);
        }
    }

    pub fn sync_fails(path: &Path) -> bool {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return false;
        };
        if !watched.failing.iter().any(|root| path.starts_with(root)) {
            return false;
        }
        watched.failed.insert(path.to_path_buf());
        true
    }

    /// The writes of layers' records under `root` fail from now on, or no
    /// more.
    pub fn fail_records(root: &Path, failing: bool) {
        let mut watched = watched();
        let watched = watched.get_or_insert_with(Watched::default);
        watched.failing_records.retain(|at| at != root);
        if failing {
            watched.failing_records.push(root.to_path_buf());
        }
    }

    pub fn record_fails(path: &Path) -> bool {
        watched().as_ref().is_some_and(|watched| {
            watched
                .failing_records
                .iter()
                .any(|root| path.starts_with(root))
        })
    }

    pub fn removed(path: &Path) {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return;
        };
        if !watched.roots.iter().any(|root| path.starts_with(root)) {
            return;
        }
        // Its bytes as last made safe, or none: its entry may be safe where
        // its bytes never were (a dir's sync after its making).
        let bytes = watched.safe.remove(path).unwrap_or_default();
        if let Some(dir) = path.parent() {
            watched
                .unlinked
                .insert(path.to_path_buf(), (bytes, dir.to_path_buf()));
        }
    }

    pub fn dir_removed(dir: &Path) {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return;
        };
        let Some(parent) = dir.parent() else {
            return;
        };
        if !watched.roots.iter().any(|root| dir.starts_with(root)) {
            return;
        }
        // Every file it holds now (said before it goes), as last made safe
        // or with no bytes.
        let held: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        for path in held {
            let bytes = watched.safe.remove(&path).unwrap_or_default();
            watched.unlinked.insert(path, (bytes, parent.to_path_buf()));
        }
        // A file removed in it before, its removal not safe, now goes or
        // stays with the directory.
        for (path, (_, by)) in watched.unlinked.iter_mut() {
            if path.starts_with(dir) {
                *by = parent.to_path_buf();
            }
        }
    }

    pub fn dir_synced(dir: &Path) {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return;
        };
        watched.unlinked.retain(|_, (_, by)| by != dir);
    }

    pub fn synced(path: &Path) {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return;
        };
        if !watched.roots.iter().any(|root| path.starts_with(root)) || watched.failed.contains(path)
        {
            return;
        }
        let bytes = match watched.begun.remove(path) {
            Some(bytes) => Some(bytes),
            None => std::fs::read(path).ok(),
        };
        if let Some(bytes) = bytes {
            watched.safe.insert(path.to_path_buf(), bytes);
        }
    }

    /// A sync of `path` begins: what it makes safe once it answers is what
    /// the file holds now, as a disk's flush covers only what was written
    /// before it.
    pub fn sync_begins(path: &Path) {
        let mut watched = watched();
        let Some(watched) = watched.as_mut() else {
            return;
        };
        if !watched.roots.iter().any(|root| path.starts_with(root)) {
            return;
        }
        if let Ok(bytes) = std::fs::read(path) {
            watched.begun.insert(path.to_path_buf(), bytes);
        }
    }

    /// A power loss of the host whose disk holds `root`, at the moment it is
    /// cut: what each file under it was last made safe as.
    pub struct PowerLoss {
        root: PathBuf,
        safe: HashMap<PathBuf, Vec<u8>>,
        unlinked: HashMap<PathBuf, (Vec<u8>, PathBuf)>,
    }

    impl PowerLoss {
        /// The power goes now: nothing made safe under `root` after this
        /// counts.
        pub fn cut(root: &Path) -> Self {
            let mut watched = watched();
            let watched = watched.get_or_insert_with(Watched::default);
            watched.roots.retain(|watching| watching != root);
            let safe = watched
                .safe
                .iter()
                .filter(|(path, _)| path.starts_with(root))
                .map(|(path, bytes)| (path.clone(), bytes.clone()))
                .collect();
            watched.safe.retain(|path, _| !path.starts_with(root));
            let unlinked = watched
                .unlinked
                .iter()
                .filter(|(path, _)| path.starts_with(root))
                .map(|(path, bytes)| (path.clone(), bytes.clone()))
                .collect();
            watched.unlinked.retain(|path, _| !path.starts_with(root));
            Self {
                root: root.to_path_buf(),
                safe,
                unlinked,
            }
        }

        /// Puts every file under the root back to what it was last made safe
        /// as, what was never made safe zeros, as the host finds its disk
        /// when it comes back. Answers how many files lost what they held.
        pub fn come_back(mut self) -> std::io::Result<usize> {
            let mut lost = 0;
            // A removal not made safe did not happen: the file is back as it
            // was last made safe (and kept so by the walk below), its
            // directory with it if that went too.
            for (path, (bytes, _)) in std::mem::take(&mut self.unlinked) {
                if !path.exists() {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    std::fs::write(&path, &bytes)?;
                    lost += 1;
                }
                self.safe.insert(path, bytes);
            }
            let mut dirs = vec![self.root.clone()];
            while let Some(dir) = dirs.pop() {
                for entry in std::fs::read_dir(&dir)? {
                    let entry = entry?;
                    let path = entry.path();
                    let kind = entry.file_type()?;
                    if kind.is_dir() {
                        dirs.push(path);
                        continue;
                    }
                    if !kind.is_file() {
                        continue;
                    }
                    let now = std::fs::read(&path)?;
                    let back = match self.safe.get(&path) {
                        Some(safe) => safe.clone(),
                        None => vec![0; now.len()],
                    };
                    if back != now {
                        lost += 1;
                        std::fs::write(&path, &back)?;
                    }
                }
            }
            Ok(lost)
        }
    }
}
