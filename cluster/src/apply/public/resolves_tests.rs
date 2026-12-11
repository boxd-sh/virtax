use super::super::{Outcome, apply_to};
use super::*;
use crate::state::State;
use proto::change::Change;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn run(state: &mut State, change: Change) -> proto::Host {
    let outcome = apply(
        state,
        proto::Change {
            change: Some(change),
        },
    );
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap_or_default(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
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
        ..Default::default()
    })
}

fn host(id: &str, hostname: &str) -> Change {
    Change::CreateHost(proto::CreateHost {
        id: String::from(id),
        hostname: String::from(hostname),
        to: Some(proto::HostTarget {
            machine: String::from("m-1"),
            port: 80,
        }),
        mode: proto::Mode::Pass as i32,
        ..Default::default()
    })
}

fn delegated(zone: &str, delegated: bool) -> Change {
    Change::ZoneDelegated(proto::ZoneDelegated {
        zone: String::from(zone),
        delegated,
    })
}

#[test]
fn a_host_in_a_zone_handed_to_the_cluster_resolves_the_moment_it_is_made() {
    let mut state = cluster();
    run(
        &mut state,
        Change::CreateZone(proto::CreateZone {
            id: String::from("z-1"),
            domain: String::from("staging.example.com"),
            ..Default::default()
        }),
    );
    let early = run(&mut state, host("h-1", "early.staging.example.com"));
    assert!(!early.resolves, "the zone is not handed over yet");
    run(&mut state, delegated("z-1", true));
    assert!(
        state.hosts[0].resolves,
        "it resolves the moment the zone is handed over"
    );
    let made = run(&mut state, host("h-2", "late.staging.example.com"));
    assert!(made.resolves, "and a host made after resolves at once");
    run(&mut state, delegated("z-1", false));
    assert!(state.hosts.iter().all(|host| !host.resolves));
}
