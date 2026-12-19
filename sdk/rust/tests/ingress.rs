#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, failure};
use prost::Message;
use tonic::Code;
use virtax::{
    AskedPort, CertificateChoice, CertificateId, Class, Conflict, Error, Exhausted, HostMode,
    HostTarget, Invalid, IssuerName, Missing, Password, PortProtocol, Ports, RecordKind, SecretRef,
    Target, Unavailable,
};
use virtax_client::api;
use virtax_cluster_proto as c;
use virtax_machine::proto as model;

#[tokio::test]
async fn ports_and_hosts_send_what_their_builders_were_given() {
    let (fake, client) = Fake::start().await;
    client
        .ports()
        .allocate("public", PortProtocol::Udp)
        .to(Target::new("mch_1", "main", 5432))
        .address("198.51.100.7")
        .port(Ports::Span(30000, 30010))
        .from(["192.0.2.0/24"])
        .name("db")
        .await
        .unwrap();
    let [allocate] = fake
        .asked::<api::port::AllocateRequest>("Port.Allocate")
        .try_into()
        .unwrap();
    assert_eq!(allocate.range, "public");
    assert_eq!(allocate.protocol(), c::Protocol::Udp);
    assert_eq!(allocate.address.as_deref(), Some("198.51.100.7"));
    assert_eq!(
        allocate.port.unwrap().port_or_range,
        Some(model::port_or_range::PortOrRange::Ports(model::PortRange {
            from: 30000,
            to: 30010
        }))
    );
    assert_eq!(
        allocate.to.unwrap(),
        c::Target {
            machine: "mch_1".into(),
            net: "main".into(),
            port: 5432
        }
    );
    assert_eq!(allocate.from.unwrap().blocks, ["192.0.2.0/24"]);
    assert_eq!(allocate.described.unwrap().name.as_deref(), Some("db"));

    let port = client.port("prt_1");
    port.point(Some(Target::new("mch_2", "main", 80)))
        .await
        .unwrap();
    port.point(None).await.unwrap();
    port.allow(Vec::<String>::new()).await.unwrap();
    port.release().await.unwrap();
    client
        .ports()
        .list()
        .range("public")
        .machine("mch_2")
        .await
        .unwrap();
    let [list] = fake
        .asked::<api::port::ListRequest>("Port.List")
        .try_into()
        .unwrap();
    assert_eq!(
        (list.range.as_deref(), list.machine.as_deref()),
        (Some("public"), Some("mch_2"))
    );
    let [allow] = fake
        .asked::<api::port::AllowRequest>("Port.Allow")
        .try_into()
        .unwrap();
    assert!(
        allow.from.is_none(),
        "no blocks is everyone, as the API says when none are given"
    );

    client
        .hosts()
        .create("www.example.org", HostTarget::new("mch_1", 80))
        .mode(HostMode::Tls)
        .certificate(IssuerName::from("zerossl"))
        .from(["192.0.2.0/24"])
        .proxy_protocol()
        .await
        .unwrap();
    let [create] = fake
        .asked::<api::host::CreateRequest>("Host.Create")
        .try_into()
        .unwrap();
    assert_eq!(create.hostname, "www.example.org");
    assert_eq!(create.mode, Some(c::Mode::Tls.into()));
    assert_eq!(
        create.to.unwrap(),
        c::HostTarget {
            machine: "mch_1".into(),
            port: 80
        }
    );
    assert_eq!(
        create.certificate.unwrap().choice,
        Some(api::host::certificate_choice::Choice::Issuer(
            "zerossl".into()
        ))
    );
    assert_eq!(create.proxy_protocol, Some(true));

    let host = client.host("hst_1");
    host.certify(CertificateChoice::Certificate(CertificateId::from("crt_1")))
        .await
        .unwrap();
    host.proxy_protocol(false).await.unwrap();
    host.point(HostTarget::new("mch_2", 8080)).await.unwrap();
    host.ready().await.unwrap();
    host.remove().await.unwrap();
    let [certify] = fake
        .asked::<api::host::CertifyRequest>("Host.Certify")
        .try_into()
        .unwrap();
    assert_eq!(
        certify.certificate.unwrap().choice,
        Some(api::host::certificate_choice::Choice::Certificate(
            "crt_1".into()
        ))
    );
    let [proxy] = fake
        .asked::<api::host::ProxyProtocolRequest>("Host.ProxyProtocol")
        .try_into()
        .unwrap();
    assert!(!proxy.on);
    client
        .hosts()
        .list()
        .machine("mch_1")
        .certificate("crt_1")
        .await
        .unwrap();
    let [hosts] = fake
        .asked::<api::host::ListRequest>("Host.List")
        .try_into()
        .unwrap();
    assert_eq!(
        (hosts.machine.as_deref(), hosts.certificate.as_deref()),
        (Some("mch_1"), Some("crt_1"))
    );
}

#[tokio::test]
async fn zones_certificates_secrets_and_credentials_send_what_they_were_given() {
    let (fake, client) = Fake::start().await;
    client
        .zones()
        .create("example.org")
        .tag("prod")
        .await
        .unwrap();
    let zone = client.zone("zon_1");
    zone.set("www", RecordKind::Aaaa, ["2001:db8::1"])
        .ttl(Duration::from_secs(300))
        .await
        .unwrap();
    zone.unset("old", RecordKind::Txt).await.unwrap();
    let [set] = fake
        .asked::<api::zone::SetRequest>("Zone.Set")
        .try_into()
        .unwrap();
    assert_eq!(
        (
            set.name.as_str(),
            set.kind(),
            set.values.as_slice(),
            set.ttl
        ),
        (
            "www",
            c::RecordKind::Aaaa,
            ["2001:db8::1".to_owned()].as_slice(),
            300
        )
    );
    let [unset] = fake
        .asked::<api::zone::UnsetRequest>("Zone.Unset")
        .try_into()
        .unwrap();
    assert_eq!(unset.kind(), c::RecordKind::Txt);

    client
        .certificates()
        .issue(["www.example.org", "*.example.org"])
        .issuer("zerossl")
        .await
        .unwrap();
    let unnamed = client
        .certificates()
        .issue(["api.example.org"])
        .await
        .unwrap_err();
    assert!(
        matches!(&unnamed, virtax::Error::Invalid(virtax::Invalid::NotGiven { field }) if field == "issuer"),
        "an issue that names no issuer is refused before it is sent: {unnamed:?}"
    );
    let [named] = fake
        .asked::<api::certificate::IssueRequest>("Certificate.Issue")
        .try_into()
        .unwrap();
    assert_eq!(
        (named.issuer.as_str(), named.hostnames.len()),
        ("zerossl", 2)
    );
    client
        .certificates()
        .given(
            SecretRef::new("sto_1", "CRT"),
            SecretRef::new("sto_1", "KEY"),
        )
        .await
        .unwrap();
    let [given] = fake
        .asked::<api::certificate::GivenRequest>("Certificate.Given")
        .try_into()
        .unwrap();
    assert_eq!(given.key.unwrap().name, "KEY");
    client
        .certificates()
        .list()
        .issuer("zerossl")
        .covering("www.example.org")
        .await
        .unwrap();
    let certificate = client.certificate("crt_1");
    certificate.renew().await.unwrap();
    certificate.ready().await.unwrap();

    client
        .secrets()
        .create_store()
        .secret("A", "one")
        .secret("B", [0_u8, 1])
        .name("api")
        .await
        .unwrap();
    let [created] = fake
        .asked::<api::secret::CreateStoreRequest>("Secret.CreateStore")
        .try_into()
        .unwrap();
    assert_eq!(created.secrets["A"], b"one");
    assert_eq!(created.secrets["B"], [0, 1]);
    let store = client.store("sto_1");
    store.set("C", "three").await.unwrap();
    store.set_all([("A", "1")]).await.unwrap();
    store.remove("A").await.unwrap();
    client.secrets().get(&store.secret("A")).await.unwrap();
    client.secrets().list("sto_1").await.unwrap();
    let [listed] = fake
        .asked::<api::secret::ListRequest>("Secret.List")
        .try_into()
        .unwrap();
    assert_eq!(listed.store, "sto_1");

    client
        .registry_credentials()
        .create("ghcr.io", "me", SecretRef::new("sto_1", "P"))
        .await
        .unwrap();
    client
        .registry_credentials()
        .create("docker.io", "you", "hunter2")
        .await
        .unwrap();
    let [secret, text] = fake
        .asked::<api::registry::CreateRequest>("RegistryCredential.Create")
        .try_into()
        .unwrap();
    assert!(matches!(
        secret.password,
        Some(api::registry::create_request::Password::Secret(_))
    ));
    assert_eq!(
        text.password,
        Some(api::registry::create_request::Password::Text(
            "hunter2".into()
        ))
    );
    client
        .registry_credential("rgc_1")
        .update()
        .username("them")
        .await
        .unwrap();
    let [update] = fake
        .asked::<api::registry::UpdateRequest>("RegistryCredential.Update")
        .try_into()
        .unwrap();
    assert_eq!(
        (update.username.as_deref(), update.password),
        (Some("them"), None)
    );
    client
        .registry_credentials()
        .list()
        .registry("ghcr.io")
        .await
        .unwrap();

    assert!(!format!("{:?}", Password::from("hunter2")).contains("hunter2"));
    assert!(
        !format!(
            "{:?}",
            client.registry_credentials().create("x", "y", "hunter2")
        )
        .contains("hunter2")
    );
}

#[tokio::test]
async fn each_call_is_one_call() {
    let (fake, client) = Fake::start().await;
    client.ranges().list().await.unwrap();
    client.issuers().list().await.unwrap();
    client.hosts().get("hst_1").await.unwrap();
    client.zones().list().await.unwrap();
    assert_eq!(
        fake.methods(),
        ["Range.List", "Issuer.List", "Host.Get", "Zone.List"]
    );
}

struct Sent {
    code: Code,
    sentence: &'static str,
    name: &'static str,
    detail: Vec<u8>,
    shown: &'static [&'static str],
    class: Class,
    is: fn(&Error) -> bool,
}

fn table() -> Vec<Sent> {
    vec![
        Sent {
            code: Code::InvalidArgument,
            sentence: "the address is not one of the range's",
            name: "virtax.cluster.NotInRange",
            detail: c::NotInRange {
                address: "203.0.113.1".into(),
            }
            .encode_to_vec(),
            shown: &["address 203.0.113.1"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotInRange { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the range's addresses are for hosts",
            name: "virtax.cluster.NotForPorts",
            detail: c::NotForPorts {
                range: "web".into(),
            }
            .encode_to_vec(),
            shown: &["range web"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotForPorts { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the range never gives out this port",
            name: "virtax.cluster.PortNotGiven",
            detail: c::PortNotGiven {
                range: "public".into(),
                port: 22,
            }
            .encode_to_vec(),
            shown: &["range public", "port 22"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::PortNotGiven { port: 22, .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the range never gives out this port",
            name: "virtax.cluster.PortNotGiven",
            detail: c::PortNotGiven {
                range: "public".into(),
                port: 70000,
            }
            .encode_to_vec(),
            shown: &[],
            class: Class::Invalid,
            is: |e| {
                matches!(e, Error::Invalid(Invalid::Other { name, reason })
                    if name == "virtax.cluster.PortNotGiven" && reason == "the range never gives out this port")
            },
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "this is not a public key in OpenSSH's form",
            name: "virtax.cluster.NotAKey",
            detail: c::NotAKey {}.encode_to_vec(),
            shown: &[],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotAKey)),
        },
        Sent {
            code: Code::Unavailable,
            sentence: "the cluster's nodes do not all run a build that can do this yet",
            name: "virtax.control.machine.RulesNotAgreed",
            detail: api::machine::RulesNotAgreed {
                needs: 2,
                agreed: 1,
                waits_for: vec!["worker-1".into()],
            }
            .encode_to_vec(),
            shown: &["needs 2", "agreed 1", "waits for worker-1"],
            class: Class::Unavailable,
            is: |e| {
                matches!(
                    e,
                    Error::Unavailable(Unavailable::RulesNotAgreed { needs: 2, agreed: 1, waits_for })
                        if waits_for.len() == 1
                )
            },
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "this is not a port, or not a span of ports",
            name: "virtax.control.port.NotAPort",
            detail: api::port::NotAPort {
                port: Some(70000),
                ports: None,
            }
            .encode_to_vec(),
            shown: &["port 70000"],
            class: Class::Invalid,
            is: |e| {
                matches!(
                    e,
                    Error::Invalid(Invalid::NotAPort {
                        asked: AskedPort::Port(70000)
                    })
                )
            },
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "this is not a port, or not a span of ports",
            name: "virtax.control.port.NotAPort",
            detail: api::port::NotAPort {
                port: None,
                ports: Some(model::PortRange { from: 100, to: 50 }),
            }
            .encode_to_vec(),
            shown: &["ports 100-50"],
            class: Class::Invalid,
            is: |e| {
                matches!(
                    e,
                    Error::Invalid(Invalid::NotAPort {
                        asked: AskedPort::Ports(100, 50)
                    })
                )
            },
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "a host that passes TLS through has no certificate",
            name: "virtax.cluster.Unneeded",
            detail: c::Unneeded {
                host: Some("hst_1".into()),
            }
            .encode_to_vec(),
            shown: &["host hst_1"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::Unneeded { host: Some(_) })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the name is not in the zone",
            name: "virtax.cluster.NotInZone",
            detail: c::NotInZone {
                name: "x.other.org".into(),
                zone: "zon_1".into(),
            }
            .encode_to_vec(),
            shown: &["name x.other.org", "zone zon_1"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotInZone { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "no certificate and no issuer were given",
            name: "virtax.cluster.NoIssuer",
            detail: c::NoIssuer {}.encode_to_vec(),
            shown: &[],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NoIssuer)),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "an issuer that proves over DNS can only get names in the cluster's zones",
            name: "virtax.cluster.OutsideZones",
            detail: c::OutsideZones {
                hostname: "a.b.c".into(),
            }
            .encode_to_vec(),
            shown: &["hostname a.b.c"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::OutsideZones { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the certificate does not cover the host's name in DNS",
            name: "virtax.cluster.NotCovered",
            detail: c::NotCovered {
                certificate: "crt_1".into(),
                hostname: "w.x".into(),
            }
            .encode_to_vec(),
            shown: &["certificate crt_1", "hostname w.x"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotCovered { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "an ACME issuer proving over HTTP cannot get a certificate for a wildcard",
            name: "virtax.cluster.CannotProveWildcard",
            detail: c::CannotProveWildcard {
                hostname: "*.x".into(),
            }
            .encode_to_vec(),
            shown: &["hostname *.x"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::CannotProveWildcard { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "the secrets do not hold a certificate and the key that goes with it",
            name: "virtax.cluster.NotACertificate",
            detail: c::NotACertificate {
                certificate: Some(model::SecretRef {
                    store: "sto_1".into(),
                    name: "C".into(),
                }),
                key: Some(model::SecretRef {
                    store: "sto_1".into(),
                    name: "K".into(),
                }),
            }
            .encode_to_vec(),
            shown: &["certificate sto_1/C", "key sto_1/K"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotACertificate { .. })),
        },
        Sent {
            code: Code::InvalidArgument,
            sentence: "only a certificate from an issuer can be got anew",
            name: "virtax.cluster.NotIssued",
            detail: c::NotIssued {
                certificate: "crt_1".into(),
            }
            .encode_to_vec(),
            shown: &["certificate crt_1"],
            class: Class::Invalid,
            is: |e| matches!(e, Error::Invalid(Invalid::NotIssued { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "no such range",
            name: "virtax.cluster.NoSuchRange",
            detail: c::NoSuchRange {
                range: "nope".into(),
            }
            .encode_to_vec(),
            shown: &["range nope"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchRange { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "the cluster has no ingress node: no outside address carries a public port, a gateway or a host",
            name: "virtax.cluster.NoIngressNode",
            detail: c::NoIngressNode {}.encode_to_vec(),
            shown: &[],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoIngressNode)),
        },
        Sent {
            code: Code::NotFound,
            sentence: "no such public port",
            name: "virtax.cluster.NoSuchPort",
            detail: c::NoSuchPort {
                port: "prt_9".into(),
            }
            .encode_to_vec(),
            shown: &["port prt_9"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchPort { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "no such host",
            name: "virtax.cluster.NoSuchHost",
            detail: c::NoSuchHost {
                host: "hst_9".into(),
            }
            .encode_to_vec(),
            shown: &["host hst_9"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchHost { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "no such zone",
            name: "virtax.cluster.NoSuchZone",
            detail: c::NoSuchZone {
                zone: "zon_9".into(),
            }
            .encode_to_vec(),
            shown: &["zone zon_9"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchZone { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "the zone has no such record",
            name: "virtax.cluster.NoSuchRecord",
            detail: c::NoSuchRecord {
                name: "www".into(),
                kind: c::RecordKind::Cname.into(),
            }
            .encode_to_vec(),
            shown: &["name www", "kind cname"],
            class: Class::Missing,
            is: |e| {
                matches!(
                    e,
                    Error::Missing(Missing::NoSuchRecord {
                        kind: RecordKind::Cname,
                        ..
                    })
                )
            },
        },
        Sent {
            code: Code::NotFound,
            sentence: "the configuration has no such issuer",
            name: "virtax.cluster.NoSuchIssuer",
            detail: c::NoSuchIssuer {
                issuer: "letsencrypt".into(),
            }
            .encode_to_vec(),
            shown: &["issuer letsencrypt"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchIssuer { .. })),
        },
        Sent {
            code: Code::NotFound,
            sentence: "no such certificate",
            name: "virtax.cluster.NoSuchCertificate",
            detail: c::NoSuchCertificate {
                certificate: "crt_9".into(),
            }
            .encode_to_vec(),
            shown: &["certificate crt_9"],
            class: Class::Missing,
            is: |e| matches!(e, Error::Missing(Missing::NoSuchCertificate { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "the port is taken",
            name: "virtax.cluster.PortTaken",
            detail: c::PortTaken {
                port: 443,
                address: Some("198.51.100.7".into()),
            }
            .encode_to_vec(),
            shown: &["port 443", "address 198.51.100.7"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::PortTaken { port: 443, .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "the port is taken",
            name: "virtax.cluster.PortTaken",
            detail: c::PortTaken {
                port: 65536,
                address: None,
            }
            .encode_to_vec(),
            shown: &[],
            class: Class::Conflict,
            is: |e| {
                matches!(e, Error::Conflict(Conflict::Other { name, reason })
                    if name == "virtax.cluster.PortTaken" && reason == "the port is taken")
            },
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "another host has this name in DNS",
            name: "virtax.cluster.HostNameTaken",
            detail: c::HostNameTaken {
                hostname: "www.example.org".into(),
            }
            .encode_to_vec(),
            shown: &["hostname www.example.org"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::HostNameTaken { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "another zone already covers this name",
            name: "virtax.cluster.ZoneTaken",
            detail: c::ZoneTaken {
                zone: "zon_1".into(),
            }
            .encode_to_vec(),
            shown: &["zone zon_1"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::ZoneTaken { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "the cluster made this record",
            name: "virtax.cluster.MadeByCluster",
            detail: c::MadeByCluster {
                name: "www".into(),
                kind: c::RecordKind::A.into(),
            }
            .encode_to_vec(),
            shown: &["name www", "kind a"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::MadeByCluster { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "hosts or certificates still use names in the zone",
            name: "virtax.cluster.ZoneInUse",
            detail: c::ZoneInUse {
                zone: "zon_1".into(),
            }
            .encode_to_vec(),
            shown: &["zone zon_1"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::ZoneInUse { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "hosts still show the certificate",
            name: "virtax.cluster.CertificateInUse",
            detail: c::CertificateInUse {
                certificate: "crt_1".into(),
            }
            .encode_to_vec(),
            shown: &["certificate crt_1"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::CertificateInUse { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "something still refers to the secret",
            name: "virtax.machine.SecretInUse",
            detail: model::SecretInUse {
                secret: Some(model::SecretRef {
                    store: "sto_1".into(),
                    name: "A".into(),
                }),
            }
            .encode_to_vec(),
            shown: &["secret sto_1/A"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::SecretInUse { .. })),
        },
        Sent {
            code: Code::FailedPrecondition,
            sentence: "something still refers to a secret in the store",
            name: "virtax.machine.StoreInUse",
            detail: model::StoreInUse {
                store: "sto_1".into(),
            }
            .encode_to_vec(),
            shown: &["store sto_1"],
            class: Class::Conflict,
            is: |e| matches!(e, Error::Conflict(Conflict::StoreInUse { .. })),
        },
        Sent {
            code: Code::ResourceExhausted,
            sentence: "no port is free",
            name: "virtax.cluster.NoFreePort",
            detail: c::NoFreePort {
                address: Some("198.51.100.7".into()),
            }
            .encode_to_vec(),
            shown: &["address 198.51.100.7"],
            class: Class::Exhausted,
            is: |e| {
                matches!(
                    e,
                    Error::Exhausted(Exhausted::NoFreePort { address: Some(_) })
                )
            },
        },
    ]
}

#[tokio::test]
async fn every_failure_of_ports_hosts_zones_certificates_and_secrets_comes_as_its_class_with_its_fields()
 {
    let (fake, client) = Fake::start().await;
    for sent in table() {
        fake.fail(
            "Range.Get",
            failure(sent.code, sent.sentence, sent.name, sent.detail.clone()),
        );
        let error = client
            .ranges()
            .get("public")
            .await
            .expect_err("the fake fails it");
        assert!((sent.is)(&error), "{} came as {error:?}", sent.name);
        assert_eq!(error.class(), Some(sent.class), "{}", sent.name);
        let shown = error.to_string();
        assert!(
            shown.starts_with(sent.sentence),
            "{} shows {shown:?}",
            sent.name
        );
        for field in sent.shown {
            assert!(
                shown.contains(field),
                "{} shows {shown:?}, not {field:?}",
                sent.name
            );
        }
        assert!(!shown.contains('{') && !shown.contains('}'), "{shown}");
        let variant = sent.name.rsplit('.').next().unwrap_or_default();
        assert!(format!("{error:?}").contains(variant), "{error:?}");
    }
}
