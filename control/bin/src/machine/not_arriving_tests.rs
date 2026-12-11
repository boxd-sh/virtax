use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::{self, BringBack, Placed, change::Change};
use virtax_cluster::state::State;
use virtax_machine::proto::Phase;

use super::{as_back_answers, not_arriving};
use crate::failure;

#[test]
fn a_machine_found_not_between_two_workers_by_applying_back_is_answered_as_back_finds_it() {
    let mut state = State::from(proto::State {
        rules: 2,
        machines: vec![Placed {
            id: "mch_m".to_owned(),
            phase: Phase::Stopped as i32,
            wanted: Phase::Stopped as i32,
            ..Default::default()
        }],
        ..Default::default()
    });
    let Outcome::Refused(refusal) = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::BringBack(BringBack {
                machine: "mch_m".to_owned(),
            })),
        },
    ) else {
        panic!("a machine not between two workers is not brought back");
    };
    let answered = as_back_answers(failure::of_refusal(refusal));
    let found_here = not_arriving("mch_m".to_owned());
    assert_eq!(
        failure::detail_name(&answered).as_deref(),
        Some("virtax.control.machine.NotArriving")
    );
    assert_eq!(answered.code(), found_here.code());
    assert_eq!(answered.message(), found_here.message());
    assert_eq!(answered.details(), found_here.details());
}

#[test]
fn any_other_refusal_of_back_is_answered_as_it_is() {
    let other = failure::no_leader();
    let answered = as_back_answers(other.clone());
    assert_eq!(answered.details(), other.details());
}
