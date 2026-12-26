//! From the eleventh rules a worker calls off a start that keeps failing,
//! and the machine is wanted stopped; and says that a machine that ran
//! ended by a fault. Below them neither is anything.

use super::*;

fn machine(rules: u32, phase: Phase, wanted: Phase) -> State {
    held::with(
        proto::State {
            rules,
            ..Default::default()
        },
        vec![proto::Placed {
            id: String::from("mch_g"),
            phase: phase as i32,
            wanted: wanted as i32,
            on: Some(String::from("w1")),
            ..Default::default()
        }],
    )
}

fn called_off(state: &mut State, doing: proto::Doing, why: &str) -> proto::Placed {
    let outcome = apply_to(
        state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(proto::reported::Reported::Stayed(proto::reported::Stayed {
                    machine: String::from("mch_g"),
                    doing: doing as i32,
                    why: String::from(why),
                    at: None,
                    point: String::new(),
                })),
                by: String::from("w1"),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    held::machine(state, 0)
}

#[test]
fn from_the_eleventh_rules_a_start_called_off_leaves_the_machine_wanted_stopped_and_says_why() {
    let mut state = machine(crate::rules::ELEVENTH, Phase::Stopped, Phase::Running);
    let why = "its vmm ended as it started, 5 times in a row: the host had no memory for the machine: cannot run a processor: Cannot allocate memory (os error 12)";
    let placed = called_off(&mut state, proto::Doing::Start, why);
    assert_eq!(placed.wanted(), Phase::Stopped);
    assert_eq!(placed.on, None);
    let off = placed.called_off.expect("the machine says it");
    assert_eq!((off.doing(), off.why.as_str()), (proto::Doing::Start, why));
    assert!(
        state
            .table::<CallsOff>()
            .get(&String::from("mch_g"))
            .is_some()
    );
}

#[test]
fn from_the_eleventh_rules_a_run_ended_by_a_fault_is_said_on_the_stopped_machine() {
    let mut state = machine(crate::rules::ELEVENTH, Phase::Stopped, Phase::Stopped);
    let placed = called_off(
        &mut state,
        proto::Doing::Run,
        "a processor of the machine faulted: system event 7",
    );
    assert_eq!(placed.wanted(), Phase::Stopped);
    let off = placed.called_off.expect("the machine says it");
    assert_eq!(off.doing(), proto::Doing::Run);
}

#[test]
fn a_start_is_not_called_off_once_the_machine_runs() {
    let mut state = machine(crate::rules::ELEVENTH, Phase::Running, Phase::Running);
    let placed = called_off(&mut state, proto::Doing::Start, "late");
    assert_eq!((placed.wanted(), placed.called_off), (Phase::Running, None));
}

#[test]
fn below_the_eleventh_rules_a_start_or_a_run_called_off_is_nothing() {
    for doing in [proto::Doing::Start, proto::Doing::Run] {
        let mut state = machine(10, Phase::Stopped, Phase::Running);
        let placed = called_off(&mut state, doing, "as before");
        assert_eq!((placed.wanted(), placed.called_off), (Phase::Running, None));
    }
}
