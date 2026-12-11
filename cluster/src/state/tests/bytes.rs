use prost::Message;

use super::{Accounts, State, account, around, issuers, prost_whole, prost_whole_with, written};
use crate::proto;

fn read(rest: proto::State, accounts: Vec<proto::AcmeAccount>) -> State {
    State::decode(&written(rest, accounts)).expect("read")
}

#[test]
fn two_states_are_the_same_only_with_the_same_rest_and_the_same_rows_in_the_same_order() {
    let (a, b) = (account("a", "x", 1), account("b", "x", 2));
    let both = read(around(), vec![a.clone(), b.clone()]);
    let turned = read(around(), vec![b.clone(), a.clone()]);
    let fewer = read(around(), vec![a.clone()]);
    let other = read(around(), vec![a.clone(), account("b", "x", 3)]);
    let rest = read(proto::State::default(), vec![a.clone(), b.clone()]);
    for (name, differs) in [
        ("the rows in another order", &turned),
        ("a row fewer", &fewer),
        ("another row of one key", &other),
        ("another rest", &rest),
    ] {
        assert!(both != *differs, "{name}");
        assert!(*differs != both, "{name}, the other way");
    }
    assert!(
        both.table::<Accounts>() != turned.table::<Accounts>(),
        "a table's order is part of it"
    );
    let mut renumbered = read(around(), vec![account("gone", "x", 9), a, b]);
    renumbered.delete::<Accounts>(&"gone".into());
    assert!(
        renumbered == both,
        "the same rows in the same order, whatever numbers their places have"
    );
    assert!(both != both.rest(), "a state with rows is not its rest");
    let alone = State::from(around());
    assert!(alone == around(), "a state without rows is its rest");
}

/// Rows that write as nothing (an account all defaults), alone and among
/// others; many rows; a row of hundreds of kilobytes; a state of nothing but
/// accounts; an empty one.
#[test]
fn every_shape_of_rows_is_written_as_prost_writes_it() {
    let shapes: Vec<Vec<proto::AcmeAccount>> = vec![
        vec![],
        vec![proto::AcmeAccount::default()],
        vec![
            account("a", "x", 1),
            proto::AcmeAccount::default(),
            account("b", "x", 2),
        ],
        (0..300)
            .map(|n| account(&format!("i{n}"), "x", n as u8))
            .collect(),
        vec![proto::AcmeAccount {
            issuer: "big".into(),
            directory: "d".repeat(70_000),
            credentials: vec![7; 200_000],
        }],
    ];
    for (shape, accounts) in shapes.into_iter().enumerate() {
        for (named, rest) in [("no rest", proto::State::default()), ("around", around())] {
            let reference = prost_whole(&rest, &accounts);
            let state = State::decode(&reference).expect("read");
            assert_eq!(state.encode(), reference, "shape {shape}, {named}");
            assert_eq!(
                state.encoded_len(),
                reference.len(),
                "shape {shape}, {named}"
            );
            assert_eq!(state.rest(), rest, "shape {shape}, {named}: the rest");
            assert_eq!(
                issuers(state.table::<Accounts>()),
                accounts
                    .iter()
                    .map(|row| row.issuer.clone())
                    .collect::<Vec<_>>(),
                "shape {shape}, {named}: the rows, in order"
            );
        }
    }
}

/// Every field of the agreed state filled, so that the accounts stand among
/// every lower and every higher number, the maps, and the fields declared
/// out of number order. No map value is empty: the reference writes an
/// empty message value where prost leaves it out, both of which read the
/// same.
#[test]
#[allow(deprecated, reason = "every field is filled, the pool's places too")]
fn with_every_field_filled_each_is_written_once_in_number_order() {
    fn one<T: Default>() -> Vec<T> {
        vec![T::default()]
    }
    let mut rest = proto::State {
        machines: one(),
        networks: one(),
        disks: one(),
        points: one(),
        ranges: one(),
        ports: one(),
        gateways: one(),
        own_names: one(),
        challenges: one(),
        volumes: one(),
        segments: one(),
        layers: one(),
        taken: one(),
        sessions: one(),
        attempts: one(),
        pairings: one(),
        image_names: 3,
        listeners: one(),
        rules: 4,
        ..Default::default()
    };
    rest.control_builds.insert("c".into(), "b".into());
    rest.carried.insert("k".into(), "v".into());
    rest.point_on.insert("p".into(), "w".into());
    rest.pools.insert(
        "pool".into(),
        proto::WorkerPool {
            segment: 1,
            ..Default::default()
        },
    );
    rest.pool_sizes.insert("pool".into(), 1 << 30);
    rest.called_off.insert(
        "m".into(),
        proto::CalledOff {
            times: 1,
            ..Default::default()
        },
    );
    rest.asked_on.insert("m".into(), "w".into());
    rest.control_applies.insert("c".into(), crate::APPLIES);
    let accounts = vec![
        account("b", "x", 1),
        account("a", "x", 2),
        account("c", "x", 3),
    ];
    let others = [
        (
            "members",
            vec![super::members::worker("w1").encode_to_vec()],
        ),
        ("hosts", vec![proto::Host::default().encode_to_vec()]),
        ("zones", vec![proto::Zone::default().encode_to_vec()]),
        (
            "certificates",
            vec![
                proto::KeptCertificate {
                    certificate: Some(proto::Certificate::default()),
                    ..Default::default()
                }
                .encode_to_vec(),
            ],
        ),
        (
            "stores",
            vec![
                proto::KeptStore {
                    store: Some(virtax_machine::proto::SecretStore::default()),
                    ..Default::default()
                }
                .encode_to_vec(),
            ],
        ),
        (
            "keys",
            vec![
                proto::KeptKey {
                    key: Some(proto::ApiKey::default()),
                    ..Default::default()
                }
                .encode_to_vec(),
            ],
        ),
        ("making", vec![proto::Making::default().encode_to_vec()]),
        ("images", vec![proto::ImageLayer::default().encode_to_vec()]),
        (
            "reported",
            vec![proto::ReportsUpTo::default().encode_to_vec()],
        ),
        (
            "regions",
            vec![proto::MachineRegion::default().encode_to_vec()],
        ),
        (
            "credentials",
            vec![
                proto::KeptCredential {
                    credential: Some(virtax_machine::proto::RegistryCredential::default()),
                    ..Default::default()
                }
                .encode_to_vec(),
            ],
        ),
    ];
    let reference = prost_whole_with(&rest, &accounts, &others);
    let state = State::decode(&reference).expect("read");
    let bytes = state.encode();
    assert_eq!(bytes, reference, "exactly prost's bytes");
    assert_eq!(state.encoded_len(), bytes.len());
    let mut numbers = Vec::new();
    let mut left = bytes.as_slice();
    while !left.is_empty() {
        let (number, wire) = prost::encoding::decode_key(&mut left).expect("a key");
        prost::encoding::skip_field(
            wire,
            number,
            &mut left,
            prost::encoding::DecodeContext::default(),
        )
        .expect("a field");
        numbers.push(number);
    }
    assert!(numbers.is_sorted(), "in number order: {numbers:?}");
    numbers.dedup();
    assert_eq!(
        numbers.len(),
        proto::STATE_FIELDS.len(),
        "every field of the state is there: {numbers:?}"
    );
    assert_eq!(
        <proto::State as Message>::decode(bytes.as_slice()).expect("prost reads it"),
        rest,
        "prost's own type reads the rest and skips the accounts"
    );
}

#[test]
fn a_held_field_written_as_a_number_is_refused_not_read_as_no_rows() {
    let mut whole = State::from(around()).encode();
    prost::encoding::encode_key(24, prost::encoding::WireType::Varint, &mut whole);
    prost::encoding::encode_varint(7, &mut whole);
    assert!(
        matches!(
            State::decode(&whole),
            Err(crate::state::Unreadable::Wire {
                field: "accounts",
                ..
            })
        ),
        "field 24 as a varint"
    );
}
