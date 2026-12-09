//! The collection looks at a layer for each of four reasons, and misses a
//! place to give back when any one of them is left out: its places were
//! written since the last collection; it lost its last reference since then;
//! the members changed; or the state was built whole and has not been
//! collected since.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

fn worker(name: &str) -> proto::Member {
    proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        ..Default::default()
    }
}

fn memory(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::Memory(String::from(name))),
    }
}

fn disk(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::Disk(String::from(name))),
    }
}

fn sealed(layer: proto::StoredLayerName) -> Option<Use> {
    Some(Use::Sealed(proto::segment::Sealed { layer: Some(layer) }))
}

fn held(by: &str, layer: proto::StoredLayerName) -> Use {
    Use::Held(proto::segment::Held {
        by: String::from(by),
        layer: Some(layer),
        ..Default::default()
    })
}

fn place(at: u64, with: Option<Use>) -> proto::Segment {
    proto::Segment {
        on: String::from("pool"),
        at: at << 26,
        r#use: with,
    }
}

fn region(layers: &[&str]) -> proto::MachineRegion {
    proto::MachineRegion {
        machine: String::from("m1"),
        at: 0,
        size: 1 << 30,
        layers: layers.iter().map(|layer| String::from(*layer)).collect(),
    }
}

fn is_free(state: &State, at: u64) -> bool {
    matches!(
        state
            .segments()
            .at("pool", at << 26)
            .and_then(|(_, s)| s.r#use.as_ref()),
        Some(Use::Free(_))
    )
}

#[test]
fn a_state_built_whole_is_collected_whole_the_first_time() {
    let mut state = State::from(proto::State {
        members: vec![worker("w1")],
        segments: vec![place(0, sealed(memory("nobody's")))],
        ..Default::default()
    });
    collect(&mut state);
    assert!(
        is_free(&state, 0),
        "a place sealed for a layer nothing refers to is given back"
    );
}

#[test]
fn a_layer_whose_places_were_written_is_looked_at() {
    let mut state = State::from(proto::State {
        members: vec![worker("w1")],
        ..Default::default()
    });
    collect(&mut state);
    state.hold("pool", 0, &held("w1", disk("nobody's")));
    collect(&mut state);
    assert!(
        is_free(&state, 0),
        "a disk's layer nothing refers to gives a place held for it back"
    );
}

#[test]
fn a_layer_that_lost_its_last_reference_is_looked_at() {
    let mut state = State::from(proto::State {
        members: vec![worker("w1")],
        regions: vec![region(&["mem"])],
        segments: vec![place(0, sealed(memory("mem")))],
        ..Default::default()
    });
    collect(&mut state);
    assert!(!is_free(&state, 0), "kept while a region refers to it");
    state.regions = vec![region(&["other"])];
    collect(&mut state);
    assert!(is_free(&state, 0), "given back once nothing refers to it");
}

#[test]
fn every_layer_is_looked_at_when_the_members_change() {
    let mut state = State::from(proto::State {
        members: vec![worker("w1"), worker("w2")],
        segments: vec![place(0, Some(held("w2", memory("w2's"))))],
        ..Default::default()
    });
    collect(&mut state);
    assert!(!is_free(&state, 0), "a member holds it");
    state
        .members
        .retain(|member| super::super::member_name(member) != Some("w2"));
    collect(&mut state);
    assert!(
        is_free(&state, 0),
        "given back once its holder is no member"
    );
}
