//! What changes under the second rules, each beside what the first rules do
//! with the same change: an older node on the first rules ends where the
//! builds before ended.

use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn reported(reported: Reported) -> proto::Change {
    proto::Change {
        change: Some(Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })),
    }
}

fn held_volume(rules: u32) -> State {
    State::from(proto::State {
        rules,
        volumes: vec![proto::Volume {
            name: String::from("d1"),
            chain: vec![
                chain_layer("never-written", Is::Frozen),
                chain_layer("d1-live", Is::Live),
            ],
            open: None,
            held: Some(String::from("w1")),
            ..Default::default()
        }],
        ..Default::default()
    })
}

#[test]
fn a_layer_of_a_volume_a_worker_still_holds_is_recorded_empty_under_the_first_rules_only() {
    let empty = || reported(Reported::Empty(String::from("never-written")));
    let mut first = held_volume(1);
    assert!(matches!(apply(&mut first, empty()), Outcome::Done(_)));
    assert!(
        first
            .layers
            .iter()
            .any(|known| known.whole && known.layer == Some(disk_layer("never-written")))
    );
    let mut second = held_volume(2);
    let before = second.clone();
    let outcome = apply(&mut second, empty());
    assert!(
        matches!(&outcome, Outcome::Refused(refusal) if String::from_utf8_lossy(&refusal.detail).contains("still holds")),
        "{outcome:?}"
    );
    assert!(second == before, "a refused empty changes nothing");
}

fn host_pointing(rules: u32) -> State {
    State::from(proto::State {
        rules,
        hosts: vec![proto::Host {
            id: String::from("hst_1"),
            hostname: String::from("app.example.com"),
            to: Some(proto::HostTarget {
                machine: String::from("m1"),
                port: 80,
            }),
            ..Default::default()
        }],
        ..Default::default()
    })
}

#[test]
fn a_host_is_pointed_nowhere_under_the_second_rules_only() {
    let nowhere = || proto::Change {
        change: Some(Change::PointHost(proto::PointHost {
            host: String::from("hst_1"),
            to: None,
        })),
    };
    let mut first = host_pointing(1);
    let before = first.clone();
    assert!(
        matches!(apply(&mut first, nowhere()), Outcome::Refused(_)),
        "the first rules refuse a host with no target, as every build before them did"
    );
    assert!(first == before);
    let mut second = host_pointing(2);
    assert!(matches!(apply(&mut second, nowhere()), Outcome::Done(_)));
    assert_eq!(second.hosts[0].to, None, "it points at nothing");
}

#[test]
fn a_node_whose_build_cannot_apply_the_agreed_rules_is_let_in_under_the_first_rules_only() {
    let join = |name: &str, applies: Option<(u32, u32)>| proto::Change {
        change: Some(Change::Join(proto::JoinNode {
            name: String::from(name),
            at: String::from("10.0.0.9"),
            kind: proto::NodeKind::Worker as i32,
            applies: applies.map(|(from, to)| proto::Applies { from, to }),
        })),
    };
    let mut first = State::default();
    assert!(matches!(
        apply(&mut first, join("w1", None)),
        Outcome::Done(_)
    ));
    let mut second = State::from(proto::State {
        rules: 2,
        ..Default::default()
    });
    let before = second.clone();
    let outcome = apply(&mut second, join("w1", None));
    assert!(
        matches!(&outcome, Outcome::Refused(refusal) if refusal.detail_type == "virtax.cluster.CannotFollow"),
        "a node that says nothing is taken to apply the first rules only: {outcome:?}"
    );
    assert!(second == before);
    assert!(matches!(
        apply(&mut second, join("w2", Some((1, 2)))),
        Outcome::Done(_)
    ));
}

#[test]
fn a_member_held_up_is_recorded_and_takes_no_machines_under_the_second_rules_only() {
    let joined = |rules: u32| {
        let mut state = State::from(proto::State {
            rules,
            ..Default::default()
        });
        assert!(matches!(
            apply(
                &mut state,
                proto::Change {
                    change: Some(Change::Join(proto::JoinNode {
                        name: String::from("w1"),
                        at: String::from("10.0.0.1"),
                        kind: proto::NodeKind::Worker as i32,
                        applies: Some(proto::Applies { from: 1, to: 2 }),
                    })),
                },
            ),
            Outcome::Done(_)
        ));
        state
    };
    let held = || proto::Change {
        change: Some(Change::NodeHeld(proto::NodeHeld {
            node: String::from("w1"),
            held: Some(String::from("its build cannot apply rules 3")),
        })),
    };
    let mut first = joined(1);
    let before = first.clone();
    assert!(
        matches!(apply(&mut first, held()), Outcome::Refused(_)),
        "refused as every build before did"
    );
    assert!(first == before);
    let mut second = joined(2);
    assert!(place::takes_machines(crate::state::members::member_at(
        &second, 0
    )));
    assert!(matches!(apply(&mut second, held()), Outcome::Done(_)));
    assert!(crate::state::members::member_at(&second, 0).held.is_some());
    assert!(
        !place::takes_machines(crate::state::members::member_at(&second, 0)),
        "nothing is placed on a member held up"
    );
}
