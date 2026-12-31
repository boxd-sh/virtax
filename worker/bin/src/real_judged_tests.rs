use virtax_cluster::apply::Outcome;
use virtax_cluster::proto as cluster;
use virtax_machine::proto::Phase;

use super::judged;

/// This worker, the source of the move.
const ME: &str = "worker-0";
/// The worker the machine moved to.
const TO: &str = "worker-1";

fn moved() -> cluster::Reported {
    cluster::Reported {
        reported: Some(cluster::reported::Reported::Moved(
            cluster::reported::Moved {
                machine: String::from("mch_a"),
                to: String::from(TO),
                from: String::from("pnt_x"),
            },
        )),
        ..Default::default()
    }
}

fn machine(on: Option<&str>, moving: Option<&str>, from: Option<&str>) -> cluster::Placed {
    let mut machine = cluster::Placed {
        id: String::from("mch_a"),
        on: on.map(String::from),
        moving: moving.map(String::from),
        from: from.map(String::from),
        ..Default::default()
    };
    machine.set_wanted(Phase::Running);
    machine.set_phase(Phase::Running);
    machine
}

fn with(machines: Vec<cluster::Placed>) -> virtax_cluster::state::State {
    crate::machines_held::with(
        cluster::State {
            ..Default::default()
        },
        machines,
    )
}

fn judged_move(agreed: &virtax_cluster::state::State) -> Outcome {
    judged(
        &agreed.clone(),
        ME,
        &moved(),
        virtax_cluster::told::repeated(),
    )
}

fn refused(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Refused(_))
}

#[test]
fn a_repeated_move_still_on_its_way_from_here_was_refused_and_resumes_here() {
    let agreed = with(vec![machine(Some(ME), Some(TO), None)]);
    assert!(refused(&judged_move(&agreed)));
}

#[test]
fn a_repeated_move_arriving_on_its_destination_was_agreed() {
    let agreed = with(vec![machine(Some(TO), Some(TO), Some("pnt_x"))]);
    assert!(!refused(&judged_move(&agreed)));
}

#[test]
fn a_repeated_move_whose_destination_already_reported_it_running_was_agreed() {
    let mut agreed = with(vec![machine(Some(TO), Some(TO), Some("pnt_x"))]);
    let Some(Ok(())) = agreed
        .update::<virtax_cluster::state::Machines, ()>(&String::from("mch_a"), |machine| {
            machine.set_phase(Phase::Stopped)
        })
    else {
        panic!("mch_a is there");
    };
    let ran = virtax_cluster::apply::apply_to(
        &mut agreed,
        cluster::Change {
            change: Some(cluster::change::Change::Reported(cluster::Reported {
                reported: Some(cluster::reported::Reported::Transition(
                    cluster::Transition {
                        machine: String::from("mch_a"),
                        to: Phase::Running as i32,
                        on: String::from(TO),
                    },
                )),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(ran, Outcome::Done(_)), "{ran:?}");
    let arrived = agreed
        .table::<virtax_cluster::state::Machines>()
        .in_order()
        .next()
        .expect("a machine");
    assert_eq!(
        (
            arrived.on.as_deref(),
            arrived.moving.as_deref(),
            arrived.from.as_deref()
        ),
        (Some(TO), None, None),
        "its run on the destination ends the move and forgets the point"
    );
    assert!(
        !refused(&judged_move(&agreed)),
        "the source lets its copy go"
    );
}

#[test]
fn a_repeated_move_brought_back_here_since_is_not_resumed_from_the_paused_copy() {
    let agreed = with(vec![machine(Some(ME), None, None)]);
    assert!(
        !refused(&judged_move(&agreed)),
        "not this move's refusal: the copy is let go and the machine starts here as the state has it"
    );
}

#[test]
fn a_repeated_move_of_a_machine_stopped_since_was_agreed() {
    for on in [Some(TO), None] {
        let mut stopped = machine(on, None, None);
        stopped.set_wanted(Phase::Stopped);
        stopped.set_phase(Phase::Stopped);
        assert!(!refused(&judged_move(&with(vec![stopped]))));
    }
}

#[test]
fn a_repeated_move_of_a_machine_removed_since_was_agreed() {
    assert!(!refused(&judged_move(&with(Vec::new()))));
}

#[test]
fn a_repeated_move_of_a_machine_moved_on_to_a_third_worker_was_agreed() {
    for placed in [
        machine(Some(TO), Some("worker-2"), None),
        machine(Some("worker-2"), None, None),
    ] {
        assert!(!refused(&judged_move(&with(vec![placed]))));
    }
}

#[test]
fn a_repeated_move_of_a_machine_stopped_and_started_here_again_is_not_resumed() {
    let mut started = machine(Some(ME), None, None);
    started.set_phase(Phase::Stopped);
    assert!(
        !refused(&judged_move(&with(vec![started]))),
        "the paused copy is let go: the machine starts here afresh, over disks another worker ran it on"
    );
}

#[test]
fn an_answer_that_is_not_repeated_is_taken_as_it_is() {
    let agreed = with(vec![machine(Some(TO), None, None)]);
    let refusal = Outcome::Refused(virtax_cluster::apply::Refusal {
        code: 9,
        reason: String::from("refused"),
        detail_type: String::new(),
        detail: Vec::new(),
    });
    assert_eq!(judged(&agreed, ME, &moved(), refusal.clone()), refusal);
}

fn resolved() -> cluster::Reported {
    cluster::Reported {
        reported: Some(cluster::reported::Reported::Resolved(
            cluster::reported::Resolved {
                conversion: 0,
                disk: String::from("dsk_a"),
                digest: format!("sha256:{}", "ab".repeat(32)),
            },
        )),
        ..Default::default()
    }
}

fn making(digest: &str) -> virtax_cluster::state::State {
    crate::real::with_rows(
        cluster::State::default(),
        Vec::new(),
        vec![cluster::Making {
            disk: String::from("dsk_a"),
            from: Some(cluster::making::From::Image(String::from("alpine"))),
            digest: digest.to_owned(),
            ..Default::default()
        }],
        Vec::new(),
    )
}

#[test]
fn a_repeated_digest_the_disk_still_waits_for_was_refused_so_the_disk_fails() {
    for digest in [String::new(), format!("sha256:{}", "cd".repeat(32))] {
        let outcome = judged(
            &making(&digest),
            ME,
            &resolved(),
            virtax_cluster::told::repeated(),
        );
        assert!(refused(&outcome), "made with {digest:?}: {outcome:?}");
    }
}

#[test]
fn a_repeated_digest_the_disk_was_resolved_to_or_a_disk_no_longer_made_was_agreed() {
    for agreed in [
        making(&format!("sha256:{}", "ab".repeat(32))),
        virtax_cluster::state::State::default(),
    ] {
        let outcome = judged(&agreed, ME, &resolved(), virtax_cluster::told::repeated());
        assert!(!refused(&outcome), "{outcome:?}");
    }
}
