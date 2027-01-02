use virtax_host_module::{PAGE, Pages};
use virtax_machine::Bytes;

use crate::common::{Base, base_page, forgotten, freeze, frozen_layer, mapped, pages, removed};

fn release(mapping: &crate::mapping::Mapping, first: u64, count: u64) -> u64 {
    mapping
        .memory
        .release(first, count)
        .expect("the test machine can do this")
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_released_range_of_a_machine_s_memory_gives_its_own_pages_back() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, 64, &[], &format!("release-{run}"));
    for page in 0..32 {
        mapping.write(page, 0x11);
    }
    let own = region.chain.own.clone();
    assert_eq!(pages(&control.holds(&own).unwrap().unwrap()), vec![(0, 32)]);

    assert_eq!(release(&mapping, 8, 16), 16);
    assert_eq!(
        pages(&control.holds(&own).unwrap().unwrap()),
        vec![(0, 8), (24, 8)],
        "the punched pages leave the own layer"
    );
    assert_eq!(
        mapping.page(10)[100],
        0,
        "a released page reads as nothing when no layer below has it"
    );

    assert_eq!(
        release(&mapping, 31, 4),
        1,
        "a page the own layer never had costs nothing"
    );
    assert_eq!(
        pages(&control.holds(&own).unwrap().unwrap()),
        vec![(0, 8), (24, 7)]
    );

    let frozen = freeze(&control, &region);
    let shared = frozen_layer(&frozen);
    mapping.write(3, 0x22);
    assert_eq!(mapping.page(3)[100], 0x22);
    assert_eq!(release(&mapping, 3, 1), 1);
    assert_eq!(
        mapping.page(3)[100],
        0x11,
        "a released page reads as the layer below has it"
    );
    assert_eq!(
        pages(&control.holds(&shared).unwrap().unwrap()),
        vec![(0, 8), (24, 7)],
        "a frozen layer keeps what it has"
    );

    mapping.write(10, 0x33);
    assert_eq!(
        pages(&control.holds(&frozen.chain.own).unwrap().unwrap()),
        vec![(10, 1)],
        "writing a released page takes memory again"
    );
    println!(
        "virtax-try: a range of a machine's memory released gives its own pages back and leaves the layers below as they are"
    );
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_given_back_after_it_was_read_is_told_written_again_and_reads_as_what_the_region_shows() {
    const BELOW: u64 = 8;
    const SIZE: u64 = 16;
    let run = std::process::id();
    let control = crate::common::open().expect("the host module is loaded");
    let base = Base::imported(&control, "release-told", BELOW);
    let (region, mapping) = mapped(
        &control,
        SIZE,
        std::slice::from_ref(&base.layer),
        &format!("release-told-{run}"),
    );
    for page in 0..SIZE {
        mapping.write(page, 0x11);
    }
    let read = |into: &mut Vec<u8>| {
        control
            .read(
                &region.name,
                Pages {
                    from: Bytes(0),
                    size: Bytes(SIZE * PAGE),
                },
                into,
            )
            .expect("the module reads the region")
            .expect("the region is there")
    };
    let told = control
        .written(&region.name, Bytes(SIZE * PAGE))
        .expect("the module tells the written pages")
        .expect("the region is there");
    assert_eq!(pages(&told), vec![(0, SIZE)]);
    let mut first = vec![0u8; usize::try_from(SIZE * PAGE).expect("the test machine can do this")];
    assert_eq!(read(&mut first), []);
    assert!(first.chunks(PAGE as usize).all(|page| page[100] == 0x11));

    assert_eq!(release(&mapping, 2, 1), 1);
    assert_eq!(release(&mapping, 12, 1), 1);
    let told = control
        .written(&region.name, Bytes(SIZE * PAGE))
        .expect("the module tells the written pages")
        .expect("the region is there");
    assert_eq!(
        pages(&told),
        vec![(2, 1), (12, 1)],
        "the pages given back are told, and only they"
    );
    let mut second =
        vec![0xffu8; usize::try_from(SIZE * PAGE).expect("the test machine can do this")];
    let zeros = read(&mut second);
    assert_eq!(
        pages(&zeros),
        vec![(12, 1)],
        "a page no layer below has reads as zeros"
    );
    let page = |bytes: &[u8], index: u64| {
        let at = usize::try_from(index * PAGE).expect("the test machine can do this");
        bytes[at..at + PAGE as usize].to_vec()
    };
    assert_eq!(
        page(&second, 2),
        base_page(2),
        "a page reads as the layer below has it"
    );
    assert_eq!(
        page(&second, 2),
        mapping.page(2),
        "and as the machine sees it"
    );
    assert_eq!(mapping.page(12), vec![0u8; PAGE as usize].as_slice());
    let told = control
        .written(&region.name, Bytes(SIZE * PAGE))
        .expect("the module tells the written pages")
        .expect("the region is there");
    assert_eq!(
        pages(&told),
        vec![],
        "reading the pages back writes nothing"
    );
    println!(
        "virtax-try: pages given back after a round read them are told written again and read as the region shows them"
    );
    removed(&control, vec![(region, mapping)]);
    base.forgotten(&control);
}

/// A release whose first page and count overflow is refused, and one of a
/// range far wider than the memory gives back what the memory's regions
/// hold there, at once: it walks the regions, not the range.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_release_is_walked_within_the_memorys_regions_and_one_that_overflows_is_refused() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, 256, &[], &format!("release-wide-{run}"));
    for page in 0..200 {
        mapping.write(page, 0x11);
    }
    let refused = mapping.memory.release(u64::MAX - 1, 10);
    assert_eq!(
        refused.as_ref().map_err(std::io::Error::raw_os_error),
        Err(Some(libc::EINVAL)),
        "a release whose sum overflows is refused: {refused:?}"
    );
    let began = std::time::Instant::now();
    assert_eq!(
        release(&mapping, 256, 1 << 32),
        0,
        "nothing past the memory's regions is given back"
    );
    let beyond = began.elapsed();
    assert!(
        beyond < std::time::Duration::from_millis(100),
        "a release of 2^32 pages past the memory's regions ends at once: {beyond:?}"
    );
    let began = std::time::Instant::now();
    assert_eq!(
        release(&mapping, 100, u64::MAX - 100),
        100,
        "a release to the end of every page gives back what the region holds from its first page on"
    );
    let wide = began.elapsed();
    assert!(wide < std::time::Duration::from_millis(100), "{wide:?}");
    assert_eq!(
        pages(&control.holds(&region.chain.own).unwrap().unwrap()),
        vec![(0, 100)]
    );
    println!(
        "virtax-try: a release past the memory's regions ended in {beyond:?}, one to the end of every page in {wide:?}; one that overflows is refused"
    );
    removed(&control, vec![(region, mapping)]);
}

/// What a release of a whole large memory costs, as an unplug of all of a
/// machine's memory asks: its pages written, then given back in one call.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_release_of_a_whole_gib_written_is_timed() {
    const PAGES: u64 = (1 << 30) / PAGE;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = mapped(&control, PAGES, &[], &format!("release-gib-{run}"));
    for page in 0..PAGES {
        mapping.write(page, 0x11);
    }
    let began = std::time::Instant::now();
    assert_eq!(release(&mapping, 0, PAGES), PAGES);
    let took = began.elapsed();
    println!(
        "virtax-try: a release of 1 GiB written, mapped, took {took:?}: {:.0} ns a page",
        took.as_nanos() as f64 / PAGES as f64
    );
    removed(&control, vec![(region, mapping)]);
}

/// What each way of making a restart read as zeros costs where a layer
/// below holds every page of a 1 GiB memory, and what faults cost after:
/// the worker's write of zeros over the whole region while no vmm has it,
/// the vmm's write of zeros into the first 16 MiB (where a firmware works
/// before it has memory of its own), and reads and writes of pages held as
/// zeros against pages read from the layer below.
#[test]
#[ignore = "needs root and the host module loaded"]
fn what_each_way_to_zeros_over_a_layer_below_costs_is_timed() {
    use virtax_host_module::Pages;
    const PAGES: u64 = (1 << 30) / PAGE;
    const FIRMWARE: u64 = (16 << 20) / PAGE;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let base = Base::imported(&control, "zeros-below", PAGES);
    let per_page = |took: std::time::Duration, pages: u64| took.as_nanos() as f64 / pages as f64;

    // Each way is run twice, in turn, and the second round is the one said:
    // the first pays for the guest's first touch of fresh memory.
    let mut said = None;
    for round in 0..2 {
        // Before: pages read from the layer below, and copied up for a write.
        let (region, mapping) = mapped(
            &control,
            PAGES,
            std::slice::from_ref(&base.layer),
            &format!("zeros-before-{run}-{round}"),
        );
        let began = std::time::Instant::now();
        for page in 0..FIRMWARE {
            let _ = mapping.address().read(page);
        }
        let read_below = began.elapsed();
        let began = std::time::Instant::now();
        for page in 0..FIRMWARE {
            mapping.write(FIRMWARE + page, 1);
        }
        let write_below = began.elapsed();

        // The vmm's way meanwhile: the first 16 MiB written as zeros.
        let began = std::time::Instant::now();
        // SAFETY: the first 16 MiB lie inside the live, writable mapping.
        unsafe { std::ptr::write_bytes(mapping.address().0, 0, (FIRMWARE * PAGE) as usize) };
        let firmware_zeros = began.elapsed();
        assert!((0..FIRMWARE).all(|page| mapping.address().read(page) == 0));
        removed(&control, vec![(region, mapping)]);

        // The worker's way: the whole region zeros while no vmm has it taken.
        let region = control
            .create(
                Bytes(PAGES * PAGE),
                std::slice::from_ref(&base.layer),
                &crate::common::own(),
            )
            .unwrap()
            .unwrap();
        let began = std::time::Instant::now();
        control
            .write_zeros(
                &region.name,
                Pages {
                    from: Bytes(0),
                    size: Bytes(PAGES * PAGE),
                },
            )
            .unwrap()
            .unwrap();
        let zeros_all = began.elapsed();
        let name =
            virtax_host_module::MemoryName::try_from(format!("zeros-below-{run}-{round}")).unwrap();
        control.map(&region.name, &name, Bytes(0)).unwrap().unwrap();
        let mapping =
            crate::mapping::Mapping::of(virtax_host_module::Memory::take(&name).unwrap().unwrap());
        let began = std::time::Instant::now();
        for page in 0..FIRMWARE {
            assert_eq!(mapping.address().read(page), 0);
        }
        let read_zero = began.elapsed();
        let began = std::time::Instant::now();
        for page in 0..FIRMWARE {
            mapping.write(FIRMWARE + page, 1);
        }
        let write_zero = began.elapsed();
        removed(&control, vec![(region, mapping)]);
        said = Some((
            zeros_all,
            firmware_zeros,
            read_zero,
            read_below,
            write_zero,
            write_below,
        ));
    }
    let (zeros_all, firmware_zeros, read_zero, read_below, write_zero, write_below) = said.unwrap();
    base.forgotten(&control);
    println!(
        "virtax-try: over a layer below holding 1 GiB: write_zeros of it all {zeros_all:?} ({:.0} ns a page); \
         16 MiB written as zeros through the mapping {firmware_zeros:?} ({:.0} ns a page); \
         a read fault {:.0} ns on a page held as zeros, {:.0} ns from the layer below; \
         a write fault {:.0} ns on a page held as zeros, {:.0} ns copied up from below",
        per_page(zeros_all, PAGES),
        per_page(firmware_zeros, FIRMWARE),
        per_page(read_zero, FIRMWARE),
        per_page(read_below, FIRMWARE),
        per_page(write_zero, FIRMWARE),
        per_page(write_below, FIRMWARE),
    );
}
