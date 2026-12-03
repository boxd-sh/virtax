use virtax_host_module::{Control, PAGE, Storage};
use virtax_machine::Bytes;

use crate::common::{forgotten, freeze, frozen_layer, mapped, pages, read_out, removed};

const SIZE: u64 = 64;

fn written(control: &Control, region: &virtax_host_module::Region) -> Vec<(u64, u64)> {
    pages(
        &control
            .written(&region.name, Bytes(SIZE * PAGE))
            .expect("the module tells the written pages")
            .expect("the region is there"),
    )
}

/// After `written` told a page and write-protected it, a write to it is told
/// next time, however the page became writable again: here through an
/// mprotect of the mapping to read only and back, which in 6.17 makes a
/// read-only but dirty PTE of a VMA with page_mkwrite writable again without
/// page_mkwrite, as a NUMA hinting fault does.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_written_after_written_told_it_is_told_again_even_when_mprotect_makes_it_writable() {
    let run = std::process::id();
    let control = Control::open().expect("the host module is loaded");
    let (region, mapping) = mapped(&control, SIZE, &[], &format!("dirty-{run}"));
    for page in 0..8 {
        mapping.write(page, 0x11);
    }
    assert_eq!(written(&control, &region), vec![(0, 8)]);
    mapping.protect(libc::PROT_READ);
    mapping.protect(libc::PROT_READ | libc::PROT_WRITE);
    mapping.write(3, 0x77);
    assert_eq!(mapping.page(3)[100], 0x77);
    assert_eq!(
        written(&control, &region),
        vec![(3, 1)],
        "the page written after the mprotect is told"
    );
    println!(
        "virtax-try: a page written after written told it is told again, through an mprotect to read only and back"
    );
    removed(&control, vec![(region, mapping)]);
}

/// A page told by `written` keeps its PTE, read only; a freeze after that
/// must still keep the frozen layer as it was when a write comes through
/// that PTE made writable again by an mprotect to read only and back.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_frozen_layer_keeps_its_bytes_when_a_pte_written_told_is_made_writable_again_by_mprotect() {
    let run = std::process::id();
    let control = Control::open().expect("the host module is loaded");
    let (region, mapping) = mapped(&control, SIZE, &[], &format!("dirty-frozen-{run}"));
    mapping.write(5, 0x11);
    assert_eq!(written(&control, &region), vec![(5, 1)]);
    let frozen = freeze(&control, &region);
    let shared = frozen_layer(&frozen);
    mapping.protect(libc::PROT_READ);
    mapping.protect(libc::PROT_READ | libc::PROT_WRITE);
    mapping.write(5, 0x99);
    assert_eq!(mapping.page(5)[100], 0x99);
    let storage = Storage::open().expect("the storage device opens");
    let kept = read_out(&storage, &shared);
    assert_eq!(
        kept.len(),
        1,
        "the frozen layer has the one page written before the freeze"
    );
    assert_eq!(
        kept[0].1[100], 0x11,
        "the frozen layer keeps the byte it had at the freeze"
    );
    assert_eq!(
        written(&control, &frozen),
        vec![(5, 1)],
        "the write after the freeze is told"
    );
    println!(
        "virtax-try: a frozen layer keeps its bytes when a PTE written told is made writable again by mprotect"
    );
    drop(storage);
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
}
