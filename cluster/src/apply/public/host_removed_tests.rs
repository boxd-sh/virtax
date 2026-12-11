use super::super::{Outcome, apply_to};
use super::*;
use crate::state::State;
use proto::change::Change;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn host(id: &str, hostname: &str, machine: &str) -> proto::Host {
    proto::Host {
        id: String::from(id),
        hostname: String::from(hostname),
        to: Some(proto::HostTarget {
            machine: String::from(machine),
            port: 8080,
        }),
        certificate: Some(format!("c-{id}")),
        resolves: true,
        ready: true,
        ..Default::default()
    }
}

#[test]
fn a_host_whose_machine_is_removed_points_at_nothing_and_keeps_its_name_and_certificate() {
    let mut state = State::default();
    for machine in ["m-1", "m-2"] {
        state.machines.push(proto::Placed {
            id: String::from(machine),
            ..Default::default()
        });
    }
    state.hosts.push(host("h-1", "app.example.com", "m-1"));
    state.hosts.push(host("h-2", "api.example.com", "m-2"));
    settle_hosts(&mut state);
    let ready = state.hosts[0].ready;
    let removed = apply(
        &mut state,
        proto::Change {
            change: Some(Change::RemoveMachine(proto::RemoveMachine {
                machine: String::from("m-1"),
            })),
        },
    );
    assert!(matches!(removed, Outcome::Done(_)), "{removed:?}");
    let pointed = &state.hosts[0];
    assert_eq!(pointed.to, None, "it points at nothing from then on");
    assert_eq!(pointed.hostname, "app.example.com");
    assert_eq!(pointed.certificate.as_deref(), Some("c-h-1"));
    assert_eq!(
        pointed.ready, ready,
        "ready still means its name and its certificate, as before"
    );
    assert_eq!(
        state.hosts[1].to.as_ref().map(|to| to.machine.as_str()),
        Some("m-2"),
        "a host of another machine is left as it is"
    );
}
