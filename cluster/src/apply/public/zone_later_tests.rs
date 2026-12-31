use super::super::{Outcome, apply_to};
use super::*;
use crate::apply::held;
use crate::state::State;
use proto::change::Change;
use proto::own_name::Program;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn run(state: &mut State, change: Change) {
    let outcome = apply(
        state,
        proto::Change {
            change: Some(change),
        },
    );
    if let Outcome::Refused(refusal) = outcome {
        panic!("refused: {refusal:?}");
    }
}

fn cluster() -> State {
    let mut state = held::with(
        proto::State {
            ..Default::default()
        },
        vec![proto::Placed {
            id: String::from("m-1"),
            shape: Some(model::Shape {
                kind: model::Kind::Oci as i32,
                devices: vec![model::Device {
                    kind: Some(model::device::Kind::Net(model::NetDevice {
                        name: String::from("eth0"),
                        ..Default::default()
                    })),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }],
    );
    let Ok(_) = state.put::<crate::state::Ranges>(proto::Range {
        name: String::from("web"),
        r#use: proto::RangeUse::Hosts as i32,
        blocks: vec![String::from("198.51.100.10")],
        held: vec![proto::range::Held {
            address: String::from("198.51.100.10"),
            by: String::from("ingress-0"),
        }],
        only: Vec::new(),
    });
    state
}

fn own(program: Program, hostname: &str, certificate: &str) -> proto::set_own_names::Named {
    let mut name = proto::OwnName {
        program: 0,
        hostname: String::from(hostname),
        certificate: String::from(certificate),
        from: Vec::new(),
    };
    name.set_program(program);
    proto::set_own_names::Named {
        name: Some(name),
        issuer: Some(proto::IssuerChosen {
            name: String::from("le"),
            proof: proto::Proof::Http01 as i32,
        }),
    }
}

fn own_names(state: &mut State, api: &str, console: &str) {
    run(
        state,
        Change::SetOwnNames(proto::SetOwnNames {
            names: vec![
                own(Program::Api, api, "c-api"),
                own(Program::Console, console, "c-app"),
            ],
            made: None,
        }),
    );
}

fn host(state: &mut State, id: &str, hostname: &str) {
    run(
        state,
        Change::CreateHost(proto::CreateHost {
            id: String::from(id),
            hostname: String::from(hostname),
            to: Some(proto::HostTarget {
                machine: String::from("m-1"),
                port: 80,
            }),
            mode: proto::Mode::Pass as i32,
            ..Default::default()
        }),
    );
}

fn zone(state: &mut State) {
    run(
        state,
        Change::CreateZone(proto::CreateZone {
            id: String::from("z-1"),
            domain: String::from("cluster.example.com"),
            ..Default::default()
        }),
    );
}

fn delegated(state: &mut State) {
    run(
        state,
        Change::ZoneDelegated(proto::ZoneDelegated {
            zone: String::from("z-1"),
            delegated: true,
        }),
    );
}

fn records<'a>(state: &'a State, name: &str) -> Vec<&'a proto::DnsRecord> {
    state
        .table::<crate::state::Zones>()
        .in_order()
        .flat_map(|zone| &zone.records)
        .filter(|record| record.name == name)
        .collect()
}

fn pointed(state: &State, name: &str) {
    let records = records(state, name);
    assert_eq!(records.len(), 1, "one record for {name}: {records:?}");
    assert_eq!(records[0].kind(), proto::RecordKind::A);
    assert_eq!(records[0].by(), By::Cluster);
    assert_eq!(records[0].values, ["198.51.100.10"]);
}

fn first_host(state: &State) -> &proto::Host {
    state
        .table::<crate::state::Hosts>()
        .in_order()
        .next()
        .expect("a host")
}

fn first_zone(state: &State) -> &proto::Zone {
    state
        .table::<crate::state::Zones>()
        .in_order()
        .next()
        .expect("a zone")
}

#[test]
fn own_names_set_before_their_zone_get_their_records_when_it_is_made() {
    let mut state = cluster();
    own_names(
        &mut state,
        "api.cluster.example.com",
        "app.cluster.example.com",
    );
    assert!(records(&state, "api.cluster.example.com").is_empty());
    zone(&mut state);
    pointed(&state, "api.cluster.example.com");
    pointed(&state, "app.cluster.example.com");
    delegated(&mut state);
    own_names(
        &mut state,
        "api.cluster.example.com",
        "app.cluster.example.com",
    );
    pointed(&state, "api.cluster.example.com");
    pointed(&state, "app.cluster.example.com");
}

#[test]
fn a_host_made_before_its_zone_is_taken_into_it_when_it_is_made() {
    let mut state = cluster();
    host(&mut state, "h-1", "www.cluster.example.com");
    assert!(matches!(first_host(&state).dns, Some(Dns::Owner(_))));
    zone(&mut state);
    assert_eq!(
        first_host(&state).dns,
        Some(Dns::Cluster(proto::host::ByCluster {
            zone: String::from("z-1")
        }))
    );
    pointed(&state, "www.cluster.example.com");
    assert!(
        !first_host(&state).resolves,
        "the zone is not handed over yet"
    );
    delegated(&mut state);
    pointed(&state, "www.cluster.example.com");
    assert!(first_host(&state).resolves);
}

#[test]
fn names_outside_a_zone_made_later_are_left_as_they_were() {
    let mut state = cluster();
    own_names(&mut state, "api.other.dev", "app.cluster.example.com");
    host(&mut state, "h-1", "www.other.dev");
    let before = first_host(&state).dns.clone();
    zone(&mut state);
    delegated(&mut state);
    assert!(records(&state, "api.other.dev").is_empty());
    assert!(records(&state, "www.other.dev").is_empty());
    assert_eq!(first_host(&state).dns, before);
    pointed(&state, "app.cluster.example.com");
    assert_eq!(first_zone(&state).records.len(), 1);
}

#[test]
fn two_own_names_are_refused_one_new_certificate_between_them() {
    let mut state = cluster();
    let before = state.clone();
    let outcome = apply(
        &mut state,
        proto::Change {
            change: Some(Change::SetOwnNames(proto::SetOwnNames {
                names: vec![
                    own(Program::Api, "api.example.com", "c-1"),
                    own(Program::Console, "app.example.com", "c-1"),
                ],
                made: None,
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Refused(_)));
    assert!(state == before, "a refused change changes nothing");
}
