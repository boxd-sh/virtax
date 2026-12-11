use super::super::{Outcome, apply_to};
use super::*;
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
    State::from(proto::State {
        machines: vec![proto::Placed {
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
        ranges: vec![proto::Range {
            name: String::from("web"),
            r#use: proto::RangeUse::Hosts as i32,
            blocks: vec![String::from("198.51.100.10")],
            held: vec![proto::range::Held {
                address: String::from("198.51.100.10"),
                by: String::from("ingress-0"),
            }],
            only: Vec::new(),
        }],
        ..Default::default()
    })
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
            domain: String::from("staging.virtax.dev"),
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
        .zones
        .iter()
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

#[test]
fn own_names_set_before_their_zone_get_their_records_when_it_is_made() {
    let mut state = cluster();
    own_names(
        &mut state,
        "api.staging.virtax.dev",
        "app.staging.virtax.dev",
    );
    assert!(records(&state, "api.staging.virtax.dev").is_empty());
    zone(&mut state);
    pointed(&state, "api.staging.virtax.dev");
    pointed(&state, "app.staging.virtax.dev");
    delegated(&mut state);
    own_names(
        &mut state,
        "api.staging.virtax.dev",
        "app.staging.virtax.dev",
    );
    pointed(&state, "api.staging.virtax.dev");
    pointed(&state, "app.staging.virtax.dev");
}

#[test]
fn a_host_made_before_its_zone_is_taken_into_it_when_it_is_made() {
    let mut state = cluster();
    host(&mut state, "h-1", "www.staging.virtax.dev");
    assert!(matches!(state.hosts[0].dns, Some(Dns::Owner(_))));
    zone(&mut state);
    assert_eq!(
        state.hosts[0].dns,
        Some(Dns::Cluster(proto::host::ByCluster {
            zone: String::from("z-1")
        }))
    );
    pointed(&state, "www.staging.virtax.dev");
    assert!(!state.hosts[0].resolves, "the zone is not handed over yet");
    delegated(&mut state);
    pointed(&state, "www.staging.virtax.dev");
    assert!(state.hosts[0].resolves);
}

#[test]
fn names_outside_a_zone_made_later_are_left_as_they_were() {
    let mut state = cluster();
    own_names(&mut state, "api.other.dev", "app.staging.virtax.dev");
    host(&mut state, "h-1", "www.other.dev");
    let before = state.hosts[0].dns.clone();
    zone(&mut state);
    delegated(&mut state);
    assert!(records(&state, "api.other.dev").is_empty());
    assert!(records(&state, "www.other.dev").is_empty());
    assert_eq!(state.hosts[0].dns, before);
    pointed(&state, "app.staging.virtax.dev");
    assert_eq!(state.zones[0].records.len(), 1);
}
