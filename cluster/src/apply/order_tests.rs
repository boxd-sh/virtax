use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn waiting(by: &str, incarnation: u64, sequence: u64, why: &str) -> proto::Change {
    proto::Change {
        change: Some(Change::Reported(proto::Reported {
            reported: Some(Reported::Waiting(proto::reported::Waiting {
                machine: String::from("m1"),
                why: Some(String::from(why)),
            })),
            by: String::from(by),
            incarnation,
            sequence,
            made_of: None,
        })),
    }
}

fn machine() -> State {
    State::from(proto::State {
        machines: vec![proto::Placed {
            id: String::from("m1"),
            on: Some(String::from("w1")),
            ..Default::default()
        }],
        ..Default::default()
    })
}

fn why(state: &State) -> Option<&str> {
    state.machines[0].waiting.as_deref()
}

fn noted(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Done(answer) if answer.type_name == "virtax.cluster.Noted")
}

#[test]
fn a_report_older_than_what_its_worker_has_had_applied_is_ignored() {
    let mut state = machine();
    apply(&mut state, waiting("w1", 1, 2, "second"));
    assert_eq!(why(&state), Some("second"));
    assert!(noted(apply(&mut state, waiting("w1", 1, 1, "first"))));
    assert!(noted(apply(&mut state, waiting("w1", 1, 2, "again"))));
    assert_eq!(why(&state), Some("second"));
    apply(&mut state, waiting("w1", 2, 1, "restarted"));
    assert_eq!(why(&state), Some("restarted"));
    state.machines[0].moving = Some(String::from("w2"));
    apply(&mut state, waiting("w2", 1, 1, "other worker"));
    assert_eq!(why(&state), Some("other worker"));
}

#[test]
fn a_refused_report_still_counts_as_applied() {
    let mut state = machine();
    let unknown = proto::Change {
        change: Some(Change::Reported(proto::Reported {
            reported: Some(Reported::Waiting(proto::reported::Waiting {
                machine: String::from("nowhere"),
                why: None,
            })),
            by: String::from("w1"),
            incarnation: 1,
            sequence: 5,
            made_of: None,
        })),
    };
    assert!(matches!(apply(&mut state, unknown), Outcome::Refused(_)));
    assert!(noted(apply(&mut state, waiting("w1", 1, 5, "late"))));
    assert_eq!(why(&state), None);
    apply(&mut state, waiting("w1", 1, 6, "next"));
    assert_eq!(why(&state), Some("next"));
}

#[test]
fn a_report_that_says_nothing_of_its_order_is_applied_as_before() {
    let mut state = machine();
    apply(&mut state, waiting("w1", 1, 9, "ordered"));
    apply(&mut state, waiting("", 0, 0, "unordered"));
    assert_eq!(why(&state), Some("unordered"));
    assert_eq!(state.table::<crate::state::ReportedUpTo>().len(), 1);
}

#[test]
fn a_report_of_a_machine_is_taken_only_from_its_worker_or_where_it_is_moving() {
    let mut state = machine();
    match apply(&mut state, waiting("w9", 1, 1, "not mine")) {
        Outcome::Refused(refusal) => assert_eq!(refusal.detail_type, "virtax.cluster.NotItsWorker"),
        Outcome::Done(answer) => panic!("another worker's report was applied: {answer:?}"),
    }
    assert_eq!(why(&state), None);
    state.machines[0].moving = Some(String::from("w9"));
    apply(&mut state, waiting("w9", 1, 2, "arriving"));
    assert_eq!(why(&state), Some("arriving"));
}
