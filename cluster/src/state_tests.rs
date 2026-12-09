#![allow(deprecated, reason = "tests build and read agreed states whole")]

use prost::Message;

use super::*;

use crate::test_logs::generated;

/// A state with every one of its fields set, each to one default element or
/// a value that is not the default, and `places` places.
fn every_field(places: u64) -> proto::State {
    let mut state = proto::State {
        members: vec![one()],
        machines: vec![one()],
        networks: vec![one()],
        disks: vec![one()],
        points: vec![one()],
        ranges: vec![one()],
        ports: vec![one()],
        gateways: vec![one()],
        hosts: vec![one()],
        zones: vec![one()],
        certificates: vec![one()],
        own_names: vec![one()],
        stores: vec![one()],
        keys: vec![one()],
        challenges: vec![one()],
        accounts: vec![one()],
        volumes: vec![one()],
        segments: Vec::new(),
        layers: vec![one()],
        taken: vec![one()],
        regions: vec![one()],
        sessions: vec![one()],
        attempts: vec![one()],
        pairings: vec![one()],
        making: vec![one()],
        images: vec![one()],
        image_names: 7,
        listeners: vec![one()],
        control_builds: [(String::from("ctl-0"), String::from("b"))].into(),
        reported: vec![one()],
        carried: [(String::from("m"), String::from("p"))].into(),
        point_on: [(String::from("p"), String::from("w"))].into(),
        credentials: vec![one()],
        pools: [(String::from("w"), one())].into(),
        pool_sizes: [(String::from("pool"), 1 << 40)].into(),
        called_off: [(String::from("m"), one())].into(),
        asked_on: [(String::from("m"), one())].into(),
        rules: 4,
        control_applies: [(String::from("ctl-0"), one())].into(),
    };
    state.segments = (0..places)
        .map(|at| proto::Segment {
            on: String::from("pool"),
            at: at << 26,
            r#use: Some(proto::segment::Use::Free(proto::segment::Free {})),
        })
        .collect();
    state
}

fn one<T: Default>() -> T {
    T::default()
}

/// The field numbers a state encodes, in the order it encodes them.
fn fields_in_order(mut bytes: &[u8]) -> Vec<u32> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let (tag, wire) = prost::encoding::decode_key(&mut bytes).expect("a key");
        if fields.last() != Some(&tag) {
            fields.push(tag);
        }
        prost::encoding::skip_field(wire, tag, &mut bytes, Default::default()).expect("a field");
    }
    fields
}

fn same_as_prost(state: &State, case: &str) {
    let whole = state.to_proto().encode_to_vec();
    let encoded = state.encoded();
    assert!(
        encoded == whole,
        "{case}: encoded as a proto::State with its places encodes"
    );
    assert_eq!(encoded.len(), state.encoded_size(), "{case}: its size");
    assert!(
        State::decode(&encoded).expect("it decodes") == *state,
        "{case}: it decodes to the same state"
    );
}

#[test]
fn a_state_with_every_field_set_encodes_as_its_proto_with_or_without_places() {
    for places in [0, 1, 3] {
        same_as_prost(
            &State::from(every_field(places)),
            &format!("{places} places"),
        );
    }
}

#[test]
fn the_fields_before_the_places_are_those_prost_encodes_before_them() {
    let fields = fields_in_order(&every_field(2).encode_to_vec());
    let at = fields
        .iter()
        .position(|field| *field == SEGMENTS)
        .expect("the places are encoded");
    assert_eq!(&fields[..at], BEFORE_SEGMENTS);
}

#[test]
fn states_along_generated_logs_encode_as_their_protos() {
    for seed in [1, 2, 3] {
        let mut state = State::from(proto::State {
            rules: 4,
            ..Default::default()
        });
        for (at, change) in generated::generated(seed, 400).into_iter().enumerate() {
            crate::apply::apply_to(&mut state, change);
            if at % 50 == 0 {
                same_as_prost(&state, &format!("seed {seed}, change {at}"));
            }
        }
        assert!(
            state.segments().len() > 10,
            "seed {seed}: places were listed"
        );
    }
}
