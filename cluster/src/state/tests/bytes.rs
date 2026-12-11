use prost::Message;

use super::{Accounts, State, account, around, issuers, prost_whole, written};
use crate::proto;

/// `whole` with `places` as its pool's places, as prost writes the agreed
/// state with every field, through the protocol's own descriptors.
fn with_places(whole: Vec<u8>, places: &[proto::Segment]) -> Vec<u8> {
    use prost_reflect::{DescriptorPool, DynamicMessage, Value};
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = protox::compile(
        ["virtax/cluster/cluster.proto"],
        [here.join("proto"), here.join("../machine/proto")],
    )
    .expect("the protocol compiles");
    let pool = DescriptorPool::from_file_descriptor_set(files).expect("its descriptors");
    let state = pool
        .get_message_by_name("virtax.cluster.State")
        .expect("the state");
    let segment = pool
        .get_message_by_name("virtax.cluster.Segment")
        .expect("a place");
    let mut message = DynamicMessage::decode(state.clone(), whole.as_slice()).expect("read");
    let field = state
        .get_field_by_name("segments")
        .expect("the places' field");
    message.set_field(
        &field,
        Value::List(
            places
                .iter()
                .map(|row| {
                    Value::Message(
                        DynamicMessage::decode(segment.clone(), row.encode_to_vec().as_slice())
                            .expect("read"),
                    )
                })
                .collect(),
        ),
    );
    message.encode_to_vec()
}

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
fn with_every_field_filled_each_is_written_once_in_number_order() {
    fn one<T: Default>() -> Vec<T> {
        vec![T::default()]
    }
    let mut rest = proto::State {
        members: one(),
        machines: one(),
        networks: one(),
        disks: one(),
        points: one(),
        ranges: one(),
        ports: one(),
        gateways: one(),
        hosts: one(),
        zones: one(),
        certificates: one(),
        own_names: one(),
        stores: one(),
        keys: one(),
        challenges: one(),
        volumes: one(),
        layers: one(),
        taken: one(),
        regions: one(),
        sessions: one(),
        attempts: one(),
        pairings: one(),
        making: one(),
        images: one(),
        image_names: 3,
        listeners: one(),
        reported: one(),
        credentials: one(),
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
    let reference = with_places(prost_whole(&rest, &accounts), &one());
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
        "prost's own type reads the rest and skips the accounts and the places"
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
