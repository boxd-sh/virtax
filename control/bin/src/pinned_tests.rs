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
