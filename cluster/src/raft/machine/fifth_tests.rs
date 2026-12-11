//! Two builds on one log across the raise to the fifth rules: this one,
//! which applies rules 1 to 4, and one that applies 1 to 5. Up to the raise
//! both end in the same state; from it this build is held and applies
//! nothing, and the other applies the rest by the fifth rules.

use super::fourth_tests::{applied, fed, generated, raise};
use crate::proto::{self, change::Change as Kind};

const FIFTH: proto::Applies = proto::Applies { from: 1, to: 5 };

fn built(node: &str) -> proto::Change {
    proto::Change {
        change: Some(Kind::Built(proto::Built {
            node: String::from(node),
            build: String::from("b"),
            applies: Some(FIFTH),
        })),
    }
}

/// The rules raised to 4, every node's build said to apply the fifth
/// rules, the first part of the log, the raise to 5 and the rest: with the
/// index of the raise to 5.
fn changes() -> (Vec<proto::Change>, usize) {
    let log = generated();
    let (first, rest) = log.split_at(log.len() / 2);
    let mut changes = vec![raise(4), built("ctl-0")];
    changes.extend_from_slice(first);
    changes.extend([built("w1"), built("w2")]);
    let raised = changes.len();
    changes.push(raise(5));
    changes.extend_from_slice(rest);
    (changes, raised)
}

#[tokio::test]
async fn a_build_of_the_fourth_rules_is_held_at_the_raise_to_the_fifth() {
    let (changes, raised) = changes();
    let before = applied(&changes[..raised]);
    assert_eq!(crate::rules_of(&before), 4);
    let (this, held) = fed(crate::APPLIES, &changes).await;
    assert!(
        this == before,
        "this build ends where both were at the raise"
    );
    assert!(
        held.is_some_and(|why| why.contains("rules 5")),
        "and is held there"
    );
    let (fifth, held) = fed(FIFTH, &changes).await;
    assert_eq!(held, None);
    assert!(crate::rules::fifth(&fifth));
    assert!(
        fifth == applied(&changes),
        "a build of the fifth rules applies everything"
    );
}
