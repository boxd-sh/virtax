//! Hosts, zones, certificates, stores, keys and credentials held as tables,
//! through the changes that write them: after every change each index
//! agrees with a scan, what the change touched turns a copy of the rows
//! before into the rows after, and a copy taken before is left as it was.
//! No assertion here prints a row: stores, certificates and credentials
//! hold sealed values.

use std::collections::{BTreeMap, HashMap};

use crate::apply::Outcome;
use crate::proto;
use crate::proto::change::Change;
use crate::proto::host_certificate::Choice;
use crate::state::table::{Has, Index};
use crate::state::{
    CertificateByAlone, Certificates, Credentials, Held, HostByHostname, HostByMachine, Hosts,
    KeyByHash, KeyByOf, Keys, Kind, Region, Regions, Rows, State, Stores, Table, Touched,
    Unreadable, Untaken, Zones,
};
use virtax_machine::proto as model;

fn scanned<K: Kind, I: Index<K>>(table: &Table<K>) -> Vec<(I::Value, Vec<K::Key>)> {
    let mut by: BTreeMap<I::Value, Vec<K::Key>> = BTreeMap::new();
    for row in table.scan(..) {
        for value in I::values(row) {
            by.entry(value).or_default().push(K::key(row));
        }
    }
    for keys in by.values_mut() {
        keys.sort();
        keys.dedup();
    }
    by.into_iter().collect()
}

fn agrees<K: Kind, I: Index<K>>(table: &Table<K>, what: &str)
where
    K::Indexes: Has<K, I>,
{
    assert!(
        table.entries::<I>() == scanned::<K, I>(table),
        "{what}: index {} against a scan",
        I::NAME
    );
}

fn placed<K: Held>(state: &State) -> BTreeMap<u64, K::Row> {
    state
        .table::<K>()
        .placed()
        .map(|(at, row)| (at, row.clone()))
        .collect()
}

/// A copy of `before`'s rows of `K` by place, with what `touched` says of
/// `K` applied to it, is `after`'s rows, and `K` is listed as touched
/// exactly when its rows or places changed.
fn follows<K: Held>(before: &State, after: &State, touched: &Touched, what: &str) {
    if after.table::<K>().stands() == crate::state::Order::Keys {
        return follows_by_key::<K>(before, after, touched, what);
    }
    assert_eq!(
        touched.kinds().any(|kind| kind == K::FIELD),
        placed::<K>(before) != placed::<K>(after),
        "{what}: {} is listed as touched exactly when its rows or places changed",
        K::FIELD
    );
    let mut kept = placed::<K>(before);
    match touched.of::<K>() {
        None => {}
        Some(Rows::Whole) => panic!("{what}: a change never takes {} in whole", K::FIELD),
        Some(Rows::Changed(changed)) => {
            for wrote in changed.values() {
                if let Some(gone) = &wrote.before {
                    kept.remove(&gone.at);
                }
                if let Some(made) = &wrote.after {
                    kept.insert(made.at, made.row.clone());
                }
            }
        }
    }
    assert!(
        kept == placed::<K>(after),
        "{what}: {} followed by what it touched",
        K::FIELD
    );
}

fn rows_by_key<K: Held>(state: &State) -> BTreeMap<K::Key, K::Row> {
    state
        .table::<K>()
        .in_order()
        .map(|row| (K::key(row), row.clone()))
        .collect()
}

/// [`follows`] for a table that stands by key, as every table does from
/// the fifth rules: it has no places, so its rows are followed by key.
fn follows_by_key<K: Held>(before: &State, after: &State, touched: &Touched, what: &str) {
    assert_eq!(
        touched.kinds().any(|kind| kind == K::FIELD),
        rows_by_key::<K>(before) != rows_by_key::<K>(after),
        "{what}: {} is listed as touched exactly when its rows changed",
        K::FIELD
    );
    let mut kept = rows_by_key::<K>(before);
    match touched.of::<K>() {
        None => {}
        Some(Rows::Whole) => panic!("{what}: a change never takes {} in whole", K::FIELD),
        Some(Rows::Changed(changed)) => {
            for (key, wrote) in changed {
                match &wrote.after {
                    Some(made) => {
                        kept.insert(key.clone(), made.row.clone());
                    }
                    None => {
                        kept.remove(key);
                    }
                }
            }
        }
    }
    assert!(
        kept == rows_by_key::<K>(after),
        "{what}: {} followed by what it touched",
        K::FIELD
    );
}

fn hold(before: &State, after: &State, touched: &Touched, what: &str) {
    agrees::<Hosts, HostByHostname>(after.table::<Hosts>(), what);
    agrees::<Hosts, HostByMachine>(after.table::<Hosts>(), what);
    agrees::<Certificates, CertificateByAlone>(after.table::<Certificates>(), what);
    agrees::<Keys, KeyByHash>(after.table::<Keys>(), what);
    agrees::<Keys, KeyByOf>(after.table::<Keys>(), what);
    follows::<Hosts>(before, after, touched, what);
    follows::<Zones>(before, after, touched, what);
    follows::<Certificates>(before, after, touched, what);
    follows::<Stores>(before, after, touched, what);
    follows::<Keys>(before, after, touched, what);
    follows::<Credentials>(before, after, touched, what);
    follows::<Regions>(before, after, touched, what);
}

/// `change` applied as a node applies it, held to [`hold`], with a copy
/// taken before left as it was.
fn applied(state: &mut State, change: Change) -> Outcome {
    let what: String = format!("{change:?}")
        .split('(')
        .next()
        .unwrap_or_default()
        .to_owned();
    let _ = state.take_touched();
    let before = state.clone();
    let kept = before.encode();
    let noted = crate::apply::apply_noting(
        state,
        proto::Change {
            change: Some(change),
        },
    );
    hold(&before, state, &noted.touched, &what);
    assert!(
        before.encode() == kept,
        "{what}: a copy taken before is left as it was"
    );
    noted.outcome
}

fn done(state: &mut State, change: Change) {
    if let Outcome::Refused(refusal) = applied(state, change) {
        panic!("refused: {} ({})", refusal.reason, refusal.detail_type);
    }
}

fn refused(state: &mut State, change: Change) -> String {
    match applied(state, change) {
        Outcome::Refused(refusal) => refusal.detail_type,
        Outcome::Done(answer) => panic!("done: {}", answer.type_name),
    }
}

fn cluster() -> State {
    crate::apply::held::with(
        proto::State::default(),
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
    )
}

fn issuer(proof: proto::Proof) -> proto::IssuerChosen {
    proto::IssuerChosen {
        name: String::from("le"),
        proof: proof as i32,
    }
}

fn issued(id: &str) -> Option<proto::HostCertificate> {
    Some(proto::HostCertificate {
        choice: Some(Choice::Issued(proto::IssuedFor {
            id: String::from(id),
            made: None,
            issuer: Some(issuer(proto::Proof::Dns01)),
        })),
    })
}

fn zone(id: &str, domain: &str) -> Change {
    Change::CreateZone(proto::CreateZone {
        id: String::from(id),
        domain: String::from(domain),
        ..Default::default()
    })
}

fn host(id: &str, hostname: &str, certificate: Option<proto::HostCertificate>) -> Change {
    Change::CreateHost(proto::CreateHost {
        id: String::from(id),
        hostname: String::from(hostname),
        mode: if certificate.is_some() {
            proto::Mode::Http
        } else {
            proto::Mode::Pass
        } as i32,
        to: Some(proto::HostTarget {
            machine: String::from("m-1"),
            port: 80,
        }),
        certificate,
        ..Default::default()
    })
}

fn hold_addresses(address: &str) -> Change {
    Change::HoldAddresses(proto::HoldAddresses {
        node: String::from("ingress-0"),
        held: vec![proto::RangeHeld {
            range: String::from("web"),
            address: String::from(address),
            r#use: proto::RangeUse::Hosts as i32,
            blocks: vec![String::from("198.51.100.0/24")],
            only: Vec::new(),
        }],
        dns: None,
    })
}

fn named(name: &str) -> Option<model::Described> {
    Some(model::Described {
        name: Some(String::from(name)),
        ..Default::default()
    })
}

fn own_names(names: &[(&str, &str)]) -> Change {
    Change::SetOwnNames(proto::SetOwnNames {
        names: names
            .iter()
            .map(|(hostname, certificate)| proto::set_own_names::Named {
                name: Some(proto::OwnName {
                    program: proto::own_name::Program::Api as i32,
                    hostname: String::from(*hostname),
                    certificate: String::from(*certificate),
                    from: Vec::new(),
                }),
                issuer: Some(issuer(proto::Proof::Dns01)),
            })
            .collect(),
        made: None,
    })
}

fn ids<K: Held<Key = String>>(state: &State) -> Vec<String> {
    state.table::<K>().in_order().map(K::key).collect()
}

#[test]
fn hosts_zones_and_certificates_through_every_change_keep_their_indexes_touched_and_copies() {
    let mut state = cluster();
    done(&mut state, zone("z-1", "example.com"));
    done(&mut state, host("h-2", "app.example.com", issued("c-2")));
    done(&mut state, host("h-1", "www.example.com", None));
    done(&mut state, host("h-3", "other.org", None));
    done(&mut state, hold_addresses("198.51.100.7"));
    done(
        &mut state,
        Change::ZoneDelegated(proto::ZoneDelegated {
            zone: String::from("z-1"),
            delegated: true,
        }),
    );
    done(
        &mut state,
        Change::HostResolved(proto::HostResolved {
            host: String::from("h-3"),
            resolves: true,
        }),
    );
    done(
        &mut state,
        Change::CertificateOrdered(proto::CertificateOrdered {
            certificate: String::from("c-2"),
            url: String::from("https://acme.example/order/1"),
            key: vec![7],
            at: 1,
        }),
    );
    done(
        &mut state,
        Change::CertificateIssued(proto::CertificateIssued {
            certificate: String::from("c-2"),
            chain: String::from("chain"),
            key: vec![8],
            expires: None,
        }),
    );
    done(
        &mut state,
        Change::IssueCertificate(proto::IssueCertificate {
            id: String::from("c-9"),
            hostnames: vec![String::from("x.example.com")],
            issuer: Some(issuer(proto::Proof::Dns01)),
            ..Default::default()
        }),
    );
    done(
        &mut state,
        Change::CertificateFailed(proto::CertificateFailed {
            certificate: String::from("c-9"),
            why: String::from("not yet"),
        }),
    );
    done(
        &mut state,
        Change::RenewCertificate(proto::RenewCertificate {
            certificate: String::from("c-2"),
        }),
    );
    assert_eq!(
        ids::<Certificates>(&state),
        ["c-2", "c-9"],
        "a certificate written in place keeps its place"
    );
    done(
        &mut state,
        Change::UpdateCertificate(proto::UpdateCertificate {
            certificate: String::from("c-9"),
            described: named("x"),
        }),
    );
    done(
        &mut state,
        Change::CertifyHost(proto::CertifyHost {
            host: String::from("h-2"),
            certificate: issued("c-5"),
        }),
    );
    assert_eq!(
        ids::<Certificates>(&state),
        ["c-5", "c-9"],
        "c-2 was h-2's alone"
    );
    done(
        &mut state,
        Change::PointHost(proto::PointHost {
            host: String::from("h-1"),
            to: Some(proto::HostTarget {
                machine: String::from("m-1"),
                port: 81,
            }),
        }),
    );
    done(
        &mut state,
        Change::AllowHost(proto::AllowHost {
            host: String::from("h-1"),
            from: Some(model::AddressBlocks {
                blocks: vec![String::from("10.0.0.0/8")],
            }),
        }),
    );
    done(
        &mut state,
        Change::ProxyHost(proto::ProxyHost {
            host: String::from("h-1"),
            on: true,
        }),
    );
    done(
        &mut state,
        Change::UpdateHost(proto::UpdateHost {
            host: String::from("h-1"),
            described: named("www"),
        }),
    );
    assert_eq!(
        ids::<Hosts>(&state),
        ["h-1", "h-2", "h-3"],
        "hosts written in place keep their places"
    );
    done(
        &mut state,
        Change::SetRecord(proto::SetRecord {
            zone: String::from("z-1"),
            name: String::from("txt.example.com"),
            kind: proto::RecordKind::Txt as i32,
            values: vec![String::from("v")],
            ttl: 60,
        }),
    );
    done(
        &mut state,
        Change::UnsetRecord(proto::UnsetRecord {
            zone: String::from("z-1"),
            name: String::from("txt.example.com"),
            kind: proto::RecordKind::Txt as i32,
        }),
    );
    done(
        &mut state,
        Change::UpdateZone(proto::UpdateZone {
            zone: String::from("z-1"),
            described: named("main"),
        }),
    );
    done(
        &mut state,
        Change::Prove(proto::Prove {
            certificate: String::from("c-9"),
            dns: vec![proto::DnsProof {
                name: String::from("_acme-challenge.x.example.com"),
                value: String::from("proof"),
            }],
            http: Vec::new(),
        }),
    );
    done(
        &mut state,
        Change::Proved(proto::Proved {
            certificate: String::from("c-9"),
        }),
    );
    done(&mut state, own_names(&[("api.example.com", "c-api")]));
    done(&mut state, own_names(&[("api2.example.com", "c-api2")]));
    assert_eq!(
        refused(&mut state, host("h-4", "api2.example.com", None)),
        "virtax.cluster.HostNameTaken"
    );
    assert_eq!(
        refused(
            &mut state,
            Change::RemoveZone(proto::RemoveZone {
                zone: String::from("z-1"),
            })
        ),
        "virtax.cluster.ZoneInUse"
    );
    done(
        &mut state,
        Change::RemoveHost(proto::RemoveHost {
            host: String::from("h-2"),
        }),
    );
    assert_eq!(
        ids::<Certificates>(&state),
        ["c-9", "c-api2"],
        "h-2's own certificate went with it, and c-api with its own name"
    );
    done(
        &mut state,
        Change::RemoveCertificate(proto::RemoveCertificate {
            certificate: String::from("c-9"),
        }),
    );
    done(
        &mut state,
        Change::RemoveMachine(proto::RemoveMachine {
            machine: String::from("m-1"),
        }),
    );
    assert!(
        state
            .table::<Hosts>()
            .in_order()
            .all(|host| host.to.is_none()),
        "no host points at the machine removed"
    );
    assert_eq!(ids::<Hosts>(&state), ["h-1", "h-3"]);
    assert_eq!(ids::<Zones>(&state), ["z-1"]);
}

#[test]
fn stores_keys_and_credentials_through_every_change_keep_their_indexes_touched_and_copies() {
    let mut state = State::default();
    let sealed = |names: &[&str]| -> HashMap<String, Vec<u8>> {
        names
            .iter()
            .map(|name| (String::from(*name), vec![1, 2, 3]))
            .collect()
    };
    let secret = |name: &str| model::SecretRef {
        store: String::from("s-1"),
        name: String::from(name),
    };
    done(
        &mut state,
        Change::CreateStore(proto::CreateStore {
            id: String::from("s-1"),
            sealed: sealed(&["a", "b"]),
            ..Default::default()
        }),
    );
    done(
        &mut state,
        Change::CreateStore(proto::CreateStore {
            id: String::from("s-0"),
            sealed: sealed(&["z"]),
            ..Default::default()
        }),
    );
    done(
        &mut state,
        Change::SetSecret(proto::SetSecret {
            secret: Some(secret("c")),
            sealed: vec![4],
            made: None,
            judged: Vec::new(),
        }),
    );
    assert_eq!(
        ids::<Stores>(&state),
        ["s-1", "s-0"],
        "a store written in place keeps its place"
    );
    done(
        &mut state,
        Change::SetAllSecrets(proto::SetAllSecrets {
            store: String::from("s-1"),
            sealed: sealed(&["a", "c"]),
            made: None,
            judged: Vec::new(),
        }),
    );
    done(
        &mut state,
        Change::RemoveSecret(proto::RemoveSecret {
            secret: Some(secret("c")),
        }),
    );
    done(
        &mut state,
        Change::UpdateStore(proto::UpdateStore {
            store: String::from("s-1"),
            described: named("vault"),
        }),
    );
    for (id, of, hash) in [("k-1", "ann", 1u8), ("k-2", "bob", 3), ("k-3", "ann", 2)] {
        done(
            &mut state,
            Change::CreateKey(proto::CreateKey {
                id: String::from(id),
                of: String::from(of),
                hash: vec![hash],
                ..Default::default()
            }),
        );
    }
    done(
        &mut state,
        Change::UpdateKey(proto::UpdateKey {
            key: String::from("k-1"),
            of: String::from("ann"),
            described: named("ci"),
        }),
    );
    assert_eq!(
        refused(
            &mut state,
            Change::RevokeKey(proto::RevokeKey {
                key: String::from("k-2"),
                of: String::from("ann"),
            })
        ),
        "virtax.cluster.NoSuchKey",
        "a key is revoked only by its person"
    );
    done(
        &mut state,
        Change::RevokeKey(proto::RevokeKey {
            key: String::from("k-2"),
            of: String::from("bob"),
        }),
    );
    done(
        &mut state,
        Change::CreateCredential(proto::CreateCredential {
            credential: Some(model::RegistryCredential {
                id: String::from("crd-1"),
                registry: String::from("ghcr.io"),
                username: String::from("u"),
                ..Default::default()
            }),
            sealed: vec![9],
        }),
    );
    done(
        &mut state,
        Change::CreateCredential(proto::CreateCredential {
            credential: Some(model::RegistryCredential {
                id: String::from("crd-2"),
                registry: String::from("ghcr.io"),
                username: String::from("u"),
                secret: Some(secret("a")),
                ..Default::default()
            }),
            sealed: Vec::new(),
        }),
    );
    done(
        &mut state,
        Change::UpdateCredential(proto::UpdateCredential {
            credential: String::from("crd-1"),
            username: Some(String::from("v")),
            ..Default::default()
        }),
    );
    assert_eq!(
        ids::<Credentials>(&state),
        ["crd-1", "crd-2"],
        "a credential written in place keeps its place"
    );
    done(
        &mut state,
        Change::RemoveCredential(proto::RemoveCredential {
            credential: String::from("crd-1"),
        }),
    );
    assert_eq!(
        refused(
            &mut state,
            Change::RemoveStore(proto::RemoveStore {
                store: String::from("s-1"),
            })
        ),
        "virtax.machine.StoreInUse"
    );
    done(
        &mut state,
        Change::RemoveCredential(proto::RemoveCredential {
            credential: String::from("crd-2"),
        }),
    );
    done(
        &mut state,
        Change::RemoveStore(proto::RemoveStore {
            store: String::from("s-1"),
        }),
    );
    assert_eq!(ids::<Stores>(&state), ["s-0"]);
    assert!(state.table::<Credentials>().is_empty());
    assert_eq!(ids::<Keys>(&state), ["k-1", "k-3"]);
}

/// A whole state written out with `rows` as the records of `field` after
/// everything else.
fn whole_with(field: &str, rows: &[Vec<u8>]) -> Vec<u8> {
    let number = proto::STATE_FIELDS
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, number)| *number)
        .expect("a field of the state");
    let mut whole = State::default().encode();
    for row in rows {
        prost::encoding::encode_key(
            number,
            prost::encoding::WireType::LengthDelimited,
            &mut whole,
        );
        prost::encoding::encode_varint(row.len() as u64, &mut whole);
        whole.extend_from_slice(row);
    }
    whole
}

fn untaken(whole: &[u8]) -> Untaken {
    match State::decode(whole) {
        Err(Unreadable::Rows(untaken)) => untaken,
        Err(other) => panic!("not refused for its rows: {other}"),
        Ok(_) => panic!("taken in"),
    }
}

#[test]
fn a_certificate_store_key_or_credential_without_its_key_holds_the_node_in_words() {
    use prost::Message;
    for (field, row) in [
        (
            "certificates",
            proto::KeptCertificate {
                key: vec![1],
                ..Default::default()
            }
            .encode_to_vec(),
        ),
        (
            "stores",
            proto::KeptStore {
                sealed: HashMap::from([(String::from("a"), vec![1])]),
                ..Default::default()
            }
            .encode_to_vec(),
        ),
        (
            "keys",
            proto::KeptKey {
                hash: vec![1],
                ..Default::default()
            }
            .encode_to_vec(),
        ),
        (
            "credentials",
            proto::KeptCredential {
                sealed: vec![1],
                ..Default::default()
            }
            .encode_to_vec(),
        ),
    ] {
        let refusal = untaken(&whole_with(field, &[row]));
        assert!(
            matches!(&refusal, Untaken::NoKey { field: named } if *named == field),
            "{field}: refused as a row without its key"
        );
        assert_eq!(refusal.to_string(), format!("{field}: a row without a key"));
    }
}

#[test]
fn two_certificates_of_one_id_hold_the_node_in_words() {
    use prost::Message;
    let row = |key: u8| {
        proto::KeptCertificate {
            certificate: Some(proto::Certificate {
                id: String::from("c-1"),
                ..Default::default()
            }),
            key: vec![key],
            ..Default::default()
        }
        .encode_to_vec()
    };
    let refusal = untaken(&whole_with("certificates", &[row(1), row(2)]));
    assert!(matches!(
        &refusal,
        Untaken::SameKey { field: "certificates", key } if key == "\"c-1\""
    ));
}

#[test]
fn two_hosts_of_one_hostname_hold_the_node_in_words() {
    use prost::Message;
    let row = |id: &str| {
        proto::Host {
            id: String::from(id),
            hostname: String::from("app.example.com"),
            ..Default::default()
        }
        .encode_to_vec()
    };
    let refusal = untaken(&whole_with("hosts", &[row("h-1"), row("h-2")]));
    assert!(matches!(
        &refusal,
        Untaken::Clash { field: "hosts", index: "HostByHostname", key, holder }
            if key == "\"h-2\"" && holder == "\"h-1\""
    ));
}

#[test]
fn a_host_refused_for_a_hostname_already_there_leaves_everything_as_it_was() {
    let mut state = cluster();
    done(&mut state, zone("z-1", "example.com"));
    done(&mut state, host("h-1", "app.example.com", issued("c-1")));
    let _ = state.take_touched();
    let before = state.clone();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(host("h-2", "app.example.com", issued("c-2"))),
        },
    );
    assert!(matches!(
        &noted.outcome,
        Outcome::Refused(refusal) if refusal.detail_type == "virtax.cluster.HostNameTaken"
    ));
    assert!(noted.touched.is_empty(), "nothing touched");
    assert!(state.table::<Hosts>() == before.table::<Hosts>());
    assert!(state.table::<Zones>() == before.table::<Zones>());
    assert!(state.table::<Certificates>() == before.table::<Certificates>());
    assert!(state.encode() == before.encode(), "the same state");
}

#[test]
fn a_settle_with_nothing_to_change_touches_nothing() {
    let mut state = cluster();
    done(&mut state, zone("z-1", "example.com"));
    done(&mut state, host("h-1", "app.example.com", issued("c-1")));
    done(&mut state, host("h-2", "www.example.com", None));
    done(&mut state, hold_addresses("198.51.100.7"));
    let _ = state.take_touched();
    let before = state.encode();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(Change::CreateNetwork(proto::CreateNetwork {
                id: String::from("n-1"),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(noted.outcome, Outcome::Done(_)));
    assert!(
        noted.touched.of::<Hosts>().is_none()
            && noted.touched.of::<Zones>().is_none()
            && noted.touched.of::<Certificates>().is_none(),
        "the settle that follows a change of no host touches no host, zone or certificate"
    );
    assert_eq!(
        noted.touched.kinds().collect::<Vec<_>>(),
        ["networks", "counted", "networks_taken"],
        "the network made is the one row touched, with its number"
    );
    let after = State::decode(&state.encode()).expect("reads");
    let expected = State::decode(&before).expect("reads");
    assert!(
        after.table::<Hosts>() == expected.table::<Hosts>()
            && after.table::<Zones>() == expected.table::<Zones>()
            && after.table::<Certificates>() == expected.table::<Certificates>(),
        "and leaves them as they were"
    );
}

#[test]
fn a_copy_of_the_tables_reads_and_writes_nothing_and_stays_as_it_was() {
    let mut state = cluster();
    done(&mut state, zone("z-1", "example.com"));
    done(&mut state, host("h-1", "app.example.com", issued("c-1")));
    done(&mut state, hold_addresses("198.51.100.7"));
    let mut copy = None;
    let cost = crate::state::cost_of(|| {
        copy = Some((
            state.table::<Hosts>().clone(),
            state.table::<Zones>().clone(),
            state.table::<Certificates>().clone(),
        ));
    });
    assert_eq!(cost, crate::state::Cost::default());
    done(
        &mut state,
        Change::RemoveHost(proto::RemoveHost {
            host: String::from("h-1"),
        }),
    );
    let (hosts, zones, certificates) = copy.expect("copied");
    assert_eq!(hosts.len(), 1);
    assert_eq!(certificates.len(), 1);
    let records = |zones: &Table<Zones>| {
        zones.get(&String::from("z-1")).is_some_and(|zone| {
            zone.records
                .iter()
                .any(|record| record.name == "app.example.com")
        })
    };
    assert!(records(&zones), "the copy keeps the host's records");
    assert!(!records(state.table::<Zones>()), "the state lost them");
}

/// Zones written in place (a record set, the name servers of every zone)
/// keep their places in the agreed bytes.
#[test]
fn zones_written_in_place_keep_their_places() {
    let mut state = cluster();
    done(&mut state, zone("z-b", "b.org"));
    done(&mut state, zone("z-a", "a.org"));
    done(
        &mut state,
        Change::SetRecord(proto::SetRecord {
            zone: String::from("z-b"),
            name: String::from("www.b.org"),
            kind: proto::RecordKind::Txt as i32,
            values: vec![String::from("v")],
            ttl: 60,
        }),
    );
    done(
        &mut state,
        Change::HoldAddresses(proto::HoldAddresses {
            node: String::from("ingress-0"),
            held: Vec::new(),
            dns: Some(proto::Dns {
                address: String::from("192.0.2.1"),
                name: String::from("ns1.a.org"),
            }),
        }),
    );
    assert_eq!(ids::<Zones>(&state), ["z-a", "z-b"]);
    assert!(
        state
            .table::<Zones>()
            .in_order()
            .all(|zone| zone.name_servers == ["ns1.a.org"])
    );
    done(
        &mut state,
        Change::IssueCertificate(proto::IssueCertificate {
            id: String::from("c-1"),
            hostnames: vec![String::from("www.b.org")],
            issuer: Some(issuer(proto::Proof::Dns01)),
            ..Default::default()
        }),
    );
    done(
        &mut state,
        Change::Prove(proto::Prove {
            certificate: String::from("c-1"),
            dns: vec![proto::DnsProof {
                name: String::from("_acme-challenge.www.b.org"),
                value: String::from("proof"),
            }],
            http: Vec::new(),
        }),
    );
    done(
        &mut state,
        Change::Proved(proto::Proved {
            certificate: String::from("c-1"),
        }),
    );
    assert_eq!(
        ids::<Zones>(&state),
        ["z-a", "z-b"],
        "the one zone whose proof is let go keeps its place"
    );
}

/// Of two zones one inside the other, which builds before the refusal of
/// such zones may have kept, a name is in the first in the agreed bytes,
/// whatever their ids.
#[test]
fn a_name_is_in_the_first_zone_in_the_agreed_bytes_that_holds_it() {
    let mut state = cluster();
    for (id, domain) in [("z-2", "example.com"), ("z-1", "a.example.com")] {
        let Ok(_) = state.put::<Zones>(proto::Zone {
            id: String::from(id),
            domain: String::from(domain),
            ..Default::default()
        });
    }
    done(&mut state, host("h-1", "h.a.example.com", None));
    assert_eq!(
        state
            .table::<Hosts>()
            .get(&String::from("h-1"))
            .and_then(|host| host.dns.clone()),
        Some(proto::host::Dns::Cluster(proto::host::ByCluster {
            zone: String::from("z-1")
        }))
    );
}

/// A host certified again with the very certificate it was issued alone
/// keeps it: only its other alone certificates go.
#[test]
fn a_host_certified_again_with_its_own_certificate_keeps_it() {
    let mut state = cluster();
    done(&mut state, zone("z-1", "example.com"));
    done(&mut state, host("h-b", "www.example.com", issued("c-b")));
    done(
        &mut state,
        Change::CertifyHost(proto::CertifyHost {
            host: String::from("h-b"),
            certificate: Some(proto::HostCertificate {
                choice: Some(Choice::Certificate(String::from("c-b"))),
            }),
        }),
    );
    assert_eq!(
        ids::<Certificates>(&state),
        ["c-b"],
        "its certificate stays"
    );
    assert_eq!(
        state
            .table::<Hosts>()
            .get(&String::from("h-b"))
            .and_then(|host| host.certificate.clone()),
        Some(String::from("c-b"))
    );
}

/// `change` is done, and its answer is the row of `key` in `K` as the
/// change left it, `shown` of it, which the row before was not.
fn answers_as_written<K: Held<Key = String>>(
    state: &mut State,
    change: Change,
    key: &str,
    shown: impl Fn(&K::Row) -> Vec<u8>,
    what: &str,
) {
    let key = String::from(key);
    let before = state.table::<K>().get(&key).map(&shown);
    let Outcome::Done(answer) = applied(state, change) else {
        panic!("{what}: refused");
    };
    let after = state.table::<K>().get(&key).map(&shown);
    assert!(
        after.as_deref() == Some(answer.bytes.as_slice()),
        "{what}: the answer is the row as the change left it"
    );
    assert!(
        before != after,
        "{what}: the change writes what the answer shows"
    );
}

#[test]
fn a_record_set_or_unset_answers_the_zone_as_written() {
    let mut state = cluster();
    done(&mut state, zone("z-b", "b.example"));
    done(&mut state, zone("z-a", "a.example"));
    let zone_shown = |zone: &proto::Zone| prost::Message::encode_to_vec(zone);
    let set = |values: &[&str]| {
        Change::SetRecord(proto::SetRecord {
            zone: String::from("z-a"),
            name: String::from("www.a.example"),
            kind: proto::RecordKind::A as i32,
            values: values.iter().map(|value| String::from(*value)).collect(),
            ttl: 60,
        })
    };
    answers_as_written::<Zones>(
        &mut state,
        set(&["198.51.100.7"]),
        "z-a",
        zone_shown,
        "a record set",
    );
    answers_as_written::<Zones>(
        &mut state,
        set(&["198.51.100.8"]),
        "z-a",
        zone_shown,
        "a record set again",
    );
    answers_as_written::<Zones>(
        &mut state,
        Change::UnsetRecord(proto::UnsetRecord {
            zone: String::from("z-a"),
            name: String::from("www.a.example"),
            kind: proto::RecordKind::A as i32,
        }),
        "z-a",
        zone_shown,
        "a record unset",
    );
}

#[test]
fn a_store_written_in_place_answers_the_store_as_written() {
    let mut state = State::default();
    let sealed = |names: &[&str]| -> HashMap<String, Vec<u8>> {
        names
            .iter()
            .map(|name| (String::from(*name), vec![1, 2, 3]))
            .collect()
    };
    let secret = |name: &str| model::SecretRef {
        store: String::from("s-1"),
        name: String::from(name),
    };
    let store_shown = |kept: &proto::KeptStore| {
        prost::Message::encode_to_vec(kept.store.as_ref().expect("a store"))
    };
    for id in ["s-1", "s-0"] {
        done(
            &mut state,
            Change::CreateStore(proto::CreateStore {
                id: String::from(id),
                sealed: sealed(&["a", "b"]),
                ..Default::default()
            }),
        );
    }
    answers_as_written::<Stores>(
        &mut state,
        Change::UpdateStore(proto::UpdateStore {
            store: String::from("s-1"),
            described: named("vault"),
        }),
        "s-1",
        store_shown,
        "a store updated",
    );
    answers_as_written::<Stores>(
        &mut state,
        Change::SetSecret(proto::SetSecret {
            secret: Some(secret("c")),
            sealed: vec![4],
            made: None,
            judged: Vec::new(),
        }),
        "s-1",
        store_shown,
        "a secret set",
    );
    answers_as_written::<Stores>(
        &mut state,
        Change::SetAllSecrets(proto::SetAllSecrets {
            store: String::from("s-1"),
            sealed: sealed(&["a", "d"]),
            made: None,
            judged: Vec::new(),
        }),
        "s-1",
        store_shown,
        "every secret set",
    );
    answers_as_written::<Stores>(
        &mut state,
        Change::RemoveSecret(proto::RemoveSecret {
            secret: Some(secret("d")),
        }),
        "s-1",
        store_shown,
        "a secret removed",
    );
}

struct Rolls(u64);

impl Rolls {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

fn machine_region(machine: &str, at: u64, layers: &[&str]) -> proto::MachineRegion {
    proto::MachineRegion {
        machine: String::from(machine),
        at,
        size: 4096,
        layers: layers.iter().map(|layer| String::from(*layer)).collect(),
    }
}

fn regions_in_order(state: &State) -> Vec<(String, u64, u64)> {
    state
        .table::<Regions>()
        .in_order()
        .map(|row| (row.region.machine.clone(), row.region.at, row.ordinal))
        .collect()
}

fn machines(ids: &[&str]) -> State {
    crate::apply::held::with(
        proto::State::default(),
        ids.iter().map(|id| proto::Placed {
            id: String::from(*id),
            ..Default::default()
        }),
    )
}

fn report_regions(machine: &str, ats: &[u64]) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(proto::reported::Reported::Regions(proto::Regions {
            machine: String::from(machine),
            are: ats
                .iter()
                .map(|at| proto::MemoryRegion {
                    at: *at,
                    size: 4096,
                    layers: vec![format!("{machine}.{at}")],
                })
                .collect(),
            ..Default::default()
        })),
        by: String::from("w1"),
        incarnation: 1,
        sequence: SEQUENCE.with(|sequence| {
            sequence.set(sequence.get() + 1);
            sequence.get()
        }),
        ..Default::default()
    })
}

thread_local! {
    /// The sequence of the reports a test's worker makes, each after the last.
    static SEQUENCE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[test]
fn regions_feed_the_memory_layers_they_name() {
    super::derived::fed_is_built_again::<Regions>(
        1_000,
        |dice| Region {
            ordinal: dice.roll(3),
            region: proto::MachineRegion {
                machine: format!("m{}", dice.roll(3)),
                layers: (0..dice.roll(3))
                    .map(|_| format!("mem{}", dice.roll(4)))
                    .collect(),
                ..Default::default()
            },
        },
        |state| {
            let mut wanted = crate::state::Derived::default();
            for row in state.table::<Regions>().in_order() {
                for layer in &row.region.layers {
                    wanted
                        .layers
                        .add(crate::state::LayerRef::Memory(layer.clone()));
                }
            }
            wanted
        },
    );
}

/// After every write of a random run of reports and forgettings, and after
/// taking the state in again, a machine's rows in key order are its rows in
/// blob order, and its ordinals run from 0 with no gap.
#[test]
fn a_machine_s_regions_by_key_are_its_regions_by_place_after_every_write() {
    let ids = ["m0", "m1", "m2"];
    let mut state = machines(&ids);
    let mut dice = Rolls(0x9e37_79b9_7f4a_7c15);
    for step in 0..2_000u32 {
        let machine = ids[usize::try_from(dice.roll(3)).expect("small")];
        match dice.roll(5) {
            0 => crate::apply::forget_regions(&mut state, machine),
            1 => state = State::decode(&state.encode()).expect("taken in"),
            _ => {
                let ats: Vec<u64> = (0..dice.roll(4)).map(|_| dice.roll(3)).collect();
                done(&mut state, report_regions(machine, &ats));
            }
        }
        for id in ids {
            let by_key: Vec<&proto::MachineRegion> =
                state.table::<Regions>().of_machine(id).collect();
            let by_place: Vec<&proto::MachineRegion> = state
                .table::<Regions>()
                .in_order()
                .map(|row| &row.region)
                .filter(|region| region.machine == id)
                .collect();
            assert!(
                by_key == by_place,
                "step {step}: {id}'s rows by key and by place"
            );
            let ordinals: Vec<u64> = state
                .table::<Regions>()
                .scan((id.to_owned(), 0)..=(id.to_owned(), u64::MAX))
                .map(|row| row.ordinal)
                .collect();
            assert!(
                ordinals.iter().copied().eq(0..ordinals.len() as u64),
                "step {step}: {id}'s ordinals run from 0 with no gap"
            );
        }
    }
}

/// Forgetting a machine's regions takes every row under its keys, a gap in
/// its ordinals or not, and leaves every other machine's rows where they are.
#[test]
fn forgetting_a_machine_s_regions_takes_every_row_of_it_a_gap_or_not() {
    let mut state = machines(&["m1", "m2"]);
    for (ordinal, region) in [
        (0, machine_region("m2", 5, &["b"])),
        (0, machine_region("m1", 1, &["a"])),
        (1, machine_region("m1", 2, &["a"])),
        (1, machine_region("m2", 6, &["b"])),
        (3, machine_region("m1", 4, &["a"])),
    ] {
        let Ok(_) = state.put::<Regions>(Region { ordinal, region });
    }
    crate::apply::forget_regions(&mut state, "m1");
    assert_eq!(state.table::<Regions>().of_machine("m1").count(), 0);
    assert_eq!(
        regions_in_order(&state),
        [(String::from("m2"), 5, 0), (String::from("m2"), 6, 1)]
    );
}

/// A report of a machine's regions as they stand, its rows the last of all,
/// writes no row: regions are not touched and every row keeps its place. The
/// same report when another machine's rows stand after them is written, and
/// puts them last.
#[test]
fn a_report_of_the_regions_as_they_stand_writes_none() {
    let mut state = machines(&["m1", "m2"]);
    done(&mut state, report_regions("m2", &[1]));
    done(&mut state, report_regions("m1", &[7, 8]));
    let before = state.clone();
    let _ = state.take_touched();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(report_regions("m1", &[7, 8])),
        },
    );
    assert!(matches!(noted.outcome, Outcome::Done(_)));
    assert!(
        !noted.touched.kinds().any(|kind| kind == "regions"),
        "nothing of regions is written"
    );
    assert_eq!(placed::<Regions>(&before), placed::<Regions>(&state));
    done(&mut state, report_regions("m2", &[1]));
    assert_eq!(
        regions_in_order(&state),
        [
            (String::from("m1"), 7, 0),
            (String::from("m1"), 8, 1),
            (String::from("m2"), 1, 0)
        ]
    );
}

/// From the fifth rules a report of a machine's regions as they stand by
/// key writes nothing, wherever its group stands.
#[test]
fn from_the_fifth_rules_a_report_of_the_regions_by_key_writes_none_wherever_they_stand() {
    let mut state = crate::apply::held::with(
        proto::State {
            rules: 5,
            ..Default::default()
        },
        ["m1", "m2"].map(|id| proto::Placed {
            id: String::from(id),
            ..Default::default()
        }),
    );
    done(&mut state, report_regions("m1", &[7, 8]));
    done(&mut state, report_regions("m2", &[1]));
    let before = state.clone();
    let _ = state.take_touched();
    let noted = crate::apply::apply_noting(
        &mut state,
        proto::Change {
            change: Some(report_regions("m1", &[7, 8])),
        },
    );
    assert!(matches!(noted.outcome, Outcome::Done(_)));
    assert!(
        !noted.touched.kinds().any(|kind| kind == "regions"),
        "regions written"
    );
    assert_eq!(
        rows_by_key::<Regions>(&before),
        rows_by_key::<Regions>(&state)
    );
    assert_eq!(
        regions_in_order(&state),
        [
            (String::from("m1"), 7, 0),
            (String::from("m1"), 8, 1),
            (String::from("m2"), 1, 0)
        ],
        "in key order"
    );
}
