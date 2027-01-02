use super::*;
use crate::state::Images;
use std::sync::atomic::{AtomicU64, Ordering};

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Every report of these tests is numbered after the last, so that none is
/// taken for one said already.
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done(state: &mut State, what: &str, of: Change) {
    if let Outcome::Refused(refusal) = apply_to(state, change(of)) {
        panic!("{what}: refused: {refusal:?}");
    }
}

fn report(state: &mut State, by: &str, reported: Reported) -> Outcome {
    apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(by),
            incarnation: 1,
            sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
            made_of: None,
        })),
    )
}

/// `reported` unstamped, as a worker sends a grant and its asks for room:
/// the node is the one its body names.
fn unstamped(state: &mut State, reported: Reported) -> Outcome {
    apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })),
    )
}

/// Workers w1 and w2 at `rules`; disks X and Y made from one image, which
/// w1 resolved: X makes the image's layer, and Y waits for it.
fn cluster(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    for (name, at) in [("w1", "10.0.0.1"), ("w2", "10.0.0.2")] {
        done(
            &mut state,
            name,
            Change::Join(proto::JoinNode {
                name: String::from(name),
                at: String::from(at),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(proto::Applies { from: 5, to: rules }),
                has: Some(virtax_machine::proto::Has {
                    architecture: virtax_machine::proto::Architecture::X8664 as i32,
                    interrupt_controllers: Vec::new(),
                }),
            }),
        );
    }
    for disk in ["X", "Y"] {
        done(
            &mut state,
            disk,
            Change::DiskFromImage(proto::DiskFromImage {
                id: String::from(disk),
                image: String::from("alpine:3.20"),
                live: format!("{disk}-live"),
                ..Default::default()
            }),
        );
        let resolved = Reported::Resolved(proto::reported::Resolved {
            conversion: 0,
            disk: String::from(disk),
            digest: String::from(DIGEST),
        });
        if let Outcome::Refused(refusal) = report(&mut state, "w1", resolved) {
            panic!("{disk} resolved: {refusal:?}");
        }
    }
    assert_eq!(maker(&state), "X");
    state
}

/// w1 found dead, drained and gone from the cluster.
fn left(state: &mut State) {
    done(
        state,
        "found dead",
        Change::Health(proto::FoundHealth {
            node: String::from("w1"),
            found: proto::Found::Dead as i32,
        }),
    );
    done(
        state,
        "drain",
        Change::Drain(proto::DrainNode {
            node: String::from("w1"),
        }),
    );
    done(
        state,
        "leave",
        Change::Leave(proto::LeaveNode {
            node: String::from("w1"),
        }),
    );
    assert!(member_at(state, "w1").is_err(), "w1 has left");
}

fn maker(state: &State) -> String {
    state
        .table::<Images>()
        .get(&String::from(DIGEST))
        .map(|image| image.maker.clone())
        .unwrap_or_default()
}

fn image_layer(state: &State) -> String {
    state
        .table::<Images>()
        .get(&String::from(DIGEST))
        .map(|image| image.layer.clone())
        .unwrap_or_default()
}

fn ready(state: &State) -> Reported {
    Reported::Ready(proto::ReadyDisk {
        disk: String::from("X"),
        size: 1 << 30,
        says: None,
        layer: image_layer(state),
        conversion: 0,
    })
}

fn failed() -> Reported {
    Reported::Failed(proto::reported::Failed {
        failed: String::from("X"),
        why: String::from("the fetch was cut off"),
    })
}

fn grant(state: &State) -> Reported {
    Reported::Granted(proto::reported::Granted {
        runs: Vec::new(),
        granted: Some(proto::Segment {
            on: String::from("pool-a"),
            at: 9,
            r#use: None,
        }),
        to: Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Disk(image_layer(state))),
        }),
        by: String::from("w1"),
        also: Vec::new(),
    })
}

fn disk(state: &State, id: &str) -> (bool, bool) {
    let disk = disk_at(state, id).expect("the disk is known");
    (disk.ready, disk.failed.is_some())
}

/// `reported` from w1, which has left: refused as no member's, with the
/// state exactly as it was.
fn refused(state: &mut State, what: &str, reported: Reported) {
    let before = state.encode();
    match report(state, "w1", reported) {
        Outcome::Refused(refusal) => {
            assert_eq!(refusal.detail_type, "virtax.cluster.NotAMember", "{what}");
        }
        Outcome::Done(answer) => panic!("{what}: taken from a node that left: {answer:?}"),
    }
    assert!(state.encode() == before, "{what}: the state is as it was");
}

#[test]
fn from_the_seventeenth_rules_a_worker_that_left_can_neither_make_fail_nor_take_a_place() {
    let mut state = cluster(crate::rules::SEVENTEENTH);
    left(&mut state);
    let late = ready(&state);
    refused(&mut state, "a late ready", late);
    assert_eq!(disk(&state, "X"), (false, false));
    refused(&mut state, "a late failure, the making under way", failed());
    assert_eq!(disk(&state, "X"), (false, false));
    assert_eq!(disk(&state, "Y"), (false, false), "Y still waits");
    assert_eq!(maker(&state), "X", "the image is not given up");
    let late = grant(&state);
    refused(&mut state, "a late grant", late);
    assert!(
        state.segments().at("pool-a", 9).is_none(),
        "the place stays free"
    );
    let made = ready(&state);
    if let Outcome::Refused(refusal) = report(&mut state, "w2", made) {
        panic!("w2's ready: {refusal:?}");
    }
    assert_eq!(disk(&state, "X"), (true, false));
    refused(&mut state, "a late failure of the disk w2 made", failed());
    assert_eq!(disk(&state, "X"), (true, false), "X stays ready");
    assert!(!disk(&state, "Y").1, "Y is not failed");
}

#[test]
fn a_member_s_ready_failure_and_grant_just_before_it_leaves_still_count() {
    let mut state = cluster(crate::rules::SEVENTEENTH);
    let grant = grant(&state);
    if let Outcome::Refused(refusal) = report(&mut state, "w1", grant) {
        panic!("w1's grant: {refusal:?}");
    }
    assert!(
        state.segments().at("pool-a", 9).is_some(),
        "the place is taken"
    );
    if let Outcome::Refused(refusal) = report(&mut state, "w1", failed()) {
        panic!("w1's failure: {refusal:?}");
    }
    assert_eq!(disk(&state, "X"), (false, true));
    assert_eq!(disk(&state, "Y"), (false, true), "the image is given up");

    let mut state = cluster(crate::rules::SEVENTEENTH);
    let ready = ready(&state);
    if let Outcome::Refused(refusal) = report(&mut state, "w1", ready) {
        panic!("w1's ready: {refusal:?}");
    }
    assert_eq!(disk(&state, "X"), (true, false));
    left(&mut state);
    assert_eq!(disk(&state, "X"), (true, false), "what it said stays");
}

#[test]
fn below_the_seventeenth_rules_a_late_failure_from_a_worker_that_left_is_taken_as_before() {
    let mut state = cluster(crate::rules::SEVENTEENTH - 1);
    left(&mut state);
    if let Outcome::Refused(refusal) = report(&mut state, "w1", failed()) {
        panic!("below 17 the failure is taken: {refusal:?}");
    }
    assert_eq!(disk(&state, "X"), (false, true));
    assert_eq!(disk(&state, "Y"), (false, true));
}

#[test]
fn from_the_seventeenth_rules_a_left_worker_s_unstamped_grant_and_room_are_refused_as_it_sends_them()
 {
    let mut state = cluster(crate::rules::SEVENTEENTH);
    left(&mut state);
    let said = [
        ("its grant", grant(&state)),
        (
            "its ask for room",
            Reported::RoomWanted(proto::reported::RoomWanted {
                node: String::from("w1"),
            }),
        ),
        (
            "its room given back",
            Reported::RoomGiven(proto::reported::RoomGiven {
                node: String::from("w1"),
                piece: Some(proto::PoolStretch {
                    pool: String::from("pool-a"),
                    from: 0,
                    to: 1 << 30,
                }),
            }),
        ),
    ];
    for (what, reported) in said {
        let before = state.encode();
        match unstamped(&mut state, reported) {
            Outcome::Refused(refusal) => {
                assert_eq!(refusal.detail_type, "virtax.cluster.NotAMember", "{what}");
            }
            Outcome::Done(answer) => panic!("{what}: taken from a node that left: {answer:?}"),
        }
        assert!(state.encode() == before, "{what}: the state is as it was");
    }
    assert!(
        state.segments().at("pool-a", 9).is_none(),
        "the place stays free"
    );
}

#[test]
fn a_member_s_unstamped_grant_is_taken() {
    let mut state = cluster(crate::rules::SEVENTEENTH);
    let grant = grant(&state);
    if let Outcome::Refused(refusal) = unstamped(&mut state, grant) {
        panic!("w1's grant: {refusal:?}");
    }
    assert!(
        state.segments().at("pool-a", 9).is_some(),
        "the place is taken"
    );
}
