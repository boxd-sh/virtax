//! A disk let go without being made whole, as copy and capture are refused
//! for it, and the disks they are not refused for.

use super::*;

fn held(by: &str, layer: &str) -> proto::Segment {
    proto::Segment {
        on: String::from("pool-a"),
        at: 0,
        r#use: Some(proto::segment::Use::Held(proto::segment::Held {
            by: String::from(by),
            layer: Some(disk_layer(layer)),
            ..Default::default()
        })),
    }
}

fn sealed(layer: &str) -> proto::Segment {
    proto::Segment {
        on: String::from("pool-a"),
        at: 0,
        r#use: Some(proto::segment::Use::Sealed(proto::segment::Sealed {
            layer: Some(disk_layer(layer)),
        })),
    }
}

/// A state with disk `d`: its chain, who has it open and who holds it, and
/// the places of the pool.
fn with(
    chain: &[(&str, Is)],
    open: Option<&str>,
    holder: Option<&str>,
    segments: Vec<proto::Segment>,
) -> proto::State {
    proto::State {
        volumes: vec![proto::Volume {
            name: String::from("d"),
            size: 1 << 30,
            chain: chain
                .iter()
                .map(|(layer, is)| chain_layer(layer, *is))
                .collect(),
            open: open.map(String::from),
            held: holder.map(String::from),
            left: None,
        }],
        segments,
        ..Default::default()
    }
}

#[test]
fn a_disk_let_go_unfrozen_with_places_held_by_another_worker_is_not_whole() {
    let let_go = with(
        &[("l0", Is::Live)],
        None,
        None,
        vec![held("w1", "l0"), held("w1", "l0")],
    );
    assert_eq!(
        not_whole(&let_go, "d"),
        Some(model::DiskNotWhole {
            disk: String::from("d")
        }),
        "open nowhere, held nowhere, its live layer's places held by w1"
    );
    let held_elsewhere = with(
        &[("l0", Is::Live)],
        Some("w2"),
        Some("w2"),
        vec![held("w1", "l0")],
    );
    assert!(
        not_whole(&held_elsewhere, "d").is_some(),
        "open on w2, its places held by w1, which has it no more"
    );
}

#[test]
fn healthy_disks_are_never_refused() {
    let cases = [
        (
            "a machine running or paused: open and held where its places are",
            with(
                &[("l0", Is::Live)],
                Some("w1"),
                Some("w1"),
                vec![held("w1", "l0")],
            ),
        ),
        (
            "held by its worker, not open (stopped, not let go yet)",
            with(
                &[("l0", Is::Live)],
                None,
                Some("w1"),
                vec![held("w1", "l0")],
            ),
        ),
        (
            "mid-move: open and held where the switch put it and its places",
            with(
                &[("l0", Is::Live)],
                Some("w2"),
                Some("w2"),
                vec![held("w2", "l0")],
            ),
        ),
        (
            "stopped or hibernated normally: frozen and sealed, a live layer with nothing",
            with(
                &[("l0", Is::Frozen), ("l1", Is::Live)],
                None,
                None,
                vec![sealed("l0")],
            ),
        ),
        (
            "never attached: a live layer with no place",
            with(&[("l0", Is::Live)], None, None, Vec::new()),
        ),
        (
            "a frozen disk, a point's: no live layer, its layer sealed",
            with(&[("l0", Is::Frozen)], None, None, vec![sealed("l0")]),
        ),
        (
            "another layer's places held elsewhere",
            with(&[("l0", Is::Live)], None, None, vec![held("w1", "other")]),
        ),
    ];
    for (case, state) in cases {
        assert_eq!(not_whole(&state, "d"), None, "{case}");
    }
    assert_eq!(
        not_whole(&proto::State::default(), "d"),
        None,
        "no such disk"
    );
}

/// Whoever reports a layer whole seals every place of it, whoever held it:
/// a worker that opened a disk let go unfrozen and froze it at its stop
/// takes the old holder's places with its own.
#[test]
fn a_layer_reported_whole_seals_every_place_held_for_it_whoever_holds_it() {
    let mut state = with(
        &[("l0", Is::Live)],
        None,
        None,
        vec![held("w1", "l0"), held("w3", "l0")],
    );
    let outcome = apply(
        &mut state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(Reported::Whole(disk_layer("l0"))),
                ..Default::default()
            })),
        },
    );
    assert!(
        matches!(outcome, Outcome::Done(_)),
        "whole is taken: {outcome:?}"
    );
    assert!(
        state.segments.iter().all(|segment| matches!(
            &segment.r#use,
            Some(proto::segment::Use::Sealed(sealed)) if sealed.layer == Some(disk_layer("l0"))
        )),
        "every place sealed: {:?}",
        state.segments
    );
}

#[test]
fn a_frozen_layer_never_sealed_anywhere_in_the_chain_is_not_whole() {
    let middle = with(
        &[("l0", Is::Frozen), ("l1", Is::Frozen), ("l2", Is::Live)],
        None,
        None,
        vec![sealed("l0"), held("w1", "l1")],
    );
    assert!(
        not_whole(&middle, "d").is_some(),
        "a frozen layer in the middle whose places w1 holds, which has the disk no more"
    );
}

#[test]
fn a_frozen_layer_being_sealed_by_the_writer_of_a_volume_sharing_it_is_not_refused() {
    let mut state = with(
        &[("l0", Is::Frozen), ("c0", Is::Live)],
        None,
        None,
        vec![held("w1", "l0")],
    );
    state.volumes.push(proto::Volume {
        name: String::from("source"),
        size: 1 << 30,
        chain: vec![chain_layer("l0", Is::Frozen), chain_layer("l1", Is::Live)],
        open: Some(String::from("w1")),
        held: Some(String::from("w1")),
        left: None,
    });
    assert_eq!(
        not_whole(&state, "d"),
        None,
        "w1 froze l0 for the source it has open and is sealing it"
    );
}

fn arriving_machine(disk: &str, from: &str) -> proto::Placed {
    proto::Placed {
        id: String::from("m"),
        shape: Some(model::Shape {
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: String::from("root"),
                    disk: String::from(disk),
                    ..Default::default()
                })),
            }],
            ..Default::default()
        }),
        arriving: Some(proto::Arriving {
            from: String::from(from),
        }),
        ..Default::default()
    }
}

#[test]
fn a_disk_whose_machine_is_arriving_or_whose_let_go_is_under_way_is_not_let_go() {
    let mut arriving = with(
        &[("l0", Is::Live)],
        Some("w2"),
        Some("w2"),
        vec![held("w2", "l0")],
    );
    arriving.machines.push(arriving_machine("d", "w1"));
    assert_eq!(
        not_let_go(&arriving, "d"),
        Some(model::DiskNotLetGo {
            disk: String::from("d"),
            worker: String::from("w1"),
        }),
        "its machine is on its way from w1"
    );
    let letting_go = with(
        &[("l0", Is::Live)],
        None,
        Some("w1"),
        vec![held("w1", "l0")],
    );
    assert_eq!(
        not_let_go(&letting_go, "d"),
        Some(model::DiskNotLetGo {
            disk: String::from("d"),
            worker: String::from("w1"),
        }),
        "held, open no more, its live layer not whole yet"
    );
    let cases = [
        (
            "running: open where it is held",
            with(
                &[("l0", Is::Live)],
                Some("w1"),
                Some("w1"),
                vec![held("w1", "l0")],
            ),
        ),
        (
            "let go whole: sealed, held nowhere",
            with(
                &[("l0", Is::Frozen), ("l1", Is::Live)],
                None,
                None,
                vec![sealed("l0")],
            ),
        ),
        (
            "held with an empty live layer (let_go's own case)",
            with(&[("l0", Is::Live)], None, Some("w1"), Vec::new()),
        ),
        (
            "never attached",
            with(&[("l0", Is::Live)], None, None, Vec::new()),
        ),
    ];
    for (case, state) in cases {
        assert_eq!(not_let_go(&state, "d"), None, "{case}");
    }
}

/// A machine arriving on w1 and stopped there: the stop ends `arriving` at
/// once, and its disk stays open on w1 until w1 says the machine stopped,
/// after w1 let the disk go (unfrozen, as its machine never ran there).
#[test]
fn probe_a_disk_whose_arriving_machine_is_being_stopped() {
    let mut state = with(
        &[("l0", Is::Live)],
        Some("w1"),
        Some("w1"),
        vec![held("w1", "l0")],
    );
    let mut machine = arriving_machine("d", "w0");
    machine.on = Some(String::from("w1"));
    machine.set_wanted(Phase::Stopped);
    machine.set_phase(Phase::Running);
    machine.arriving = None;
    state.machines.push(machine);
    eprintln!(
        "PROBE945b not_let_go={:?} not_whole={:?}",
        not_let_go(&state, "d"),
        not_whole(&state, "d")
    );
}
