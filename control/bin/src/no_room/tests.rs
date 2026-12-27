//! Issue 2416: NoRoom says when no worker is alive and taking machines, and
//! a full cluster's answer is as it was.

use tonic::Code;
use virtax_cluster::proto::{Health, Member, Membership, Worker, learner};
use virtax_cluster::state::{Members, State};

use super::*;

fn worker(name: &str, membership: Membership, health: Health) -> Member {
    let mut member = Member {
        node: Some(virtax_cluster::proto::Learner {
            kind: Some(learner::Kind::Worker(Worker {
                name: name.to_owned(),
                at: String::new(),
            })),
        }),
        ..Default::default()
    };
    member.set_membership(membership);
    member.set_health(health);
    member
}

fn cluster(members: impl IntoIterator<Item = Member>) -> State {
    let mut state = State::from(virtax_cluster::proto::State::default());
    for member in members {
        let Ok(_) = state.put::<Members>(member);
    }
    state
}

/// NoRoom as the record answers it when every worker is full: no why.
fn full() -> Status {
    failure::refused(&model::NoRoom::default())
}

fn why(status: &Status) -> Option<String> {
    failure::detail_of::<model::NoRoom>(status).and_then(|no_room| no_room.why)
}

#[test]
fn every_worker_dead_or_the_only_one_draining_is_said() {
    for state in [
        cluster([
            worker("w1", Membership::Serving, Health::Dead),
            worker("w2", Membership::Serving, Health::Dead),
        ]),
        cluster([worker("w1", Membership::Draining, Health::Alive)]),
        cluster([]),
    ] {
        let refused = before(&state).expect_err("refused before anything is proposed");
        assert_eq!(refused.code(), Code::ResourceExhausted);
        assert_eq!(why(&refused).as_deref(), Some(NONE_TAKES));
        assert_eq!(why(&said(&state, full())).as_deref(), Some(NONE_TAKES));
    }
}

#[test]
fn a_full_cluster_is_answered_as_it_was() {
    let state = cluster([
        worker("w1", Membership::Serving, Health::Alive),
        worker("w2", Membership::Serving, Health::Dead),
    ]);
    assert!(
        before(&state).is_ok(),
        "a worker takes machines: the record decides"
    );
    let answered = said(&state, full());
    assert_eq!(why(&answered), None);
    assert_eq!(answered.message(), full().message());
}

#[test]
fn what_already_says_why_or_is_another_failure_is_left() {
    let state = cluster([worker("w1", Membership::Serving, Health::Dead)]);
    let told = failure::refused(&model::NoRoom {
        why: Some("worker-3 is full".to_owned()),
        lacks: Vec::new(),
    });
    assert_eq!(
        why(&said(&state, told)).as_deref(),
        Some("worker-3 is full")
    );
    let other = Status::not_found("no such machine");
    let left = said(&state, other);
    assert_eq!(left.code(), Code::NotFound);
    assert_eq!(left.message(), "no such machine");
}
