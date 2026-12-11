use super::*;
use crate::apply;

fn waiting(sequence: u64, machine: &str) -> proto::Reported {
    proto::Reported {
        reported: Some(proto::reported::Reported::Waiting(
            proto::reported::Waiting {
                machine: machine.to_owned(),
                why: Some("waits".to_owned()),
            },
        )),
        by: "worker-0".to_owned(),
        incarnation: 1,
        sequence,
        made_of: None,
    }
}

fn one(reported: proto::Reported) -> proto::Change {
    proto::Change {
        change: Some(change::Change::Reported(reported)),
    }
}

fn many(reports: Vec<proto::Reported>) -> proto::Change {
    proto::Change {
        change: Some(change::Change::ReportedMany(proto::ReportedMany {
            reports,
        })),
    }
}

/// Applies `change` to `state` as a node does, through `told`.
fn applied(state: &mut crate::state::State, told: &Told, change: &proto::Change) -> Outcome {
    let repeats = repeats(state, change);
    let outcome = apply::apply_to(state, change.clone());
    told.answered(change, &repeats, outcome)
}

#[test]
fn a_refused_report_sent_again_is_answered_with_its_refusal_not_a_note() {
    let (mut state, told) = (crate::state::State::default(), Told::default());
    let change = one(waiting(1, "mch_nowhere"));
    let first = applied(&mut state, &told, &change);
    assert!(
        matches!(first, Outcome::Refused(_)),
        "no such machine: {first:?}"
    );
    let kept = state.clone();

    let again = apply::apply_to(&mut state.clone(), change.clone());
    assert!(
        matches!(&again, Outcome::Done(answer) if answer.type_name == "virtax.cluster.Noted"),
        "apply itself only notes a repeat: {again:?}"
    );
    assert_eq!(applied(&mut state, &told, &change), first);
    assert_eq!(state, kept, "the repeat changes nothing in the state");
    assert_eq!(told.known(&state, &change), Some(first));
}

#[test]
fn each_report_of_a_batch_sent_again_says_what_it_came_to() {
    let (mut state, told) = (crate::state::State::default(), Told::default());
    let batch = many(vec![waiting(1, "mch_a"), waiting(2, "mch_b")]);
    let first = applied(&mut state, &told, &batch);
    assert_eq!(applied(&mut state, &told, &batch), first);
    assert_eq!(told.known(&state, &batch), Some(first.clone()));

    let next = many(vec![waiting(2, "mch_b"), waiting(3, "mch_c")]);
    assert_eq!(
        told.known(&state, &next),
        None,
        "a batch with a new report in it is proposed"
    );
    let answered = applied(&mut state, &told, &next);
    let (Some(first), Some(answered)) = (each(&batch, &first), each(&next, &answered)) else {
        panic!("every report has an outcome");
    };
    assert_eq!(
        answered[0], first[1],
        "the report applied before says what it came to"
    );
    assert!(
        matches!(answered[1], Outcome::Refused(_)),
        "the new one is applied"
    );
}

#[test]
fn a_report_whose_outcome_is_no_longer_known_is_answered_as_repeated() {
    let mut state = crate::state::State::default();
    let change = one(waiting(1, "mch_nowhere"));
    applied(&mut state, &Told::default(), &change);
    let started_again = Told::default();
    let answer = applied(&mut state, &started_again, &change);
    assert!(is_repeated(&answer), "{answer:?}");
    assert!(
        told_repeated(&started_again.known(&state, &change)),
        "the front door answers the same"
    );
}

fn told_repeated(outcome: &Option<Outcome>) -> bool {
    outcome.as_ref().is_some_and(is_repeated)
}

#[test]
fn a_node_remembers_only_its_newest_reports_and_unstamped_ones_never() {
    let (mut state, told) = (crate::state::State::default(), Told::default());
    for sequence in 1..=(REMEMBERED as u64 + 1) {
        applied(&mut state, &told, &one(waiting(sequence, "mch_a")));
    }
    assert!(told_repeated(
        &told.known(&state, &one(waiting(1, "mch_a")))
    ));
    assert!(!told_repeated(
        &told.known(&state, &one(waiting(2, "mch_a")))
    ));
    let unstamped = one(proto::Reported {
        by: String::new(),
        ..waiting(0, "mch_a")
    });
    assert_eq!(told.known(&state, &unstamped), None);
    assert_eq!(repeats(&state, &unstamped), vec![false]);
}
