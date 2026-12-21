use super::*;
use virtax_cluster::proto::stored_layer_name::Name;
use virtax_cluster::proto::{
    ChainLayer, Learner, Member, PinnedSaid, StoredLayerName, Volume, Worker, chain_layer::Is,
    learner,
};
use virtax_cluster::state::{Disks, Members, PinsHeld, Points, Volumes};
use virtax_machine::proto::Pinned;

fn state() -> State {
    let mut state = State::from(virtax_cluster::proto::State {
        rules: 9,
        ..Default::default()
    });
    for name in ["w1", "w2"] {
        let Ok(_) = state.put::<Members>(Member {
            node: Some(Learner {
                kind: Some(learner::Kind::Worker(Worker {
                    name: String::from(name),
                    at: String::from("10.0.0.9"),
                })),
            }),
            ..Default::default()
        });
    }
    let Ok(_) = state.put::<Volumes>(Volume {
        name: String::from("d1"),
        chain: vec![ChainLayer {
            layer: String::from("d1-base"),
            is: Is::Frozen as i32,
        }],
        ..Default::default()
    });
    let Ok(_) = state.put::<PinsHeld>(PinnedSaid {
        node: String::from("w2"),
        whole: vec![StoredLayerName {
            name: Some(Name::Disk(String::from("d1-base"))),
        }],
        lacking: Vec::new(),
    });
    state
}

#[test]
fn a_pinned_disk_is_answered_with_the_workers_that_have_it_and_an_unpinned_one_with_none() {
    let mut state = state();
    let pinned = Disk {
        id: String::from("d1"),
        ready: true,
        pinned: Some(Pinned::default()),
        ..Default::default()
    };
    let Ok(_) = state.put::<Disks>(pinned.clone());
    assert_eq!(
        disk(&state, pinned).pinned,
        Some(Pinned {
            on: vec![String::from("w2")],
            workers: 2,
            waiting: Some(String::from("w1 has not said its room")),
            to: Vec::new(),
        })
    );
    let plain = Disk {
        id: String::from("d2"),
        ..Default::default()
    };
    assert_eq!(disk(&state, plain).pinned, None);
}

#[test]
fn a_pinned_point_is_answered_from_its_workers_too() {
    let mut state = state();
    let pinned = Point {
        id: String::from("p1"),
        ready: true,
        pinned: Some(Pinned {
            to: vec![String::from("w1")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let Ok(_) = state.put::<Points>(pinned.clone());
    assert_eq!(
        point(&state, pinned).pinned,
        Some(Pinned {
            on: Vec::new(),
            workers: 1,
            waiting: Some(String::from("w1 has not said its room")),
            to: vec![String::from("w1")],
        })
    );
}

/// A cluster at rules 8 whose control node ctl-0 and worker w-new can apply
/// rules 9 and whose worker w-old cannot: it holds the raise back.
fn at_eight() -> State {
    use virtax_cluster::proto::{Applies, Health};
    use virtax_cluster::state::{ControlApplied, ControlApplies, ControlBuild, ControlBuilds};
    let mut state = State::from(virtax_cluster::proto::State {
        rules: 8,
        ..Default::default()
    });
    for (name, to) in [("w-new", 9), ("w-old", 8)] {
        let mut member = Member {
            node: Some(Learner {
                kind: Some(learner::Kind::Worker(Worker {
                    name: String::from(name),
                    at: String::from("10.0.0.9"),
                })),
            }),
            applies: Some(Applies { from: 5, to }),
            ..Default::default()
        };
        member.set_health(Health::Alive);
        let Ok(_) = state.put::<Members>(member);
    }
    let _ = state.put::<ControlBuilds>(ControlBuild::new(String::from("ctl-0"), String::from("b")));
    let _ = state.put::<ControlApplies>(ControlApplied::new(
        String::from("ctl-0"),
        Applies { from: 5, to: 9 },
    ));
    let Ok(_) = state.put::<Disks>(Disk {
        id: String::from("d1"),
        ready: true,
        ..Default::default()
    });
    let Ok(_) = state.put::<Points>(Point {
        id: String::from("p1"),
        ready: true,
        ..Default::default()
    });
    state
}

#[tokio::test]
async fn below_the_ninth_rules_a_pin_and_an_unpin_are_refused_rules_not_agreed_and_nothing_is_proposed()
 {
    let controls = [String::from("ctl-0")];
    let expected = crate::failure::failure(
        tonic::Code::Unavailable,
        "the cluster's nodes do not all run a build that can do this yet",
        "virtax.control.machine.RulesNotAgreed",
        &virtax_control_api::machine::RulesNotAgreed {
            needs: 9,
            agreed: 8,
            waits_for: vec![String::from("w-old")],
        },
    );
    for (thing, to) in [
        (pin::Thing::Disk(String::from("d1")), Some(Vec::new())),
        (pin::Thing::Disk(String::from("d1")), None),
        (
            pin::Thing::Point(String::from("p1")),
            Some(vec![String::from("w-new")]),
        ),
        (pin::Thing::Point(String::from("p1")), None),
    ] {
        let node = crate::api::lagging::Lagging::level(at_eight());
        let before = node.leader.lock().expect("leader").clone();
        let refused = proposed::<Disk>(&node, &controls, thing.clone(), to.clone())
            .await
            .expect_err("refused below rules 9");
        assert_eq!(refused.code(), expected.code(), "{thing:?} {to:?}");
        assert_eq!(refused.message(), expected.message(), "{thing:?} {to:?}");
        assert_eq!(refused.details(), expected.details(), "{thing:?} {to:?}");
        assert!(
            *node.leader.lock().expect("leader") == before,
            "{thing:?} {to:?}: nothing was proposed"
        );
    }
}
