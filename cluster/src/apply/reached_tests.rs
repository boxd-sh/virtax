use super::*;
use prost::Message;

const GIB: u64 = 1 << 30;

/// Each report a sequence of its own, as a worker numbers them.
static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn refused(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Refused(refusal) => refusal,
        Outcome::Done(answer) => panic!("applied: {answer:?}"),
    }
}

fn report(state: &mut State, by: &str, reported: Reported) -> Outcome {
    apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(by),
            incarnation: 1,
            sequence: SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ..Default::default()
        })),
    )
}

fn reached(state: &mut State, by: &str, asked: u64, memory: u64) -> Outcome {
    report(
        state,
        by,
        Reported::Reached(proto::reported::Reached {
            machine: String::from("m1"),
            asked,
            memory,
        }),
    )
}

fn resize(state: &mut State, memory: u64) {
    done::<proto::Placed>(apply_to(
        state,
        change(Change::ResizeMachine(proto::ResizeMachine {
            machine: String::from("m1"),
            cpus: None,
            memory: Some(memory),
        })),
    ));
}

fn memory(state: &State) -> u64 {
    machine_of(state, "m1")
        .and_then(|machine| machine.shape.as_ref())
        .map(|shape| shape.memory)
        .unwrap()
}

/// Worker w1 and a second worker w2, both of `rules`, and machine m1 running
/// on w1 with 4 GiB of memory, at most 4 GiB.
fn running(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    for (name, at) in [("w1", "10.0.0.1"), ("w2", "10.0.0.2")] {
        done::<proto::Member>(apply_to(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from(name),
                at: String::from(at),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(proto::Applies { from: 1, to: rules }),
                has: Some(model::Has {
                    architecture: model::Architecture::X8664 as i32,
                    interrupt_controllers: Vec::new(),
                }),
            })),
        ));
    }
    done::<model::Disk>(apply_to(
        &mut state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from("d1"),
            made: None,
            size: GIB,
            described: None,
            live: String::from("d1-live"),
            base: String::from("d1-base"),
        })),
    ));
    done::<model::Disk>(report(
        &mut state,
        "w1",
        Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            layer: String::new(),
            disk: String::from("d1"),
            size: 0,
            says: None,
        }),
    ));
    done::<proto::Placed>(apply_to(
        &mut state,
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from("m1"),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    architecture: None,
                    disk: String::from("d1"),
                    size: Some(model::Size {
                        cpus: 2,
                        memory: 4 * GIB,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: Vec::new(),
            on: String::from("w1"),
        })),
    ));
    done::<proto::Placed>(report(
        &mut state,
        "w1",
        Reported::Transition(proto::Transition {
            machine: String::from("m1"),
            to: Phase::Running as i32,
            on: String::from("w1"),
        }),
    ));
    state
}

fn capture(state: &mut State, point: &str) -> u64 {
    done::<model::Point>(apply_to(
        state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from(point),
            made: None,
            described: None,
            disks: vec![proto::CapturedDisk {
                name: String::from("boot"),
                disk: format!("{point}-disk"),
                live: format!("{point}-live"),
            }],
        })),
    ));
    state
        .table::<Points>()
        .get(&String::from(point))
        .and_then(|point| point.shape.as_ref())
        .map(|shape| shape.memory)
        .unwrap()
}

#[test]
fn a_shrink_the_guest_gives_up_only_partly_leaves_the_record_its_worker_and_a_later_point_with_what_was_reached()
 {
    let mut state = running(crate::rules::ELEVENTH);
    resize(&mut state, GIB);
    assert_eq!(
        place::given_to(&state, "w1"),
        GIB,
        "as asked, until the worker says"
    );
    done::<proto::Placed>(reached(&mut state, "w1", GIB, 3 * GIB));
    assert_eq!(
        memory(&state),
        3 * GIB,
        "the record has what the machine has"
    );
    assert_eq!(place::given_to(&state, "w1"), 3 * GIB);
    assert_eq!(
        place::given_to(&state, "w1"),
        place::given_to_walked(&state, "w1")
    );
    assert_eq!(
        capture(&mut state, "p1"),
        3 * GIB,
        "a point taken after it records it"
    );
}

#[test]
fn a_shrink_given_up_whole_is_as_before() {
    let mut state = running(crate::rules::ELEVENTH);
    resize(&mut state, GIB);
    assert_eq!(memory(&state), GIB);
    assert_eq!(place::given_to(&state, "w1"), GIB);
    assert_eq!(capture(&mut state, "p1"), GIB);
}

#[test]
fn what_a_machine_reached_is_not_taken_below_the_eleventh_rules() {
    let mut state = running(crate::rules::TENTH);
    resize(&mut state, GIB);
    let refusal = refused(reached(&mut state, "w1", GIB, 3 * GIB));
    assert_eq!(
        refusal.detail_type, "virtax.cluster.Malformed",
        "{refusal:?}"
    );
    assert_eq!(
        memory(&state),
        GIB,
        "the record has what was asked, as under the tenth"
    );
    assert_eq!(place::given_to(&state, "w1"), GIB);
}

#[test]
fn what_a_machine_reached_for_a_resize_the_record_no_longer_has_changes_nothing() {
    let mut state = running(crate::rules::ELEVENTH);
    resize(&mut state, GIB);
    resize(&mut state, 2 * GIB);
    done::<proto::Noted>(reached(&mut state, "w1", GIB, 3 * GIB));
    assert_eq!(memory(&state), 2 * GIB, "the later resize stands");
}

#[test]
fn what_a_machine_reached_is_taken_only_from_the_worker_it_runs_on_and_never_past_its_most() {
    let mut state = running(crate::rules::ELEVENTH);
    resize(&mut state, GIB);
    let refusal = refused(reached(&mut state, "w2", GIB, 3 * GIB));
    assert_eq!(
        refusal.detail_type, "virtax.cluster.NotItsWorker",
        "{refusal:?}"
    );
    let refusal = refused(reached(&mut state, "w1", GIB, 5 * GIB));
    assert_eq!(
        refusal.detail_type, "virtax.machine.OverMost",
        "{refusal:?}"
    );
    assert_eq!(memory(&state), GIB);
}

#[test]
fn a_grow_the_guest_takes_only_partly_leaves_the_record_with_what_was_reached() {
    let mut state = running(crate::rules::ELEVENTH);
    resize(&mut state, GIB);
    resize(&mut state, 3 * GIB);
    done::<proto::Placed>(reached(&mut state, "w1", 3 * GIB, 2 * GIB));
    assert_eq!(
        memory(&state),
        2 * GIB,
        "the record has what the machine took"
    );
    assert_eq!(place::given_to(&state, "w1"), 2 * GIB);
    assert_eq!(
        place::given_to(&state, "w1"),
        place::given_to_walked(&state, "w1")
    );
    assert_eq!(capture(&mut state, "p1"), 2 * GIB);
}
