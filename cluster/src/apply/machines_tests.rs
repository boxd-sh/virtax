use super::*;
use crate::state::Rows;

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done(outcome: Outcome) -> Answer {
    match outcome {
        Outcome::Done(answer) => answer,
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

/// w1, alive, with room for two machines of 256 MiB (twice its memory).
fn cluster() -> State {
    let mut state = State::default();
    done(apply_to(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        })),
    ));
    done(apply_to(
        &mut state,
        change(Change::Health(proto::FoundHealth {
            node: String::from("w1"),
            found: proto::Found::Alive as i32,
        })),
    ));
    done(apply_to(
        &mut state,
        change(Change::Capacity(proto::Capacity {
            node: String::from("w1"),
            cpus: 64,
            memory_total: 1 << 28,
            ..Default::default()
        })),
    ));
    done(apply_to(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n-open"),
            made: None,
            described: None,
            range: None,
        })),
    ));
    state
}

/// Machine `id` of 256 MiB with its own disk, and a net at `address` when
/// one is given.
fn machine(state: &mut State, id: &str, address: Option<&str>) -> Outcome {
    made_on(state, id, address, "")
}

/// [`machine`] on `worker`, or wherever there is room when it is empty.
fn made_on(state: &mut State, id: &str, address: Option<&str>, worker: &str) -> Outcome {
    let disk = format!("{id}-disk");
    done(apply_to(
        state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        })),
    ));
    done(apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Ready(proto::ReadyDisk {
                disk: disk.clone(),
                size: 0,
                says: None,
            })),
            ..Default::default()
        })),
    ));
    apply_to(
        state,
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk,
                    size: Some(model::Size {
                        cpus: 1,
                        memory: 1 << 28,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: address
                .map(|address| proto::NewDevice {
                    kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                        name: String::from("eth0"),
                        network: String::from("n-open"),
                        address: String::from(address),
                        pick_from: String::from("10.1.0.0/16"),
                        ..Default::default()
                    })),
                })
                .into_iter()
                .collect(),
            on: String::from(worker),
        })),
    )
}

fn on(state: &State, id: &str) -> Option<String> {
    machine_of(state, id).and_then(|machine| machine.on.clone())
}

/// What w1 reports, as its `sequence`th report.
fn by_w1(state: &mut State, sequence: u64, reported: Reported) {
    done(apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from("w1"),
            incarnation: 1,
            sequence,
            made_of: None,
        })),
    ));
}

fn transition(machine: &str, to: model::Phase) -> Reported {
    Reported::Transition(proto::Transition {
        machine: String::from(machine),
        to: to as i32,
        on: String::from("w1"),
    })
}

fn stop(state: &mut State, machine: &str) {
    done(apply_to(
        state,
        change(Change::StopMachine(proto::StopMachine {
            machine: String::from(machine),
            force: true,
            grace: 0,
        })),
    ));
}

fn start(state: &mut State, machine: &str) {
    done(apply_to(
        state,
        change(Change::StartMachine(proto::StartMachine {
            machine: String::from(machine),
            on: String::new(),
        })),
    ));
}

#[test]
fn room_freed_for_one_goes_to_the_machine_that_waited_since_it_was_made_first() {
    let mut state = cluster();
    let mut sequence = 0;
    for id in ["mch_z", "mch_a"] {
        done(machine(&mut state, id, None));
        sequence += 1;
        by_w1(&mut state, sequence, transition(id, model::Phase::Running));
    }
    for id in ["mch_z", "mch_a"] {
        stop(&mut state, id);
        sequence += 1;
        by_w1(&mut state, sequence, transition(id, model::Phase::Stopped));
    }
    for id in ["mch_m", "mch_n"] {
        done(machine(&mut state, id, None));
    }
    start(&mut state, "mch_z");
    start(&mut state, "mch_a");
    assert_eq!(
        (on(&state, "mch_z"), on(&state, "mch_a")),
        (None, None),
        "both wait for room on w1, which still holds their disks"
    );
    stop(&mut state, "mch_m");
    assert_eq!(
        (on(&state, "mch_z").as_deref(), on(&state, "mch_a")),
        (Some("w1"), None),
        "first made, first placed, whatever the ids' order"
    );
}

#[test]
fn a_range_refused_names_the_first_address_in_the_order_the_machines_were_made() {
    let mut state = cluster();
    done(machine(&mut state, "mch_z", Some("10.9.0.9")));
    done(machine(&mut state, "mch_a", Some("10.9.0.5")));
    let Outcome::Refused(refusal) = apply_to(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n-new"),
            made: None,
            described: None,
            range: Some(String::from("10.9.0.0/24")),
        })),
    ) else {
        panic!("a range that holds a net's address is refused");
    };
    let taken = model::RangeTaken::decode(refusal.detail.as_slice()).expect("its detail");
    assert_eq!(
        taken.address.as_deref(),
        Some("10.9.0.9"),
        "the first machine made with an address in it, not the lowest id nor the lowest address"
    );
}

#[test]
fn a_change_notes_the_machines_it_wrote_and_none_it_left_as_they_were() {
    let mut state = cluster();
    done(machine(&mut state, "mch_a", None));
    let made = apply_noting(
        &mut state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from("mch_b-disk"),
            made: None,
            size: 1 << 30,
            described: None,
            live: String::from("mch_b-disk-live"),
            base: String::from("mch_b-disk-base"),
        })),
    );
    assert!(
        made.touched.of::<Machines>().is_none(),
        "a disk made touches no machine"
    );
    let placed = machine_of(&state, "mch_a").expect("made").clone();
    let same = apply_noting(
        &mut state,
        change(Change::UpdateMachine(proto::UpdateMachine {
            machine: String::from("mch_a"),
            described: Some(model::Described {
                name: Some(placed.name.clone()),
                ..Default::default()
            }),
        })),
    );
    assert!(
        matches!(same.outcome, Outcome::Done(_)),
        "{:?}",
        same.outcome
    );
    assert!(
        same.touched.of::<Machines>().is_none(),
        "a machine left as it was is not noted"
    );
    let stopped = apply_noting(
        &mut state,
        change(Change::StopMachine(proto::StopMachine {
            machine: String::from("mch_a"),
            force: true,
            grace: 0,
        })),
    );
    assert!(matches!(stopped.outcome, Outcome::Done(_)));
    let Some(Rows::Changed(changed)) = stopped.touched.of::<Machines>() else {
        panic!("a machine stopped is noted: {:?}", stopped.touched);
    };
    assert_eq!(
        changed.keys().cloned().collect::<Vec<_>>(),
        ["mch_a"],
        "the machine stopped and no other"
    );
    let wrote = &changed["mch_a"];
    assert_eq!(
        wrote.before.as_ref().map(|placed| placed.at),
        wrote.after.as_ref().map(|placed| placed.at),
        "where it stands"
    );
}

/// What `worker` reports, as its `sequence`th report.
fn by(state: &mut State, worker: &str, sequence: u64, reported: Reported) {
    done(apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(worker),
            incarnation: 1,
            sequence,
            made_of: None,
        })),
    ));
}

#[test]
fn a_pass_that_stops_a_hibernated_machine_and_has_one_waiting_settles_both_as_before() {
    let mut state = cluster();
    done(apply_to(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w2"),
            at: String::from("10.0.0.2"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        })),
    ));
    done(apply_to(
        &mut state,
        change(Change::Health(proto::FoundHealth {
            node: String::from("w2"),
            found: proto::Found::Alive as i32,
        })),
    ));
    done(made_on(&mut state, "mch_z", None, "w1"));
    by_w1(&mut state, 1, transition("mch_z", model::Phase::Running));
    stop(&mut state, "mch_z");
    by_w1(&mut state, 2, transition("mch_z", model::Phase::Stopped));
    for id in ["mch_f", "mch_g"] {
        done(made_on(&mut state, id, None, "w1"));
    }
    start(&mut state, "mch_z");
    assert_eq!(on(&state, "mch_z"), None, "it waits for room on w1");
    done(made_on(&mut state, "mch_h", None, "w2"));
    by(
        &mut state,
        "w2",
        1,
        transition_on("mch_h", model::Phase::Running, "w2"),
    );
    stop(&mut state, "mch_h");
    by(
        &mut state,
        "w2",
        2,
        transition_on("mch_h", model::Phase::Hibernated, "w2"),
    );
    let stopped = machine_of(&state, "mch_h").expect("h").clone();
    assert_eq!(
        (stopped.phase(), stopped.wanted(), stopped.on, stopped.from),
        (model::Phase::Stopped, model::Phase::Stopped, None, None),
        "the late hibernation is stopped by the pass"
    );
    let waiting = machine_of(&state, "mch_z").expect("z").clone();
    assert_eq!(
        (waiting.on, waiting.waiting.is_some()),
        (None, true),
        "and the machine waiting for room on w1 still waits, with its reason"
    );
    stop(&mut state, "mch_f");
    assert_eq!(
        on(&state, "mch_z").as_deref(),
        Some("w1"),
        "until room is freed"
    );
}

fn transition_on(machine: &str, to: model::Phase, worker: &str) -> Reported {
    Reported::Transition(proto::Transition {
        machine: String::from(machine),
        to: to as i32,
        on: String::from(worker),
    })
}
