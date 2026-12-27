//! The assets machines were shown, as files this worker's vmms keep in their
//! cache (`seen/<name>.assets`): one is made at every start over the guest's
//! directories that changed, at every file a machine gains, and at every
//! fetch from a peer or the pool. Nothing else removes them. Each is kept
//! while a vmm here maps it, while it is the guest's directories' own, and
//! while it was used lately; past [`BUDGET`] the rest go, the longest unused
//! first. A state whose assets went is carried on over its point's copy in
//! the pool, which the worker brings when its vmm says it has them not.

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use virtax_vmm::assets::seen::SEEN;

/// How much of the worker's disk the assets seen here may take, by their
/// blocks, beyond those kept whatever their size.
pub const BUDGET: u64 = 2 << 30;

/// How long a file used is kept whatever the budget: what a vmm made or was
/// handed a moment ago may not be mapped yet.
pub const LATELY: Duration = Duration::from_secs(600);

/// How much of the cache's disk must stay free: below it, the assets seen
/// here go past the budget too, the longest unused first, so that a vmm can
/// still make the assets a start needs.
pub const LOW: u64 = 2 << 30;

/// Where the vmms of a build before kept their assets: tmpfs, memory.
pub const BEFORE: &str = "/run/virtax/assets";

const SUFFIX: &str = ".assets";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

/// The assets files in `cache`.
fn seen_in(cache: &Path) -> Vec<Seen> {
    let Ok(entries) = std::fs::read_dir(cache.join(SEEN)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name.strip_suffix(SUFFIX).is_some_and(|stem| {
                    !stem.is_empty() && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            })
        })
        .filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let used = [metadata.accessed(), metadata.modified()]
                .into_iter()
                .filter_map(Result::ok)
                .max()?;
            Some(Seen {
                path: entry.path(),
                bytes: metadata.blocks().saturating_mul(512),
                used,
            })
        })
        .collect()
}

/// The files under `directory` some process here maps, as /proc says.
pub fn mapped_under(directory: &Path) -> BTreeSet<PathBuf> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return BTreeSet::new();
    };
    let mut mapped = BTreeSet::new();
    for process in processes.filter_map(Result::ok) {
        if !process
            .file_name()
            .to_str()
            .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()))
        {
            continue;
        }
        let Ok(maps) = std::fs::read_to_string(process.path().join("maps")) else {
            continue;
        };
        for line in maps.lines() {
            let Some(at) = line.find('/') else {
                continue;
            };
            let path = Path::new(line[at..].trim_end_matches(" (deleted)"));
            if path.starts_with(directory) {
                mapped.insert(path.to_path_buf());
            }
        }
    }
    mapped
}

/// What a sweep of the assets seen here came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Swept {
    pub removed: Vec<PathBuf>,
    /// The bytes the files left take.
    pub left: u64,
}

/// The bytes free for an unprivileged writer on the filesystem of `path`.
pub fn free_at(path: &Path) -> Option<u64> {
    let path =
        std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())).ok()?;
    // SAFETY: a zeroed statvfs is a valid value for the call to fill.
    let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and outlives the call, which fills `found`.
    if unsafe { libc::statvfs(path.as_ptr(), &raw mut found) } != 0 {
        return None;
    }
    Some(found.f_bavail.saturating_mul(found.f_frsize))
}

/// Removes the assets seen in `cache` past `budget`, and further while
/// `free` says the disk has less than [`LOW`] free, the longest unused
/// first, but none of `kept` (mapped by a vmm, or the guest directories'
/// own) and none used since `now - LATELY`; and with each file removed the
/// pointers to it from the digests of directories that made it. Then the
/// digests kept under looks whose pointer is gone.
pub fn sweep(
    cache: &Path,
    kept: &BTreeSet<PathBuf>,
    budget: u64,
    now: SystemTime,
    free: &dyn Fn() -> Option<u64>,
) -> Swept {
    let short = || free().is_some_and(|free| free < LOW);
    let mut all = seen_in(cache);
    let mut left: u64 = all.iter().map(|seen| seen.bytes).sum();
    let lately = now.checked_sub(LATELY).unwrap_or(SystemTime::UNIX_EPOCH);
    all.retain(|seen| !kept.contains(&seen.path) && seen.used < lately);
    all.sort_by_key(|seen| seen.used);
    let mut removed = Vec::new();
    for seen in all {
        if left <= budget && !short() {
            break;
        }
        match std::fs::remove_file(&seen.path) {
            Ok(()) => {
                left = left.saturating_sub(seen.bytes);
                removed.push(seen.path);
            }
            Err(error) => {
                tracing::warn!(file = %seen.path.display(), %error, "assets seen here past the budget are not removed");
            }
        }
    }
    if !removed.is_empty() {
        forget_pointers(cache, &removed);
    }
    forget_looks(cache, lately);
    if let Some(free) = free().filter(|free| *free < LOW) {
        tracing::warn!(free, low = LOW, cache = %cache.display(), "the worker's disk is short of room for the assets seen here, with none left to remove that is not in use: a start whose assets must be made may fail for want of room");
    }
    Swept { removed, left }
}

/// Removes the digests kept under looks (`looked/<key>`) in `cache` whose
/// `<digest>.seen` pointer is gone, and that were written before `lately`:
/// a look kept a moment ago may wait for its pointer to be written.
fn forget_looks(cache: &Path, lately: SystemTime) {
    let directory = cache.join(virtax_vmm::assets::look::LOOKED);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let old = entry
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok())
            .is_some_and(|modified| modified < lately);
        if !old {
            continue;
        }
        let pointed = std::fs::read_to_string(&path)
            .ok()
            .is_some_and(|digest| cache.join(format!("{}.seen", digest.trim())).is_file());
        if !pointed {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Removes the pointers (`<digest>.seen`) in `cache` that name one of the
/// files `removed`: the directories they were made of are shown again by
/// making their assets again, as if never made.
fn forget_pointers(cache: &Path, removed: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "seen") || !path.is_file() {
            continue;
        }
        let Some(named) = std::fs::read_to_string(&path)
            .ok()
            .map(|name| cache.join(SEEN).join(format!("{}{SUFFIX}", name.trim())))
        else {
            continue;
        };
        if removed.contains(&named) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Brings the assets a build before kept in `before` into `cache`: those a
/// process here maps, as an older vmm that runs on does, and then the most
/// lately used while they fit in `budget`, each copied whole under its own
/// name (one there already is left as it is). Every file in `before` that no
/// process maps is removed after; the mapped are left for a later call, and
/// the directory goes once nothing is left of it. Says how many were copied.
pub fn carry_over(before: &Path, cache: &Path, mapped: &BTreeSet<PathBuf>, budget: u64) -> usize {
    if before == cache {
        return 0;
    }
    let mut all = seen_in(before);
    all.sort_by_key(|seen| (!mapped.contains(&seen.path), std::cmp::Reverse(seen.used)));
    let into = cache.join(SEEN);
    let (mut copied, mut taken) = (0, 0u64);
    for seen in all {
        let Some(name) = seen.path.file_name() else {
            continue;
        };
        let target = into.join(name);
        let wanted = mapped.contains(&seen.path) || taken.saturating_add(seen.bytes) <= budget;
        if wanted && !target.exists() {
            let making = into.join(format!(".{}.carried", name.to_string_lossy()));
            let done = std::fs::create_dir_all(&into)
                .and_then(|()| std::fs::copy(&seen.path, &making))
                .and_then(|_| std::fs::rename(&making, &target));
            match done {
                Ok(()) => copied += 1,
                Err(error) => {
                    let _ = std::fs::remove_file(&making);
                    tracing::warn!(file = %seen.path.display(), %error, "assets a build before kept in memory are not carried to the worker's disk: they are left where they are");
                    continue;
                }
            }
        }
        if wanted {
            taken = taken.saturating_add(seen.bytes);
        }
        if !mapped.contains(&seen.path) {
            let _ = std::fs::remove_file(&seen.path);
        }
    }
    if seen_in(before).is_empty() {
        let _ = std::fs::remove_dir_all(before);
    }
    copied
}

/// How often the assets seen here are swept.
const EVERY: Duration = Duration::from_secs(600);

/// How long a vmm is given to say what assets its machine sees.
const ASKING: Duration = Duration::from_secs(2);

/// The files the vmms listening in `vmms` say their machines see now. Every
/// vmm is asked, of this build or one before: a vmm before this build names
/// the file its gained assets were kept in without mapping it, and a file a
/// vmm names is one a capture, a hibernation or a move of its machine reads.
/// A vmm that does not answer in time, or has no machine, names nothing.
pub async fn named_by_vmms(vmms: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(vmms) else {
        return BTreeSet::new();
    };
    let mut named = BTreeSet::new();
    for entry in entries.filter_map(Result::ok) {
        let socket = entry.path();
        if socket
            .extension()
            .is_none_or(|extension| extension != "sock")
        {
            continue;
        }
        let mut orders = crate::vmm::orders(&socket);
        let asked = tokio::time::timeout(ASKING, orders.seen(virtax_vmm::SeenRequest {})).await;
        if let Ok(Ok(seen)) = asked {
            let file = seen.into_inner().file;
            if !file.is_empty() {
                named.insert(PathBuf::from(file));
            }
        }
    }
    named
}

/// One pass over the assets seen in `cache`: what a build before kept in
/// [`BEFORE`] is carried over, then the cache is swept, keeping what a
/// process here maps, what a vmm `named`, and the assets of the guest's
/// directories `guest` (made there if they are not yet).
pub fn pass(
    cache: &Path,
    guest: Option<&Path>,
    named: &BTreeSet<PathBuf>,
    budget: u64,
    free: &dyn Fn() -> Option<u64>,
) -> Swept {
    let before = Path::new(BEFORE);
    let mut mapped_before = mapped_under(&before.join(SEEN));
    mapped_before.extend(
        named
            .iter()
            .filter(|file| file.starts_with(before))
            .cloned(),
    );
    let carried = carry_over(before, cache, &mapped_before, budget);
    if carried > 0 {
        tracing::info!(carried, from = %before.display(), to = %cache.display(), "assets a build before kept in memory are carried to the worker's disk");
    }
    let mut kept = mapped_under(&cache.join(SEEN));
    kept.extend(named.iter().cloned());
    if let Some(guest) = guest {
        let own = virtax_vmm::assets::Assets {
            from: vec![guest.to_path_buf()],
        };
        match own.image(cache) {
            Ok(path) => {
                kept.insert(path);
            }
            Err(error) => {
                tracing::warn!(error = %anyhow::Error::from(error), "the guest's own assets are not made: every assets seen here may be swept");
            }
        }
    }
    let swept = sweep(cache, &kept, budget, SystemTime::now(), free);
    if !swept.removed.is_empty() {
        tracing::info!(
            removed = swept.removed.len(),
            left = swept.left,
            budget,
            "assets seen here and unused the longest are removed past the budget"
        );
    }
    swept
}

/// Keeps the assets seen in `cache` until `stop`: a [`pass`] every
/// [`EVERY`], after asking every vmm in `vmms` what its machine sees.
pub async fn keep(
    cache: PathBuf,
    guest: Option<PathBuf>,
    vmms: PathBuf,
    stop: tokio_util::sync::CancellationToken,
) {
    loop {
        let named = named_by_vmms(&vmms).await;
        let (cache, guest) = (cache.clone(), guest.clone());
        let passed = tokio::task::spawn_blocking(move || {
            pass(&cache, guest.as_deref(), &named, BUDGET, &|| {
                free_at(&cache)
            });
        });
        tokio::select! {
            _ = passed => {}
            () = stop.cancelled() => return,
        }
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = stop.cancelled() => return,
        }
    }
}

#[cfg(test)]
#[path = "seen_kept_tests.rs"]
mod tests;
