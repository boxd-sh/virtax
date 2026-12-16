//! A member written in place leaves the collection to the layers the change
//! named; a member that leaves has the whole walk free the places it held.
//! Every change here is applied whole, so the collection's own check, that
//! the narrow walk frees and writes what the whole walk would, runs too.

use crate::apply::{Outcome, apply_to};
use crate::proto::{self, change::Change, segment::Use};
use crate::state::{Members, State, cost_of};

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done(outcome: &Outcome, what: &str) {
    if let Outcome::Refused(refusal) = outcome {
        panic!("{what}: refused: {refusal:?}");
    }
}

fn memory(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Memory(String::from(name))),
    }
}

/// Worker w1 a member, holding a place for each of `layers` memory layers
/// nothing refers to, beside as many free places.
fn holding(layers: u64) -> State {
    let places = (0..2 * layers).map(|n| proto::Segment {
        on: String::from("storage-1"),
        at: n << 26,
        r#use: Some(if n < layers {
            Use::Held(proto::segment::Held {
                by: String::from("w1"),
                layer: Some(memory(&format!("m{n}"))),
                incarnation: 1,
                sequence: 1,
            })
        } else {
            Use::Free(proto::segment::Free {})
        }),
    });
    let mut state = State::from_ordered(
        proto::State {
            rules: crate::APPLIES.to,
            ..Default::default()
        },
        places,
    );
    done(
        &apply_to(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from("w1"),
                at: String::from("10.0.0.9"),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(crate::APPLIES),
            })),
        ),
        "join",
    );
    let _ = state.take_touched();
    state
}

fn held_by_w1(state: &State) -> usize {
    state
        .segments()
        .iter()
        .filter(|place| matches!(&place.r#use, Some(Use::Held(held)) if held.by == "w1"))
        .count()
}

fn capacity(memory_in_use: u64) -> proto::Change {
    change(Change::Capacity(proto::Capacity {
        node: String::from("w1"),
        cpus: 8,
        memory_total: 16 << 30,
        memory_in_use: Some(memory_in_use),
        ..Default::default()
    }))
}

#[test]
fn a_member_written_in_place_frees_nothing_and_costs_the_same_however_many_layers_it_holds() {
    let mut costs = Vec::new();
    for layers in [10, 1_000] {
        let mut state = holding(layers);
        done(&apply_to(&mut state, capacity(1 << 30)), "a first report");
        let mut settled = state.clone();
        let cost = cost_of(|| {
            let applied =
                crate::apply::applied(&mut settled, capacity(2 << 30).change.expect("a change"));
            assert!(applied.is_ok(), "a report: {applied:?}");
            for (_, pass) in crate::apply::SETTLE {
                pass(&mut settled);
            }
        });
        done(&apply_to(&mut state, capacity(2 << 30)), "a report");
        assert_eq!(
            held_by_w1(&state),
            usize::try_from(layers).expect("few"),
            "{layers} layers: its places stay held"
        );
        costs.push((cost.read, cost.walks, cost.walked));
    }
    assert_eq!(
        costs[0], costs[1],
        "a member's row written in place reads, walks and walks past the same however many layers it holds"
    );
}

#[test]
fn a_member_that_leaves_has_the_whole_walk_free_the_places_it_held() {
    let mut state = holding(4);
    done(
        &apply_to(
            &mut state,
            change(Change::Drain(proto::DrainNode {
                node: String::from("w1"),
            })),
        ),
        "drain",
    );
    assert_eq!(
        held_by_w1(&state),
        4,
        "a member draining still holds its places"
    );
    done(
        &apply_to(
            &mut state,
            change(Change::Leave(proto::LeaveNode {
                node: String::from("w1"),
            })),
        ),
        "leave",
    );
    assert!(state.table::<Members>().get(&String::from("w1")).is_none());
    assert_eq!(
        held_by_w1(&state),
        0,
        "the places of a member gone are freed"
    );
}
