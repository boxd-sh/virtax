use super::*;
use virtax_cluster::proto::Worker;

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

fn worker(name: &str, membership: Membership) -> Member {
    let mut member = Member {
        node: Some(virtax_cluster::proto::Learner {
            kind: Some(learner::Kind::Worker(Worker {
                name: name.to_owned(),
                at: String::new(),
            })),
        }),
        ..Default::default()
    };
    member.set_membership(membership);
    member
}

fn machine(id: &str, on: &str, phase: Phase, wanted: Phase, moving: Option<&str>) -> Placed {
    let mut placed = Placed {
        id: id.to_owned(),
        on: Some(on.to_owned()),
        moving: moving.map(str::to_owned),
        ..Default::default()
    };
    placed.set_phase(phase);
    placed.set_wanted(wanted);
    placed
}

fn settled(id: &str, on: &str, phase: Phase) -> Placed {
    machine(id, on, phase, phase, None)
}

fn stuck(id: &str) -> Placed {
    machine(id, "w1", Phase::Stopped, Phase::Running, Some("w1"))
}

fn cluster(machines: Vec<Placed>) -> State {
    with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            machines,
            ..Default::default()
        }),
        vec![
            worker("w1", Membership::Draining),
            worker("w2", Membership::Serving),
        ],
    )
}

async fn moving(state: &mut State, refused: &[&str]) -> Vec<String> {
    let moved = moved(state, |machine, _| {
        let refused = refused.contains(&machine.as_str());
        async move { !refused }
    })
    .await;
    for placed in &mut state.machines {
        if moved.contains(&placed.id) {
            placed.moving = Some(String::from("w2"));
        }
    }
    moved
}

fn arrive(state: &mut State) {
    for placed in &mut state.machines {
        if placed.moving.as_deref() == Some("w2") {
            placed.on = Some(String::from("w2"));
            placed.moving = None;
        }
    }
}

#[tokio::test]
async fn a_draining_worker_has_a_few_of_its_running_or_paused_machines_moved_at_a_time() {
    let mut state = cluster(vec![
        machine("m1", "w1", Phase::Running, Phase::Running, Some("w2")),
        settled("m2", "w1", Phase::Paused),
        settled("m3", "w1", Phase::Running),
        settled("m4", "w1", Phase::Stopped),
        settled("m5", "w2", Phase::Running),
    ]);
    assert_eq!(moving(&mut state, &[]).await, ["m2"]);
}

#[tokio::test]
async fn machines_whose_move_did_not_end_do_not_hold_the_drain_up() {
    let mut machines: Vec<Placed> = (1..=7).map(|n| stuck(&format!("s{n}"))).collect();
    machines.extend([
        settled("m1", "w1", Phase::Running),
        settled("m2", "w1", Phase::Paused),
        settled("m3", "w1", Phase::Running),
        settled("m4", "w1", Phase::Running),
    ]);
    let mut state = cluster(machines);
    assert_eq!(moving(&mut state, &[]).await, ["m1", "m2"]);
    assert!(
        moving(&mut state, &[]).await.is_empty(),
        "two moves are under way"
    );
    arrive(&mut state);
    assert_eq!(moving(&mut state, &[]).await, ["m3", "m4"]);
    arrive(&mut state);
    assert!(moving(&mut state, &[]).await.is_empty());
}

#[tokio::test]
async fn a_machine_that_cannot_be_moved_is_passed_over() {
    let mut state = cluster(vec![
        settled("m1", "w1", Phase::Running),
        settled("m2", "w1", Phase::Running),
        settled("m3", "w1", Phase::Running),
    ]);
    assert_eq!(moving(&mut state, &["m1"]).await, ["m2", "m3"]);
}

#[tokio::test]
async fn a_machine_still_starting_is_not_asked_to_move() {
    let mut state = cluster(vec![
        machine("m1", "w1", Phase::Stopped, Phase::Running, None),
        settled("m2", "w1", Phase::Running),
    ]);
    assert_eq!(moving(&mut state, &[]).await, ["m2"]);
}

#[tokio::test]
async fn draining_workers_have_their_machines_moved_in_the_order_they_joined_not_by_name() {
    let mut state = with_members(
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            machines: vec![
                settled("a1", "w1", Phase::Running),
                settled("b1", "w0", Phase::Running),
            ],
            ..Default::default()
        }),
        vec![
            worker("w1", Membership::Draining),
            worker("w2", Membership::Serving),
            worker("w0", Membership::Draining),
        ],
    );
    assert_eq!(
        moving(&mut state, &[]).await,
        ["a1", "b1"],
        "w1 joined before w0"
    );
}
