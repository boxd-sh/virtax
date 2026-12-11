#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::super::{Outcome, apply_to};
use super::*;
use proto::change::Change;
use proto::reported::Reported;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::Disk(String::from(name))),
    }
}

fn held(at: u64, by: &str, name: &str) -> proto::Segment {
    proto::Segment {
        on: String::from("pool-a"),
        at,
        r#use: Some(Use::Held(proto::segment::Held {
            by: String::from(by),
            layer: Some(layer(name)),
            ..Default::default()
        })),
    }
}

fn give_back(state: &mut State, ats: &[u64]) {
    let outcome = apply(
        state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(Reported::GivenBack(proto::reported::GivenBack {
                    runs: Vec::new(),
                    layer: Some(layer("live-1")),
                    segments: ats
                        .iter()
                        .map(|at| proto::SegmentAt {
                            on: String::from("pool-a"),
                            at: *at,
                        })
                        .collect(),
                    node: String::from("w1"),
                })),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
}

fn free(state: &State, at: u64) -> bool {
    state
        .segments()
        .iter()
        .find(|segment| segment.at == at)
        .is_some_and(|segment| matches!(segment.r#use, Some(Use::Free(_))))
}

#[test]
fn a_live_layer_gives_back_single_segments_once_and_a_repeat_changes_nothing() {
    let mut state = crate::apply::state_of(
        State::from_ordered(
            proto::State {
                ..Default::default()
            },
            vec![
                held(0, "w1", "live-1"),
                held(64, "w1", "live-1"),
                held(128, "w1", "live-1"),
            ],
        ),
        vec![proto::Volume {
            name: String::from("d1"),
            chain: vec![proto::ChainLayer {
                layer: String::from("live-1"),
                ..Default::default()
            }],
            ..Default::default()
        }],
        Vec::new(),
    );
    give_back(&mut state, &[64]);
    assert!(!free(&state, 0) && free(&state, 64) && !free(&state, 128));
    let before = state.clone();
    give_back(&mut state, &[64]);
    assert_eq!(state, before, "given back twice changes nothing");
}

#[test]
fn a_segment_of_another_layer_or_node_or_a_sealed_one_is_left_alone() {
    let mut state = crate::apply::state_of(
        State::from_ordered(
            proto::State {
                ..Default::default()
            },
            vec![
                held(0, "w2", "live-1"),
                held(64, "w1", "live-2"),
                proto::Segment {
                    on: String::from("pool-a"),
                    at: 128,
                    r#use: Some(Use::Sealed(proto::segment::Sealed {
                        layer: Some(layer("live-1")),
                    })),
                },
            ],
        ),
        ["live-1", "live-2"]
            .iter()
            .map(|live| proto::Volume {
                name: format!("disk-{live}"),
                chain: vec![proto::ChainLayer {
                    layer: String::from(*live),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect(),
        Vec::new(),
    );
    let before: Vec<proto::Segment> = state
        .segments()
        .iter()
        .map(std::borrow::Cow::into_owned)
        .collect();
    give_back(&mut state, &[0, 64, 128, 192]);
    assert_eq!(
        state
            .segments()
            .iter()
            .map(std::borrow::Cow::into_owned)
            .collect::<Vec<_>>(),
        before
    );
}
