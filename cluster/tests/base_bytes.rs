//! The changes to hosts, zones, certificates, secrets, keys and credentials
//! that the generated logs of same_state never make, each applied to one
//! state built by hand (rows of every kind out of their ids' order, two
//! stores, two keys), and each again in a form the state refuses, must leave
//! the outcome and the whole state the build before left. What that build left is pasted below from a run of this very
//! test there: `VIRTAX_WRITE_BASE_BYTES=1 cargo test -p virtax-cluster
//! --test base_bytes -- --nocapture` prints one line for each change. The
//! state is compared written out the one fixed way (see `canonical`), and no
//! assertion prints it. The lines below were written by c875a118, at rules 5.

#[path = "same_state/canonical.rs"]
mod canonical;

use std::collections::HashMap;

use prost::Message;
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto;
use virtax_cluster::proto::change::Change;
use virtax_cluster::proto::host_certificate::Choice;
use virtax_cluster::state::State;
use virtax_machine::proto as model;

const WRITE: &str = "VIRTAX_WRITE_BASE_BYTES";

fn number(field: &str) -> u32 {
    proto::STATE_FIELDS
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, number)| *number)
        .expect("a field of the state")
}

fn records(whole: &mut Vec<u8>, field: &str, rows: &[impl Message]) {
    let number = number(field);
    for row in rows {
        prost::encoding::message::encode(number, row, whole);
    }
}

fn issuer() -> Option<proto::IssuerChosen> {
    Some(proto::IssuerChosen {
        name: String::from("le"),
        proof: proto::Proof::Dns01 as i32,
    })
}

fn from_issuer() -> Option<proto::certificate::Source> {
    Some(proto::certificate::Source::Issuer(
        proto::certificate::FromIssuer {
            issuer: String::from("le"),
        },
    ))
}

fn secret(name: &str) -> model::SecretRef {
    model::SecretRef {
        store: String::from("s-1"),
        name: String::from(name),
    }
}

fn named(name: &str) -> Option<model::Described> {
    Some(model::Described {
        name: Some(String::from(name)),
        ..Default::default()
    })
}

fn record(name: &str, kind: proto::RecordKind, values: &[&str]) -> proto::DnsRecord {
    proto::DnsRecord {
        name: String::from(name),
        kind: kind as i32,
        values: values.iter().map(|value| String::from(*value)).collect(),
        ttl: 60,
        by: proto::dns_record::By::Cluster as i32,
    }
}

/// The state every change is applied to, written out whole: rows in an
/// order that is not the order of their ids.
fn start() -> Vec<u8> {
    let rest = proto::State {
        rules: 5,
        ..Default::default()
    };
    let mut whole = rest.encode_to_vec();
    records(
        &mut whole,
        "machines",
        &[proto::Placed {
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
    records(
        &mut whole,
        "ranges",
        &[proto::Range {
            name: String::from("web"),
            r#use: proto::RangeUse::Hosts as i32,
            blocks: vec![String::from("198.51.100.0/24")],
            held: vec![proto::range::Held {
                address: String::from("198.51.100.7"),
                by: String::from("ingress-0"),
            }],
            only: Vec::new(),
        }],
    );
    records(
        &mut whole,
        "hosts",
        &[
            proto::Host {
                id: String::from("h-b"),
                hostname: String::from("www.b.example"),
                mode: proto::Mode::Http as i32,
                to: Some(proto::HostTarget {
                    machine: String::from("m-1"),
                    port: 80,
                }),
                certificate: Some(String::from("c-b")),
                dns: Some(proto::host::Dns::Cluster(proto::host::ByCluster {
                    zone: String::from("z-b"),
                })),
                ..Default::default()
            },
            proto::Host {
                id: String::from("h-a"),
                hostname: String::from("app.a.example"),
                mode: proto::Mode::Pass as i32,
                to: Some(proto::HostTarget {
                    machine: String::from("m-1"),
                    port: 81,
                }),
                dns: Some(proto::host::Dns::Cluster(proto::host::ByCluster {
                    zone: String::from("z-a"),
                })),
                ..Default::default()
            },
            proto::Host {
                id: String::from("h-o"),
                hostname: String::from("other.org"),
                mode: proto::Mode::Pass as i32,
                dns: Some(proto::host::Dns::Owner(proto::host::ByOwner {
                    addresses: vec![String::from("198.51.100.7")],
                })),
                ..Default::default()
            },
        ],
    );
    records(
        &mut whole,
        "zones",
        &[
            proto::Zone {
                id: String::from("z-b"),
                domain: String::from("b.example"),
                records: vec![record(
                    "www.b.example",
                    proto::RecordKind::A,
                    &["198.51.100.7"],
                )],
                ..Default::default()
            },
            proto::Zone {
                id: String::from("z-a"),
                domain: String::from("a.example"),
                records: vec![
                    record("app.a.example", proto::RecordKind::A, &["198.51.100.7"]),
                    record(
                        "_acme-challenge.x.a.example",
                        proto::RecordKind::Txt,
                        &["p"],
                    ),
                ],
                ..Default::default()
            },
        ],
    );
    records(
        &mut whole,
        "certificates",
        &[
            proto::KeptCertificate {
                certificate: Some(proto::Certificate {
                    id: String::from("c-b"),
                    hostnames: vec![String::from("www.b.example")],
                    source: from_issuer(),
                    state: proto::certificate::State::Pending as i32,
                    ..Default::default()
                }),
                alone: Some(String::from("h-b")),
                ..Default::default()
            },
            proto::KeptCertificate {
                certificate: Some(proto::Certificate {
                    id: String::from("c-a"),
                    hostnames: vec![String::from("x.a.example")],
                    source: from_issuer(),
                    state: proto::certificate::State::Issued as i32,
                    ..Default::default()
                }),
                chain: String::from("chain"),
                key: vec![1],
                ..Default::default()
            },
            proto::KeptCertificate {
                certificate: Some(proto::Certificate {
                    id: String::from("c-g"),
                    hostnames: vec![String::from("g.a.example")],
                    source: Some(proto::certificate::Source::Secrets(
                        proto::certificate::FromSecrets {
                            certificate: Some(secret("cert")),
                            key: Some(secret("key")),
                        },
                    )),
                    state: proto::certificate::State::Issued as i32,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
    );
    records(
        &mut whole,
        "stores",
        &[
            proto::KeptStore {
                store: Some(model::SecretStore {
                    id: String::from("s-1"),
                    secrets: vec![String::from("cert"), String::from("key")],
                    ..Default::default()
                }),
                sealed: HashMap::from([
                    (String::from("cert"), vec![2]),
                    (String::from("key"), vec![3]),
                ]),
                set: HashMap::new(),
            },
            proto::KeptStore {
                store: Some(model::SecretStore {
                    id: String::from("s-0"),
                    secrets: vec![String::from("only")],
                    ..Default::default()
                }),
                sealed: HashMap::from([(String::from("only"), vec![7])]),
                set: HashMap::new(),
            },
        ],
    );
    records(
        &mut whole,
        "keys",
        &[
            proto::KeptKey {
                key: Some(proto::ApiKey {
                    id: String::from("k-b"),
                    of: String::from("ann"),
                    ..Default::default()
                }),
                hash: vec![1],
            },
            proto::KeptKey {
                key: Some(proto::ApiKey {
                    id: String::from("k-a"),
                    of: String::from("bob"),
                    ..Default::default()
                }),
                hash: vec![2],
            },
        ],
    );
    records(
        &mut whole,
        "challenges",
        &[proto::Http01 {
            token: String::from("t"),
            answer: String::from("t.a"),
            hostname: String::from("x.a.example"),
            certificate: String::from("c-a"),
        }],
    );
    records(
        &mut whole,
        "credentials",
        &[
            proto::KeptCredential {
                credential: Some(model::RegistryCredential {
                    id: String::from("crd-b"),
                    registry: String::from("ghcr.io"),
                    username: String::from("u"),
                    ..Default::default()
                }),
                sealed: vec![4],
            },
            proto::KeptCredential {
                credential: Some(model::RegistryCredential {
                    id: String::from("crd-a"),
                    registry: String::from("docker.io"),
                    username: String::from("v"),
                    secret: Some(secret("key")),
                    ..Default::default()
                }),
                sealed: Vec::new(),
            },
        ],
    );
    whole
}

fn issued_for(id: &str) -> Option<proto::HostCertificate> {
    Some(proto::HostCertificate {
        choice: Some(Choice::Issued(proto::IssuedFor {
            id: String::from(id),
            made: None,
            issuer: issuer(),
        })),
    })
}

/// Each change the generated logs never make, by name.
fn changes() -> Vec<(&'static str, Change)> {
    vec![
        (
            "issue_certificate",
            Change::IssueCertificate(proto::IssueCertificate {
                id: String::from("c-n"),
                hostnames: vec![String::from("n.a.example")],
                issuer: issuer(),
                ..Default::default()
            }),
        ),
        (
            "given_certificate",
            Change::GivenCertificate(proto::GivenCertificate {
                id: String::from("c-n"),
                hostnames: vec![String::from("h.a.example")],
                certificate: Some(secret("cert")),
                key: Some(secret("key")),
                ..Default::default()
            }),
        ),
        (
            "certificate_issued",
            Change::CertificateIssued(proto::CertificateIssued {
                certificate: String::from("c-b"),
                chain: String::from("issued chain"),
                key: vec![9],
                expires: None,
            }),
        ),
        (
            "certificate_failed",
            Change::CertificateFailed(proto::CertificateFailed {
                certificate: String::from("c-b"),
                why: String::from("refused"),
            }),
        ),
        (
            "certificate_ordered",
            Change::CertificateOrdered(proto::CertificateOrdered {
                certificate: String::from("c-b"),
                url: String::from("https://acme.example/order/1"),
                key: Vec::new(),
                at: 5,
            }),
        ),
        (
            "renew_certificate",
            Change::RenewCertificate(proto::RenewCertificate {
                certificate: String::from("c-a"),
            }),
        ),
        (
            "update_certificate",
            Change::UpdateCertificate(proto::UpdateCertificate {
                certificate: String::from("c-a"),
                described: named("x"),
            }),
        ),
        (
            "remove_certificate",
            Change::RemoveCertificate(proto::RemoveCertificate {
                certificate: String::from("c-a"),
            }),
        ),
        (
            "certify_host",
            Change::CertifyHost(proto::CertifyHost {
                host: String::from("h-b"),
                certificate: issued_for("c-n"),
            }),
        ),
        (
            "point_host",
            Change::PointHost(proto::PointHost {
                host: String::from("h-a"),
                to: Some(proto::HostTarget {
                    machine: String::from("m-1"),
                    port: 82,
                }),
            }),
        ),
        (
            "allow_host",
            Change::AllowHost(proto::AllowHost {
                host: String::from("h-a"),
                from: Some(model::AddressBlocks {
                    blocks: vec![String::from("10.0.0.0/8")],
                }),
            }),
        ),
        (
            "proxy_host",
            Change::ProxyHost(proto::ProxyHost {
                host: String::from("h-a"),
                on: true,
            }),
        ),
        (
            "update_host",
            Change::UpdateHost(proto::UpdateHost {
                host: String::from("h-b"),
                described: named("web"),
            }),
        ),
        (
            "host_resolved",
            Change::HostResolved(proto::HostResolved {
                host: String::from("h-o"),
                resolves: true,
            }),
        ),
        (
            "zone_delegated",
            Change::ZoneDelegated(proto::ZoneDelegated {
                zone: String::from("z-a"),
                delegated: true,
            }),
        ),
        (
            "update_zone",
            Change::UpdateZone(proto::UpdateZone {
                zone: String::from("z-b"),
                described: named("b"),
            }),
        ),
        (
            "set_all_secrets",
            Change::SetAllSecrets(proto::SetAllSecrets {
                store: String::from("s-1"),
                sealed: HashMap::from([
                    (String::from("cert"), vec![5]),
                    (String::from("key"), vec![6]),
                ]),
                made: None,
                judged: Vec::new(),
            }),
        ),
        (
            "update_credential",
            Change::UpdateCredential(proto::UpdateCredential {
                credential: String::from("crd-b"),
                username: Some(String::from("w")),
                password: Some(proto::update_credential::Password::Sealed(vec![8])),
                described: None,
            }),
        ),
        (
            "proved",
            Change::Proved(proto::Proved {
                certificate: String::from("c-a"),
            }),
        ),
        (
            "update_key",
            Change::UpdateKey(proto::UpdateKey {
                key: String::from("k-a"),
                of: String::from("bob"),
                described: named("ci"),
            }),
        ),
        (
            "update_key_refused",
            Change::UpdateKey(proto::UpdateKey {
                key: String::from("k-a"),
                of: String::from("ann"),
                described: named("ci"),
            }),
        ),
        (
            "revoke_key",
            Change::RevokeKey(proto::RevokeKey {
                key: String::from("k-b"),
                of: String::from("ann"),
            }),
        ),
        (
            "revoke_key_refused",
            Change::RevokeKey(proto::RevokeKey {
                key: String::from("k-b"),
                of: String::from("bob"),
            }),
        ),
        (
            "issue_certificate_refused",
            Change::IssueCertificate(proto::IssueCertificate {
                id: String::from("c-a"),
                hostnames: vec![String::from("n.a.example")],
                issuer: issuer(),
                ..Default::default()
            }),
        ),
        (
            "given_certificate_refused",
            Change::GivenCertificate(proto::GivenCertificate {
                id: String::from("c-n"),
                hostnames: vec![String::from("h.a.example")],
                certificate: Some(secret("nothing")),
                key: Some(secret("key")),
                ..Default::default()
            }),
        ),
        (
            "certificate_issued_refused",
            Change::CertificateIssued(proto::CertificateIssued {
                certificate: String::from("c-x"),
                chain: String::from("issued chain"),
                key: vec![9],
                expires: None,
            }),
        ),
        (
            "certificate_failed_refused",
            Change::CertificateFailed(proto::CertificateFailed {
                certificate: String::from("c-x"),
                why: String::from("refused"),
            }),
        ),
        (
            "certificate_ordered_refused",
            Change::CertificateOrdered(proto::CertificateOrdered {
                certificate: String::from("c-x"),
                url: String::from("https://acme.example/order/1"),
                key: Vec::new(),
                at: 5,
            }),
        ),
        (
            "renew_certificate_refused",
            Change::RenewCertificate(proto::RenewCertificate {
                certificate: String::from("c-g"),
            }),
        ),
        (
            "update_certificate_refused",
            Change::UpdateCertificate(proto::UpdateCertificate {
                certificate: String::from("c-x"),
                described: named("x"),
            }),
        ),
        (
            "remove_certificate_refused",
            Change::RemoveCertificate(proto::RemoveCertificate {
                certificate: String::from("c-b"),
            }),
        ),
        (
            "certify_host_refused",
            Change::CertifyHost(proto::CertifyHost {
                host: String::from("h-x"),
                certificate: issued_for("c-n"),
            }),
        ),
        (
            "point_host_refused",
            Change::PointHost(proto::PointHost {
                host: String::from("h-a"),
                to: Some(proto::HostTarget {
                    machine: String::from("m-x"),
                    port: 82,
                }),
            }),
        ),
        (
            "allow_host_refused",
            Change::AllowHost(proto::AllowHost {
                host: String::from("h-a"),
                from: Some(model::AddressBlocks {
                    blocks: vec![String::from("not a block")],
                }),
            }),
        ),
        (
            "proxy_host_refused",
            Change::ProxyHost(proto::ProxyHost {
                host: String::from("h-x"),
                on: true,
            }),
        ),
        (
            "update_host_refused",
            Change::UpdateHost(proto::UpdateHost {
                host: String::from("h-x"),
                described: named("web"),
            }),
        ),
        (
            "host_resolved_refused",
            Change::HostResolved(proto::HostResolved {
                host: String::from("h-x"),
                resolves: true,
            }),
        ),
        (
            "zone_delegated_refused",
            Change::ZoneDelegated(proto::ZoneDelegated {
                zone: String::from("z-x"),
                delegated: true,
            }),
        ),
        (
            "update_zone_refused",
            Change::UpdateZone(proto::UpdateZone {
                zone: String::from("z-x"),
                described: named("b"),
            }),
        ),
        (
            "set_all_secrets_refused",
            Change::SetAllSecrets(proto::SetAllSecrets {
                store: String::from("s-1"),
                sealed: HashMap::from([(String::from("cert"), vec![5])]),
                made: None,
                judged: Vec::new(),
            }),
        ),
        (
            "update_credential_refused",
            Change::UpdateCredential(proto::UpdateCredential {
                credential: String::from("crd-x"),
                username: Some(String::from("w")),
                password: None,
                described: None,
            }),
        ),
        (
            "proved_refused",
            Change::Proved(proto::Proved {
                certificate: String::from("c-x"),
            }),
        ),
    ]
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What `change` came to from [`start`]: the outcome and the whole state
/// after it, each written out the one way, in hex.
fn ran(shape: &canonical::Shape, change: Change) -> (String, String) {
    let mut state = State::decode(&start()).expect("the start reads");
    let outcome = match apply_to(
        &mut state,
        proto::Change {
            change: Some(change),
        },
    ) {
        Outcome::Done(answer) => format!(
            "done {} {}",
            answer.type_name,
            hex(&canonical::canonical_message(
                shape,
                &answer.type_name,
                &answer.bytes
            ))
        ),
        Outcome::Refused(refusal) => format!(
            "refused {} {} {}",
            refusal.detail_type,
            hex(&canonical::canonical_message(
                shape,
                &refusal.detail_type,
                &refusal.detail
            )),
            refusal.reason
        ),
    };
    let whole = canonical::canonical_message(shape, "virtax.cluster.State", &state.encode());
    (outcome, hex(&whole))
}

#[test]
fn each_change_the_generated_logs_never_make_leaves_what_the_build_before_left() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let writing = std::env::var_os(WRITE).is_some();
    let mut differ = Vec::new();
    for (name, change) in changes() {
        let (outcome, whole) = ran(&shape, change);
        if writing {
            println!("BASE {name}|{outcome}|{whole}");
            continue;
        }
        let Some((_, was, left)) = BASE.iter().find(|(known, _, _)| *known == name) else {
            differ.push(format!("{name}: no line of the build before"));
            continue;
        };
        if outcome != *was {
            differ.push(format!("{name}: the outcome differs"));
        }
        if whole != *left {
            differ.push(format!("{name}: the whole state differs"));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

/// Each change's outcome and whole state, as the build before left them.
const BASE: &[(&str, &str, &str)] = &[
    (
        "issue_certificate",
        "done virtax.cluster.Certificate 0a03632d6e120b6e2e612e6578616d706c6522040a026c65",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b657928015a1a0a180a03632d6e120b6e2e612e6578616d706c6522040a026c6562180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205d202100a0c6365727469666963617465731001f2030708011203632d6e",
    ),
    (
        "given_certificate",
        "done virtax.cluster.Certificate 0a03632d6e120b682e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b65792801",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b657928015a310a2f0a03632d6e120b682e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205d202100a0c6365727469666963617465731001f2030708011203632d6e",
    ),
    (
        "certificate_issued",
        "done virtax.cluster.Certificate 0a03632d62120d7777772e622e6578616d706c6522040a026c652801",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a340a1c0a03632d62120d7777772e622e6578616d706c6522040a026c6528011201091a0c69737375656420636861696e2203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certificate_failed",
        "done virtax.cluster.Certificate 0a03632d62120d7777772e622e6578616d706c6522040a026c652802320772656675736564",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a2c0a250a03632d62120d7777772e622e6578616d706c6522040a026c6528023207726566757365642203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certificate_ordered",
        "done virtax.cluster.Certificate 0a03632d62120d7777772e622e6578616d706c6522040a026c65",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a430a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d6232200a1c68747470733a2f2f61636d652e6578616d706c652f6f726465722f3118055a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "renew_certificate",
        "done virtax.cluster.Certificate 0a03632d61120b782e612e6578616d706c6522040a026c652801",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a280a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e28015a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_certificate",
        "done virtax.cluster.Certificate 0a03632d61120b782e612e6578616d706c6522040a026c652801420178",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a290a1d0a03632d61120b782e612e6578616d706c6522040a026c6528014201781201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "remove_certificate",
        "done virtax.cluster.Removed 0a03632d61",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752310a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e1201019202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certify_host",
        "done virtax.cluster.Host 0a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6e42050a037a2d62",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6e42050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b657928015a210a1a0a03632d6e120d7777772e622e6578616d706c6522040a026c652203682d6262180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205d202100a0c6365727469666963617465731001f2030708011203632d6e",
    ),
    (
        "point_host",
        "done virtax.cluster.Host 0a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105242050a037a2d61",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105242050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "allow_host",
        "done virtax.cluster.Host 0a03682d61120d6170702e612e6578616d706c65180222070a036d2d311051320a31302e302e302e302f3842050a037a2d61",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a320a03682d61120d6170702e612e6578616d706c65180222070a036d2d311051320a31302e302e302e302f3842050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "proxy_host",
        "done virtax.cluster.Host 0a03682d61120d6170702e612e6578616d706c65180222070a036d2d311051380142050a037a2d61",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a280a03682d61120d6170702e612e6578616d706c65180222070a036d2d311051380142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_host",
        "done virtax.cluster.Host 0a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d626203776562",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a2e0a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d6262037765624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "host_resolved",
        "done virtax.cluster.Host 0a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3750015801",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a260a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e375001580152570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "zone_delegated",
        "done virtax.cluster.Zone 0a037a2d611209612e6578616d706c6520012a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c2a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a2a0a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d61500158014a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752590a037a2d611209612e6578616d706c6520012a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c2a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_zone",
        "done virtax.cluster.Zone 0a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c320162",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52340a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c3201625a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "set_all_secrets",
        "done virtax.machine.SecretStore 0a03732d3112046365727412036b6579",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010612090a04636572741201056a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_credential",
        "done virtax.machine.RegistryCredential 0a056372642d621207676863722e696f1a0177",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0177120108b80205",
    ),
    (
        "proved",
        "done virtax.cluster.Certificate 0a03632d61120b782e612e6578616d706c6522040a026c652801",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752310a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e1201019202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_key",
        "done virtax.cluster.ApiKey 0a036b2d611203626f6232026369",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a130a0e0a036b2d611203626f62320263691201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_key_refused",
        "refused virtax.cluster.NoSuchKey 0a036b2d61 no such API key",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "revoke_key",
        "done virtax.cluster.Revoked 0a036b2d62",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f62120102721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "revoke_key_refused",
        "refused virtax.cluster.NoSuchKey 0a036b2d62 no such API key",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "issue_certificate_refused",
        "refused virtax.cluster.Malformed 0a1961206e65772069642074686174206e6f7468696e6720686173 the change does not carry what applying it needs",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "given_certificate_refused",
        "refused virtax.machine.NoSuchSecret 0a0e0a03732d3112076e6f7468696e67 no such secret",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certificate_issued_refused",
        "refused virtax.cluster.NoSuchCertificate 0a03632d78 no such certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certificate_failed_refused",
        "refused virtax.cluster.NoSuchCertificate 0a03632d78 no such certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certificate_ordered_refused",
        "refused virtax.cluster.NoSuchCertificate 0a03632d78 no such certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "renew_certificate_refused",
        "refused virtax.cluster.NotIssued 0a03632d67 only a certificate from an issuer can be got anew",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_certificate_refused",
        "refused virtax.cluster.NoSuchCertificate 0a03632d78 no such certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "remove_certificate_refused",
        "refused virtax.cluster.CertificateInUse 0a03632d62 hosts still show the certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "certify_host_refused",
        "refused virtax.cluster.NoSuchHost 0a03682d78 no such host",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "point_host_refused",
        "refused virtax.machine.NoSuchMachine 0a036d2d78 no such machine",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "allow_host_refused",
        "refused virtax.cluster.Malformed 0a256164647265737320626c6f636b732073756368206173203230332e302e3131332e302f3238 the change does not carry what applying it needs",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "proxy_host_refused",
        "refused virtax.cluster.NoSuchHost 0a03682d78 no such host",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_host_refused",
        "refused virtax.cluster.NoSuchHost 0a03682d78 no such host",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "host_resolved_refused",
        "refused virtax.cluster.NoSuchHost 0a03682d78 no such host",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "zone_delegated_refused",
        "refused virtax.cluster.NoSuchZone 0a037a2d78 no such zone",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_zone_refused",
        "refused virtax.cluster.NoSuchZone 0a037a2d78 no such zone",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "set_all_secrets_refused",
        "refused virtax.machine.SecretInUse 0a0a0a03732d3112036b6579 something still refers to the secret",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "update_credential_refused",
        "refused virtax.machine.NoSuchCredential 0a056372642d78 no such registry credential",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
    (
        "proved_refused",
        "refused virtax.cluster.NoSuchCertificate 0a03632d78 no such certificate",
        "12110a036d2d31120a2a0812060a046574683032330a0377656210011a0f3139382e35312e3130302e302f323422190a0c3139382e35312e3130302e371209696e67726573732d304a260a03682d61120d6170702e612e6578616d706c65180222070a036d2d31105142050a037a2d614a290a03682d62120d7777772e622e6578616d706c6522070a036d2d3110502a03632d6242050a037a2d624a220a03682d6f12096f746865722e6f726718024a0e0a0c3139382e35312e3130302e3752570a037a2d611209612e6578616d706c652a1f0a0d6170702e612e6578616d706c651a0c3139382e35312e3130302e37203c2a240a1b5f61636d652d6368616c6c656e67652e782e612e6578616d706c6510031a0170203c52310a037a2d621209622e6578616d706c652a1f0a0d7777772e622e6578616d706c651a0c3139382e35312e3130302e37203c5a260a1a0a03632d61120b782e612e6578616d706c6522040a026c6528011201011a05636861696e5a210a1a0a03632d62120d7777772e622e6578616d706c6522040a026c652203682d625a310a2f0a03632d67120b672e612e6578616d706c651a190a0b0a03732d31120463657274120a0a03732d3112036b6579280162180a0b0a03732d3012046f6e6c7912090a046f6e6c7912010762270a100a03732d3112046365727412036b657912080a036b657912010312090a04636572741201026a0f0a0a0a036b2d611203626f621201026a0f0a0a0a036b2d621203616e6e120101721a0a01741203742e611a0b782e612e6578616d706c652203632d619202230a210a056372642d611209646f636b65722e696f1a0176220a0a03732d3112036b65799202180a130a056372642d621207676863722e696f1a0175120104b80205",
    ),
];
