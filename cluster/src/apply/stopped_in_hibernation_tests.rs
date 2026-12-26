//! From the eleventh rules a machine stopped while its own hibernation was
//! under way keeps no point to carry on from, so its next start starts it
//! afresh; one made from a point keeps that point. Below them, as before.

use super::*;

fn machine(rules: u32, from: &str, wanted: Phase, kept_point: bool) -> State {
    let mut state = held::with(
        proto::State {
            rules,
            ..Default::default()
        },
        vec![proto::Placed {
            id: String::from("mch_h"),
            phase: Phase::Running as i32,
            wanted: wanted as i32,
            on: Some(String::from("w1")),
            from: Some(String::from(from)),
            ..Default::default()
        }],
    );
    if kept_point {
        let Ok(_) = state.put::<Points>(model::Point {
            id: String::from(from),
            ..Default::default()
        });
    }
    state
}

fn stopped(state: &mut State) -> Option<String> {
    let outcome = apply_to(
        state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(proto::reported::Reported::Transition(proto::Transition {
                    machine: String::from("mch_h"),
                    to: Phase::Stopped as i32,
                    on: String::from("w1"),
                })),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    held::machine(state, 0).from
}

#[test]
fn from_the_eleventh_rules_a_machine_stopped_in_its_hibernation_keeps_no_point_to_carry_on_from() {
    let mut state = machine(crate::rules::ELEVENTH, "mch_h.h1", Phase::Hibernated, false);
    assert_eq!(stopped(&mut state), None);
}

#[test]
fn a_machine_made_from_a_point_and_stopped_before_it_ran_keeps_its_point() {
    let mut state = machine(crate::rules::ELEVENTH, "pnt_p", Phase::Running, true);
    assert_eq!(stopped(&mut state).as_deref(), Some("pnt_p"));
}

#[test]
fn below_the_eleventh_rules_a_machine_stopped_in_its_hibernation_keeps_its_from_as_before() {
    let mut state = machine(10, "mch_h.h1", Phase::Hibernated, false);
    assert_eq!(stopped(&mut state).as_deref(), Some("mch_h.h1"));
}

#[test]
fn a_machine_made_from_a_point_that_carries_a_kept_hibernation_keeps_its_from() {
    let mut state = machine(
        crate::rules::ELEVENTH,
        "m1.hibernate.1",
        Phase::Running,
        false,
    );
    let Ok(_) = state.put::<Taken>(proto::PointTaken {
        point: String::from("m1.hibernate.1"),
        kept: true,
        machine: String::from("m1"),
        ..Default::default()
    });
    assert_eq!(stopped(&mut state).as_deref(), Some("m1.hibernate.1"));
}

#[test]
fn a_hibernation_cut_before_it_was_kept_is_no_point_to_carry_on_from() {
    let mut state = machine(crate::rules::ELEVENTH, "mch_h.h1", Phase::Hibernated, false);
    let Ok(_) = state.put::<Taken>(proto::PointTaken {
        point: String::from("mch_h.h1"),
        kept: false,
        machine: String::from("mch_h"),
        ..Default::default()
    });
    assert_eq!(stopped(&mut state), None);
}
