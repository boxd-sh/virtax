//! Rules 3 are for the compact form of entries a node keeps and sends; they
//! change nothing in applying a change. A random run of changes applied to a
//! state at rules 2 and to the same state at rules 3 ends in the same state,
//! but for the rules it names, after every change.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

fn reported(what: Reported) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(what),
        ..Default::default()
    })
}

fn transition(machine: u64, to: Phase) -> Change {
    reported(Reported::Transition(proto::Transition {
        machine: format!("m{machine}"),
        to: to as i32,
        on: String::from("w1"),
    }))
}

/// The changes of one step of the run at `step`, on the machines made so far.
fn step(step: u64, made: &mut Vec<u64>, dice: &mut Dice) -> Vec<Change> {
    let machine = made
        .get(usize::try_from(dice.roll(made.len().max(1) as u64)).expect("small"))
        .copied();
    match (dice.roll(10), machine) {
        (0..=2, _) | (_, None) => {
            made.push(step);
            let disk = format!("d{step}");
            vec![
                Change::CreateDisk(proto::CreateDisk {
                    id: disk.clone(),
                    made: None,
                    size: 1 << 30,
                    described: None,
                    live: format!("{disk}-live"),
                    base: format!("{disk}-base"),
                }),
                reported(Reported::Ready(proto::ReadyDisk {
                    disk: disk.clone(),
                    size: 0,
                    says: None,
                })),
                Change::CreateMachine(proto::CreateMachine {
                    id: format!("m{step}"),
                    made: None,
                    start: Some(model::Start {
                        from: Some(model::start::From::Efi(model::FromEfi {
                            disk: disk.clone(),
                            size: Some(model::Size {
                                cpus: 1,
                                memory: 1 << 20,
                                most: None,
                            }),
                        })),
                    }),
                    described: None,
                    devices: vec![proto::NewDevice {
                        kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                            name: String::from("eth0"),
                            network: String::from("n1"),
                            address: format!("10.1.{}.{}", step / 200, 2 + step % 200),
                            ..Default::default()
                        })),
                    }],
                    on: String::from("w1"),
                }),
                transition(step, Phase::Running),
                reported(Reported::Granted(proto::reported::Granted {
                    runs: Vec::new(),
                    granted: Some(proto::Segment {
                        on: String::from("pool-a"),
                        at: step << 26,
                        r#use: None,
                    }),
                    to: Some(proto::StoredLayerName {
                        name: Some(proto::stored_layer_name::Name::Disk(format!("{disk}-live"))),
                    }),
                    by: String::from("w1"),
                    also: Vec::new(),
                })),
            ]
        }
        (3, Some(machine)) => vec![transition(machine, Phase::Paused)],
        (4, Some(machine)) => vec![transition(machine, Phase::Running)],
        (5, Some(machine)) => {
            let hidden = format!("m{machine}.h{step}");
            vec![
                Change::HibernateMachine(proto::HibernateMachine {
                    machine: format!("m{machine}"),
                }),
                reported(Reported::Taken(proto::TakenHere {
                    point: hidden.clone(),
                    of: Some(proto::Taken::default()),
                    machine: format!("m{machine}"),
                })),
                reported(Reported::Kept(hidden)),
                transition(machine, Phase::Hibernated),
            ]
        }
        (6, Some(machine)) => vec![
            Change::WakeMachine(proto::WakeMachine {
                machine: format!("m{machine}"),
                on: String::new(),
            }),
            transition(machine, Phase::Running),
        ],
        (7, Some(machine)) => vec![Change::CaptureMachine(proto::CaptureMachine {
            machine: format!("m{machine}"),
            point: format!("p{step}"),
            made: None,
            described: None,
            disks: vec![proto::CapturedDisk {
                name: String::from(BOOT_BLOCK),
                disk: format!("p{step}-disk"),
                live: format!("p{step}-live"),
            }],
        })],
        (8, Some(machine)) => vec![
            Change::StopMachine(proto::StopMachine {
                machine: format!("m{machine}"),
                force: true,
                grace: 0,
            }),
            transition(machine, Phase::Stopped),
            Change::RemoveMachine(proto::RemoveMachine {
                machine: format!("m{machine}"),
            }),
        ],
        _ => vec![
            Change::Drain(proto::DrainNode {
                node: String::from("w1"),
            }),
            Change::Undrain(proto::UndrainNode {
                node: String::from("w1"),
            }),
        ],
    }
}

#[test]
fn a_run_of_changes_ends_in_the_same_state_under_rules_two_and_three() {
    for seed in 1..=3 {
        let mut dice = Dice(seed);
        let mut second = State::from(proto::State {
            rules: 2,
            ..Default::default()
        });
        let setup = [
            Change::Join(proto::JoinNode {
                name: String::from("w1"),
                at: String::from("10.0.0.1"),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(proto::Applies { from: 1, to: 3 }),
            }),
            Change::Capacity(proto::Capacity {
                node: String::from("w1"),
                cpus: 100_000,
                memory_total: 1 << 50,
                ..Default::default()
            }),
            Change::CreateNetwork(proto::CreateNetwork {
                id: String::from("n1"),
                made: None,
                described: None,
                range: None,
            }),
        ];
        let mut third = State::from(proto::State {
            rules: 3,
            ..Default::default()
        });
        let mut made = Vec::new();
        let mut refused = 0;
        let changes = setup
            .into_iter()
            .chain((0..400).flat_map(|n| step(n, &mut made, &mut dice)))
            .collect::<Vec<_>>();
        for (n, change) in changes.into_iter().enumerate() {
            let change = proto::Change {
                change: Some(change),
            };
            let (a, b) = (
                apply(&mut second, change.clone()),
                apply(&mut third, change),
            );
            assert_eq!(a, b, "seed {seed}, change {n}: the same answer");
            refused += usize::from(matches!(a, Outcome::Refused(_)));
            let mut seen = third.clone();
            seen.rules = 2;
            assert!(
                seen == second,
                "seed {seed}, change {n}: the same state but for the rules"
            );
        }
        assert!(
            refused < 400,
            "seed {seed}: the run mostly applies ({refused} refused)"
        );
        assert!(!second.table::<Points>().is_empty() && !second.segments().is_empty());
    }
}
