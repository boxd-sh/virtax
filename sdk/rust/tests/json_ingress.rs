#![cfg(feature = "serde")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::Fake;
use prost::Message;
use virtax_client::api::{issuer as i, secret as s};
use virtax_client::shape;
use virtax_cluster_proto as c;
use virtax_machine::proto as model;

fn at() -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp {
        seconds: 1_796_000_592,
        nanos: 0,
    })
}

fn same(sdk: &impl serde::Serialize, wire: &impl Message, name: &str) {
    let sdk = serde_json::to_value(sdk).unwrap();
    let shaped = shape::answer(wire, name);
    assert_eq!(sdk, shaped, "\n sdk: {sdk}\nwire: {shaped}");
}

#[tokio::test]
async fn ranges_and_ports_are_the_same_json_as_the_apis() {
    let (fake, client) = Fake::start().await;
    let range = c::Range {
        name: "public".into(),
        r#use: c::RangeUse::Hosts.into(),
        blocks: vec!["198.51.100.0/29".into()],
        held: vec![c::range::Held {
            address: "198.51.100.1".into(),
            by: "ingress-1".into(),
        }],
        only: vec![model::PortRange {
            from: 30000,
            to: 32767,
        }],
    };
    fake.answer("Range.Get", &range);
    same(
        &client.ranges().get("public").await.unwrap(),
        &range,
        "virtax.cluster.Range",
    );

    for port in [
        c::PublicPort {
            id: "prt_1".into(),
            range: "public".into(),
            address: "198.51.100.7".into(),
            port: 5432,
            protocol: c::Protocol::Udp.into(),
            to: Some(c::Target {
                machine: "mch_1".into(),
                net: "main".into(),
                port: 5432,
            }),
            from: vec!["192.0.2.0/24".into()],
            name: "db".into(),
            labels: [("a".to_owned(), "b".to_owned())].into(),
            tags: vec!["t".into()],
            made: at(),
        },
        c::PublicPort {
            id: "prt_2".into(),
            ..Default::default()
        },
    ] {
        fake.answer("Port.Get", &port);
        same(
            &client.ports().get("prt_1").await.unwrap(),
            &port,
            "virtax.cluster.PublicPort",
        );
    }
}

#[tokio::test]
async fn hosts_and_zones_are_the_same_json_as_the_apis() {
    let (fake, client) = Fake::start().await;
    let host = c::Host {
        id: "hst_1".into(),
        hostname: "www.example.org".into(),
        mode: c::Mode::Tls.into(),
        to: Some(c::HostTarget {
            machine: "mch_1".into(),
            port: 80,
        }),
        certificate: Some("crt_1".into()),
        from: vec!["192.0.2.0/24".into()],
        proxy_protocol: Some(true),
        dns: Some(c::host::Dns::Cluster(c::host::ByCluster {
            zone: "zon_1".into(),
        })),
        resolves: true,
        ready: false,
        name: "w".into(),
        labels: Default::default(),
        tags: vec![],
        made: at(),
    };
    let mut owner = host.clone();
    owner.dns = Some(c::host::Dns::Owner(c::host::ByOwner {
        addresses: vec!["198.51.100.1".into()],
    }));
    owner.to = None;
    owner.certificate = None;
    owner.proxy_protocol = None;
    owner.mode = c::Mode::Pass.into();
    for one in [host, owner] {
        fake.answer("Host.Get", &one);
        same(
            &client.hosts().get("hst_1").await.unwrap(),
            &one,
            "virtax.cluster.Host",
        );
    }

    let zone = c::Zone {
        id: "zon_1".into(),
        domain: "example.org".into(),
        name_servers: vec!["ns1.example.net".into()],
        delegated: true,
        records: vec![c::DnsRecord {
            name: "www".into(),
            kind: c::RecordKind::Aaaa.into(),
            values: vec!["2001:db8::1".into()],
            ttl: 300,
            by: c::dns_record::By::Caller.into(),
        }],
        name: "z".into(),
        labels: Default::default(),
        tags: vec![],
        made: at(),
    };
    fake.answer("Zone.Get", &zone);
    same(
        &client.zones().get("zon_1").await.unwrap(),
        &zone,
        "virtax.cluster.Zone",
    );
}

#[tokio::test]
async fn issuers_and_certificates_are_the_same_json_as_the_apis() {
    let (fake, client) = Fake::start().await;
    let acme = c::IssuerSeen {
        kind: Some(c::issuer_seen::Kind::Acme(c::issuer_seen::Acme {
            name: "zerossl".into(),
            directory: "https://acme.zerossl.com/v2/DV90".into(),
            email: Some("ops@example.org".into()),
            account: Some(c::issuer_seen::acme::Account {
                key_id: "kid".into(),
            }),
            challenge: c::Challenge::Dns01.into(),
            challenges: vec![c::Challenge::Http01.into(), c::Challenge::Dns01.into()],
        })),
    };
    let ca = c::IssuerSeen {
        kind: Some(c::issuer_seen::Kind::Ca(c::issuer_seen::Ca {
            name: "own".into(),
            certificate: "-----BEGIN CERTIFICATE-----".into(),
            days: Some(90),
        })),
    };
    let found = i::GetAnswer {
        issuer: Some(acme.clone()),
        default: true,
    };
    fake.answer("Issuer.Get", &found);
    same(
        &client.issuers().get("zerossl").await.unwrap(),
        &found,
        "virtax.control.issuer.GetAnswer",
    );
    let listed = i::ListAnswer {
        issuers: vec![acme, ca],
        default: Some("zerossl".into()),
    };
    fake.answer("Issuer.List", &listed);
    same(
        &client.issuers().list().await.unwrap(),
        &listed,
        "virtax.control.issuer.ListAnswer",
    );

    let issued = c::Certificate {
        id: "crt_1".into(),
        hostnames: vec!["www.example.org".into()],
        source: Some(c::certificate::Source::Issuer(c::certificate::FromIssuer {
            issuer: "zerossl".into(),
        })),
        state: c::certificate::State::Failed.into(),
        why: Some("too many orders".into()),
        expires: at(),
        name: String::new(),
        labels: Default::default(),
        tags: vec![],
        made: at(),
    };
    let mut given = issued.clone();
    given.source = Some(c::certificate::Source::Secrets(
        c::certificate::FromSecrets {
            certificate: Some(model::SecretRef {
                store: "sto_1".into(),
                name: "CRT".into(),
            }),
            key: Some(model::SecretRef {
                store: "sto_1".into(),
                name: "KEY".into(),
            }),
        },
    ));
    given.why = None;
    given.expires = None;
    given.state = c::certificate::State::Issued.into();
    for one in [issued, given] {
        fake.answer("Certificate.Get", &one);
        same(
            &client.certificates().get("crt_1").await.unwrap(),
            &one,
            "virtax.cluster.Certificate",
        );
    }
}

#[tokio::test]
async fn secrets_and_registry_credentials_are_the_same_json_as_the_apis() {
    let (fake, client) = Fake::start().await;
    let store = model::SecretStore {
        id: "sto_1".into(),
        secrets: vec!["A".into(), "B".into()],
        name: "s".into(),
        labels: Default::default(),
        tags: vec![],
        made: at(),
    };
    fake.answer("Secret.GetStore", &store);
    same(
        &client.secrets().get_store("sto_1").await.unwrap(),
        &store,
        "virtax.machine.SecretStore",
    );
    for seen in [
        s::SecretSeen {
            store: "sto_1".into(),
            name: "A".into(),
            set: at(),
            used_by: vec!["mch_1".into()],
        },
        s::SecretSeen {
            store: "sto_1".into(),
            name: "B".into(),
            set: None,
            used_by: vec![],
        },
    ] {
        fake.answer("Secret.Get", &seen);
        let got = client
            .secrets()
            .get(&client.store("sto_1").secret("A"))
            .await
            .unwrap();
        same(&got, &seen, "virtax.control.secret.SecretSeen");
    }
    for credential in [
        model::RegistryCredential {
            id: "rgc_1".into(),
            registry: "ghcr.io".into(),
            username: "me".into(),
            secret: Some(model::SecretRef {
                store: "sto_1".into(),
                name: "P".into(),
            }),
            name: String::new(),
            labels: Default::default(),
            tags: vec!["ci".into()],
            made: at(),
        },
        model::RegistryCredential {
            id: "rgc_2".into(),
            ..Default::default()
        },
    ] {
        fake.answer("RegistryCredential.Get", &credential);
        let got = client.registry_credentials().get("rgc_1").await.unwrap();
        same(&got, &credential, "virtax.machine.RegistryCredential");
    }
}
