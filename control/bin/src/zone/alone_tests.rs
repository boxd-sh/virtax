use tonic::Code;
use virtax_cluster::proto::{DnsRecord, Zone, dns_record::By};
use virtax_cluster::state::State;
use virtax_control_api::zone::SetRequest;

use super::*;

fn record(name: &str, kind: RecordKind, by: By) -> DnsRecord {
    DnsRecord {
        name: name.to_owned(),
        kind: kind as i32,
        values: vec!["198.51.100.1".to_owned()],
        ttl: 60,
        by: by as i32,
    }
}

fn state() -> State {
    let mut state = State::from(virtax_cluster::proto::State::default());
    let Ok(_) = state.put::<virtax_cluster::state::Zones>(Zone {
        id: "z-1".to_owned(),
        domain: "example.com".to_owned(),
        records: vec![
            record("app.example.com", RecordKind::A, By::Cluster),
            record("*.app.example.com", RecordKind::A, By::Cluster),
            record(
                "_acme-challenge.x.example.com",
                RecordKind::Txt,
                By::Cluster,
            ),
            record("mine.example.com", RecordKind::A, By::Caller),
            record("alias.example.com", RecordKind::Cname, By::Caller),
        ],
        ..Default::default()
    });
    state
}

fn set(name: &str, kind: RecordKind) -> SetRequest {
    SetRequest {
        zone: "z-1".to_owned(),
        name: name.to_owned(),
        kind: kind as i32,
        values: vec!["target.example".to_owned()],
        ttl: 60,
    }
}

/// A caller's alias is refused, before anything is proposed, on a name the
/// cluster made a record of (a host's, a wildcard host's, a proof's) and at
/// the zone's own name, both as the
/// cluster's (MadeByCluster); elsewhere, and any other kind, is left to
/// the cluster to apply.
#[test]
fn a_callers_alias_never_hides_what_the_cluster_answers() {
    let state = state();
    for name in [
        "app.example.com",
        "App.Example.Com.",
        "example.com",
        "EXAMPLE.com.",
        "*.app.example.com",
        "_acme-challenge.x.example.com",
    ] {
        let refused = alone(&state, &set(name, RecordKind::Cname)).expect_err(name);
        assert_eq!(
            refused.code(),
            Code::FailedPrecondition,
            "{name}: {refused:?}"
        );
        let made = crate::failure::detail_of::<MadeByCluster>(&refused).expect(name);
        assert_eq!(made.kind, RecordKind::Cname as i32, "{name}");
        assert_eq!(made.name, virtax_cluster::apply::dns_name(name), "{name}");
    }
    for (name, kind) in [
        ("www.example.com", RecordKind::Cname),
        ("*.example.com", RecordKind::Cname),
        ("mine.example.com", RecordKind::Txt),
        ("app.example.com", RecordKind::Txt),
    ] {
        assert!(alone(&state, &set(name, kind)).is_ok(), "{name} {kind:?}");
    }
}

/// An alias is the only record of its name: one set where the caller has a
/// record of another kind, and a record of another kind set where the
/// caller has an alias, are refused (AliasAlone, a Conflict) before anything
/// is proposed, however the name is spelt; an alias set again on its own
/// name, and a record beside one the cluster made, are left to the cluster.
#[test]
fn an_alias_is_alone_on_its_name() {
    let state = state();
    for (name, kind) in [
        ("mine.example.com", RecordKind::Cname),
        ("Mine.Example.Com.", RecordKind::Cname),
        ("alias.example.com", RecordKind::A),
        ("alias.example.com.", RecordKind::Txt),
    ] {
        let refused = alone(&state, &set(name, kind)).expect_err(name);
        assert_eq!(
            refused.code(),
            Code::FailedPrecondition,
            "{name}: {refused:?}"
        );
        let said = crate::failure::detail_of::<AliasAlone>(&refused).expect(name);
        assert_eq!(said.name, virtax_cluster::apply::dns_name(name), "{name}");
    }
    for (name, kind) in [
        ("alias.example.com", RecordKind::Cname),
        ("mine.example.com", RecordKind::Txt),
        ("other.example.com", RecordKind::A),
    ] {
        assert!(alone(&state, &set(name, kind)).is_ok(), "{name} {kind:?}");
    }
}
