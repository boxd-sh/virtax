//! From the fifth rules the points stand in the order they were captured
//! in, by the numbers kept beside them, whatever their ids or places.

use super::*;
use crate::state::points::holding;

fn point(id: &str, disk: &str) -> model::Point {
    model::Point {
        id: String::from(id),
        of: String::from("mch_1"),
        disks: vec![model::PointDisk {
            name: String::from("boot"),
            disk: String::from(disk),
        }],
        ..Default::default()
    }
}

fn order(state: &State) -> Vec<String> {
    state
        .taken_order::<Points>()
        .map(|point| point.id.clone())
        .collect()
}

fn first_holding(state: &State, disk: &str) -> Option<String> {
    let disk = String::from(disk);
    state
        .in_taken_order::<Points>(
            state
                .table::<Points>()
                .by_in_order::<ByDisk>(disk.clone()..=disk),
        )
        .first()
        .map(|point| point.id.clone())
}

#[test]
fn from_the_fifth_rules_the_points_stand_in_the_order_they_were_captured_in() {
    let mut state = holding(
        proto::State {
            rules: 5,
            ..Default::default()
        },
        [],
        [],
    );
    for id in ["pnt_c", "pnt_a", "pnt_b"] {
        let Ok(_) = state.put::<Points>(point(id, "dsk_1"));
    }
    assert_eq!(order(&state), ["pnt_c", "pnt_a", "pnt_b"]);
    assert_eq!(first_holding(&state, "dsk_1").as_deref(), Some("pnt_c"));
    state.delete::<Points>(&String::from("pnt_c"));
    let Ok(_) = state.put::<Points>(point("pnt_c", "dsk_1"));
    assert_eq!(
        order(&state),
        ["pnt_a", "pnt_b", "pnt_c"],
        "a point made again stands last"
    );
    assert_eq!(
        first_holding(&state, "dsk_1").as_deref(),
        Some("pnt_a"),
        "the disk is held by the point captured first"
    );
    let Ok(_) = state.put::<Points>(model::Point {
        ready: true,
        ..point("pnt_a", "dsk_1")
    });
    assert_eq!(
        order(&state),
        ["pnt_a", "pnt_b", "pnt_c"],
        "a point written again keeps its number"
    );
}

#[test]
fn at_the_raise_the_points_are_numbered_in_the_order_they_stand() {
    let mut state = holding(
        proto::State {
            rules: 4,
            ..Default::default()
        },
        [point("pnt_b", "dsk_1"), point("pnt_a", "dsk_2")],
        [],
    );
    crate::state::taken::numbered::<Points>(&mut state);
    state.agreed_mut().rules = 5;
    assert_eq!(order(&state), ["pnt_b", "pnt_a"]);
    let Ok(_) = state.put::<Points>(point("pnt_0", "dsk_3"));
    assert_eq!(
        order(&state),
        ["pnt_b", "pnt_a", "pnt_0"],
        "a point captured after the raise stands last"
    );
}

fn failing(rules: u32) -> State {
    let mut state = holding(
        proto::State {
            rules,
            disks: vec![
                model::Disk {
                    id: String::from("dsk_frozen"),
                    ..Default::default()
                },
                model::Disk {
                    id: String::from("dsk_made"),
                    ready: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        [model::Point {
            disks: vec![
                model::PointDisk {
                    name: String::from("boot"),
                    disk: String::from("dsk_frozen"),
                },
                model::PointDisk {
                    name: String::from("data"),
                    disk: String::from("dsk_made"),
                },
            ],
            ..point("pnt_lost", "dsk_frozen")
        }],
        [],
    );
    fail_points(&mut state);
    state
}

#[test]
fn from_the_fifth_rules_a_point_that_fails_leaves_each_disk_it_froze_failed() {
    let state = failing(5);
    assert!(
        state
            .table::<Points>()
            .get(&String::from("pnt_lost"))
            .unwrap()
            .failed
            .is_some()
    );
    let frozen = &state.disks[0];
    assert!(!frozen.ready);
    assert_eq!(
        frozen.failed.as_deref(),
        Some(
            "its point pnt_lost failed: its machine was removed before the point's state was kept"
        ),
        "whoever waits for the disk hears it could not be made"
    );
    assert!(
        state.disks[1].ready && state.disks[1].failed.is_none(),
        "a disk made already stays as it is"
    );
}

#[test]
fn below_the_fifth_rules_a_point_that_fails_leaves_its_disks_as_they_were() {
    let state = failing(4);
    assert!(state.disks.iter().all(|disk| disk.failed.is_none()));
}
