//! From the ninth rules a place a member holds is free again only once it
//! says it writes there no more; below them nothing changes. Each way the
//! cluster frees a held place, and where it is tried:
//! - the collection, of a layer nothing names: a disk removed while it is
//!   made, a point removed while its state is written (here);
//! - RemoveDisk of a disk a worker still has, unplugged (here);
//! - a point failed before its state is kept (here);
//! - the holder's GivenBack (here, and `pool::given_back_tests`);
//! - the holder's Local, of what its storage no longer keeps (here, for a
//!   disk layer);
//! - the holder's Kept or Whole of a point no longer known (here);
//! - the holder's Whole naming its places, which frees its other ones
//!   (`whole` and its tests);
//! - the holder's Stayed of a move called off, for the point the move took
//!   (`move_called_off_tests::a_move_called_off_at_the_switch_gives_back_what_was_taken_for_it`);
//! - the holder leaving the cluster, without a word (here).
//!
//! From the ninth rules a report frees or seals only the places its own
//! worker holds, whatever it says of the layer: a Kept or Whole of a point
//! no longer known, a Stayed, and a Whole or Kept that names no places
//! leave another worker's held places of the layer held (here, "another
//! worker's").
#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::*;
use crate::state::runs::PLACE;
use prost::Message;
use proto::segment::Use;
use proto::stored_layer_name::Name;

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

/// w1's next report: each one later than the last, as a worker's are.
fn report(state: &mut State, reported: Reported) -> Outcome {
    report_by(state, "w1", reported)
}

/// `by`'s next report.
fn report_by(state: &mut State, by: &str, reported: Reported) -> Outcome {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(by),
            incarnation: 1,
            sequence: SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ..Default::default()
        })),
    )
}

fn cluster(rules: u32) -> State {
    let mut state = State::default().with_rules(rules);
    done::<proto::Member>(apply_to(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    done::<model::Network>(apply_to(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            extern_: None,
            own: None,
            id: String::from("n1"),
            made: None,
            described: None,
            range: None,
        })),
    ));
    state
}

fn create_disk(state: &mut State, id: &str) {
    done::<model::Disk>(apply_to(
        state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
        })),
    ));
}

fn ready_disk(state: &mut State, id: &str) {
    create_disk(state, id);
    done::<model::Disk>(report(
        state,
        Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            layer: String::new(),
            disk: String::from(id),
            size: 0,
            says: None,
        }),
    ));
}

fn disk_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::Disk(String::from(name))),
    }
}

fn state_layer(point: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::State(String::from(point))),
    }
}

fn at(place: u64) -> proto::SegmentAt {
    proto::SegmentAt {
        on: String::from("pool-a"),
        at: place * PLACE,
    }
}

/// w1 grants itself places `first..first + count` for `layer`.
fn grant(state: &mut State, layer: proto::StoredLayerName, first: u64, count: u64) {
    grant_by(state, "w1", layer, first, count);
}

/// `by` grants itself places `first..first + count` for `layer`.
fn grant_by(state: &mut State, by: &str, layer: proto::StoredLayerName, first: u64, count: u64) {
    let mut places = (first..first + count).map(|place| proto::Segment {
        on: String::from("pool-a"),
        at: place * PLACE,
        r#use: None,
    });
    let granted = places.next();
    done::<proto::Noted>(report_by(
        state,
        by,
        Reported::Granted(proto::reported::Granted {
            runs: Vec::new(),
            granted,
            to: Some(layer),
            by: String::from(by),
            also: places.collect(),
        }),
    ));
}

fn give_back(state: &mut State, layer: proto::StoredLayerName, first: u64, count: u64) {
    give_back_by(state, "w1", layer, first, count);
}

fn give_back_by(
    state: &mut State,
    by: &str,
    layer: proto::StoredLayerName,
    first: u64,
    count: u64,
) {
    done::<proto::Noted>(report_by(
        state,
        by,
        Reported::GivenBack(proto::reported::GivenBack {
            layer: Some(layer),
            segments: (first..first + count).map(at).collect(),
            node: String::from(by),
            runs: Vec::new(),
        }),
    ));
}

/// Who holds the place `place`, `None` when it is free or no longer
/// listed, and a panic when it is sealed.
fn holder(state: &State, place: u64) -> Option<String> {
    let segment = state
        .segments()
        .iter()
        .find(|segment| segment.at == place * PLACE)?;
    match &segment.r#use {
        Some(Use::Held(held)) => Some(held.by.clone()),
        Some(Use::Free(_)) | None => None,
        Some(Use::Sealed(_)) => panic!("the place {place} is sealed"),
    }
}

fn holders(state: &State, first: u64, count: u64) -> Vec<Option<String>> {
    (first..first + count)
        .map(|place| holder(state, place))
        .collect()
}

fn remove_disk(state: &mut State, id: &str) {
    done::<proto::Removed>(apply_to(
        state,
        change(Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from(id),
        })),
    ));
}

/// What a removal leaves of w1's places: below the ninth rules they are
/// free at once; from them w1 holds them until it gives them back.
fn held_until_given_back(state: &mut State, rules: u32, layer: proto::StoredLayerName) {
    let w1 = Some(String::from("w1"));
    if rules < 9 {
        assert_eq!(holders(state, 0, 3), [None, None, None]);
        return;
    }
    assert_eq!(holders(state, 0, 3), [w1.clone(), w1.clone(), w1.clone()]);
    give_back(state, layer.clone(), 1, 1);
    assert_eq!(holders(state, 0, 3), [w1.clone(), None, w1]);
    give_back(state, layer.clone(), 0, 3);
    assert_eq!(holders(state, 0, 3), [None, None, None]);
    assert!(!state.segments().has_layer(&layer));
}

#[test]
fn a_disk_removed_while_it_is_made_leaves_its_maker_s_places_held_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = cluster(rules);
        create_disk(&mut state, "d1");
        let Ok(_) = state.put::<crate::state::Images>(proto::ImageLayer {
            digest: String::from("sha256:aa"),
            layer: String::from("d1-base"),
            maker: String::from("d1"),
            made: false,
            ..Default::default()
        });
        let Ok(_) = state.put::<crate::state::Makings>(proto::Making {
            disk: String::from("d1"),
            digest: String::from("sha256:aa"),
            ..Default::default()
        });
        grant(&mut state, disk_layer("d1-base"), 0, 3);
        remove_disk(&mut state, "d1");
        assert_eq!(state.table::<crate::state::Images>().len(), 0, "at {rules}");
        assert!(
            state
                .table::<crate::state::Makings>()
                .get(&String::from("d1"))
                .is_none()
        );
        held_until_given_back(&mut state, rules, disk_layer("d1-base"));
    }
}

#[test]
fn a_disk_removed_while_a_worker_still_has_it_leaves_its_live_layer_held_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = cluster(rules);
        ready_disk(&mut state, "d1");
        edit_volume(&mut state, "d1", |volume| {
            volume.held = Some(String::from("w1"))
        });
        grant(&mut state, disk_layer("d1-live"), 0, 3);
        remove_disk(&mut state, "d1");
        assert!(volume(&state, "d1").is_none(), "at {rules}");
        held_until_given_back(&mut state, rules, disk_layer("d1-live"));
    }
}

fn efi_machine(id: &str, disk: &str) -> proto::Change {
    change(Change::CreateMachine(proto::CreateMachine {
        id: String::from(id),
        made: None,
        start: Some(model::Start {
            from: Some(model::start::From::Efi(model::FromEfi {
                architecture: None,
                disk: String::from(disk),
                size: Some(model::Size {
                    cpus: 2,
                    memory: 1 << 30,
                    most: None,
                }),
            })),
        }),
        described: None,
        devices: vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                name: String::from("eth0"),
                network: String::from("n1"),
                address: String::from("10.1.0.2"),
                egress: None,
                names: Vec::new(),
                ..Default::default()
            })),
        }],
        on: String::from("w1"),
    }))
}

fn transition(state: &mut State, machine: &str, to: Phase) {
    done::<proto::Placed>(report(
        state,
        Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to as i32,
            on: String::from("w1"),
        }),
    ));
}

#[test]
fn a_point_failed_before_its_state_is_kept_leaves_the_writer_s_places_held_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = cluster(rules);
        ready_disk(&mut state, "d1");
        done::<proto::Placed>(apply_to(&mut state, efi_machine("m1", "d1")));
        transition(&mut state, "m1", Phase::Running);
        let disks = blocks(held::machine(&state, 0).shape.as_ref())
            .map(|block| proto::CapturedDisk {
                name: block.name.clone(),
                disk: String::from("p1-disk"),
                live: String::from("p1-live"),
            })
            .collect();
        done::<model::Point>(apply_to(
            &mut state,
            change(Change::CaptureMachine(proto::CaptureMachine {
                machine: String::from("m1"),
                point: String::from("p1"),
                disks,
                ..Default::default()
            })),
        ));
        done::<proto::Noted>(report(
            &mut state,
            Reported::Taken(proto::TakenHere {
                point: String::from("p1"),
                of: Some(proto::Taken::default()),
                machine: String::new(),
            }),
        ));
        grant(&mut state, state_layer("p1"), 0, 3);
        done::<proto::Wanted>(apply_to(
            &mut state,
            change(Change::StopMachine(proto::StopMachine {
                machine: String::from("m1"),
                force: true,
                grace: 0,
            })),
        ));
        transition(&mut state, "m1", Phase::Stopped);
        let failed = state
            .table::<Points>()
            .in_order()
            .find(|point| point.id == "p1")
            .and_then(|point| point.failed.clone());
        assert!(failed.is_some(), "at {rules}");
        held_until_given_back(&mut state, rules, state_layer("p1"));
    }
}

/// d1 removed while w1 still had it, at the ninth rules: w1 holds three
/// places of its live layer.
fn removed_held() -> State {
    let mut state = cluster(9);
    ready_disk(&mut state, "d1");
    edit_volume(&mut state, "d1", |volume| {
        volume.held = Some(String::from("w1"))
    });
    grant(&mut state, disk_layer("d1-live"), 0, 3);
    remove_disk(&mut state, "d1");
    state
}

#[test]
fn a_holder_that_leaves_loses_the_places_of_a_layer_nothing_names_without_giving_them_back() {
    let mut state = removed_held();
    for change_of in [
        Change::Drain(proto::DrainNode {
            node: String::from("w1"),
        }),
        Change::Leave(proto::LeaveNode {
            node: String::from("w1"),
        }),
    ] {
        let outcome = apply_to(&mut state, change(change_of));
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    }
    assert_eq!(holders(&state, 0, 3), [None, None, None]);
}

/// What in a Local frees a disk layer's held places, from the ninth rules:
/// the place is held by the worker that says the Local; the grant came in a
/// report of that worker no later than the incarnation and sequence the
/// Local names; nothing refers to the layer; and the Local says the storage
/// does not keep the layer (left out of `layers`, or, with `changed`, named
/// in `not_kept`). A Local told before the grant, or one that keeps the
/// layer, frees nothing.
#[test]
fn from_the_ninth_rules_a_worker_whose_storage_no_longer_keeps_a_disk_layer_nothing_names_lets_it_go()
 {
    let mut state = removed_held();
    let local = |incarnation: u64, layers: Vec<proto::StoredLayerName>| {
        Reported::Local(proto::reported::Local {
            layers,
            incarnation,
            sequence: u64::MAX,
            ..Default::default()
        })
    };
    let w1 = || Some(String::from("w1"));
    done::<proto::Noted>(report(&mut state, local(0, Vec::new())));
    assert_eq!(
        holders(&state, 0, 3),
        [w1(), w1(), w1()],
        "told before the grant"
    );
    done::<proto::Noted>(report(&mut state, local(1, vec![disk_layer("d1-live")])));
    assert_eq!(holders(&state, 0, 3), [w1(), w1(), w1()], "kept");
    done::<proto::Noted>(report(&mut state, local(1, Vec::new())));
    assert_eq!(holders(&state, 0, 3), [None, None, None]);
}

/// m1 running on w1 of d1, captured to p1, whose state w1 writes at places
/// 0 to 2. p1's own disk is only layers frozen in d1 too: its removal
/// leaves its state alone to the collection.
fn captured(rules: u32) -> State {
    let mut state = cluster(rules);
    ready_disk(&mut state, "d1");
    done::<proto::Placed>(apply_to(&mut state, efi_machine("m1", "d1")));
    transition(&mut state, "m1", Phase::Running);
    let disks = blocks(held::machine(&state, 0).shape.as_ref())
        .map(|block| proto::CapturedDisk {
            name: block.name.clone(),
            disk: String::from("p1-disk"),
            live: String::from("p1-live"),
        })
        .collect();
    done::<model::Point>(apply_to(
        &mut state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from("p1"),
            disks,
            ..Default::default()
        })),
    ));
    done::<proto::Noted>(report(
        &mut state,
        Reported::Taken(proto::TakenHere {
            point: String::from("p1"),
            of: Some(proto::Taken::default()),
            machine: String::new(),
        }),
    ));
    grant(&mut state, state_layer("p1"), 0, 3);
    state
}

#[test]
fn a_point_removed_while_it_is_written_leaves_its_state_held_until_its_writer_says_so() {
    let kept = || Reported::Kept(String::from("p1"));
    let whole = || Reported::Whole(state_layer("p1"));
    for (rules, said) in [(8, kept()), (9, kept()), (8, whole()), (9, whole())] {
        let mut state = captured(rules);
        done::<proto::Removed>(apply_to(
            &mut state,
            change(Change::RemovePoint(proto::RemovePoint {
                point: String::from("p1"),
            })),
        ));
        let w1 = || Some(String::from("w1"));
        assert_eq!(holders(&state, 0, 3), [w1(), w1(), w1()], "at {rules}");
        done::<proto::Noted>(report(&mut state, said));
        assert_eq!(holders(&state, 0, 3), [None, None, None], "at {rules}");
    }
}

/// What the place `place` is used for: `free` (or no longer listed),
/// `sealed`, or the worker that holds it.
fn used(state: &State, first: u64, count: u64) -> Vec<String> {
    (first..first + count)
        .map(|place| {
            match state
                .segments()
                .iter()
                .find(|segment| segment.at == place * PLACE)
                .and_then(|segment| segment.r#use.as_ref())
            {
                Some(Use::Held(held)) => held.by.clone(),
                Some(Use::Sealed(_)) => String::from("sealed"),
                Some(Use::Free(_)) | None => String::from("free"),
            }
        })
        .collect()
}

fn join(state: &mut State, name: &str) {
    done::<proto::Member>(apply_to(
        state,
        change(Change::Join(proto::JoinNode {
            name: String::from(name),
            at: String::from("10.0.0.2"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| String::from(*word)).collect()
}

#[test]
fn another_worker_s_places_of_a_point_no_longer_known_stay_held_at_its_kept_or_whole_from_the_ninth_rules()
 {
    let kept = || Reported::Kept(String::from("p1"));
    let whole = || Reported::Whole(state_layer("p1"));
    for (rules, said) in [(8, kept()), (9, kept()), (8, whole()), (9, whole())] {
        let mut state = captured(rules);
        join(&mut state, "w2");
        grant_by(&mut state, "w2", state_layer("p1"), 3, 2);
        done::<proto::Removed>(apply_to(
            &mut state,
            change(Change::RemovePoint(proto::RemovePoint {
                point: String::from("p1"),
            })),
        ));
        done::<proto::Noted>(report(&mut state, said));
        let others = match rules {
            9 => words(&["w2", "w2"]),
            _ => words(&["free", "free"]),
        };
        assert_eq!(used(&state, 0, 3), words(&["free"; 3]), "at {rules}");
        assert_eq!(used(&state, 3, 2), others, "at {rules}");
        give_back_by(&mut state, "w2", state_layer("p1"), 3, 2);
        assert_eq!(used(&state, 3, 2), words(&["free"; 2]), "at {rules}");
    }
}

#[test]
fn another_worker_s_places_of_a_layer_told_whole_naming_no_places_stay_held_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = cluster(rules);
        join(&mut state, "w2");
        create_disk(&mut state, "d1");
        grant(&mut state, disk_layer("d1-base"), 0, 3);
        grant_by(&mut state, "w2", disk_layer("d1-base"), 3, 2);
        done::<proto::Noted>(report(&mut state, Reported::Whole(disk_layer("d1-base"))));
        let others = match rules {
            9 => words(&["w2", "w2"]),
            _ => words(&["sealed", "sealed"]),
        };
        assert_eq!(used(&state, 0, 3), words(&["sealed"; 3]), "at {rules}");
        assert_eq!(used(&state, 3, 2), others, "at {rules}");
        if rules == 9 {
            give_back_by(&mut state, "w2", disk_layer("d1-base"), 3, 2);
            assert_eq!(used(&state, 3, 2), words(&["free"; 2]));
        }
    }
}

#[test]
fn another_worker_s_places_of_a_point_told_kept_naming_no_places_stay_held_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = captured(rules);
        join(&mut state, "w2");
        grant_by(&mut state, "w2", state_layer("p1"), 3, 2);
        done::<proto::Noted>(report(&mut state, Reported::Kept(String::from("p1"))));
        let others = match rules {
            9 => words(&["w2", "w2"]),
            _ => words(&["sealed", "sealed"]),
        };
        assert_eq!(used(&state, 0, 3), words(&["sealed"; 3]), "at {rules}");
        assert_eq!(used(&state, 3, 2), others, "at {rules}");
    }
}

#[test]
fn another_worker_s_places_of_a_move_s_point_stay_held_at_its_stayed_from_the_ninth_rules() {
    for rules in [8, 9] {
        let mut state = cluster(rules);
        join(&mut state, "w2");
        ready_disk(&mut state, "d1");
        done::<proto::Placed>(apply_to(&mut state, efi_machine("m1", "d1")));
        transition(&mut state, "m1", Phase::Running);
        done::<proto::Placed>(apply_to(
            &mut state,
            change(Change::MoveMachine(proto::MoveMachine {
                machine: String::from("m1"),
                to: String::from("w2"),
                held_still_at_most: None,
                draining: String::new(),
            })),
        ));
        done::<proto::Noted>(report(
            &mut state,
            Reported::Taken(proto::TakenHere {
                point: String::from("m1.move.1"),
                of: Some(proto::Taken::default()),
                machine: String::from("m1"),
            }),
        ));
        grant(&mut state, state_layer("m1.move.1"), 0, 3);
        grant_by(&mut state, "w2", state_layer("m1.move.1"), 3, 2);
        done::<proto::Placed>(report(
            &mut state,
            Reported::Stayed(proto::reported::Stayed {
                machine: String::from("m1"),
                why: String::from("the pool is slow"),
                doing: proto::Doing::Move.into(),
                at: None,
                point: String::from("m1.move.1"),
            }),
        ));
        let others = match rules {
            9 => words(&["w2", "w2"]),
            _ => words(&["free", "free"]),
        };
        assert_eq!(used(&state, 0, 3), words(&["free"; 3]), "at {rules}");
        assert_eq!(used(&state, 3, 2), others, "at {rules}");
        give_back_by(&mut state, "w2", state_layer("m1.move.1"), 3, 2);
        assert_eq!(used(&state, 3, 2), words(&["free"; 2]), "at {rules}");
    }
}
