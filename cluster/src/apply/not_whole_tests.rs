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
            "a frozen disk, a point's: no live layer",
            with(&[("l0", Is::Frozen)], None, None, vec![held("w1", "l0")]),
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
