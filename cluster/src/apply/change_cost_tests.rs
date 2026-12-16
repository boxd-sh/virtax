//! What applying one change and settling after it costs, counted, on a
//! state of the test cluster's shape and on one ten times larger: a change
//! costs what it touches, never more on a larger cluster.

use super::*;
use crate::state::{Machines, cost_of};

const BLOCK: &str = "10.64.0.0/10";

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn ok(outcome: &Outcome, what: &str) {
    if let Outcome::Refused(refusal) = outcome {
        panic!("{what}: refused: {refusal:?}");
    }
}

/// The shape: workers, networks of the cluster's own, and machines, each
/// with a boot disk and one net, running.
#[derive(Clone, Copy)]
struct Shape {
    workers: usize,
    networks: usize,
    machines: usize,
}

fn worker_name(at: usize) -> String {
    format!("worker-{at}")
}

fn made(shape: Shape) -> State {
    let mut state = State::from(proto::State {
        rules: crate::APPLIES.to,
        ..Default::default()
    });
    for at in 0..shape.workers {
        let name = worker_name(at);
        ok(
            &apply_to(
                &mut state,
                change(Change::Join(proto::JoinNode {
                    name: name.clone(),
                    at: format!("10.0.{}.{}", at / 200, at % 200 + 2),
                    kind: proto::NodeKind::Worker as i32,
                    applies: Some(crate::APPLIES),
                })),
            ),
            "join",
        );
        ok(
            &apply_to(
                &mut state,
                change(Change::Built(proto::Built {
                    node: name.clone(),
                    build: String::from("b"),
                    applies: Some(crate::APPLIES),
                    size: None,
                })),
            ),
            "built",
        );
        ok(
            &apply_to(
                &mut state,
                change(Change::Capacity(proto::Capacity {
                    node: name.clone(),
                    cpus: 256,
                    memory_total: 1 << 40,
                    memory_in_use: Some(1 << 30),
                    ..Default::default()
                })),
            ),
            "capacity",
        );
        ok(
            &apply_to(
                &mut state,
                change(Change::Include(proto::IncludeNode { node: name })),
            ),
            "include",
        );
    }
    for at in 0..shape.networks {
        ok(
            &apply_to(
                &mut state,
                change(Change::CreateNetwork(proto::CreateNetwork {
                    id: format!("net-{at}"),
                    ..Default::default()
                })),
            ),
            "network",
        );
    }
    for at in 0..shape.machines {
        let network = format!("net-{}", at % shape.networks);
        machine(&mut state, &format!("mch-{at:04}"), &network);
    }
    let _ = state.take_touched();
    state
}

fn machine(state: &mut State, id: &str, network: &str) {
    let disk = format!("{id}-disk");
    ok(
        &apply_to(
            state,
            change(Change::CreateDisk(proto::CreateDisk {
                id: disk.clone(),
                size: 1 << 30,
                live: format!("{disk}-live"),
                base: format!("{disk}-base"),
                ..Default::default()
            })),
        ),
        "disk",
    );
    let _ = apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(proto::reported::Reported::Ready(proto::ReadyDisk {
                disk: disk.clone(),
                size: 0,
                says: None,
            })),
            ..Default::default()
        })),
    );
    ok(
        &apply_to(
            state,
            change(Change::CreateMachine(proto::CreateMachine {
                id: String::from(id),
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
                devices: vec![proto::NewDevice {
                    kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                        name: String::from("eth0"),
                        network: String::from(network),
                        pick_from: String::from(BLOCK),
                        ..Default::default()
                    })),
                }],
                ..Default::default()
            })),
        ),
        "machine",
    );
    let on = state
        .table::<Machines>()
        .get(&String::from(id))
        .and_then(|machine| machine.on.clone())
        .unwrap_or_else(|| panic!("{id} is placed"));
    let _ = apply_to(state, transition(id, Phase::Running, &on));
}

fn transition(machine: &str, to: Phase, on: &str) -> proto::Change {
    change(Change::Reported(proto::Reported {
        reported: Some(proto::reported::Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to as i32,
            on: String::from(on),
        })),
        ..Default::default()
    }))
}

/// The three changes timed: a no-op include of an included worker, a
/// machine's phase change, and a worker's report that changes its memory.
fn changes(state: &State, shape: Shape) -> Vec<(&'static str, proto::Change)> {
    let id = format!("mch-{:04}", shape.machines - 1);
    let on = state
        .table::<Machines>()
        .get(&id)
        .and_then(|machine| machine.on.clone())
        .expect("placed");
    let phase = state
        .table::<Machines>()
        .get(&id)
        .map(proto::Placed::phase)
        .expect("made");
    assert_eq!(phase, Phase::Running, "{id}");
    vec![
        (
            "include, a no-op",
            change(Change::Include(proto::IncludeNode {
                node: worker_name(0),
            })),
        ),
        (
            "phase, running to paused",
            transition(&id, Phase::Paused, &on),
        ),
        (
            "report, memory changes",
            change(Change::Capacity(proto::Capacity {
                node: worker_name(0),
                cpus: 256,
                memory_total: 1 << 40,
                memory_in_use: Some(2 << 30),
                ..Default::default()
            })),
        ),
    ]
}

/// The test cluster's shape, as the nightly finds it at its busiest: one
/// control node beside two workers, four networks and forty machines.
const NIGHTLY: Shape = Shape {
    workers: 2,
    networks: 4,
    machines: 40,
};

/// Ten times the test cluster.
const LARGER: Shape = Shape {
    workers: 20,
    networks: 40,
    machines: 400,
};

/// The cost of each change, by name, on a state of `shape`.
fn costs(shape: Shape) -> Vec<(&'static str, crate::state::Cost, crate::state::Cost)> {
    let state = made(shape);
    changes(&state, shape)
        .into_iter()
        .map(|(name, change)| {
            let mut settled = state.clone();
            let mut pool = crate::state::Cost::default();
            let cost = cost_of(|| {
                if let Err(refusal) =
                    applied(&mut settled, change.change.clone().expect("a change"))
                {
                    panic!("{name}: refused: {refusal:?}");
                }
                for (pass_name, pass) in SETTLE {
                    let one = cost_of(|| pass(&mut settled));
                    if pass_name == "pool" {
                        pool = one;
                    }
                }
            });
            (name, cost, pool)
        })
        .collect()
}

#[test]
fn a_change_costs_the_same_on_a_cluster_ten_times_larger() {
    let nightly = costs(NIGHTLY);
    let larger = costs(LARGER);
    for ((name, small, small_pool), (_, large, large_pool)) in nightly.iter().zip(&larger) {
        let without_pool = |cost: &crate::state::Cost, pool: &crate::state::Cost| {
            (
                cost.read - pool.read,
                cost.walks - pool.walks,
                cost.written - pool.written,
            )
        };
        assert_eq!(
            without_pool(small, small_pool),
            without_pool(large, large_pool),
            "{name}: reads, walks and writes outside the pool pass"
        );
        assert_eq!(
            (small_pool.walks, small_pool.written),
            (large_pool.walks, large_pool.written),
            "{name}: the pool pass's walks and writes"
        );
    }
    let read = |costs: &[(&str, crate::state::Cost, crate::state::Cost)], at: usize| {
        (costs[at].1.read, costs[at].1.walks, costs[at].1.written)
    };
    assert_eq!(read(&nightly, 0), (3, 1, 0), "a no-op include");
    assert_eq!(
        read(&larger, 0),
        (3, 1, 0),
        "a no-op include, ten times larger"
    );
    assert_eq!(read(&nightly, 1), (5, 1, 1), "a phase change");
    assert_eq!(
        read(&larger, 1),
        (5, 1, 1),
        "a phase change, ten times larger"
    );
    for costs in [&nightly, &larger] {
        assert_eq!(
            read(costs, 2),
            (3, 1, 1),
            "a report that changes a worker's memory, pool pass and all"
        );
    }
}
