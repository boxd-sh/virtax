use super::*;
use prost::Message;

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

fn unordered(state: &mut proto::State, reported: Reported) -> Outcome {
    apply(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })),
    )
}

fn transition(state: &mut proto::State, machine: &str, to: Phase) {
    done::<proto::Placed>(report(
        state,
        Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to as i32,
            on: String::from("w1"),
        }),
    ));
}

fn cluster() -> proto::State {
    let mut state = proto::State::default();
    done::<proto::Member>(apply(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
        })),
    ));
    done::<model::Network>(apply(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n1"),
            made: None,
            described: None,
        })),
    ));
    state
}

fn efi_machine(id: &str, disk: &str, address: &str) -> proto::Change {
    change(Change::CreateMachine(proto::CreateMachine {
        id: String::from(id),
        made: None,
        start: Some(model::Start {
            from: Some(model::start::From::Efi(model::FromEfi {
                disk: String::from(disk),
                size: Some(model::Size {
                    cpus: 2,
                    memory: 1 << 30,
                    most: None,
                }),
            })),
        }),
        described: None,
        devices: vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                name: String::from("eth0"),
                network: String::from("n1"),
                address: String::from(address),
                egress: None,
                names: Vec::new(),
                ..Default::default()
            })),
        }],
        on: String::from("w1"),
    }))
}

fn disk(state: &mut proto::State, id: &str) {
    done::<model::Disk>(apply(
        state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
        })),
    ));
    done::<model::Disk>(report(
        state,
        Reported::Ready(proto::ReadyDisk {
            disk: String::from(id),
            size: 0,
            says: None,
        }),
    ));
}

fn report(state: &mut proto::State, reported: Reported) -> Outcome {
    unordered(state, reported)
}

const GIB: u64 = 1 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reporter {
    Holder,
    MovingTo,
    Other,
    HolderCalledDeadAndBack,
}

fn node(reporter: Reporter) -> &'static str {
    match reporter {
        Reporter::Holder | Reporter::HolderCalledDeadAndBack => "w1",
        Reporter::MovingTo => "w2",
        Reporter::Other => "w3",
    }
}

fn piece_of(node: &str) -> u64 {
    match node {
        "w1" => 0,
        "w2" => 64 * GIB,
        _ => 128 * GIB,
    }
}

fn holding(reporter: Reporter) -> proto::State {
    let mut state = cluster();
    for (name, at) in [("w2", "10.0.0.2"), ("w3", "10.0.0.3")] {
        done::<proto::Member>(apply(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from(name),
                at: String::from(at),
                kind: proto::NodeKind::Worker as i32,
            })),
        ));
    }
    for name in ["w1", "w2", "w3"] {
        state.pools.insert(
            String::from(name),
            proto::WorkerPool {
                stretches: vec![proto::PoolStretch {
                    pool: String::from("pool-a"),
                    from: piece_of(name),
                    to: piece_of(name) + 64 * GIB,
                }],
                segment: 64 << 20,
            },
        );
    }
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    state.machines[0].moving = Some(String::from("w2"));
    if reporter == Reporter::HolderCalledDeadAndBack {
        for found in [proto::Found::Dead, proto::Found::Alive] {
            done::<proto::Member>(apply(
                &mut state,
                change(Change::Health(proto::FoundHealth {
                    node: String::from("w1"),
                    found: found as i32,
                })),
            ));
        }
    }
    state
}

fn by(state: &mut proto::State, node: &str, reported: Reported) -> Outcome {
    apply(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from(node),
            incarnation: 1,
            sequence: 1,
        })),
    )
}

#[derive(Debug, Clone, Copy)]
enum Arm {
    Frozen,
    GrantedForTheDisk,
    Transition,
    Regions,
    Waiting,
}

fn arm(arm: Arm, node: &str) -> Reported {
    match arm {
        Arm::Frozen => Reported::Frozen(proto::reported::Frozen {
            frozen: String::from("d1"),
            live: String::from("d1-next"),
        }),
        Arm::GrantedForTheDisk => Reported::Granted(proto::reported::Granted {
            granted: Some(proto::Segment {
                on: String::from("pool-a"),
                at: piece_of(node),
                r#use: None,
            }),
            to: Some(disk_layer("d1-live")),
            by: String::from(node),
        }),
        Arm::Transition => Reported::Transition(proto::Transition {
            machine: String::from("m1"),
            to: Phase::Running as i32,
            on: String::from(node),
        }),
        Arm::Regions => Reported::Regions(proto::Regions {
            machine: String::from("m1"),
            are: Vec::new(),
        }),
        Arm::Waiting => Reported::Waiting(proto::reported::Waiting {
            machine: String::from("m1"),
            why: Some(String::from("waits")),
        }),
    }
}

#[test]
fn a_report_that_writes_a_machine_or_its_volume_is_taken_only_from_the_worker_that_has_it() {
    for arm_ in [
        Arm::Frozen,
        Arm::GrantedForTheDisk,
        Arm::Transition,
        Arm::Regions,
        Arm::Waiting,
    ] {
        for reporter in [
            Reporter::Holder,
            Reporter::MovingTo,
            Reporter::Other,
            Reporter::HolderCalledDeadAndBack,
        ] {
            let mut state = holding(reporter);
            let node = node(reporter);
            let outcome = by(&mut state, node, arm(arm_, node));
            match (reporter, &outcome) {
                (Reporter::Other, Outcome::Refused(refusal)) => assert!(
                    matches!(
                        refusal.detail_type.as_str(),
                        "virtax.cluster.NotItsWorker" | "virtax.cluster.NotItsVolume"
                    ),
                    "{arm_:?} from {reporter:?}: {refusal:?}"
                ),
                (Reporter::Other, Outcome::Done(answer)) => {
                    panic!("{arm_:?} from another worker is refused: {answer:?}")
                }
                (_, Outcome::Done(_)) => {}
                (_, Outcome::Refused(refusal)) => {
                    panic!("{arm_:?} from {reporter:?} is taken: {refusal:?}")
                }
            }
        }
    }
}

#[test]
fn a_worker_is_granted_segments_only_inside_its_own_pieces() {
    let mut state = holding(Reporter::Holder);
    let outcome = by(
        &mut state,
        "w1",
        Reported::Granted(proto::reported::Granted {
            granted: Some(proto::Segment {
                on: String::from("pool-a"),
                at: piece_of("w2"),
                r#use: None,
            }),
            to: Some(disk_layer("d1-live")),
            by: String::from("w1"),
        }),
    );
    match outcome {
        Outcome::Refused(refusal) => assert_eq!(refusal.detail_type, "virtax.cluster.NotItsPlace"),
        Outcome::Done(answer) => {
            panic!("a segment in another worker's piece is refused: {answer:?}")
        }
    }
}

#[test]
fn a_volume_no_worker_has_is_written_by_whoever_reports_it() {
    let mut state = holding(Reporter::Holder);
    state.volumes[0].held = None;
    state.volumes[0].open = None;
    state.machines[0].moving = None;
    assert!(matches!(
        by(&mut state, "w3", arm(Arm::Frozen, "w3")),
        Outcome::Done(_)
    ));
}
