use virtax_host_module::{Control, PAGE, Storage, Under};

use crate::common::{Base, mapped, pages, read_out, removed, stamped, striped, threads};
use crate::mapping::Address;

#[test]
#[ignore = "needs root and the host module loaded"]
fn freeze_and_written_hold_while_threads_write() {
    const BUSY: u64 = 4096;
    let run = std::process::id();
    let control = Control::open().unwrap();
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
                let memory = Address(mapping.address);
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
            let shared = control
                .freeze(&region.name)
                .unwrap()
                .unwrap()
                .chain
                .under
                .last()
                .cloned()
                .unwrap();
            let Under::Shared(shared) = shared else {
                panic!("a frozen layer is shared")
            };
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
    let last = control.freeze(&region.name).unwrap().unwrap().chain.under;
    assert_eq!(last.len(), 5);
    removed(&control, vec![(region, mapping)]);
    let Some(Under::Shared(fourth)) = last.last() else {
        panic!("a frozen layer is shared")
    };
    assert_eq!(control.forget(fourth).unwrap(), Ok(fourth.clone()));
    for (shared, _, _) in frozen {
        assert_eq!(control.forget(&shared).unwrap(), Ok(shared.clone()));
    }
    base.forgotten(&control);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn freeze_holds_a_running_machine_briefly() {
    let run = std::process::id();
    let control = Control::open().unwrap();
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
        let frozen = control.freeze(&region.name).unwrap().unwrap();
        let first = started.elapsed();
        let Some(Under::Shared(shared)) = frozen.chain.under.last().cloned() else {
            panic!("a frozen layer is shared")
        };
        let held = control.holds(&shared).unwrap().unwrap();
        striped(threads, &[&mapping], total, |memory, index| {
            if index.is_multiple_of(4096) {
                memory.write(index, 0x6f);
            }
        });
        let started = std::time::Instant::now();
        let again = control.freeze(&region.name).unwrap().unwrap();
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
        let Some(Under::Shared(second_shared)) = again.chain.under.last().cloned() else {
            panic!("a frozen layer is shared")
        };
        removed(&control, vec![(again, mapping)]);
        for layer in [&second_shared, &shared] {
            assert_eq!(control.forget(layer).unwrap(), Ok(layer.clone()));
        }
    }
}
