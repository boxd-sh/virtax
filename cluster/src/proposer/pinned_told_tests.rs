use super::*;
use crate::proto::stored_layer_name::Name;
use crate::state::{Disks, Members, PinsHeld, State, Volumes};

fn state(rules: u32) -> State {
    let mut state = State::from(crate::proto::State {
        rules,
        ..Default::default()
    });
    let Ok(_) = state.put::<Members>(crate::proto::Member {
        node: Some(crate::proto::Learner {
            kind: Some(crate::proto::learner::Kind::Worker(crate::proto::Worker {
                name: String::from("w-1"),
                at: String::from("10.0.0.9"),
            })),
        }),
        ..Default::default()
    });
    let Ok(_) = state.put::<Disks>(virtax_machine::proto::Disk {
        id: String::from("d1"),
        ready: true,
        pinned: Some(virtax_machine::proto::Pinned::default()),
        ..Default::default()
    });
    let Ok(_) = state.put::<Volumes>(crate::proto::Volume {
        name: String::from("d1"),
        chain: vec![
            crate::proto::ChainLayer {
                layer: String::from("d1-base"),
                is: crate::proto::chain_layer::Is::Frozen as i32,
            },
            crate::proto::ChainLayer {
                layer: String::from("d1-live"),
                is: crate::proto::chain_layer::Is::Live as i32,
            },
        ],
        ..Default::default()
    });
    state
}

fn layer(name: &str) -> crate::proto::StoredLayerName {
    crate::proto::StoredLayerName {
        name: Some(Name::Disk(String::from(name))),
    }
}

fn here(name: &str, whole: bool, lacks: Option<u64>) -> crate::proto::PinnedHere {
    crate::proto::PinnedHere {
        of: Some(layer(name)),
        whole,
        lacks,
    }
}

#[test]
fn what_a_worker_has_of_its_pins_is_told_from_the_ninth_rules_and_only_when_it_differs() {
    let told = [
        here("d1-base", true, None),
        here("d1-live", true, None),
        here("other", true, None),
    ];
    let mut agreed = state(9);
    let said = pinned_told(&agreed, "w-1", &told).expect("told");
    assert_eq!(
        said,
        crate::proto::PinnedSaid {
            node: String::from("w-1"),
            whole: vec![layer("d1-base")],
            lacking: Vec::new(),
        },
        "only the layers pinned to it count"
    );
    let Ok(_) = agreed.put::<PinsHeld>(said);
    assert_eq!(pinned_told(&agreed, "w-1", &told), None, "as recorded");
    assert_eq!(pinned_told(&state(8), "w-1", &told), None, "below 9");
    assert_eq!(pinned_told(&agreed, "nobody", &told), None);
}

#[test]
fn a_layer_not_all_there_is_told_lacking_with_the_room_its_worker_is_short_of() {
    let agreed = state(9);
    assert_eq!(
        pinned_told(&agreed, "w-1", &[here("d1-base", false, Some(5))]),
        Some(crate::proto::PinnedSaid {
            node: String::from("w-1"),
            whole: Vec::new(),
            lacking: vec![crate::proto::PinLacking {
                layer: Some(layer("d1-base")),
                lacks: Some(5),
            }],
        })
    );
    assert_eq!(
        pinned_told(&agreed, "w-1", &[]),
        None,
        "nothing said, and nothing recorded"
    );
}
