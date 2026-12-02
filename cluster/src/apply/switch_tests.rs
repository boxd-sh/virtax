use super::*;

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

fn report(by: &str, sequence: u64, reported: Reported) -> proto::Change {
    change(Change::Reported(proto::Reported {
        reported: Some(reported),
        by: String::from(by),
        incarnation: 1,
        sequence,
    }))
}

fn place(at: u64) -> proto::Segment {
    proto::Segment {
        on: String::from("pool"),
        at,
        r#use: None,
    }
}

const LIVE: &str = "d1-live";

/// A machine running on w1 with its disk d1, two places granted to the
/// disk's live layer by w1 (its reports 1 and 2), moving to w2.
fn moving() -> proto::State {
    let mut state = proto::State::default();
    for (name, at) in [("w1", "10.0.0.1"), ("w2", "10.0.0.2")] {
        done(apply(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from(name),
                at: String::from(at),
                kind: proto::NodeKind::Worker as i32,
            })),
        ));
        done(apply(
            &mut state,
            change(Change::Health(proto::FoundHealth {
                node: String::from(name),
                found: proto::Found::Alive as i32,
            })),
        ));
    }
    done(apply(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n1"),
            made: None,
            described: None,
        })),
    ));
    done(apply(
        &mut state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from("d1"),
            made: None,
            size: 1 << 30,
            described: None,
            live: String::from(LIVE),
            base: String::from("d1-base"),
        })),
    ));
    done(apply(
        &mut state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Ready(proto::ReadyDisk {
                disk: String::from("d1"),
                size: 0,
                says: None,
            })),
            ..Default::default()
        })),
    ));
    done(apply(
        &mut state,
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from("m1"),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: String::from("d1"),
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
                    address: String::from("10.1.0.2"),
                    ..Default::default()
                })),
            }],
            on: String::from("w1"),
        })),
    ));
    done(apply(
        &mut state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Transition(proto::Transition {
                machine: String::from("m1"),
                to: Phase::Running as i32,
                on: String::from("w1"),
            })),
            ..Default::default()
        })),
    ));
    for (sequence, at) in [(1, 7), (2, 9)] {
        done(apply(
            &mut state,
            report(
                "w1",
                sequence,
                Reported::Granted(proto::reported::Granted {
                    granted: Some(place(at)),
                    to: Some(disk_layer(LIVE)),
                    by: String::from("w1"),
                    also: Vec::new(),
                }),
            ),
        ));
    }
    done(apply(
        &mut state,
        change(Change::MoveMachine(proto::MoveMachine {
            machine: String::from("m1"),
            to: String::from("w2"),
        })),
    ));
    state
}

fn switch(held: &[u64]) -> proto::Switch {
    proto::Switch {
        machine: String::from("m1"),
        from: String::from("w1"),
        to: String::from("w2"),
        volumes: vec![proto::switch::Volume {
            volume: String::from("d1"),
            live: String::from(LIVE),
            end: 4096,
            sequence: 12,
            held: held.iter().map(|at| place(*at)).collect(),
        }],
        incarnation: 1,
        sequence: 2,
    }
}

fn holders(state: &proto::State) -> Vec<(u64, String)> {
    state
        .segments
        .iter()
        .filter_map(|segment| match &segment.r#use {
            Some(proto::segment::Use::Held(held)) => Some((segment.at, held.by.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_switch_as_expected_places_the_machine_on_the_worker_it_moves_to_with_its_volumes_and_their_places()
 {
    let mut state = moving();
    assert_eq!(state.machines[0].on.as_deref(), Some("w1"));
    let answer = done(apply(&mut state, change(Change::Switch(switch(&[7, 9])))));
    let placed: proto::Placed = answer.decode().unwrap();
    assert_eq!(placed.on.as_deref(), Some("w2"));
    assert_eq!(placed.moving, None);
    let machine = &state.machines[0];
    assert_eq!(
        (
            machine.on.as_deref(),
            machine.moving.as_deref(),
            machine.phase()
        ),
        (Some("w2"), None, Phase::Running)
    );
    let volume = &state.volumes[0];
    assert_eq!(
        (volume.open.as_deref(), volume.held.as_deref()),
        (Some("w2"), Some("w2"))
    );
    assert_eq!(
        volume.left,
        Some(proto::LiveLeft {
            layer: String::from(LIVE),
            end: 4096,
            sequence: 12,
        })
    );
    assert_eq!(
        holders(&state),
        [(7, String::from("w2")), (9, String::from("w2"))]
    );
    assert!(state.regions.iter().all(|region| region.machine != "m1"));
}

#[test]
fn a_switch_the_state_is_not_as_expected_for_is_refused_and_changes_nothing() {
    let base = moving();
    let mut cases: Vec<(&str, proto::State, proto::Switch)> = vec![
        ("a place it does not name", base.clone(), switch(&[7])),
        ("a place not held", base.clone(), switch(&[7, 9, 11])),
        (
            "a report not applied yet",
            base.clone(),
            proto::Switch {
                sequence: 3,
                ..switch(&[7, 9])
            },
        ),
        (
            "another worker it leaves",
            base.clone(),
            proto::Switch {
                from: String::from("w2"),
                to: String::from("w1"),
                ..switch(&[7, 9])
            },
        ),
        (
            "a volume twice",
            base.clone(),
            proto::Switch {
                volumes: [switch(&[7, 9]).volumes, switch(&[7, 9]).volumes].concat(),
                ..switch(&[7, 9])
            },
        ),
        (
            "no volume",
            base.clone(),
            proto::Switch {
                volumes: Vec::new(),
                ..switch(&[7, 9])
            },
        ),
    ];
    let mut frozen = base.clone();
    done(apply(
        &mut frozen,
        report(
            "w1",
            3,
            Reported::Frozen(proto::reported::Frozen {
                frozen: String::from("d1"),
                live: String::from("d1-next"),
            }),
        ),
    ));
    cases.push(("a live layer frozen since", frozen, switch(&[7, 9])));
    let mut excluded = base.clone();
    done(apply(
        &mut excluded,
        change(Change::Exclude(proto::ExcludeNode {
            node: String::from("w2"),
        })),
    ));
    cases.push(("a worker that takes no machines", excluded, switch(&[7, 9])));
    let mut not_moving = base.clone();
    not_moving.machines[0].moving = None;
    cases.push(("a machine not moving", not_moving, switch(&[7, 9])));
    for (case, start, told) in cases {
        let mut state = start.clone();
        let outcome = apply(&mut state, change(Change::Switch(told)));
        assert!(
            matches!(&outcome, Outcome::Refused(refusal) if refusal.detail_type == "virtax.cluster.NotSwitched"),
            "{case}: {outcome:?}"
        );
        assert!(state == start, "{case}: a refused switch changes nothing");
    }
}

#[test]
fn after_the_switch_the_worker_it_left_reports_of_the_machine_no_more() {
    let mut state = moving();
    done(apply(&mut state, change(Change::Switch(switch(&[7, 9])))));
    let outcome = apply(
        &mut state,
        report(
            "w1",
            3,
            Reported::Waiting(proto::reported::Waiting {
                machine: String::from("m1"),
                why: Some(String::from("late")),
            }),
        ),
    );
    assert!(
        matches!(&outcome, Outcome::Refused(refusal) if refusal.detail_type == "virtax.cluster.NotItsWorker"),
        "{outcome:?}"
    );
}
