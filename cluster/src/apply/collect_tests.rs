#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::*;
use proto::segment::Use;
use proto::stored_layer_name::Name;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn layer(name: Name) -> proto::StoredLayerName {
    proto::StoredLayerName { name: Some(name) }
}

fn held(at: u64, by: &str, name: Name) -> proto::Segment {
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

fn image(digest: &str, layer: &str, made: bool) -> proto::ImageLayer {
    proto::ImageLayer {
        digest: String::from(digest),
        layer: String::from(layer),
        made,
        ..Default::default()
    }
}

fn collected(mut state: State) -> State {
    let noop = proto::Change {
        change: Some(Change::LeaderElected(Default::default())),
    };
    assert!(matches!(apply(&mut state, noop), Outcome::Done(_)));
    state
}

fn is_free(state: &State, at: u64) -> bool {
    state
        .segments
        .iter()
        .find(|segment| segment.at == at)
        .is_some_and(|segment| matches!(segment.r#use, Some(Use::Free(_))))
}

#[test]
fn a_live_worker_s_segment_of_a_disk_layer_nothing_names_is_given_back() {
    let state = collected(crate::state::members::with_members(
        proto::State {
            segments: vec![
                held(0, "w1", Name::Disk(String::from("lyr_gone"))),
                held(1, "w1", Name::State(String::from("pnt_gone"))),
                held(2, "w1", Name::Memory(String::from("mem_coming"))),
                held(3, "w1", Name::Disk(String::from("lyr_kept"))),
            ],
            volumes: vec![proto::Volume {
                name: String::from("dsk_1"),
                chain: vec![chain_layer("lyr_kept", proto::chain_layer::Is::Live)],
                ..Default::default()
            }],
            ..Default::default()
        },
        vec![worker("w1")],
    ));
    assert!(is_free(&state, 0));
    assert!(
        !is_free(&state, 1),
        "a removed point's state is given back once it is whole"
    );
    assert!(
        !is_free(&state, 2),
        "a memory layer is written before it is named"
    );
    assert!(!is_free(&state, 3));
}

#[test]
fn an_image_that_is_not_made_and_that_no_disk_makes_or_names_is_forgotten() {
    let mut state = State::from(proto::State {
        volumes: vec![
            proto::Volume {
                name: String::from("dsk_2"),
                chain: vec![chain_layer("image-bb-n10", proto::chain_layer::Is::Frozen)],
                ..Default::default()
            },
            proto::Volume {
                name: String::from("dsk_3"),
                chain: vec![
                    chain_layer("image-cc-n11", proto::chain_layer::Is::Frozen),
                    chain_layer("image-dd-n12", proto::chain_layer::Is::Frozen),
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    for image in [
        image("sha256:aa", "image-aa-n9", false),
        image("sha256:bb", "image-bb-n10", false),
        image("sha256:cc", "image-cc-n11", true),
        image("sha256:dd", "image-dd-n12", false),
    ] {
        let Ok(_) = state.put::<crate::state::Images>(image);
    }
    let Ok(_) = state.put::<crate::state::Makings>(proto::Making {
        disk: String::from("dsk_2"),
        digest: String::from("sha256:bb"),
        ..Default::default()
    });
    let state = collected(state);
    let left: Vec<&str> = state
        .table::<crate::state::Images>()
        .in_order()
        .map(|image| image.digest.as_str())
        .collect();
    assert_eq!(left, ["sha256:bb", "sha256:cc", "sha256:dd"]);
}
