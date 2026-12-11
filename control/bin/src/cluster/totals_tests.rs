use virtax_cluster::proto::{Member, Placed, learner};

use super::totals;

/// A state of `rest` with `members` put in their order.
fn with_members(
    mut state: virtax_cluster::state::State,
    members: impl IntoIterator<Item = virtax_cluster::proto::Member>,
) -> virtax_cluster::state::State {
    for member in members {
        let Ok(_) = state.put::<virtax_cluster::state::Members>(member);
    }
    state
}

fn member(kind: learner::Kind, cpus: u32, memory: u64, used: u64) -> Member {
    Member {
        node: Some(virtax_cluster::proto::Learner { kind: Some(kind) }),
        cpus: Some(cpus),
        memory_total: Some(memory),
        memory_in_use: Some(used),
        ..Default::default()
    }
}

#[test]
fn the_totals_add_up_the_workers_and_the_machines_and_leave_out_other_nodes() {
    let state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            machines: vec![Placed::default(), Placed::default(), Placed::default()],
            ..Default::default()
        }),
        vec![
            member(
                learner::Kind::Worker(virtax_cluster::proto::Worker {
                    name: String::from("w1"),
                    ..Default::default()
                }),
                64,
                800,
                30,
            ),
            member(
                learner::Kind::Worker(virtax_cluster::proto::Worker {
                    name: String::from("w2"),
                    ..Default::default()
                }),
                32,
                400,
                20,
            ),
            member(
                learner::Kind::Ingress(virtax_cluster::proto::Ingress {
                    name: String::from("i1"),
                    ..Default::default()
                }),
                8,
                16,
                4,
            ),
            Member {
                node: Some(virtax_cluster::proto::Learner {
                    kind: Some(learner::Kind::Worker(virtax_cluster::proto::Worker {
                        name: String::from("w3"),
                        ..Default::default()
                    })),
                }),
                ..Default::default()
            },
        ],
    );
    let totals = totals(&state);
    assert_eq!(
        (
            totals.workers,
            totals.machines,
            totals.cpus,
            totals.memory,
            totals.memory_used
        ),
        (3, 3, 96, 1200, 50),
        "a worker that has not said what it has counts as a worker with nothing yet"
    );
    assert_eq!((totals.pool, totals.pool_used), (0, 0));
}
