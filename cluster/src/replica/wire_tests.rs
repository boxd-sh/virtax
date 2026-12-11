use prost::Message;

use crate::proto::RestoreRequest;
use crate::state::{Accounts, State};

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect()
}

/// A state with two accounts, a member (worker w1) and an own name, at rules 4, as
/// main's build (bbd0fea9) writes it, and the RestoreRequest that build sent
/// with it (at 7, raft `{}`), when the request's state was a State message.
const MAINS_STATE: &str = "0a080a0612040a027731c201230a026c65121868747470733a2f2f61636d652e6578616d706c652f6469721a03010203c2011f0a027a73121668747470733a2f2f7a732e6578616d706c652f6469721a0104ca0100b80204";
const MAINS_REQUEST: &str = "0a580a080a0612040a027731c201230a026c65121868747470733a2f2f61636d652e6578616d706c652f6469721a03010203c2011f0a027a73121668747470733a2f2f7a732e6578616d706c652f6469721a0104ca0100b8020410071a027b7d";

/// The state main's build (bbd0fea9) once printed for the same fixture,
/// whose member had no node: no state can hold such a member any more.
const MAINS_STATE_WITH_A_NODELESS_MEMBER: &str = "0a00c201230a026c65121868747470733a2f2f61636d652e6578616d706c652f6469721a03010203c2011f0a027a73121668747470733a2f2f7a732e6578616d706c652f6469721a0104ca0100b80204";

#[test]
fn the_state_once_printed_with_a_member_without_its_node_is_refused_in_words() {
    match State::decode(&bytes(MAINS_STATE_WITH_A_NODELESS_MEMBER)) {
        Err(unread) => assert_eq!(
            unread.to_string(),
            "the state lists rows no table holds: members: a row without a key"
        ),
        Ok(_) => panic!("a member without its node is taken in"),
    }
}

#[test]
fn a_snapshot_sent_by_the_build_before_is_read_with_every_account() {
    let request = RestoreRequest::decode(bytes(MAINS_REQUEST).as_slice()).expect("read");
    assert_eq!(
        request.state,
        bytes(MAINS_STATE),
        "the state's bytes, untouched"
    );
    assert_eq!((request.at, request.raft.as_slice()), (7, b"{}".as_slice()));
    let state = State::decode(&request.state).expect("taken in");
    let issuers: Vec<String> = state
        .table::<Accounts>()
        .in_order()
        .map(|account| account.issuer.clone())
        .collect();
    assert_eq!(issuers, ["le", "zs"]);
    assert!(
        state
            .table::<crate::state::Members>()
            .get(&String::from("w1"))
            .is_some(),
        "with its member"
    );
    assert_eq!(
        state.encode(),
        bytes(MAINS_STATE),
        "and written back the same"
    );
}

#[test]
fn a_snapshot_sent_to_the_build_before_is_the_request_it_sent_itself() {
    let request = RestoreRequest {
        state: State::decode(&bytes(MAINS_STATE))
            .expect("taken in")
            .encode(),
        at: 7,
        raft: b"{}".to_vec(),
    };
    assert_eq!(request.encode_to_vec(), bytes(MAINS_REQUEST));
}
