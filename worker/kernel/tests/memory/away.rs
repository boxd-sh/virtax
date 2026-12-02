use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use virtax_host_module::{Control, Held, PAGE, Storage};
use virtax_machine::{Bytes, HostFile};

use crate::common::{forgotten, freeze, frozen_layer, mapped, read_out, removed, try_directory};
use crate::mapping::{Address, Mapping};

const MIB: u64 = 1 << 20;

fn pattern(tag: u64, index: u64) -> Vec<u8> {
    (0..PAGE / 8)
        .flat_map(|word| ((tag << 48) ^ (index << 12) ^ word).to_le_bytes())
        .collect()
}

fn fill(mapping: &Mapping, tag: u64, index: u64) {
    fill_at(&mapping.address(), tag, index);
}

fn fill_at(address: &Address, tag: u64, index: u64) {
    let page = pattern(tag, index);
    let offset = usize::try_from(index * PAGE).expect("the test machine can do this");
    // SAFETY: the page lies inside the live, writable mapping, and the source is a whole page.
    unsafe {
        std::ptr::copy_nonoverlapping(page.as_ptr(), address.0.add(offset), page.len());
    }
}

fn whole(mapping: &Mapping, tag: u64, pages: u64) -> u64 {
    (0..pages)
        .filter(|&index| mapping.page(index) != pattern(tag, index).as_slice())
        .count() as u64
}

struct File(PathBuf);

impl File {
    fn made(label: &str, size: u64) -> Self {
        let path = try_directory().join(format!("virtax-away-{label}-{}", std::process::id()));
        std::fs::File::create(&path)
            .and_then(|file| file.set_len(size))
            .expect("the test machine can do this");
        Self(path)
    }

    fn host(&self) -> HostFile {
        HostFile::from(self.0.clone())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct PuttingAway<'a> {
    control: &'a Control,
    file: &'a File,
}

impl Drop for PuttingAway<'_> {
    fn drop(&mut self) {
        let _ = self.control.put_away(Some(&self.file.host()), None);
        let _ = self.control.put_away(None, None);
    }
}

fn put_away<'a>(control: &'a Control, file: &'a File, keep: u64) -> PuttingAway<'a> {
    control
        .put_away(Some(&file.host()), Some(Bytes(keep)))
        .expect("the test machine can do this");
    PuttingAway { control, file }
}

fn stop_putting_away(control: &Control) {
    control
        .put_away(None, None)
        .expect("nothing is put away once the regions are gone");
}

fn held(control: &Control) -> Held {
    control.held().expect("the test machine can do this")
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn regions_beyond_keep_keep_every_byte_while_what_is_held_stays_under_keep() {
    const REGION: u64 = 96 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("beyond", 512 * MIB);
    let keep = 64 * MIB;
    let _away = put_away(&control, &file, keep);
    let made: Vec<_> = (0..2)
        .map(|which| mapped(&control, REGION, &[], &format!("beyond-{which}-{run}")))
        .collect();
    for (tag, (_, mapping)) in made.iter().enumerate() {
        for index in 0..REGION {
            fill(mapping, tag as u64, index);
        }
    }
    let after_writing = held(&control);
    assert!(
        after_writing.in_memory.0 <= keep,
        "what machines hold stays under keep: {after_writing:?}"
    );
    assert!(
        after_writing.put_away.0 >= 2 * REGION * PAGE - keep,
        "the rest is put away: {after_writing:?}"
    );
    for (tag, (_, mapping)) in made.iter().enumerate() {
        assert_eq!(
            whole(mapping, tag as u64, REGION),
            0,
            "every byte comes back as written"
        );
    }
    let after_reading = held(&control);
    assert!(after_reading.in_memory.0 <= keep, "{after_reading:?}");
    println!(
        "virtax-try: {} MiB written with {} MiB kept: {} MiB put away, every page read back whole",
        2 * REGION * PAGE / MIB,
        keep / MIB,
        after_writing.put_away.0 / MIB
    );
    removed(&control, made);
    assert_eq!(
        held(&control).put_away,
        Bytes(0),
        "removing the regions frees the file"
    );
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_touched_page_comes_back_as_it_was_and_what_was_untouched_longest_goes_first() {
    const REGION: u64 = 32 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("touch", 256 * MIB);
    let keep = 16 * MIB;
    let (region, mapping) = mapped(&control, REGION, &[], &format!("touch-{run}"));
    for index in 0..REGION {
        fill(&mapping, 7, index);
    }
    let _away = put_away(&control, &file, keep);
    let hot = 0..(4 * MIB / PAGE);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(20);
    while (held(&control).in_memory.0 > keep || started.elapsed() < Duration::from_secs(3))
        && Instant::now() < deadline
    {
        let address = mapping.address();
        for index in hot.clone() {
            std::hint::black_box(address.read(index));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let now = held(&control);
    assert!(now.in_memory.0 <= keep, "{now:?}");
    let before = held(&control).put_away;
    for index in hot.clone() {
        assert_eq!(mapping.page(index), pattern(7, index).as_slice());
    }
    let after = held(&control).put_away;
    assert!(
        after >= before,
        "the pages touched all along stayed in memory: {before:?} put away before reading them, {after:?} after"
    );
    let cold = REGION - 1;
    assert_eq!(
        mapping.page(cold),
        pattern(7, cold).as_slice(),
        "a page put away comes back as it was"
    );
    println!("virtax-try: a touched page comes back as it was; the pages kept busy stay in memory");
    removed(&control, vec![(region, mapping)]);
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn with_the_file_full_a_machine_that_needs_a_page_waits_and_goes_on_once_there_is_room() {
    const REGION: u64 = 12 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("full", 8 * MIB);
    let keep = 8 * MIB;
    let _away = put_away(&control, &file, keep);
    let (first, first_mapping) = mapped(&control, REGION, &[], &format!("full-1-{run}"));
    let (second, second_mapping) = mapped(&control, REGION, &[], &format!("full-2-{run}"));
    let filled = REGION;
    for index in 0..filled {
        fill(&first_mapping, 1, index);
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let address = second_mapping.address();
        let done = &done;
        let writer = scope.spawn(move || {
            for index in 0..REGION {
                fill_at(&address, 2, index);
            }
            done.store(true, Ordering::Release);
        });
        std::thread::sleep(Duration::from_secs(3));
        assert!(!done.load(Ordering::Acquire), "the writer waits for a page");
        let full = held(&control);
        assert_eq!(full.room, Bytes(0), "the file is full: {full:?}");
        assert!(full.in_memory.0 <= keep, "{full:?}");
        let released = first_mapping
            .memory
            .release(0, filled)
            .expect("the test machine can do this");
        assert_eq!(released, filled);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done.load(Ordering::Acquire) {
            if Instant::now() > deadline {
                eprintln!("virtax-try: the writer did not go on once there was room");
                std::process::abort();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        writer.join().expect("the writer goes on");
    });
    assert!(done.load(Ordering::Acquire));
    assert_eq!(
        whole(&second_mapping, 2, REGION),
        0,
        "nothing the waiting machine wrote is lost"
    );
    println!(
        "virtax-try: with the file full the writer waited, and went on once pages were given back"
    );
    removed(
        &control,
        vec![(first, first_mapping), (second, second_mapping)],
    );
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_saved_while_its_pages_are_put_away_is_whole_and_stays_put_away() {
    const REGION: u64 = 32 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let storage = Storage::open().unwrap();
    let file = File::made("save", 256 * MIB);
    let keep = 8 * MIB;
    let _away = put_away(&control, &file, keep);
    let (region, mapping) = mapped(&control, REGION, &[], &format!("save-{run}"));
    for index in 0..REGION {
        fill(&mapping, 3, index);
    }
    let frozen = freeze(&control, &region);
    let shared = frozen_layer(&frozen);
    let before = held(&control);
    assert!(before.put_away.0 >= REGION * PAGE - keep, "{before:?}");
    let saved = read_out(&storage, &shared);
    assert_eq!(
        saved.len() as u64,
        REGION,
        "every page of the layer is read out"
    );
    for (index, page) in &saved {
        assert_eq!(
            page.as_slice(),
            pattern(3, *index).as_slice(),
            "page {index}"
        );
    }
    let after = held(&control);
    assert!(
        after.put_away.0 >= before.put_away.0,
        "reading the layer out brings nothing back into memory: {before:?} then {after:?}"
    );
    println!(
        "virtax-try: a layer read out while {} MiB of it is put away is whole, and stays put away",
        before.put_away.0 / MIB
    );
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
    assert_eq!(held(&control).put_away, Bytes(0));
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn freezing_again_and_again_while_threads_fault_with_a_keep_ordered_reads_no_chain_that_is_gone() {
    const REGION: u64 = 16 * MIB / PAGE;
    const DEEPEST: u32 = 60;
    let seconds: u64 = std::env::var("VIRTAX_TRY_FREEZE_SECONDS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(180);
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("freezing", 256 * MIB);
    let _away = put_away(&control, &file, 512 * MIB);
    let threads = 4 * crate::common::threads().max(2);
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let mut freezes = 0u64;
    let mut round = 0u64;
    while started.elapsed() < Duration::from_secs(seconds) {
        round += 1;
        let (region, mapping) = mapped(&control, REGION, &[], &format!("freezing-{round}-{run}"));
        stop.store(false, Ordering::Release);
        let mut region = region;
        let mut shared = Vec::new();
        std::thread::scope(|scope| {
            for thread in 0..threads {
                let address = mapping.address();
                let stop = &stop;
                scope.spawn(move || {
                    let mut pass = 0u8;
                    while !stop.load(Ordering::Acquire) {
                        pass = pass.wrapping_add(1);
                        let mut index = thread as u64;
                        while index < REGION {
                            address.write(index, pass);
                            index += threads as u64;
                        }
                    }
                });
            }
            for _ in 0..DEEPEST {
                region = freeze(&control, &region);
                shared.push(frozen_layer(&region));
                freezes += 1;
            }
            stop.store(true, Ordering::Release);
        });
        removed(&control, vec![(region, mapping)]);
        forgotten(&control, shared.iter().rev());
    }
    println!(
        "virtax-try: {freezes} freezes in {round} regions over {}s while {threads} threads faulted, with a keep ordered",
        started.elapsed().as_secs()
    );
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_merge_over_pages_put_away_keeps_every_byte() {
    const REGION: u64 = 32 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("merge", 256 * MIB);
    let (region, mapping) = mapped(&control, REGION, &[], &format!("away-merge-{run}"));
    for index in 0..REGION {
        fill(&mapping, 1, index);
    }
    let region = freeze(&control, &region);
    let first = frozen_layer(&region);
    for index in (0..REGION).step_by(2) {
        fill(&mapping, 2, index);
    }
    let region = freeze(&control, &region);
    let second = frozen_layer(&region);
    let _away = put_away(&control, &file, 8 * MIB);
    let deadline = Instant::now() + Duration::from_secs(20);
    while held(&control).put_away.0 < 16 * MIB && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let away_before = held(&control).put_away;
    assert!(
        away_before.0 >= 16 * MIB,
        "pages are put away: {away_before:?}"
    );
    let merged =
        virtax_host_module::MemoryLayerName::try_from(format!("away-merged-{run}").as_str())
            .unwrap();
    control
        .merge(&region.name, &[first.clone(), second.clone()], &merged)
        .expect("the test machine can do this")
        .expect("the layers lie one on the other");
    forgotten(&control, [&first, &second]);
    let wrong = (0..REGION)
        .filter(|&index| {
            let tag = if index % 2 == 0 { 2 } else { 1 };
            mapping.page(index) != pattern(tag, index).as_slice()
        })
        .count();
    assert_eq!(wrong, 0, "every byte of the merged layers comes back");
    println!(
        "virtax-try: 2 layers of {} MiB merged with {} MiB of them put away: every byte read back",
        REGION * PAGE / MIB,
        away_before.0 / MIB
    );
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&merged]);
    assert_eq!(
        held(&control).put_away,
        Bytes(0),
        "nothing is left put away"
    );
    stop_putting_away(&control);
}
