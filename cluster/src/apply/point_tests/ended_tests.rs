//! How a machine's command ended, as the record keeps it from the tenth
//! rules: an end belongs to the run it ended, so a start forgets it; and an
//! end told once a person's stop is applied is that stop's, not the
//! machine's own. Below the tenth rules both are as before.

use super::*;

/// m1 running on w1 over d1, at `rules`.
fn running(rules: u32) -> State {
    let mut state = cluster_from(State::from(proto::State {
        rules,
        ..Default::default()
    }));
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    state
}

fn ends(state: &mut State, how: proto::ended::How) -> proto::Placed {
    done(report(
        state,
        Reported::Ended(proto::Ended {
            machine: String::from("m1"),
            how: Some(how),
        }),
    ))
}

fn started(state: &mut State) {
    transition(state, "m1", Phase::Stopped);
    done::<proto::Wanted>(apply(
        state,
        change(Change::StartMachine(proto::StartMachine {
            machine: String::from("m1"),
            on: String::new(),
        })),
    ));
}

fn stopped_by_a_person(state: &mut State) {
    done::<proto::Placed>(apply(
        state,
        change(Change::StopMachine(proto::StopMachine {
            machine: String::from("m1"),
            force: true,
            grace: 0,
        })),
    ));
}

fn ended(state: &State) -> Option<proto::placed::Ended> {
    machine_of(state, "m1").expect("m1 is there").ended.clone()
}

#[test]
fn from_the_tenth_rules_the_machine_s_own_end_is_kept_and_it_is_wanted_stopped() {
    let mut state = running(10);
    let placed = ends(&mut state, proto::ended::How::Code(3));
    assert_eq!(placed.ended, Some(proto::placed::Ended::Code(3)));
    assert_eq!(placed.wanted(), Phase::Stopped);
}

#[test]
fn from_the_tenth_rules_a_start_forgets_the_last_run_s_end_and_the_same_end_is_told_again() {
    let mut state = running(10);
    ends(&mut state, proto::ended::How::Code(3));
    started(&mut state);
    assert_eq!(ended(&state), None, "the new run has not ended");
    transition(&mut state, "m1", Phase::Running);
    ends(&mut state, proto::ended::How::Code(3));
    assert_eq!(ended(&state), Some(proto::placed::Ended::Code(3)));
}

#[test]
fn from_the_tenth_rules_an_end_after_a_person_s_stop_is_the_stop_s_and_not_kept() {
    let mut state = running(10);
    stopped_by_a_person(&mut state);
    let before = state.encode();
    let placed = ends(&mut state, proto::ended::How::Signal(String::from("KILL")));
    assert_eq!(placed.ended, None, "{placed:?}");
    assert_eq!(state.encode(), before, "nothing changes");
    let mut own = running(10);
    ends(&mut own, proto::ended::How::Code(1));
    let before = own.encode();
    ends(&mut own, proto::ended::How::Code(1));
    assert_eq!(own.encode(), before, "an end told twice changes nothing");
}

#[test]
fn below_the_tenth_rules_both_are_as_before() {
    let mut state = running(9);
    ends(&mut state, proto::ended::How::Code(3));
    started(&mut state);
    assert_eq!(
        ended(&state),
        Some(proto::placed::Ended::Code(3)),
        "a start keeps the last run's end, as before"
    );
    let mut stopped = running(9);
    stopped_by_a_person(&mut stopped);
    let placed = ends(
        &mut stopped,
        proto::ended::How::Signal(String::from("KILL")),
    );
    assert_eq!(
        placed.ended,
        Some(proto::placed::Ended::Signal(String::from("KILL"))),
        "an end after a person's stop is kept, as before"
    );
}
