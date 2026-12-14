//! Points and what was taken of them, held as tables: in the order of their
//! keys, as every table stands from the fifth rules, and each write in place
//! is made.

use super::*;
use crate::state::points::{holding, holding_in};

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn point(id: &str) -> model::Point {
    model::Point {
        id: String::from(id),
        of: String::from("mch_1"),
        ..Default::default()
    }
}

fn taken(point: &str, machine: &str, kept: bool) -> proto::PointTaken {
    proto::PointTaken {
        point: String::from(point),
        taken: Some(proto::Taken::default()),
        kept,
        machine: String::from(machine),
    }
}

fn point_ids(state: &State) -> Vec<String> {
    state
        .table::<Points>()
        .in_order()
        .map(|point| point.id.clone())
        .collect()
}

fn taken_points(state: &State) -> Vec<String> {
    state
        .table::<Taken>()
        .in_order()
        .map(|taken| taken.point.clone())
        .collect()
}

#[test]
fn an_updated_point_keeps_its_place() {
    let mut state = holding(
        proto::State::default(),
        [point("pnt_b"), point("pnt_a"), point("pnt_c")],
        [],
    );
    let outcome = apply_to(
        &mut state,
        change(Change::UpdatePoint(proto::UpdatePoint {
            point: String::from("pnt_b"),
            described: Some(model::Described {
                name: Some(String::from("before")),
                ..Default::default()
            }),
        })),
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert_eq!(point_ids(&state), ["pnt_a", "pnt_b", "pnt_c"]);
    assert_eq!(
        state
            .table::<Points>()
            .get(&String::from("pnt_b"))
            .map(|point| point.name.as_str()),
        Some("before")
    );
}

#[test]
fn a_taken_report_keeps_a_known_point_in_its_place_and_puts_a_new_one_last() {
    let mut machine = proto::Placed {
        id: String::from("mch_1"),
        ..Default::default()
    };
    machine.set_phase(Phase::Running);
    machine.set_wanted(Phase::Running);
    let mut state = holding_in(
        crate::apply::held::with(
            proto::State {
                rules: 5,
                ..Default::default()
            },
            vec![machine],
        ),
        [point("pnt_a"), point("pnt_b"), point("pnt_c")],
        [taken("pnt_b", "", false), taken("pnt_a", "", false)],
    );
    let report = |point: &str, layer: &str| {
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Taken(proto::TakenHere {
                point: String::from(point),
                of: Some(proto::Taken {
                    memory: vec![proto::MemoryRegion {
                        layers: vec![String::from(layer)],
                        ..Default::default()
                    }],
                    disks: Vec::new(),
                }),
                machine: String::new(),
            })),
            ..Default::default()
        }))
    };
    for (point, layer) in [("pnt_b", "mem_b"), ("pnt_c", "mem_c")] {
        let outcome = apply_to(&mut state, report(point, layer));
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    }
    assert_eq!(taken_points(&state), ["pnt_a", "pnt_b", "pnt_c"]);
    let memory = state
        .table::<Taken>()
        .get(&String::from("pnt_b"))
        .and_then(|taken| taken.taken.clone())
        .map(|made| made.memory[0].layers.clone());
    assert_eq!(memory, Some(vec![String::from("mem_b")]));
}

/// What a list retain by machine left, row for row: rows tied to no
/// machine, a point with no '.' among them, are never the machine's.
#[test]
fn what_is_taken_out_by_machine_is_what_the_list_retain_took_out() {
    let rows = [
        taken("pnt_plain", "", true),
        taken("mch_1.hibernate.1", "mch_1", false),
        taken("pnt_moved", "mch_1", true),
        taken("mch_2.move.1", "mch_2", false),
        taken("mch_1.move.2", "", false),
        taken("mch_1.hibernate.2", "mch_1", true),
    ];
    let mut listed: Vec<proto::PointTaken> = rows.to_vec();
    listed.sort_by(|one, other| one.point.cmp(&other.point));
    let mut state = holding(proto::State::default(), [], rows);
    let kept = |known: &proto::PointTaken| known.point == "mch_1.hibernate.2";
    listed.retain(|known| known.machine != "mch_1" || kept(known));
    drop_taken_of(&mut state, "mch_1", |_, known| kept(known));
    let held: Vec<proto::PointTaken> = state.table::<Taken>().in_order().cloned().collect();
    assert_eq!(held, listed);
    drop_taken_tied(&mut state, "mch_2.move.1", "mch_1");
    assert_eq!(
        taken_points(&state).len(),
        4,
        "tied to another machine: kept"
    );
    drop_taken_tied(&mut state, "mch_1.move.2", "");
    assert_eq!(
        taken_points(&state),
        ["mch_1.hibernate.2", "mch_2.move.1", "pnt_plain"]
    );
}

#[test]
fn a_point_kept_marks_what_was_taken_of_it_kept_in_its_place() {
    let mut state = holding(
        proto::State::default(),
        [point("pnt_a"), point("pnt_b")],
        [taken("pnt_a", "", false), taken("pnt_b", "", false)],
    );
    let outcome = kept_sealed(&mut state, String::from("pnt_a"));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(taken_points(&state), ["pnt_a", "pnt_b"]);
    let kept: Vec<bool> = state
        .table::<Taken>()
        .in_order()
        .map(|taken| taken.kept)
        .collect();
    assert_eq!(kept, [true, false]);
    assert_eq!(point_ids(&state), ["pnt_a", "pnt_b"], "ready in its place");
    assert!(
        state
            .table::<Points>()
            .get(&String::from("pnt_a"))
            .is_some_and(|point| point.ready),
        "kept, with nothing else to wait for: ready"
    );
}

#[test]
fn a_point_with_nothing_taken_is_ready_once_kept() {
    let mut state = holding(
        proto::State::default(),
        [point("pnt_a"), point("pnt_b")],
        [],
    );
    let outcome = kept_sealed(&mut state, String::from("pnt_b"));
    assert!(outcome.is_ok(), "{outcome:?}");
    let ready: Vec<bool> = state
        .table::<Points>()
        .in_order()
        .map(|point| point.ready)
        .collect();
    assert_eq!(ready, [false, true]);
    assert_eq!(point_ids(&state), ["pnt_a", "pnt_b"]);
}

#[test]
fn a_point_whose_machine_is_gone_before_it_was_kept_fails_and_its_taken_goes() {
    let mut state = holding(
        proto::State::default(),
        [point("pnt_a"), point("pnt_b")],
        [taken("pnt_a", "", false), taken("pnt_b", "", true)],
    );
    fail_points(&mut state);
    let failed: Vec<bool> = state
        .table::<Points>()
        .in_order()
        .map(|point| point.failed.is_some())
        .collect();
    assert_eq!(failed, [true, false]);
    assert_eq!(point_ids(&state), ["pnt_a", "pnt_b"]);
    assert_eq!(taken_points(&state), ["pnt_b"]);
}

#[test]
fn a_disk_two_points_hold_names_the_first_in_blob_order_whatever_its_id() {
    let holding_disk = |id: &str| model::Point {
        disks: vec![model::PointDisk {
            name: String::from("root"),
            disk: String::from("dsk_1"),
        }],
        ..point(id)
    };
    let mut state = holding(
        proto::State {
            ..Default::default()
        },
        [holding_disk("pnt_b"), holding_disk("pnt_a")],
        [],
    );
    let Ok(_) = state.put::<crate::state::Disks>(model::Disk {
        id: String::from("dsk_1"),
        ..Default::default()
    });
    let Outcome::Refused(refusal) = apply_to(
        &mut state,
        change(Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("dsk_1"),
        })),
    ) else {
        panic!("a disk a point holds is not removed");
    };
    let held = model::DiskHeld::decode(refusal.detail.as_slice()).expect("its detail");
    assert_eq!(held.point, "pnt_b");
}

fn worker(name: &str) -> proto::Member {
    proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        ..Default::default()
    }
}

fn placed(id: &str, phase: Phase) -> proto::Placed {
    let mut machine = proto::Placed {
        id: String::from(id),
        on: Some(String::from("w1")),
        ..Default::default()
    };
    machine.set_phase(phase);
    machine.set_wanted(phase);
    machine
}

#[test]
fn a_captured_point_goes_last_whatever_its_id() {
    let mut state = holding_in(
        {
            let mut state = crate::state::members::with_members(
                proto::State {
                    ..Default::default()
                },
                vec![worker("w1")],
            );
            crate::apply::held::put(&mut state, placed("mch_1", Phase::Running));
            state
        },
        [point("pnt_z"), point("pnt_y")],
        [],
    );
    let outcome = apply_to(
        &mut state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("mch_1"),
            point: String::from("pnt_a"),
            made: None,
            described: None,
            disks: Vec::new(),
        })),
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert_eq!(
        state
            .taken_order::<Points>()
            .map(|point| point.id.as_str())
            .collect::<Vec<_>>(),
        ["pnt_z", "pnt_y", "pnt_a"]
    );
}

#[test]
fn a_hidden_point_tied_to_its_hibernating_machine_keeps_its_place() {
    let mut owner = placed("mch_1", Phase::Hibernated);
    owner.from = None;
    let mut state = holding_in(
        {
            let mut state = crate::state::members::with_members(
                proto::State {
                    rules: 5,
                    ..Default::default()
                },
                vec![worker("w1")],
            );
            for machine in [owner, placed("mch_2", Phase::Running)] {
                crate::apply::held::put(&mut state, machine);
            }
            state
        },
        [],
        [
            taken("mch_1.hibernate.1", "", false),
            taken("pnt_x", "mch_2", false),
        ],
    );
    let outcome = apply_to(
        &mut state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Taken(proto::TakenHere {
                point: String::from("mch_1.hibernate.1"),
                of: Some(proto::Taken::default()),
                machine: String::new(),
            })),
            ..Default::default()
        })),
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    let held: Vec<(String, String)> = state
        .table::<Taken>()
        .in_order()
        .map(|taken| (taken.point.clone(), taken.machine.clone()))
        .collect();
    assert_eq!(
        held,
        [
            (String::from("mch_1.hibernate.1"), String::from("mch_1")),
            (String::from("pnt_x"), String::from("mch_2")),
        ]
    );
}

#[test]
fn a_move_ties_what_was_taken_to_its_machine_in_its_place() {
    let mut moving = placed("mch_1", Phase::Running);
    moving.moving = Some(String::from("w2"));
    let mut state = holding_in(
        {
            let mut state = crate::state::members::with_members(
                proto::State {
                    ..Default::default()
                },
                vec![worker("w1"), worker("w2")],
            );
            for machine in [moving, placed("mch_2", Phase::Running)] {
                crate::apply::held::put(&mut state, machine);
            }
            state
        },
        [],
        [
            taken("mch_1.move.1", "", false),
            taken("pnt_x", "mch_2", false),
        ],
    );
    let outcome = apply_to(
        &mut state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Moved(proto::reported::Moved {
                machine: String::from("mch_1"),
                to: String::from("w2"),
                from: String::from("mch_1.move.1"),
            })),
            ..Default::default()
        })),
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    let held: Vec<(String, String)> = state
        .table::<Taken>()
        .in_order()
        .map(|taken| (taken.point.clone(), taken.machine.clone()))
        .collect();
    assert_eq!(
        held,
        [
            (String::from("mch_1.move.1"), String::from("mch_1")),
            (String::from("pnt_x"), String::from("mch_2")),
        ]
    );
}

/// A hibernation called off drops what was taken of the machine's hidden
/// points, but never what was taken of a point that still exists: a capture
/// may reuse the id of a hidden taken point, as a fresh id is checked
/// against the points, not against what was taken.
#[test]
fn a_hibernation_dropped_keeps_what_was_taken_of_a_visible_point_of_its_machine() {
    let mut machine = placed("mch_1", Phase::Running);
    machine.from = Some(String::from("mch_1.hibernate.1"));
    let mut state = holding_in(
        crate::apply::held::with(
            proto::State {
                ..Default::default()
            },
            vec![machine],
        ),
        [point("pnt_v")],
        [
            taken("pnt_v", "mch_1", true),
            taken("mch_1.hibernate.1", "mch_1", false),
            taken("mch_1.hibernate.2", "mch_1", true),
        ],
    );
    let _ = state.put::<Carried>(CarriedPoint::new(
        String::from("pnt_c"),
        String::from("mch_1.hibernate.2"),
    ));
    drop_hibernation(&mut state, "mch_1");
    assert_eq!(taken_points(&state), ["mch_1.hibernate.2", "pnt_v"]);
    assert_eq!(
        crate::apply::held::machine(&state, 0).from,
        None,
        "it carried on from a dropped one"
    );
}

/// A hibernation called off drops only what is tied to its machine: a row
/// of another machine's move, tied to no machine yet, stays, or that
/// machine's move would be refused once it reports where it moved to.
#[test]
fn a_hibernation_dropped_keeps_what_was_taken_of_a_move_tied_to_no_machine() {
    let mut state = holding_in(
        crate::apply::held::with(
            proto::State {
                ..Default::default()
            },
            vec![placed("mch_1", Phase::Running)],
        ),
        [],
        [
            taken("mch_1.hibernate.1", "mch_1", false),
            taken("mz.1", "", false),
        ],
    );
    drop_hibernation(&mut state, "mch_1");
    assert_eq!(taken_points(&state), ["mz.1"]);
}

/// An update answers the point as it is written, each part it sets: the
/// row after the write, never the row before it.
#[test]
fn an_updated_point_is_answered_as_written() {
    let labels = HashMap::from([(String::from("env"), String::from("prod"))]);
    let tags = vec![String::from("nightly")];
    let cases = [
        model::Described {
            name: Some(String::from("renamed")),
            ..Default::default()
        },
        model::Described {
            labels: Some(model::Labels {
                labels: labels.clone(),
            }),
            ..Default::default()
        },
        model::Described {
            tags: Some(model::Tags { tags: tags.clone() }),
            ..Default::default()
        },
    ];
    for described in cases {
        let mut state = holding_in(
            {
                let mut state = crate::state::members::with_members(
                    proto::State {
                        ..Default::default()
                    },
                    vec![worker("w1")],
                );
                crate::apply::held::put(&mut state, placed("mch_1", Phase::Running));
                state
            },
            [point("pnt_b"), point("pnt_a")],
            [],
        );
        let outcome = apply_to(
            &mut state,
            change(Change::UpdatePoint(proto::UpdatePoint {
                point: String::from("pnt_a"),
                described: Some(described.clone()),
            })),
        );
        let Outcome::Done(answer) = outcome else {
            panic!("the update is applied: {outcome:?}");
        };
        let answered: model::Point = answer.decode().expect("a point");
        let written = state
            .table::<Points>()
            .get(&String::from("pnt_a"))
            .cloned()
            .expect("the point");
        assert_eq!(answered, written, "{described:?}: the row as written");
        assert_ne!(
            answered,
            point("pnt_a"),
            "{described:?}: not the row before"
        );
    }
}

/// A hibernation called off drops only what is tied to its own machine:
/// another machine's hibernation, tied to that machine, stays.
#[test]
fn a_hibernation_dropped_keeps_what_another_machine_s_hibernation_took() {
    let mut state = holding_in(
        crate::apply::held::with(
            proto::State {
                ..Default::default()
            },
            vec![
                placed("mch_1", Phase::Running),
                placed("mch_2", Phase::Running),
            ],
        ),
        [],
        [
            taken("mch_1.hibernate.1", "mch_1", false),
            taken("mch_2.hibernate.1", "mch_2", false),
        ],
    );
    drop_hibernation(&mut state, "mch_1");
    assert_eq!(taken_points(&state), ["mch_2.hibernate.1"]);
}

#[test]
fn a_point_ready_before_what_was_taken_of_it_has_its_disk_made_ready_once_that_is_reported() {
    let disk = |id: &str| model::Disk {
        id: String::from(id),
        ..Default::default()
    };
    let ready = |id: &str, disk: &str| model::Point {
        ready: true,
        disks: vec![model::PointDisk {
            name: String::from("boot"),
            disk: String::from(disk),
        }],
        ..point(id)
    };
    let mut state = holding(
        proto::State {
            rules: 5,
            ..Default::default()
        },
        [ready("pnt_a", "dsk_a"), ready("pnt_b", "dsk_b")],
        [],
    );
    for made in [disk("dsk_a"), disk("dsk_b")] {
        let Ok(_) = state.put::<crate::state::Disks>(made);
    }
    let ready_disk = |state: &State, id: &str| {
        state
            .table::<crate::state::Disks>()
            .get(&String::from(id))
            .is_some_and(|disk| disk.ready)
    };
    settle_points(&mut state);
    assert!(
        !ready_disk(&state, "dsk_a") && !ready_disk(&state, "dsk_b"),
        "a ready point with nothing taken of it leaves its disk as it was"
    );
    let Ok(_) = state.put::<Taken>(taken("pnt_a", "", false));
    settle_points(&mut state);
    assert!(
        ready_disk(&state, "dsk_a"),
        "once what was taken of it is held, its disk is ready"
    );
    assert!(
        !ready_disk(&state, "dsk_b"),
        "the other point's disk is left as it was"
    );
}
