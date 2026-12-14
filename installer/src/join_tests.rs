use std::cell::Cell;
use std::time::Duration;

use prost::Message;
use tonic::{Code, Status};
use virtax_cluster::apply::Refusal;
use virtax_cluster::proto::{Applies, CannotFollow, NotDrained};

use crate::control_api::{Asking, MemberKind, cannot_follow, joined_once_rules_said};

#[derive(Clone, PartialEq, Message)]
struct Any {
    #[prost(string, tag = "1")]
    type_url: String,
    #[prost(bytes = "vec", tag = "2")]
    value: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct RpcStatus {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, repeated, tag = "3")]
    details: Vec<Any>,
}

const ASKING: Asking = Asking {
    every: Duration::from_millis(10),
    at_most: Duration::from_millis(200),
};

/// The status control answers a refusal with, as it reaches the installer
/// over the wire.
fn answered(refusal: Refusal) -> Status {
    let details = RpcStatus {
        code: refusal.code,
        message: refusal.reason.clone(),
        details: vec![Any {
            type_url: format!("type.googleapis.com/{}", refusal.detail_type),
            value: refusal.detail,
        }],
    }
    .encode_to_vec();
    let sent = Status::with_details(Code::from_i32(refusal.code), refusal.reason, details.into());
    Status::from_header_map(sent.into_http::<()>().headers())
        .expect("the status comes out of the headers it went into")
}

/// Control's refusal of a node that has not yet said which rules its build
/// applies, on a cluster at rules 5.
fn not_yet_said() -> Status {
    answered(
        CannotFollow {
            applies: Some(Applies { from: 1, to: 1 }),
            agreed: 5,
        }
        .into(),
    )
}

fn joined(asked: &Cell<u32>, answer: impl Fn(u32) -> Result<(), Status>) -> anyhow::Result<bool> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime")
        .block_on(joined_once_rules_said(
            "w",
            MemberKind::Worker,
            ASKING,
            || {
                asked.set(asked.get() + 1);
                let answer = answer(asked.get());
                async move { Ok(answer) }
            },
        ))
}

#[test]
fn the_refusal_of_a_node_that_has_not_said_its_rules_is_known() {
    assert!(cannot_follow(&not_yet_said()));
    assert!(!cannot_follow(&answered(NotDrained::default().into())));
    assert!(!cannot_follow(&Status::failed_precondition(
        "the node's build cannot apply the rules the cluster has agreed to"
    )));
}

#[test]
fn a_join_refused_until_the_worker_says_its_rules_is_let_in() {
    let asked = Cell::new(0);
    let joined = joined(&asked, |asked| {
        if asked <= 2 {
            Err(not_yet_said())
        } else {
            Ok(())
        }
    });
    assert!(joined.expect("the third asking lets it in"));
    assert_eq!(asked.get(), 3);
}

#[test]
fn a_join_refused_for_ever_fails_in_the_same_words_and_says_what_to_do() {
    let asked = Cell::new(0);
    let failed = joined(&asked, |_| Err(not_yet_said()))
        .expect_err("a worker that never says its rules is not let in")
        .to_string();
    assert!(
        failed.starts_with(&format!("Cluster/Join failed for 'w': {}", not_yet_said())),
        "{failed}"
    );
    assert!(failed.contains("Run virtax-install up again"), "{failed}");
    assert!(
        failed.contains("check that virtax-worker.service runs on worker 'w'"),
        "{failed}"
    );
    assert!(asked.get() > 2, "asked {} times", asked.get());
}

#[test]
fn a_join_refused_for_another_reason_fails_at_once() {
    let asked = Cell::new(0);
    let refused = answered(NotDrained::default().into());
    let failed = joined(&asked, |_| Err(refused.clone()))
        .expect_err("another refusal is not asked again")
        .to_string();
    assert_eq!(failed, format!("Cluster/Join failed for 'w': {refused}"));
    assert_eq!(asked.get(), 1);
}

#[test]
fn a_node_already_in_the_cluster_is_not_joined_again() {
    let asked = Cell::new(0);
    let joined = joined(&asked, |_| Err(Status::already_exists("joined")));
    assert!(!joined.expect("an existing member is no failure"));
    assert_eq!(asked.get(), 1);
}
