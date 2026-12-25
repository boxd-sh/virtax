use virtax_host_module::{Control, MemoryLayerName, MergeFailure, Region, Under};

use crate::common::{forgotten, freeze, mapped, removed};
use crate::mapping::Mapping;

const PAGES: u64 = 4096;

fn shared(region: &Region) -> Vec<MemoryLayerName> {
    region
        .chain
        .under
        .iter()
        .map(|under| match under {
            Under::Shared(layer) | Under::Provided(layer) => layer.clone(),
        })
        .collect()
}

/// Which write of four each page saw last: the first wrote every page, the
/// second every second page, the third every fourth, the fourth every eighth.
fn last_written(index: u64) -> u8 {
    match index {
        _ if index.is_multiple_of(8) => 4,
        _ if index.is_multiple_of(4) => 3,
        _ if index.is_multiple_of(2) => 2,
        _ => 1,
    }
}

fn layered(control: &Control, name: &str) -> (Region, Mapping) {
    let (mut region, mapping) = mapped(control, PAGES, &[], name);
    for (byte, every) in [(1u8, 1u64), (2, 2), (3, 4), (4, 8)] {
        for index in (0..PAGES).step_by(every as usize) {
            mapping.write(index, byte);
        }
        region = freeze(control, &region);
    }
    (region, mapping)
}

fn reads_as_written(mapping: &Mapping) -> u64 {
    (0..PAGES)
        .filter(|&index| mapping.page(index)[100] != last_written(index))
        .count() as u64
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn merged_layers_give_every_byte_they_gave_to_the_machine_and_to_a_new_region() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = layered(&control, &format!("merge-{run}"));
    let before = shared(&region);
    assert_eq!(before.len(), 4);
    assert_eq!(reads_as_written(&mapping), 0);
    let merged = MemoryLayerName::try_from(format!("merged-{run}").as_str()).unwrap();
    let after = control
        .merge(&region.name, &before[1..4], &merged)
        .expect("the test machine can do this")
        .expect("the layers lie one on the other");
    assert_eq!(shared(&after), vec![before[0].clone(), merged.clone()]);
    assert_eq!(after.chain.own, region.chain.own);
    assert_eq!(
        reads_as_written(&mapping),
        0,
        "the machine reads what it read before the merge"
    );
    for index in (0..PAGES).step_by(3) {
        mapping.write(index, 9);
    }
    for index in 0..PAGES {
        let wanted = if index.is_multiple_of(3) {
            9
        } else {
            last_written(index)
        };
        assert_eq!(mapping.page(index)[100], wanted, "page {index}");
    }
    let (woken, from_merged) = mapped(
        &control,
        PAGES,
        &[before[0].clone(), merged.clone()],
        &format!("merge-woken-{run}"),
    );
    assert_eq!(
        reads_as_written(&from_merged),
        0,
        "a region over the merged layer reads what the layers it replaced gave"
    );
    forgotten(&control, &before[1..4]);
    assert_eq!(
        reads_as_written(&from_merged),
        0,
        "the merged layer holds its pages once the layers it replaced are gone"
    );
    removed(&control, vec![(woken, from_merged), (region, mapping)]);
    forgotten(&control, [&before[0], &merged]);
    println!(
        "virtax-try: 3 of 4 layers of {PAGES} pages merged while mapped: every byte read the same"
    );
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_merge_names_what_is_wrong_with_it() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (region, mapping) = layered(&control, &format!("merge-wrong-{run}"));
    let layers = shared(&region);
    let name = |label: &str| MemoryLayerName::try_from(format!("{label}-{run}").as_str()).unwrap();
    let merged = name("merged-wrong");
    assert!(matches!(
        control
            .merge(
                &region.name,
                &[layers[0].clone(), layers[2].clone()],
                &merged
            )
            .unwrap(),
        Err(MergeFailure::NotTogether(_))
    ));
    assert!(matches!(
        control
            .merge(
                &region.name,
                &[layers[1].clone(), layers[0].clone()],
                &merged
            )
            .unwrap(),
        Err(MergeFailure::NotTogether(_))
    ));
    assert!(matches!(
        control
            .merge(
                &region.name,
                &[layers[3].clone(), region.chain.own.clone()],
                &merged
            )
            .unwrap(),
        Err(MergeFailure::NotTogether(_))
    ));
    assert_eq!(
        control
            .merge(&region.name, &[name("nowhere")], &merged)
            .unwrap(),
        Err(MergeFailure::NoSuchLayer(virtax_host_module::NoSuchLayer {
            layer: name("nowhere")
        }))
    );
    assert!(matches!(
        control
            .merge(&region.name, &layers[0..2], &layers[3])
            .unwrap(),
        Err(MergeFailure::LayerExists(_))
    ));
    assert_eq!(
        reads_as_written(&mapping),
        0,
        "a refused merge changes nothing"
    );
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, &layers);
}

/// A region smaller than the shared layer below it, its layer merged: the
/// merged layer holds the region's pages and no more, so a larger region
/// over it reads past them as nothing, as a storage read of it says.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_merged_layer_holds_only_the_pages_of_the_region_it_was_merged_in() {
    const LARGE: u64 = 64;
    const SMALL: u64 = 32;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let (large, writing) = mapped(&control, LARGE, &[], &format!("merge-bound-{run}"));
    for index in 0..LARGE {
        writing.write(index, 7);
    }
    let large = freeze(&control, &large);
    let below = shared(&large);
    let (small, small_mapping) = mapped(&control, SMALL, &below, &format!("merge-small-{run}"));
    let small = freeze(&control, &small);
    let merging = shared(&small);
    let merged = MemoryLayerName::try_from(format!("merged-bound-{run}").as_str()).unwrap();
    let small = control
        .merge(&small.name, &merging, &merged)
        .expect("the test machine can do this")
        .expect("the layers lie one on the other");
    let (over, over_mapping) = mapped(
        &control,
        LARGE,
        std::slice::from_ref(&merged),
        &format!("merge-over-{run}"),
    );
    let past = (SMALL..LARGE)
        .filter(|&index| over_mapping.page(index)[100] != 0)
        .count();
    assert_eq!(
        past, 0,
        "past the pages of the region it was merged in, the merged layer has nothing"
    );
    let within = (0..SMALL)
        .filter(|&index| over_mapping.page(index)[100] != 7)
        .count();
    assert_eq!(within, 0, "within them, every page it had");
    removed(
        &control,
        vec![
            (over, over_mapping),
            (small, small_mapping),
            (large, writing),
        ],
    );
    assert_eq!(
        merging[0], below[0],
        "the small region lies over the large one's layer"
    );
    let mut layers = merging;
    layers.push(merged);
    forgotten(&control, layers.iter());
}
