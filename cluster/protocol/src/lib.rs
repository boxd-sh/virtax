//! The cluster's protocol types, generated from `cluster/proto`, apart from the crate that keeps and agrees the state.

tonic::include_proto!("virtax.cluster");

pub const METHODS: &[(&str, &[&str])] = include!(concat!(env!("OUT_DIR"), "/methods.rs"));

include!(concat!(env!("OUT_DIR"), "/state_fields.rs"));
