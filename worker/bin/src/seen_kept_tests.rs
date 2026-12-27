use std::collections::BTreeSet;
use std::fs::{File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;

const MIB: u64 = 1 << 20;

/// An assets file of `bytes` (written, so that it takes its blocks), last
/// used `ago`.
fn seen(cache: &Path, name: &str, bytes: u64, ago: Duration) -> PathBuf {
    let directory = cache.join(SEEN);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("{name}.assets"));
    std::fs::write(&path, vec![1u8; usize::try_from(bytes).unwrap()]).unwrap();
    let at = SystemTime::now() - ago;
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(FileTimes::new().set_accessed(at).set_modified(at))
        .unwrap();
    path
}

fn pointer(cache: &Path, digest: &str, name: &str) -> PathBuf {
    let path = cache.join(format!("{digest}.seen"));
    std::fs::write(&path, name).unwrap();
    path
}

const HOUR: Duration = Duration::from_secs(3600);

#[test]
fn past_the_budget_the_longest_unused_assets_go_first_and_their_pointers_with_them() {
    let cache = tempfile::tempdir().unwrap();
    let oldest = seen(cache.path(), "aa01", 4 * MIB, 30 * HOUR);
    let older = seen(cache.path(), "aa02", 4 * MIB, 20 * HOUR);
    let newer = seen(cache.path(), "aa03", 4 * MIB, 10 * HOUR);
    let to_oldest = pointer(cache.path(), &"d1".repeat(32), "aa01");
    let to_newer = pointer(cache.path(), &"d3".repeat(32), "aa03");
    let swept = sweep(
        cache.path(),
        &BTreeSet::new(),
        5 * MIB,
        SystemTime::now(),
        &|| None,
    );
    assert_eq!(swept.removed, vec![oldest.clone(), older.clone()]);
    assert!(!oldest.exists() && !older.exists() && newer.exists());
    assert!(swept.left <= 5 * MIB);
    assert!(
        !to_oldest.exists(),
        "the digest's pointer to what went goes with it"
    );
    assert!(to_newer.exists());
}

#[test]
fn assets_a_vmm_maps_the_guest_s_own_and_those_used_lately_stay_whatever_the_budget() {
    let cache = tempfile::tempdir().unwrap();
    let mapped = seen(cache.path(), "bb01", 4 * MIB, 50 * HOUR);
    let own = seen(cache.path(), "bb02", 4 * MIB, 40 * HOUR);
    let lately = seen(cache.path(), "bb03", 4 * MIB, Duration::from_secs(60));
    let unused = seen(cache.path(), "bb04", 4 * MIB, 30 * HOUR);
    let kept = BTreeSet::from([mapped.clone(), own.clone()]);
    let swept = sweep(cache.path(), &kept, 0, SystemTime::now(), &|| None);
    assert_eq!(swept.removed, vec![unused.clone()]);
    for path in [&mapped, &own, &lately] {
        assert!(path.exists(), "{} stays", path.display());
    }
}

#[test]
fn within_the_budget_nothing_goes() {
    let cache = tempfile::tempdir().unwrap();
    let one = seen(cache.path(), "cc01", 4 * MIB, 30 * HOUR);
    let swept = sweep(
        cache.path(),
        &BTreeSet::new(),
        BUDGET,
        SystemTime::now(),
        &|| None,
    );
    assert!(swept.removed.is_empty());
    assert!(one.exists());
}

#[test]
fn files_not_named_as_assets_are_never_counted_nor_removed() {
    let cache = tempfile::tempdir().unwrap();
    let directory = cache.path().join(SEEN);
    std::fs::create_dir_all(&directory).unwrap();
    let making = directory.join(".fetching.1.2");
    std::fs::write(&making, vec![0u8; 4096]).unwrap();
    let other = directory.join("notes.txt");
    std::fs::write(&other, b"x").unwrap();
    let swept = sweep(
        cache.path(),
        &BTreeSet::new(),
        0,
        SystemTime::now(),
        &|| None,
    );
    assert!(swept.removed.is_empty());
    assert!(making.exists() && other.exists());
}

#[test]
fn assets_kept_in_memory_by_a_build_before_are_carried_to_the_disk_and_left_only_while_mapped() {
    let before = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mapped = seen(before.path(), "dd01", MIB, HOUR);
    let unmapped = seen(before.path(), "dd02", MIB, HOUR);
    let there = seen(cache.path(), "dd02", MIB, HOUR);
    std::fs::write(&there, b"already here").unwrap();
    let copied = carry_over(
        before.path(),
        cache.path(),
        &BTreeSet::from([mapped.clone()]),
        BUDGET,
    );
    assert_eq!(copied, 1, "only what the disk has not yet is copied");
    assert_eq!(
        std::fs::read(cache.path().join(SEEN).join("dd01.assets")).unwrap(),
        vec![1u8; usize::try_from(MIB).unwrap()]
    );
    assert_eq!(std::fs::read(&there).unwrap(), b"already here");
    assert!(mapped.exists(), "an older vmm maps it: left for later");
    assert!(!unmapped.exists());
    assert_eq!(
        carry_over(before.path(), cache.path(), &BTreeSet::new(), BUDGET),
        0
    );
    assert!(
        !before.path().exists(),
        "once nothing is left, the old cache goes"
    );
}

#[test]
fn a_cache_that_is_the_one_before_is_left_as_it_is() {
    let cache = tempfile::tempdir().unwrap();
    let one = seen(cache.path(), "ee01", MIB, HOUR);
    assert_eq!(
        carry_over(cache.path(), cache.path(), &BTreeSet::new(), BUDGET),
        0
    );
    assert!(one.exists());
}

#[test]
fn the_files_a_process_here_maps_are_found_under_their_directory() {
    let cache = tempfile::tempdir().unwrap();
    let path = seen(cache.path(), "ff01", MIB, HOUR);
    let file = File::open(&path).unwrap();
    // SAFETY: a private read-only mapping of a file this test made and keeps.
    let mapping = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            std::os::fd::AsRawFd::as_raw_fd(&file),
            0,
        )
    };
    assert_ne!(mapping, libc::MAP_FAILED);
    let found = mapped_under(&cache.path().join(SEEN));
    // SAFETY: the mapping made above, of that length.
    unsafe { libc::munmap(mapping, 4096) };
    assert!(found.contains(&path), "{found:?}");
}

#[test]
fn a_build_before_s_assets_are_carried_over_mapped_first_then_the_newest_within_the_budget() {
    let before = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mapped = seen(before.path(), "ac01", 4 * MIB, 90 * HOUR);
    let newest = seen(before.path(), "ac02", 4 * MIB, HOUR);
    let older = seen(before.path(), "ac03", 4 * MIB, 2 * HOUR);
    let oldest = seen(before.path(), "ac04", 4 * MIB, 3 * HOUR);
    let copied = carry_over(
        before.path(),
        cache.path(),
        &BTreeSet::from([mapped.clone()]),
        9 * MIB,
    );
    assert_eq!(copied, 2, "the mapped, then the newest that fits beside it");
    let into = cache.path().join(SEEN);
    assert!(into.join("ac01.assets").exists() && into.join("ac02.assets").exists());
    assert!(!into.join("ac03.assets").exists() && !into.join("ac04.assets").exists());
    assert!(mapped.exists(), "still mapped: left in memory for later");
    for gone in [&newest, &older, &oldest] {
        assert!(!gone.exists(), "{} is no longer in memory", gone.display());
    }
}

#[test]
fn a_disk_short_of_room_has_the_longest_unused_assets_go_within_the_budget_too() {
    let cache = tempfile::tempdir().unwrap();
    let oldest = seen(cache.path(), "ab01", 4 * MIB, 30 * HOUR);
    let older = seen(cache.path(), "ab02", 4 * MIB, 20 * HOUR);
    let mapped = seen(cache.path(), "ab03", 4 * MIB, 40 * HOUR);
    let lately = seen(cache.path(), "ab04", 4 * MIB, Duration::from_secs(60));
    let removed = std::cell::Cell::new(0u64);
    // The disk is LOW short by a little more than one file's room, and each
    // file removed gives its room back.
    let free = || {
        let gone = u64::try_from(seen_in(cache.path()).len()).unwrap();
        removed.set(4 - gone);
        Some(LOW - 5 * MIB + removed.get() * 4 * MIB)
    };
    let swept = sweep(
        cache.path(),
        &BTreeSet::from([mapped.clone()]),
        BUDGET,
        SystemTime::now(),
        &free,
    );
    assert_eq!(
        swept.removed,
        vec![oldest.clone(), older.clone()],
        "until the disk has its room again"
    );
    assert!(
        mapped.exists() && lately.exists(),
        "never what is in use or used lately"
    );
}

#[test]
fn a_digest_kept_under_a_look_whose_pointer_went_goes_too() {
    let cache = tempfile::tempdir().unwrap();
    let looked = cache.path().join(virtax_vmm::assets::look::LOOKED);
    std::fs::create_dir_all(&looked).unwrap();
    let pointed = "a1".repeat(32);
    pointer(cache.path(), &pointed, "ac01");
    let old = |name: &str, digest: &str, ago: Duration| {
        let path = looked.join(name);
        std::fs::write(&path, digest).unwrap();
        let at = SystemTime::now() - ago;
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_accessed(at).set_modified(at))
            .unwrap();
        path
    };
    let kept = old("k1", &pointed, HOUR);
    let gone = old("k2", &"b2".repeat(32), HOUR);
    let new = old("k3", &"c3".repeat(32), Duration::from_secs(5));
    sweep(
        cache.path(),
        &BTreeSet::new(),
        BUDGET,
        SystemTime::now(),
        &|| None,
    );
    assert!(kept.exists(), "its pointer is there");
    assert!(!gone.exists(), "its pointer went");
    assert!(
        new.exists(),
        "written a moment ago: its pointer may be on its way"
    );
}

#[test]
fn the_free_room_of_a_directory_s_disk_is_read() {
    let here = tempfile::tempdir().unwrap();
    assert!(free_at(here.path()).is_some_and(|free| free > 0));
    assert_eq!(free_at(Path::new("/no/such/place")), None);
}
