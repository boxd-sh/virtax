//! A change applied again without its collection, which changed nothing the
//! first time, leaves what is kept from the collection as the first apply
//! left it: a spare brought up so collects later as the state it catches up
//! with does.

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

#[test]
fn a_change_applied_again_without_its_collection_keeps_what_the_first_apply_kept() {
    let mut first = State::from(proto::State {
        rules: 4,
        members: vec![worker("w1")],
        ..Default::default()
    });
    super::super::apply_to(
        &mut first,
        proto::Change {
            change: Some(proto::change::Change::LeaderElected(Default::default())),
        },
    );
    let mut again = first.clone();
    let change = proto::Change {
        change: Some(proto::change::Change::CreateDisk(proto::CreateDisk {
            id: String::from("d1"),
            made: None,
            size: 1 << 30,
            described: None,
            live: String::from("d1-live"),
            base: String::from("d1-base"),
        })),
    };
    let (outcome, collected) = super::super::apply_noting(&mut first, change.clone());
    assert!(
        matches!(outcome, super::super::Outcome::Done(_)),
        "{outcome:?}"
    );
    assert_eq!(
        collected,
        Collected::Nothing,
        "the disk's layers are referred to, and nothing is freed"
    );
    super::super::apply_again(&mut again, change, collected);
    assert!(first == again, "the same state");
    assert!(
        first.parts_ref().keeps_as(again.parts_ref()),
        "and the same kept from the collection"
    );
}
