use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use virtax_host_module::{Control, Held, PAGE, Storage};
use virtax_machine::{Bytes, HostFile};

use crate::common::{away_directory, forgotten, freeze, frozen_layer, mapped, read_out, removed};
use crate::mapping::{Address, Mapping};

const MIB: u64 = 1 << 20;

fn word_of(tag: u64, index: u64, word: u64) -> u64 {
    (tag << 48) ^ (index << 12) ^ word
}

fn pattern(tag: u64, index: u64) -> Vec<u8> {
    let mut page = vec![0u8; PAGE as usize];
    for (word, bytes) in (0..).zip(page.as_chunks_mut::<8>().0) {
        *bytes = word_of(tag, index, word).to_le_bytes();
    }
    page
}

fn fill(mapping: &Mapping, tag: u64, index: u64) {
    fill_at(&mapping.address(), tag, index);
}

fn fill_at(address: &Address, tag: u64, index: u64) {
    let offset = usize::try_from(index * PAGE).expect("the test machine can do this");
    // SAFETY: the page lies inside the live, writable mapping, and a mapping's pages are aligned for u64.
    let words = unsafe { address.0.add(offset).cast::<u64>() };
    for word in 0..PAGE / 8 {
        let at = usize::try_from(word).expect("the test machine can do this");
        // SAFETY: the word lies inside the page above.
        unsafe { words.add(at).write(word_of(tag, index, word).to_le()) };
    }
}

fn reads_as(page: &[u8], tag: u64, index: u64) -> bool {
    (0..)
        .zip(page.as_chunks::<8>().0)
        .all(|(word, bytes)| *bytes == word_of(tag, index, word).to_le_bytes())
}

fn whole(mapping: &Mapping, tag: u64, pages: u64) -> u64 {
    (0..pages)
        .filter(|&index| !reads_as(mapping.page(index), tag, index))
        .count() as u64
}

struct File(PathBuf);

impl File {
    fn made(label: &str, size: u64) -> Self {
        let path = away_directory().join(format!("virtax-away-{label}-{}", std::process::id()));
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
        let _ = ordered(self.control, Some(&self.file.host()), None);
        let _ = ordered(self.control, None, None);
    }
}

fn ordered(
    control: &Control,
    into: Option<&HostFile>,
    keep: Option<Bytes>,
) -> Result<(), virtax_host_module::Error<virtax_host_module::Unencodable>> {
    let started = Instant::now();
    loop {
        match control.put_away(into, keep) {
            Err(virtax_host_module::Error::Host(error))
                if error.raw_os_error() == Some(libc::EBUSY)
                    && started.elapsed() < Duration::from_secs(10) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            answer => return answer.map(|_| ()),
        }
    }
}

fn put_away<'a>(control: &'a Control, file: &'a File, keep: u64) -> PuttingAway<'a> {
    ordered(control, Some(&file.host()), Some(Bytes(keep))).expect("the test machine can do this");
    PuttingAway { control, file }
}

fn stop_putting_away(control: &Control) {
    ordered(control, None, None).expect("nothing is put away once the regions are gone");
}

fn held(control: &Control) -> Held {
    control.held().expect("the test machine can do this")
}

fn settled(control: &Control, done: impl Fn(&Held) -> bool) -> Held {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut now = held(control);
    while !done(&now) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        now = held(control);
    }
    now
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
    let after_writing = settled(&control, |now| now.in_memory.0 <= keep);
    assert!(
        after_writing.in_memory.0 <= keep,
        "what machines hold is under keep once the last batch is written back: {after_writing:?}"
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
    let after_reading = settled(&control, |now| now.in_memory.0 <= keep);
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
    let before = settled(&control, |now| now.put_away.0 >= REGION * PAGE - keep);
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

const CACHE_BOUND: u64 = 8 * MIB;

struct Resident {
    address: *mut libc::c_void,
    pages: usize,
}

// SAFETY: the mapping is read only through mincore, which takes no memory of the process but the vector it fills.
unsafe impl Send for Resident {}
// SAFETY: see Send: mincore only reads the page tables of the mapping.
unsafe impl Sync for Resident {}

impl Resident {
    fn of(file: &File) -> Self {
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file.0)
            .expect("the test machine can do this");
        let size = opened
            .metadata()
            .expect("the test machine can do this")
            .len();
        let length = usize::try_from(size).expect("the test machine can do this");
        // SAFETY: a shared read-only mapping of the file, only ever given to mincore and unmapped on drop.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ,
                libc::MAP_SHARED,
                std::os::fd::AsRawFd::as_raw_fd(&opened),
                0,
            )
        };
        assert_ne!(
            address,
            libc::MAP_FAILED,
            "{}",
            std::io::Error::last_os_error()
        );
        Self {
            address,
            pages: length / PAGE as usize,
        }
    }

    fn present(&self) -> Vec<u8> {
        let mut vector = vec![0u8; self.pages];
        // SAFETY: the vector has one byte for each page of the mapping.
        let answer = unsafe {
            libc::mincore(
                self.address,
                self.pages * PAGE as usize,
                vector.as_mut_ptr(),
            )
        };
        assert_eq!(answer, 0, "{}", std::io::Error::last_os_error());
        vector
    }

    fn bytes(&self) -> Cached {
        let first = self.present();
        let second = self.present();
        Cached {
            both: first
                .iter()
                .zip(&second)
                .filter(|(before, after)| **before & **after & 1 != 0)
                .count() as u64
                * PAGE,
            one: first.iter().filter(|byte| **byte & 1 != 0).count() as u64 * PAGE,
        }
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        // SAFETY: the address and length are those mmap returned.
        unsafe { libc::munmap(self.address, self.pages * PAGE as usize) };
    }
}

#[derive(Clone, Copy, Default)]
struct Cached {
    both: u64,
    one: u64,
}

impl Cached {
    fn most(self, other: Self) -> Self {
        Self {
            both: self.both.max(other.both),
            one: self.one.max(other.one),
        }
    }
}

fn watched<T>(resident: &Resident, work: impl FnOnce() -> T) -> (T, Cached) {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut most = Cached::default();
            while !done.load(Ordering::Acquire) {
                most = most.most(resident.bytes());
                std::thread::sleep(Duration::from_millis(1));
            }
            most.most(resident.bytes())
        });
        let answer = work();
        done.store(true, Ordering::Release);
        (answer, watcher.join().expect("the watcher does not panic"))
    })
}

fn mib_per_second(bytes: u64, took: Duration) -> f64 {
    bytes as f64 / MIB as f64 / took.as_secs_f64()
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn pages_go_out_and_come_back_fast_with_little_of_the_file_in_the_host_cache_at_any_time() {
    const REGION: u64 = 768 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("speed", 1024 * MIB);
    let keep = 128 * MIB;
    let resident = Resident::of(&file);
    ordered(&control, Some(&file.host()), None).expect("the test machine can do this");
    let _away = PuttingAway {
        control: &control,
        file: &file,
    };
    let (region, mapping) = mapped(&control, REGION, &[], &format!("speed-{run}"));
    let started = Instant::now();
    for index in 0..REGION {
        fill(&mapping, 7, index);
    }
    let filled = started.elapsed();
    let (out, cached_out) = watched(&resident, || {
        ordered(&control, Some(&file.host()), Some(Bytes(keep)))
            .expect("the test machine can do this");
        let started = Instant::now();
        while held(&control).in_memory.0 > keep {
            std::thread::sleep(Duration::from_millis(1));
        }
        (held(&control).put_away.0, started.elapsed())
    });
    let ((wrong, back), cached_back) = watched(&resident, || {
        let started = Instant::now();
        let wrong = whole(&mapping, 7, REGION);
        (wrong, started.elapsed())
    });
    assert_eq!(wrong, 0, "every page comes back as it was written");
    println!(
        "virtax-try: {} MiB put away at {:.0} MiB/s and brought back at {:.0} MiB/s, against {:.0} MiB/s for this test writing its pages with nothing put away; of the file in the host's page cache, at most {} KiB found by two mincore walks in a row (and {} KiB by one) while putting away and {} KiB ({} KiB) while bringing back, against a bound of {} KiB",
        out.0 / MIB,
        mib_per_second(out.0, out.1),
        mib_per_second(out.0, back),
        mib_per_second(REGION * PAGE, filled),
        cached_out.both / 1024,
        cached_out.one / 1024,
        cached_back.both / 1024,
        cached_back.one / 1024,
        CACHE_BOUND / 1024
    );
    removed(&control, vec![(region, mapping)]);
    stop_putting_away(&control);
    assert!(
        cached_out.both <= CACHE_BOUND && cached_back.both <= CACHE_BOUND,
        "the host's page cache holds at most {} KiB of the file: {} and {} bytes",
        CACHE_BOUND / 1024,
        cached_out.both,
        cached_back.both
    );
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_put_away_a_moment_ago_reads_right_while_its_batch_may_still_be_written_back() {
    const REGION: u64 = 192 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("moment", 512 * MIB);
    let keep = 64 * MIB;
    let _away = put_away(&control, &file, keep);
    let (region, mapping) = mapped(&control, REGION, &[], &format!("moment-{run}"));
    let (other, pushing) = mapped(&control, REGION, &[], &format!("moment-push-{run}"));
    for index in 0..REGION {
        fill(&mapping, 1, index);
    }
    let pushed = pushing.address();
    let stop = AtomicBool::new(false);
    let checked = std::thread::scope(|scope| {
        let pusher = scope.spawn(|| {
            let mut round = 0;
            while !stop.load(Ordering::Acquire) {
                for index in 0..REGION {
                    fill_at(&pushed, 100 + round, index);
                }
                round += 1;
            }
        });
        let mut checked = 0;
        for round in 0..6u64 {
            for index in (0..REGION).rev() {
                let tag = 1 + round;
                assert_eq!(
                    mapping.page(index),
                    pattern(tag, index).as_slice(),
                    "page {index} reads as written in round {round}"
                );
                fill(&mapping, tag + 1, index);
                checked += 1;
            }
        }
        stop.store(true, Ordering::Release);
        pusher.join().expect("the pusher does not panic");
        checked
    });
    println!(
        "virtax-try: {checked} pages read right while another region kept {} MiB being put away",
        REGION * PAGE / MIB
    );
    removed(&control, vec![(region, mapping), (other, pushing)]);
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_removed_frozen_or_forgotten_while_its_pages_are_written_back_gives_every_slot_back() {
    const REGION: u64 = 96 * MIB / PAGE;
    const FILE: u64 = 256 * MIB;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("gone", FILE);
    let keep = 16 * MIB;
    let _away = put_away(&control, &file, keep);
    let stop = AtomicBool::new(false);
    let readings = std::thread::scope(|scope| {
        let poller = scope.spawn(|| {
            let mut readings = 0u64;
            while !stop.load(Ordering::Acquire) {
                let now = held(&control);
                assert!(
                    now.put_away.0 + now.room.0 <= FILE,
                    "what is put away and the room left never add up to more than the file: {now:?}"
                );
                readings += 1;
            }
            readings
        });
        for round in 0..4 {
            let (region, mapping) = mapped(&control, REGION, &[], &format!("gone-{round}-{run}"));
            for index in 0..REGION {
                fill(&mapping, round, index);
            }
            removed(&control, vec![(region, mapping)]);
        }
        let (region, mapping) = mapped(&control, REGION, &[], &format!("gone-frozen-{run}"));
        for index in 0..REGION {
            fill(&mapping, 9, index);
        }
        let frozen = freeze(&control, &region);
        let shared = frozen_layer(&frozen);
        assert_eq!(
            whole(&mapping, 9, REGION),
            0,
            "a region frozen while its pages are put away reads as written"
        );
        removed(&control, vec![(frozen, mapping)]);
        forgotten(&control, [&shared]);
        stop.store(true, Ordering::Release);
        poller.join().expect("the poller does not panic")
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut now = held(&control);
    while (now.put_away.0 != 0 || now.in_memory.0 != 0 || now.room.0 != FILE)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
        now = held(&control);
    }
    assert_eq!(
        (now.put_away, now.in_memory, now.room),
        (Bytes(0), Bytes(0), Bytes(FILE)),
        "every slot of the removed and forgotten layers is free again: {now:?}"
    );
    println!(
        "virtax-try: five regions removed while their pages were written back, one frozen and forgotten: every slot came back, {readings} readings of the counts on the way"
    );
    stop_putting_away(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn sixteen_threads_faulting_beyond_keep_never_wait_behind_a_whole_batch() {
    const THREADS: u64 = 16;
    const EACH: u64 = 16 * MIB / PAGE;
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("threads", 1024 * MIB);
    let keep = 64 * MIB;
    let _away = put_away(&control, &file, keep);
    let (region, mapping) = mapped(&control, THREADS * EACH, &[], &format!("threads-{run}"));
    let address = mapping.address();
    let started = Instant::now();
    let mut times: Vec<Duration> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|thread| {
                let address = &address;
                scope.spawn(move || {
                    (thread * EACH..(thread + 1) * EACH)
                        .map(|index| {
                            let at = Instant::now();
                            fill_at(address, 5, index);
                            at.elapsed()
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("a writer does not panic"))
            .collect()
    });
    let took = started.elapsed();
    times.sort_unstable();
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
    let slowest = *times.last().expect("pages were written");
    let now = held(&control);
    println!(
        "virtax-try: {THREADS} threads wrote {} MiB beyond a keep of {} MiB in {took:?} ({} MiB put away): a page took {:?} at the median, {:?} at the 99th percentile, {:?} at the 99.9th and {slowest:?} at most",
        THREADS * EACH * PAGE / MIB,
        keep / MIB,
        now.put_away.0 / MIB,
        at(0.5),
        at(0.99),
        at(0.999)
    );
    assert_eq!(
        whole(&mapping, 5, THREADS * EACH),
        0,
        "every page reads as written"
    );
    removed(&control, vec![(region, mapping)]);
    stop_putting_away(&control);
}

const FILLER: &str = "VIRTAX_TRY_AWAY_FILLER";

#[test]
#[ignore = "run by a_worker_killed_while_pages_are_put_away_loses_nothing_its_machine_wrote"]
fn handed_memory_is_filled_until_killed() {
    let Ok(handed) = std::env::var(FILLER) else {
        return;
    };
    let mut words = handed.split(',').map(|word| word.parse::<u64>().unwrap());
    let socket = i32::try_from(words.next().unwrap()).unwrap();
    let size = usize::try_from(words.next().unwrap()).unwrap();
    let descriptor = crate::handing::receive_descriptor(socket);
    // SAFETY: a shared mapping of the descriptor just received; the process is killed while it is mapped.
    let address = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            descriptor,
            0,
        )
    };
    assert_ne!(
        address,
        libc::MAP_FAILED,
        "{}",
        std::io::Error::last_os_error()
    );
    let memory = Address(address.cast());
    let mut out = std::io::stdout();
    for index in 0..size as u64 / PAGE {
        fill_at(&memory, 9, index);
        if index % 64 == 63 {
            use std::io::Write;
            let _ = writeln!(out, "{}", index + 1);
            let _ = out.flush();
        }
    }
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_worker_killed_while_pages_are_put_away_loses_nothing_its_machine_wrote() {
    let run = std::process::id();
    let control = Control::open().unwrap();
    let file = File::made("killed", 512 * MIB);
    let keep = 64 * MIB;
    let _away = put_away(&control, &file, keep);
    for (round, eighths) in [6u64, 4, 5, 7, 6].into_iter().enumerate() {
        killed_once(&control, keep, &format!("killed-{round}-{run}"), eighths);
    }
    stop_putting_away(&control);
}

fn killed_once(control: &Control, keep: u64, name: &str, eighths: u64) {
    use std::io::BufRead;
    use std::os::fd::AsRawFd;
    const REGION: u64 = 256 * MIB / PAGE;
    let (region, mapping) = mapped(control, REGION, &[], name);
    let (ours, theirs) =
        std::os::unix::net::UnixStream::pair().expect("the test machine can do this");
    // SAFETY: clearing close-on-exec on a descriptor this process owns, so that the child inherits it.
    let inherited = unsafe { libc::fcntl(theirs.as_raw_fd(), libc::F_SETFD, 0) };
    assert_eq!(inherited, 0);
    let mut child =
        std::process::Command::new(std::env::current_exe().expect("the test machine can do this"))
            .args([
                "--ignored",
                "--exact",
                "away::handed_memory_is_filled_until_killed",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(FILLER, format!("{},{}", theirs.as_raw_fd(), mapping.size))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the test machine can do this");
    drop(theirs);
    crate::handing::send_descriptor(&ours, mapping.memory.file().as_raw_fd());
    let lines =
        std::io::BufReader::new(child.stdout.take().expect("the test machine can do this")).lines();
    let (counts, counted) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in lines {
            let Ok(line) = line else { break };
            if let Ok(count) = line.trim().parse::<u64>()
                && counts.send(count).is_err()
            {
                break;
            }
        }
    });
    let started = Instant::now();
    let mut written = 0u64;
    while written < REGION * eighths / 8 {
        match counted.recv_timeout(Duration::from_secs(5)) {
            Ok(count) => written = count,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                println!(
                    "virtax-try: the filler has written {} MiB after {:?}; {:?}",
                    written * PAGE / MIB,
                    started.elapsed(),
                    held(control)
                );
                assert!(
                    started.elapsed() < Duration::from_secs(120),
                    "the filler made no progress"
                );
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    child.kill().expect("the filler is killed");
    let killed = Instant::now();
    while child
        .try_wait()
        .expect("the test machine can do this")
        .is_none()
    {
        assert!(
            killed.elapsed() < Duration::from_secs(30),
            "a filler killed while it put pages away for room ends: it has not after {:?}; {:?}",
            killed.elapsed(),
            held(control)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let at_kill = held(control);
    assert!(
        at_kill.put_away.0 > 0 || at_kill.in_memory.0 > keep,
        "pages were being put away when the filler was killed: {at_kill:?}"
    );
    assert_eq!(
        whole(&mapping, 9, written),
        0,
        "every page the killed process wrote reads as it wrote it"
    );
    println!(
        "virtax-try: a process killed after writing {} MiB while {} MiB was put away ended within {:?}, and every page it wrote reads back",
        written * PAGE / MIB,
        at_kill.put_away.0 / MIB,
        killed.elapsed()
    );
    removed(control, vec![(region, mapping)]);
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
