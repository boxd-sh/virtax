use super::*;
use crate::apply::{Outcome, apply_to};
use crate::proto::{self, change, reported};
use crate::state::State;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn waiting(sequence: u64, why: &str) -> Change {
    Change {
        change: Some(change::Change::Reported(proto::Reported {
            reported: Some(reported::Reported::Waiting(reported::Waiting {
                machine: String::from("mch_1"),
                why: Some(String::from(why)),
            })),
            by: String::from("worker-0"),
            incarnation: 1,
            sequence,
            made_of: None,
        })),
    }
}

#[test]
fn the_same_reason_said_a_hundred_times_is_one_entry_in_the_log() {
    let mut state = State::from(proto::State {
        machines: vec![proto::Placed {
            id: String::from("mch_1"),
            on: Some(String::from("worker-0")),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut entries = 0;
    let mut changed = 0;
    for sequence in 1..=100 {
        let said = waiting(sequence, "no layer of its memory is in the pool");
        if changes_nothing(&state, &said).is_some() {
            continue;
        }
        let before = state.machines.clone();
        apply(&mut state, said);
        entries += 1;
        changed += usize::from(state.machines != before);
    }
    assert_eq!((entries, changed), (1, 1));
    assert!(
        changes_nothing(&state, &waiting(101, "another reason")).is_none(),
        "a new reason is written"
    );
}

#[test]
fn a_report_says_its_kind_and_whether_it_is_newer_than_what_was_applied() {
    assert_eq!(report_kind(&waiting(1, "x")), Some("Waiting"));
    let mut state = crate::state::State::default();
    let Ok(_) = state.put::<crate::state::ReportedUpTo>(proto::ReportsUpTo {
        node: String::from("worker-0"),
        incarnation: 1,
        sequence: 5,
    });
    assert_eq!(crate::told::repeats(&state, &waiting(5, "x")), vec![true]);
    assert_eq!(crate::told::repeats(&state, &waiting(6, "x")), vec![false]);
}
