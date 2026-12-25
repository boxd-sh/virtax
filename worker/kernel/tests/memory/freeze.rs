use std::time::{Duration, Instant};

use virtax_host_module::{PAGE, Storage};

use crate::common::{
    Base, forgotten, freeze, frozen_layer, mapped, pages, read_out, removed, stamped, striped,
    threads,
};

#[test]
#[ignore = "needs root and the host module loaded"]
fn freeze_and_written_hold_while_threads_write() {
    const BUSY: u64 = 4096;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let base = Base::imported(&control, "busy", BUSY);
    let threads = threads();
    let (region, mapping) = mapped(
        &control,
        BUSY,
        std::slice::from_ref(&base.layer),
        &format!("busy-{run}"),
    );
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut frozen = Vec::new();
    let mut reported = std::collections::BTreeSet::new();
    let passes: Vec<u8> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..threads)
            .map(|thread| {
                let memory = mapping.address();
                let stop = &stop;
                scope.spawn(move || {
                    let length = BUSY.div_ceil(threads as u64);
                    let pages = thread as u64 * length..((thread as u64 + 1) * length).min(BUSY);
                    let mut pass = 0u8;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        pass = pass.wrapping_add(1);
                        for index in pages.clone() {
                            memory.write(index, pass);
                        }
                    }
                    pass
                })
            })
            .collect();
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            for run in control.written(&region.name, region.size).unwrap().unwrap() {
                reported.extend(run.from.0 / PAGE..(run.from.0 + run.size.0) / PAGE);
            }
            let shared = frozen_layer(&freeze(&control, &region));
            let first = read_out(&storage, &shared);
            let held = control.holds(&shared).unwrap().unwrap();
            frozen.push((shared, first, held));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    });
    for (shared, first, held) in &frozen {
        assert!(!first.is_empty());
        assert_eq!(
            &read_out(&storage, shared),
            first,
            "{shared} never changes once frozen"
        );
        assert_eq!(&control.holds(shared).unwrap().unwrap(), held);
    }
    println!(
        "virtax-try: froze 3 times while {threads} threads wrote; each frozen layer read out the same before and after the writes went on"
    );
    for run in control.written(&region.name, region.size).unwrap().unwrap() {
        reported.extend(run.from.0 / PAGE..(run.from.0 + run.size.0) / PAGE);
    }
    assert_eq!(
        reported.len() as u64,
        BUSY,
        "every page written was reported"
    );
    let length = BUSY.div_ceil(threads as u64);
    for index in 0..BUSY {
        let pass = passes[usize::try_from(index / length).unwrap()];
        assert_eq!(mapping.page(index), stamped(index, pass), "page {index}");
    }
    assert_eq!(
        control.written(&region.name, region.size).unwrap().unwrap(),
        vec![]
    );
    for index in 0..BUSY {
        mapping.write(index, 0x11);
    }
    assert_eq!(
        pages(&control.written(&region.name, region.size).unwrap().unwrap()),
        vec![(0, BUSY)],
        "no page was left writable unseen"
    );
    println!(
        "virtax-try: written saw every page while they were written, and afterwards none was left writable unseen"
    );
    let last = freeze(&control, &region);
    assert_eq!(last.chain.under.len(), 5);
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&frozen_layer(&last)]);
    forgotten(&control, frozen.iter().map(|(shared, _, _)| shared));
    base.forgotten(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn freeze_holds_a_running_machine_briefly() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let threads = threads();
    let sizes: Vec<u64> = std::env::var("VIRTAX_TRY_FREEZE_MIB")
        .ok()
        .filter(|sizes| !sizes.is_empty())
        .unwrap_or_else(|| "512".into())
        .split(',')
        .map(|mib| mib.parse().unwrap())
        .collect();
    for mib in sizes {
        let total = mib << 8;
        let (region, mapping) = mapped(&control, total, &[], &format!("brief-{mib}-{run}"));
        let written = |index: u64| index % 512 < 128 || index.is_multiple_of(97);
        striped(threads, &[&mapping], total, |memory, index| {
            if written(index) {
                memory.write(index, 0x5e);
            } else {
                let _ = memory.read(index);
            }
        });
        let started = std::time::Instant::now();
        let frozen = freeze(&control, &region);
        let first = started.elapsed();
        let shared = frozen_layer(&frozen);
        let held = control.holds(&shared).unwrap().unwrap();
        striped(threads, &[&mapping], total, |memory, index| {
            if index.is_multiple_of(4096) {
                memory.write(index, 0x6f);
            }
        });
        let started = std::time::Instant::now();
        let again = freeze(&control, &region);
        let second = started.elapsed();
        println!(
            "virtax-try: freeze of {mib} MiB with every page mapped and {} MiB written took {:.2} ms; frozen again after {} more pages were written, {:.2} ms",
            held.iter().map(|run| run.size.0).sum::<u64>() >> 20,
            first.as_secs_f64() * 1000.0,
            total / 4096,
            second.as_secs_f64() * 1000.0
        );
        for index in [0, 1, 200, 511, 97 * 3, 4096 + 1] {
            mapping.write(index, 0x7a);
        }
        assert_eq!(
            pages(&control.holds(&again.chain.own).unwrap().unwrap()),
            vec![(0, 2), (200, 1), (97 * 3, 1), (511, 1), (4096 + 1, 1)],
            "after a freeze the next write to any page copies into the new own layer"
        );
        assert_eq!(control.holds(&shared).unwrap().unwrap(), held);
        let outgoing = storage.outgoing(&shared).unwrap().unwrap();
        let mut page = vec![0; PAGE as usize];
        outgoing.read(PAGE, &mut page).unwrap();
        assert_eq!(
            page[100], 0x5e,
            "the frozen layer keeps what was written before the freeze"
        );
        drop(outgoing);
        let second_shared = frozen_layer(&again);
        removed(&control, vec![(again, mapping)]);
        forgotten(&control, [&second_shared, &shared]);
    }
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_region_is_frozen_forty_times_and_reads_every_page_from_the_layer_it_was_written_in() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (mut region, mapping) = mapped(&control, 64, &[], &format!("deep-{run}"));
    let mut shared = Vec::new();
    for round in 0..40u8 {
        mapping.write(u64::from(round), round + 1);
        region = freeze(&control, &region);
        shared.push(frozen_layer(&region));
    }
    for round in 0..40u8 {
        assert_eq!(
            mapping.page(u64::from(round))[100],
            round + 1,
            "a page written before freeze {round} reads through every layer above it"
        );
    }
    println!(
        "virtax-try: a region frozen 40 times reads each page from the layer it was written in"
    );
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, shared.iter().rev());
}

fn minor_faults() -> i64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: RUSAGE_SELF and a valid struct to fill.
    assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) }, 0);
    usage.ru_minflt
}

/// What a freeze costs a machine that has most of its memory mapped read
/// only: the freeze's time, and the faults taken when every page is read
/// again after it.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_freeze_of_a_region_mapped_mostly_read_only_is_brief_and_costs_few_faults_after() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let mib: u64 = std::env::var("VIRTAX_TRY_FREEZE_MIB")
        .ok()
        .and_then(|sizes| sizes.split(',').next().and_then(|mib| mib.parse().ok()))
        .unwrap_or(512);
    let total = mib << 8;
    let (region, mapping) = mapped(&control, total, &[], &format!("refault-{mib}-{run}"));
    let threads = threads();
    striped(threads, &[&mapping], total, |memory, index| {
        if index.is_multiple_of(10) {
            memory.write(index, 0x5e);
        } else {
            let _ = memory.read(index);
        }
    });
    let started = std::time::Instant::now();
    let frozen = freeze(&control, &region);
    let took = started.elapsed();
    let before = minor_faults();
    let address = mapping.address();
    for index in 0..total {
        let _ = address.read(index);
    }
    let after = minor_faults() - before;
    println!(
        "virtax-try: freeze of {mib} MiB mapped, a tenth written and the rest read: {:.2} ms; {after} faults reading every page again after it",
        took.as_secs_f64() * 1000.0
    );
    let shared = frozen_layer(&frozen);
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
}

/// Sets the test hook `name` to hold the next written() streak that comes to
/// its point, and says whether one is held there within `within`.
fn hold_written(name: &str, within: Duration) -> bool {
    std::fs::write(crate::away::hook(name), "1\n").expect("the module takes the test's hold");
    held_written(name, within)
}

/// Whether a written() streak is held at the hook `name`, set already,
/// within `within`.
fn held_written(name: &str, within: Duration) -> bool {
    let path = crate::away::hook(name);
    let deadline = Instant::now() + within;
    loop {
        if std::fs::read_to_string(&path)
            .expect("the hook reads")
            .trim()
            == "2"
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn let_go(name: &str) {
    std::fs::write(crate::away::hook(name), "0\n").expect("the module lets the hold go");
}

/// Two written() calls on one region at once never leave a page writable
/// that a freeze then takes for read only: the second call took the marks
/// of a write the first call's protect had let fault in, and the first then
/// cleared that page's writable bit while its PTE was still writable. A
/// freeze in between skipped the page, and the machine's next write went
/// into the layer just frozen. Whatever order the module lets two calls run
/// in, the frozen layer reads as it was frozen.
#[test]
#[ignore = "needs root and the host module loaded"]
fn two_written_calls_at_once_never_let_a_write_into_the_layer_a_freeze_froze() {
    crate::away::test_hooks();
    const SIZE: u64 = 64;
    const PAGE_AT: u64 = 5;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, SIZE, &[], &format!("written-twice-{run}"));
    mapping.write(PAGE_AT, 0x11);
    let name = region.name.clone();
    let size = region.size;
    let list = {
        let name = name.clone();
        move || {
            let control = crate::common::open().unwrap();
            control.written(&name, size).unwrap().unwrap()
        }
    };

    // The first call holds with the page protected and its writable bit not
    // yet cleared; the machine writes the page again, which faults it
    // writable and marks it.
    let first = std::thread::spawn(list.clone());
    assert!(
        hold_written("hold_written_protected", Duration::from_secs(30)),
        "the first written() call protects the page and holds"
    );
    mapping.write(PAGE_AT, 0x22);
    // A second call takes that mark and holds before its own protect, if the
    // module lets it run beside the first at all.
    let second = std::thread::spawn(list);
    let beside = hold_written("hold_written_taken", Duration::from_secs(1));
    let_go("hold_written_protected");
    first.join().expect("the first written() call ends");
    let frozen = freeze(&control, &region);
    let shared = frozen_layer(&frozen);
    // The machine writes the page after the freeze: it must fault and copy
    // up, never land in the layer just frozen.
    mapping.write(PAGE_AT, 0x33);
    if !beside {
        assert!(
            held_written("hold_written_taken", Duration::from_secs(30)),
            "the second written() call runs once the first has ended"
        );
    }
    let_go("hold_written_taken");
    second.join().expect("the second written() call ends");
    assert_eq!(
        mapping.page(PAGE_AT)[100],
        0x33,
        "the machine reads its own write"
    );

    let (over, reader) = mapped(
        &control,
        SIZE,
        std::slice::from_ref(&shared),
        &format!("written-twice-reader-{run}"),
    );
    let in_frozen = reader.page(PAGE_AT)[100];
    println!(
        "virtax-try: two written() calls at once ({}): the frozen layer reads {in_frozen:#x} where 0x22 was frozen",
        if beside {
            "the second ran beside the first"
        } else {
            "the second waited for the first"
        }
    );
    assert_eq!(
        in_frozen, 0x22,
        "the frozen layer holds what was written before the freeze, not the write after it"
    );
    removed(&control, vec![(over, reader), (frozen, mapping)]);
    forgotten(&control, [&shared]);
}
