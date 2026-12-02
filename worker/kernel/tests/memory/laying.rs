use virtax_host_module::{Control, Memory, MemoryLayerName, PAGE, Pages, WriteFailure};
use virtax_machine::Bytes;

use crate::common::{forgotten, freeze, frozen_layer, mapped, memory, own, removed};
use crate::mapping::Mapping;

const MIB: u64 = 1 << 20;
const PAGES: u64 = 8 * MIB / PAGE;
const WRITERS: u64 = 4;

/// A layer of PAGES pages, each holding its index's low byte plus one at
/// byte 100, as the pool would have brought it for a coming machine.
fn below(control: &Control, run: u32) -> MemoryLayerName {
    let (region, mapping) = mapped(control, PAGES, &[], &format!("below-{run}"));
    for page in 0..PAGES {
        mapping.write(page, below_byte(page));
    }
    let frozen = freeze(control, &region);
    let layer = frozen_layer(&frozen);
    removed(control, vec![(frozen, mapping)]);
    layer
}

fn below_byte(page: u64) -> u8 {
    (page % 250) as u8 + 1
}

fn laid_byte(page: u64) -> u8 {
    (page % 7) as u8 + 0x80
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Laid {
    Bytes,
    Zeros,
    Below,
}

fn laid(page: u64) -> Laid {
    match page % 3 {
        0 => Laid::Bytes,
        1 => Laid::Zeros,
        _ => Laid::Below,
    }
}

fn reads_as_laid(mapping: &Mapping, page: u64) -> bool {
    let bytes = mapping.page(page);
    match laid(page) {
        Laid::Bytes => bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| *byte == if at == 100 { laid_byte(page) } else { 0 }),
        Laid::Zeros => bytes.iter().all(|byte| *byte == 0),
        Laid::Below => bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| *byte == if at == 100 { below_byte(page) } else { 0 }),
    }
}

fn page_of(page: u64) -> Vec<u8> {
    let mut bytes = vec![0u8; PAGE as usize];
    bytes[100] = laid_byte(page);
    bytes
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn the_mapping_way_lays_bytes_and_zeros_in_the_own_layer_and_the_vmm_then_sees_them() {
    let run = std::process::id();
    let control = Control::open().unwrap();
    let base = below(&control, run);
    let name = format!("mapped-way-{run}");
    let (region, worker) = mapped(&control, PAGES, std::slice::from_ref(&base), &name);
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let address = worker.address();
            scope.spawn(move || {
                let address = address;
                for page in (0..PAGES).filter(|page| page % WRITERS == writer) {
                    let offset = usize::try_from(page * PAGE).unwrap();
                    // SAFETY: the page lies inside the live mapping, which outlives the scope.
                    let start = unsafe { address.0.add(offset) };
                    match laid(page) {
                        // SAFETY: as above, a whole page of the mapping.
                        Laid::Bytes => unsafe {
                            std::ptr::copy_nonoverlapping(
                                page_of(page).as_ptr(),
                                start,
                                PAGE as usize,
                            )
                        },
                        // SAFETY: as above.
                        Laid::Zeros => unsafe { std::ptr::write_bytes(start, 0, PAGE as usize) },
                        Laid::Below => {}
                    }
                }
            });
        }
    });
    drop(worker);
    let vmm = Mapping::of(Memory::take(&memory(&name)).unwrap().unwrap());
    let wrong = (0..PAGES)
        .filter(|&page| !reads_as_laid(&vmm, page))
        .count();
    assert_eq!(
        wrong, 0,
        "the vmm sees what the worker laid through the mapping, zeros where it wrote zeros, and the layer below elsewhere"
    );
    println!(
        "virtax-try: {PAGES} pages laid through a mapping by name by {WRITERS} writers: the vmm that takes the memory next sees every one, zeros over the layer below included"
    );
    removed(&control, vec![(region, vmm)]);
    forgotten(&control, [&base]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn write_lays_bytes_and_zeros_in_the_own_layer_before_any_vmm_runs_it() {
    let run = std::process::id();
    let control = Control::open().unwrap();
    let base = below(&control, run);
    let before = control.held().unwrap();
    let name = format!("write-{run}");
    let region = control
        .create(Bytes(PAGES * PAGE), std::slice::from_ref(&base), &own())
        .unwrap()
        .unwrap();
    control
        .map(&region.name, &memory(&name), Bytes(0))
        .unwrap()
        .unwrap();
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (control, region) = (&control, &region);
            scope.spawn(move || {
                for page in (0..PAGES).filter(|page| page % WRITERS == writer) {
                    let from = Bytes(page * PAGE);
                    let answer = match laid(page) {
                        Laid::Bytes => {
                            control
                                .write(&region.name, from, &vec![0xee; PAGE as usize])
                                .unwrap()
                                .unwrap();
                            control.write(&region.name, from, &page_of(page)).unwrap()
                        }
                        Laid::Zeros => control
                            .write_zeros(
                                &region.name,
                                Pages {
                                    from,
                                    size: Bytes(PAGE),
                                },
                            )
                            .unwrap(),
                        Laid::Below => continue,
                    };
                    assert_eq!(answer, Ok(Bytes(PAGE)), "page {page} is laid");
                }
            });
        }
    });
    let laid_bytes = (0..PAGES).filter(|page| laid(*page) == Laid::Bytes).count() as u64;
    let after = control.held().unwrap();
    assert_eq!(
        after.in_memory.0 - before.in_memory.0,
        laid_bytes * PAGE,
        "each page laid as bytes holds one page, a page laid twice holds only its last copy, and a run laid as zeros holds nothing"
    );
    let vmm = Mapping::of(Memory::take(&memory(&name)).unwrap().unwrap());
    assert!(
        matches!(
            control.write(&region.name, Bytes(0), &page_of(0)).unwrap(),
            Err(WriteFailure::RegionInUse(_))
        ),
        "nothing is laid while a vmm has the memory"
    );
    let wrong = (0..PAGES)
        .filter(|&page| !reads_as_laid(&vmm, page))
        .count();
    assert_eq!(
        wrong, 0,
        "the vmm sees the bytes laid, zeros where zeros were laid over the layer below, and the layer below elsewhere"
    );
    let mut seen = vec![0u8; (PAGES * PAGE) as usize];
    let zeros = control
        .read(
            &region.name,
            Pages {
                from: Bytes(0),
                size: Bytes(PAGES * PAGE),
            },
            &mut seen,
        )
        .unwrap()
        .unwrap();
    let zero_pages: Vec<u64> = zeros
        .iter()
        .flat_map(|run| run.from.0 / PAGE..(run.from.0 + run.size.0) / PAGE)
        .collect();
    let expected: Vec<u64> = (0..PAGES)
        .filter(|page| laid(*page) == Laid::Zeros)
        .collect();
    assert_eq!(
        zero_pages, expected,
        "reading the region names the runs laid as zeros, and only them"
    );
    vmm.write(1, 0x42);
    assert_eq!(
        vmm.page(1)[100],
        0x42,
        "the machine writes a page that was laid as zeros"
    );
    assert!(
        vmm.page(4).iter().all(|byte| *byte == 0),
        "the other pages laid as zeros still read as zeros"
    );
    removed(&control, vec![(region, vmm)]);
    forgotten(&control, [&base]);
    let gone = control.held().unwrap();
    assert_eq!(
        gone.in_memory,
        Bytes(before.in_memory.0 - PAGES * PAGE),
        "removing the region and its layer below gives every page back"
    );
    println!(
        "virtax-try: {PAGES} pages laid by {WRITERS} writers, each laid page holding one page and zeros none; refused while a vmm had the memory; what the vmm saw, what read named as zeros, and what was held all as laid"
    );
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_move_called_off_leaves_nothing_in_the_module_on_either_worker() {
    let run = std::process::id();
    let control = Control::open().unwrap();
    let start = control.held().unwrap();

    let (source, machine) = mapped(&control, PAGES, &[], &format!("leaving-{run}"));
    for page in 0..PAGES {
        machine.write(page, laid_byte(page));
    }
    let running = control.held().unwrap();
    let mut buffer = vec![0u8; (PAGES * PAGE) as usize];
    for round in 0..4 {
        for page in (0..PAGES).step_by(round + 2) {
            machine.write(page, round as u8 + 1);
        }
        for told in control.written(&source.name, source.size).unwrap().unwrap() {
            let at = told.from.0 as usize;
            control
                .read(
                    &source.name,
                    told,
                    &mut buffer[at..at + told.size.0 as usize],
                )
                .unwrap()
                .unwrap();
        }
    }
    let after_rounds = control.held().unwrap();
    assert_eq!(
        (
            after_rounds.in_memory,
            after_rounds.layers,
            after_rounds.regions
        ),
        (running.in_memory, running.layers, running.regions),
        "rounds of written pages and reads leave nothing held on the source"
    );

    let base = below(&control, run);
    let name = format!("coming-{run}");
    let coming = control
        .create(Bytes(PAGES * PAGE), std::slice::from_ref(&base), &own())
        .unwrap()
        .unwrap();
    control
        .map(&coming.name, &memory(&name), Bytes(0))
        .unwrap()
        .unwrap();
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (control, coming) = (&control, &coming);
            scope.spawn(move || {
                for page in (0..PAGES).filter(|page| page % WRITERS == writer) {
                    let from = Bytes(page * PAGE);
                    match laid(page) {
                        Laid::Bytes => drop(
                            control
                                .write(&coming.name, from, &page_of(page))
                                .unwrap()
                                .unwrap(),
                        ),
                        Laid::Zeros => drop(
                            control
                                .write_zeros(
                                    &coming.name,
                                    Pages {
                                        from,
                                        size: Bytes(PAGE),
                                    },
                                )
                                .unwrap()
                                .unwrap(),
                        ),
                        Laid::Below => {}
                    }
                }
            });
        }
    });
    let prepared = Mapping::of(Memory::take(&memory(&name)).unwrap().unwrap());
    assert!(
        reads_as_laid(&prepared, 0) && reads_as_laid(&prepared, 1),
        "the prepared vmm has the memory as it was laid"
    );

    removed(&control, vec![(coming, prepared)]);
    forgotten(&control, [&base]);
    assert!(
        Memory::take(&memory(&name)).unwrap().is_err(),
        "the coming machine's memory is gone by name"
    );
    removed(&control, vec![(source, machine)]);
    let end = control.held().unwrap();
    assert_eq!(
        (end.in_memory, end.layers, end.regions),
        (start.in_memory, start.layers, start.regions),
        "a move called off leaves nothing held, no layer and no region on either worker"
    );
    println!(
        "virtax-try: a move called off after 4 rounds on the source and {PAGES} pages laid on the destination leaves the module as it was on both"
    );
}
