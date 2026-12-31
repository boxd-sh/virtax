//! A layer of memory held in part: brought without the pages the layers above
//! it hold (its coverers), read only under them, filled with what it lacks.

use virtax_host_module::{
    Control, CreateFailure, LayerIncomplete, LayerState, MemoryLayerName, PAGE, Storage,
};
use virtax_machine::Bytes;

use crate::common::{forgotten, layer, mapped, own, read_out, removed, stamped};

/// A layer of `size` pages received, handed `pages` (each stamped with
/// `byte`), and finished: whole, or held in part under `covered_by`.
pub(crate) fn brought(
    control: &Control,
    storage: &Storage,
    name: &MemoryLayerName,
    size: u64,
    pages: &[u64],
    byte: u8,
    covered_by: &[MemoryLayerName],
) {
    control
        .receive(name, Bytes(size * PAGE))
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    let incoming = storage
        .incoming(name)
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    for &index in pages {
        incoming
            .write(index * PAGE, &stamped(index, byte))
            .expect("the test machine can do this");
    }
    match covered_by {
        [] => incoming.finish(),
        coverers => incoming.finish_covered(coverers),
    }
    .expect("the test machine can do this");
}

/// Two layers as a first copy brings them: the newest, `top`, whole with
/// pages 0 and 1; the one under it held in part, with only its pages 2 and 3
/// (its own 0 and 1 are under top's), covered by top.
fn a_chain(control: &Control, storage: &Storage, run: &str) -> (MemoryLayerName, MemoryLayerName) {
    let top = layer(&format!("cover-top-{run}"));
    let under = layer(&format!("cover-under-{run}"));
    brought(control, storage, &top, 8, &[0, 1], 0xa0, &[]);
    brought(
        control,
        storage,
        &under,
        8,
        &[2, 3],
        0xb0,
        std::slice::from_ref(&top),
    );
    (top, under)
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_held_in_part_is_read_under_its_coverers_and_refused_without_them() {
    let run = std::process::id().to_string();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let (top, under) = a_chain(&control, &storage, &run);
    assert_eq!(control.state(&top).unwrap(), Ok(LayerState::Whole));
    assert_eq!(
        control.state(&under).unwrap(),
        Ok(LayerState::InPart {
            covered_by: vec![top.clone()]
        })
    );
    for over in [
        vec![under.clone()],
        vec![under.clone(), layer(&format!("other-{run}"))],
        vec![top.clone(), under.clone()],
    ] {
        match control.create(Bytes(8 * PAGE), &over, &own()).unwrap() {
            Err(CreateFailure::LayerIncomplete(LayerIncomplete { layer })) => {
                assert_eq!(layer, under)
            }
            Err(CreateFailure::NoSuchLayer(_)) => {}
            other => panic!("a region over {over:?}, its coverer not above it, is made: {other:?}"),
        }
    }
    let (region, mapping) = mapped(
        &control,
        8,
        &[under.clone(), top.clone()],
        &format!("in-part-{run}"),
    );
    assert_eq!(
        mapping.page(0),
        stamped(0, 0xa0),
        "a page it lacks is its coverer's"
    );
    assert_eq!(mapping.page(1), stamped(1, 0xa0));
    assert_eq!(
        mapping.page(2),
        stamped(2, 0xb0),
        "a page it holds is its own"
    );
    assert_eq!(mapping.page(3), stamped(3, 0xb0));
    assert!(
        mapping.page(5).iter().all(|byte| *byte == 0),
        "a page none holds reads zeros"
    );
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&under, &top]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_held_in_part_is_filled_with_what_it_lacks_and_is_whole_then() {
    let run = std::process::id().to_string();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let (top, under) = a_chain(&control, &storage, &run);
    let (region, mapping) = mapped(
        &control,
        8,
        &[under.clone(), top.clone()],
        &format!("filled-{run}"),
    );
    let fill = storage.incoming(&under).unwrap().unwrap();
    fill.write(2 * PAGE, &stamped(2, 0xb0))
        .expect("a page it holds, written with its own bytes, is nothing");
    let differing = fill.write(3 * PAGE, &stamped(3, 0x33));
    assert_eq!(
        differing.map_err(|error| error.raw_os_error()),
        Err(Some(5)),
        "a page it holds, written with other bytes, is refused (EIO)"
    );
    assert_eq!(
        mapping.page(3),
        stamped(3, 0xb0),
        "and stays as it was, under a running region"
    );
    assert_eq!(
        control.state(&under).unwrap(),
        Ok(LayerState::InPart {
            covered_by: vec![top.clone()]
        }),
        "still held in part"
    );
    for index in [0, 1] {
        fill.write(index * PAGE, &stamped(index, 0xb0))
            .expect("a page it lacks is laid");
    }
    fill.finish().expect("finished");
    assert_eq!(control.state(&under).unwrap(), Ok(LayerState::Whole));
    assert_eq!(
        mapping.page(0),
        stamped(0, 0xa0),
        "its coverer still above it in the running region"
    );
    let (alone, alone_mapping) = mapped(
        &control,
        8,
        std::slice::from_ref(&under),
        &format!("alone-{run}"),
    );
    for index in 0..4 {
        assert_eq!(
            alone_mapping.page(index),
            stamped(index, 0xb0),
            "whole now: alone, every page its own"
        );
    }
    removed(&control, vec![(region, mapping), (alone, alone_mapping)]);
    forgotten(&control, [&under, &top]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_held_in_part_merges_only_with_its_coverers_and_the_merged_layer_is_whole() {
    let run = std::process::id().to_string();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let (top, under) = a_chain(&control, &storage, &run);
    let (region, mapping) = mapped(
        &control,
        8,
        &[under.clone(), top.clone()],
        &format!("merged-{run}"),
    );
    let apart = layer(&format!("merged-apart-{run}"));
    assert!(
        control
            .merge(&region.name, std::slice::from_ref(&under), &apart)
            .is_err(),
        "merged away from its coverer, it is refused"
    );
    let merged = layer(&format!("merged-together-{run}"));
    let region = control
        .merge(&region.name, &[under.clone(), top.clone()], &merged)
        .unwrap()
        .unwrap();
    assert_eq!(control.state(&merged).unwrap(), Ok(LayerState::Whole));
    assert_eq!(
        crate::common::pages(&control.holds(&merged).unwrap().unwrap()),
        vec![(0, 4)]
    );
    for (index, byte) in [(0, 0xa0), (1, 0xa0), (2, 0xb0), (3, 0xb0)] {
        assert_eq!(mapping.page(index), stamped(index, byte));
    }
    removed(&control, vec![(region, mapping)]);
    forgotten(&control, [&merged, &under, &top]);
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn a_layer_received_is_written_as_before_and_holds_the_runs_it_is_listed_with() {
    let run = std::process::id().to_string();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let received = layer(&format!("received-{run}"));
    control
        .receive(&received, Bytes(8 * PAGE))
        .unwrap()
        .unwrap();
    assert_eq!(control.state(&received).unwrap(), Ok(LayerState::Receiving));
    let incoming = storage.incoming(&received).unwrap().unwrap();
    for index in [1, 2, 6] {
        incoming.write(index * PAGE, &stamped(index, 0x10)).unwrap();
    }
    incoming
        .write(2 * PAGE, &stamped(2, 0x20))
        .expect("a layer only being received takes a page again, as before");
    incoming.finish().unwrap();
    assert_eq!(control.state(&received).unwrap(), Ok(LayerState::Whole));
    let out = read_out(&storage, &received);
    assert_eq!(
        out.iter()
            .find(|(index, _)| *index == 2)
            .map(|(_, page)| page.clone()),
        Some(stamped(2, 0x20))
    );
    let listed = storage
        .outgoing(&received)
        .unwrap()
        .unwrap()
        .pages()
        .unwrap();
    assert_eq!(
        control.holds(&received).unwrap().unwrap(),
        listed,
        "what holds tells is what its index is written from"
    );
    assert!(
        control
            .state(&layer(&format!("none-{run}")))
            .unwrap()
            .is_err(),
        "no such layer"
    );
    forgotten(&control, [&received]);
}
