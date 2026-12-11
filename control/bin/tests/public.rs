mod common;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tonic::Code;
use tonic::transport::Channel;
use virtax_cluster::proto::certificate::State as CertificateState;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::{
    Change, HostTarget, KeyTwice, Learner, Mode, NotAKey, PortTaken, ProposeRequest, Protocol,
    ReadyDisk, RecordKind, Reported, Target, Worker, change, learner, reported,
};
use virtax_cluster::{configuration::NodeKey, ports, proof::NodeProof};
use virtax_control_api::certificate::certificate_client::CertificateClient;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::disk::disk_client::DiskClient;
use virtax_control_api::gateway::gateway_client::GatewayClient;
use virtax_control_api::guest_service::guest_service_client::GuestServiceClient;
use virtax_control_api::host::host_client::HostClient;
use virtax_control_api::issuer::issuer_client::IssuerClient;
use virtax_control_api::machine::machine_client::MachineClient;
use virtax_control_api::network::network_client::NetworkClient;
use virtax_control_api::port::NotAPort;
use virtax_control_api::port::port_client::PortClient;
use virtax_control_api::range::range_client::RangeClient;
use virtax_control_api::zone::zone_client::ZoneClient;
use virtax_control_api::{
    PORT, certificate, cluster, disk, gateway, guest_service, host, issuer, machine, network, port,
    range, zone,
};
use virtax_machine::proto::{
    AddressBlocks, Described, Device, FromOci, Inside, NetDevice, PortOrRange, PortRange, Run,
    Size, Start, device, port_or_range, start,
};
use virtax_machine::refused::NotGiven;
use virtax_program::testing::{Running, loopback, tcp};

const PATIENCE: Duration = Duration::from_secs(20);
const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdBL44CUm9300laeu1jmBa6W4p7RkF0Uh43utAqf6Hk person@laptop";

fn configure(directory: &Path, address: Ipv4Addr) -> PathBuf {
    let config = directory.join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"
            name_servers = ["ns1.example.net"]
            default_issuer = "own"
            ranges = [
                {{ name = "edge", use = "ports", blocks = ["203.0.113.0/31"] }},
                {{ name = "web", use = "hosts", blocks = ["203.0.113.16"] }},
            ]

            [[common.issuers]]
            kind = "ca"
            name = "own"
            certificate = """{certificate}"""
            key = """{key}"""

            [[common.guest_services]]
            name = "agent"
            image = "registry.example.com/agent"
            command = ["agent"]
            hooks = ["after-wake"]

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            certificate = include_str!("fixtures/certificate.pem"),
            key = include_str!("fixtures/key.pem"),
            keep = directory.join("keep").display()
        ),
    )
    .expect("the configuration is written");
    config
}

async fn led(api: &Channel, proof: &virtax_control_api::proof::Proof) {
    let mut cluster = ClusterClient::with_interceptor(api.clone(), proof.clone());
    tokio::time::timeout(PATIENCE, async {
        loop {
            if let Ok(nodes) = cluster.nodes(cluster::NodesRequest {}).await
                && nodes.into_inner().leader.is_some()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a leader is elected in time");
}

fn named(name: &str) -> Option<Described> {
    Some(Described {
        name: Some(name.to_owned()),
        labels: None,
        tags: None,
    })
}

async fn machine(
    api: &Channel,
    proof: &virtax_control_api::proof::Proof,
    running: &mut Running,
    address: Ipv4Addr,
) -> String {
    let key: NodeKey = toml::Value::String("node-key".to_owned())
        .try_into()
        .expect("the machine is made");
    let nodes_at = tcp(running, SocketAddr::new(address.into(), ports::NODES)).await;
    let mut up = NodesClient::with_interceptor(nodes_at, NodeProof::new(Some(&key)).carry());
    ClusterClient::with_interceptor(api.clone(), proof.clone())
        .join(cluster::JoinRequest {
            node: Some(Learner {
                kind: Some(learner::Kind::Worker(Worker {
                    name: "worker-0".to_owned(),
                    at: "127.0.0.1".to_owned(),
                })),
            }),
            applies: None,
        })
        .await
        .expect("the machine is made");
    let network = NetworkClient::with_interceptor(api.clone(), proof.clone())
        .create(network::CreateRequest {
            described: named("front"),
            range: None,
        })
        .await
        .expect("the machine is made")
        .into_inner();
    let mut disks = DiskClient::with_interceptor(api.clone(), proof.clone());
    let made = disks
        .create(disk::CreateRequest {
            size: 1 << 30,
            described: named("root"),
        })
        .await
        .expect("the machine is made")
        .into_inner();
    up.propose(ProposeRequest {
        from: "worker-0".to_owned(),
        change: Some(Change {
            change: Some(change::Change::Reported(Reported {
                reported: Some(reported::Reported::Ready(ReadyDisk {
                    disk: made.id.clone(),
                    size: 0,
                    says: None,
                })),
                ..Default::default()
            })),
        }),
        trace: None,
    })
    .await
    .expect("the machine is made");
    disks
        .ready(disk::ReadyRequest {
            disk: made.id.clone(),
        })
        .await
        .expect("the machine is made");
    MachineClient::with_interceptor(api.clone(), proof.clone())
        .create(machine::CreateRequest {
            start: Some(Start {
                from: Some(start::From::Oci(Box::new(FromOci {
                    disk: made.id,
                    size: Some(Size {
                        cpus: 1,
                        memory: 1 << 30,
                        most: None,
                    }),
                    inside: Some(Inside {
                        run: Some(Run {
                            command: vec!["sleep".to_owned(), "infinity".to_owned()],
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                }))),
            }),
            described: named("app"),
            devices: vec![Device {
                kind: Some(device::Kind::Net(NetDevice {
                    name: "eth0".to_owned(),
                    network: network.id,
                    address: None,
                    egress: None,
                    names: Vec::new(),
                })),
            }],
            on: None,
        })
        .await
        .expect("the machine is made")
        .into_inner()
        .id
}

fn one(port: u32) -> Option<PortOrRange> {
    Some(PortOrRange {
        port_or_range: Some(port_or_range::PortOrRange::Port(port)),
    })
}

#[tokio::test]
async fn ports_gateways_zones_and_hosts_are_kept_by_the_cluster_and_refused_as_the_spec_says() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let directory = tempfile::tempdir().unwrap();
        let address = loopback();
        let config = configure(directory.path(), address);
        let mut running = Running::start(
            env!("CARGO_BIN_EXE_virtax-control"),
            &["--config", config.to_str().unwrap()],
        );
        let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
        let proof = common::operator(&config).await;
        led(&api, &proof).await;
        let app = machine(&api, &proof, &mut running, address).await;

        let mut ranges = RangeClient::with_interceptor(api.clone(), proof.clone());
        let listed = ranges
            .list(range::ListRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.ranges.len(), 2);
        let missing = ranges
            .get(range::GetRequest {
                range: "nowhere".to_owned(),
            })
            .await
            .unwrap_err();
        assert_eq!(missing.code(), Code::NotFound);

        let mut ports = PortClient::with_interceptor(api.clone(), proof.clone());
        let asking = || port::AllocateRequest {
            range: "edge".to_owned(),
            protocol: Protocol::Tcp as i32,
            address: Some("203.0.113.1".to_owned()),
            port: one(443),
            to: Some(Target {
                machine: app.clone(),
                net: "eth0".to_owned(),
                port: 8443,
            }),
            from: Some(AddressBlocks {
                blocks: vec!["198.51.100.0/24".to_owned()],
            }),
            described: named("https"),
        };
        let allocated = ports.allocate(asking()).await.unwrap().into_inner();
        assert_eq!(
            (allocated.address.as_str(), allocated.port),
            ("203.0.113.1", 443)
        );
        assert_eq!(allocated.name, "https");
        let taken = ports.allocate(asking()).await.unwrap_err();
        assert_eq!(taken.code(), Code::FailedPrecondition);
        let detail: PortTaken =
            virtax_program::failure_detail(&taken, "virtax.cluster.PortTaken").unwrap();
        assert_eq!(detail.port, 443);
        assert_eq!(detail.address.as_deref(), Some("203.0.113.1"));
        let hosts_only = ports
            .allocate(port::AllocateRequest {
                range: "web".to_owned(),
                ..asking()
            })
            .await
            .unwrap_err();
        assert_eq!(hosts_only.code(), Code::InvalidArgument);
        let listed = ports
            .list(port::ListRequest {
                machine: Some(app.clone()),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.ports, vec![allocated.clone()]);

        let mut gateways = GatewayClient::with_interceptor(api.clone(), proof.clone());
        let not_a_key = gateways
            .create(gateway::CreateRequest {
                range: "edge".to_owned(),
                keys: vec![gateway::GatewayKey {
                    key: "not a key".to_owned(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .await
            .unwrap_err();
        virtax_program::failure_detail::<NotAKey>(&not_a_key, "virtax.cluster.NotAKey").unwrap();
        let made = gateways
            .create(gateway::CreateRequest {
                range: "edge".to_owned(),
                address: Some("203.0.113.1".to_owned()),
                port: one(443),
                to: Some(app.clone()),
                described: named("shell"),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(made.code(), Code::FailedPrecondition);
        let made = gateways
            .create(gateway::CreateRequest {
                range: "edge".to_owned(),
                port: one(2222),
                to: Some(app.clone()),
                described: named("shell"),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(made.port, 2222);
        let host_key = made.host_key.clone().unwrap();
        assert!(host_key.key.starts_with("ssh-ed25519 "));
        assert!(host_key.fingerprint.starts_with("SHA256:"));
        let authorizing = || gateway::AuthorizeRequest {
            gateway: made.id.clone(),
            key: KEY.to_owned(),
            users: vec!["root".to_owned()],
            described: named("laptop"),
        };
        let key = gateways
            .authorize(authorizing())
            .await
            .unwrap()
            .into_inner();
        assert!(key.fingerprint.starts_with("SHA256:"));
        assert_eq!(key.users, ["root"]);
        let twice = gateways.authorize(authorizing()).await.unwrap_err();
        let detail: KeyTwice =
            virtax_program::failure_detail(&twice, "virtax.cluster.KeyTwice").unwrap();
        assert_eq!(detail.key, key.id);
        let kept = gateways
            .get(gateway::GetRequest {
                gateway: made.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(kept.keys, vec![key.clone()]);
        assert_eq!(kept.host_key, Some(host_key));

        let mut zones = ZoneClient::with_interceptor(api.clone(), proof.clone());
        let example = zones
            .create(zone::CreateRequest {
                domain: "example.com".to_owned(),
                described: named("example"),
            })
            .await
            .unwrap()
            .into_inner();
        assert!(example.name_servers.is_empty());
        let inside = zones
            .create(zone::CreateRequest {
                domain: "app.example.com".to_owned(),
                described: None,
            })
            .await
            .unwrap_err();
        assert_eq!(inside.code(), Code::FailedPrecondition);
        let with_record = zones
            .set(zone::SetRequest {
                zone: example.id.clone(),
                name: "www.example.com".to_owned(),
                kind: RecordKind::Cname as i32,
                values: vec!["app.example.com".to_owned()],
                ttl: 300,
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(with_record.records.len(), 1);
        let elsewhere = zones
            .set(zone::SetRequest {
                zone: example.id.clone(),
                name: "www.example.org".to_owned(),
                kind: RecordKind::Cname as i32,
                values: vec!["app.example.com".to_owned()],
                ttl: 300,
            })
            .await
            .unwrap_err();
        assert_eq!(elsewhere.code(), Code::InvalidArgument);

        let mut hosts = HostClient::with_interceptor(api.clone(), proof.clone());
        let creating = || host::CreateRequest {
            hostname: "app.example.com".to_owned(),
            mode: None,
            to: Some(HostTarget {
                machine: app.clone(),
                port: 8080,
            }),
            certificate: None,
            from: None,
            proxy_protocol: None,
            described: named("app"),
            wakes: None,
        };
        let made = hosts.create(creating()).await.unwrap().into_inner();
        assert_eq!(made.mode, Mode::Http as i32);
        assert!(made.certificate.is_some());
        assert!(!made.ready);
        let issued = CertificateClient::with_interceptor(api.clone(), proof.clone())
            .ready(certificate::ReadyRequest {
                certificate: made.certificate.clone().unwrap(),
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(issued.state(), CertificateState::Issued);
        assert_eq!(issued.hostnames, vec!["app.example.com".to_owned()]);
        let taken = hosts.create(creating()).await.unwrap_err();
        assert_eq!(taken.code(), Code::FailedPrecondition);
        let passing = hosts
            .create(host::CreateRequest {
                hostname: "pass.example.com".to_owned(),
                mode: Some(Mode::Pass as i32),
                certificate: Some(host::CertificateChoice {
                    choice: Some(host::certificate_choice::Choice::Issuer("own".to_owned())),
                }),
                ..creating()
            })
            .await
            .unwrap_err();
        assert_eq!(passing.code(), Code::InvalidArgument);
        let in_use = zones
            .remove(zone::RemoveRequest {
                zone: example.id.clone(),
            })
            .await
            .unwrap_err();
        assert_eq!(in_use.code(), Code::FailedPrecondition);
        hosts
            .remove(host::RemoveRequest {
                host: made.id.clone(),
            })
            .await
            .unwrap();
        zones
            .remove(zone::RemoveRequest {
                zone: example.id.clone(),
            })
            .await
            .unwrap();

        let issuers = IssuerClient::with_interceptor(api.clone(), proof.clone())
            .list(issuer::ListRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(issuers.default.as_deref(), Some("own"));
        assert_eq!(issuers.issuers.len(), 1);
        let agents = GuestServiceClient::with_interceptor(api.clone(), proof.clone())
            .list(guest_service::ListRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(agents.guest_services[0].name, "agent");

        drop((ranges, ports, gateways, zones, hosts));
        drop(api);
        assert!(running.stop().await.success());
    })
    .await
    .expect("the test finishes within two minutes");
}

fn span(from: u32, to: u32) -> Option<PortOrRange> {
    Some(PortOrRange {
        port_or_range: Some(port_or_range::PortOrRange::Ports(PortRange { from, to })),
    })
}

fn not_a_port<T: std::fmt::Debug>(answered: Result<tonic::Response<T>, tonic::Status>) -> NotAPort {
    let refused = answered.expect_err("a number that is not a port is refused");
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
    assert_eq!(
        refused.message(),
        "this is not a port, or not a span of ports"
    );
    virtax_program::failure_detail::<NotAPort>(&refused, "virtax.control.port.NotAPort")
        .expect("the refusal carries what was asked")
}

fn not_given<T: std::fmt::Debug>(answered: Result<tonic::Response<T>, tonic::Status>) -> String {
    let refused = answered.expect_err("a port of nothing is refused");
    virtax_program::failure_detail::<NotGiven>(&refused, "virtax.NotGiven")
        .expect("a port of nothing is not given")
        .field
}

fn lone(port: u32) -> NotAPort {
    NotAPort {
        port: Some(port),
        ports: None,
    }
}

fn spanned(from: u32, to: u32) -> NotAPort {
    NotAPort {
        port: None,
        ports: Some(PortRange { from, to }),
    }
}

async fn agreed(api: &Channel, proof: &virtax_control_api::proof::Proof) -> u64 {
    let made = NetworkClient::with_interceptor(api.clone(), proof.clone())
        .create(network::CreateRequest {
            described: None,
            range: None,
        })
        .await
        .expect("a network")
        .into_inner();
    let mut events = ClusterClient::with_interceptor(api.clone(), proof.clone())
        .events(cluster::EventsRequest {
            after: Some(0),
            ..Default::default()
        })
        .await
        .expect("the events")
        .into_inner();
    loop {
        let event = events
            .message()
            .await
            .expect("an event")
            .expect("the events go on");
        if let Some(cluster::event::What::NetworkCreated(created)) = &event.what
            && created.network == made.id
        {
            return event.at;
        }
    }
}

#[tokio::test]
async fn a_number_that_is_not_a_port_is_refused_where_it_arrives_and_nothing_is_proposed() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let directory = tempfile::tempdir().unwrap();
        let address = loopback();
        let config = configure(directory.path(), address);
        let mut running = Running::start(
            env!("CARGO_BIN_EXE_virtax-control"),
            &["--config", config.to_str().unwrap()],
        );
        let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
        let proof = common::operator(&config).await;
        led(&api, &proof).await;
        let app = machine(&api, &proof, &mut running, address).await;
        let mut ports = PortClient::with_interceptor(api.clone(), proof.clone());
        let mut gateways = GatewayClient::with_interceptor(api.clone(), proof.clone());
        let mut hosts = HostClient::with_interceptor(api.clone(), proof.clone());
        let target = |port: u32| {
            Some(Target {
                machine: app.clone(),
                net: "eth0".to_owned(),
                port,
            })
        };
        let host_target = |port: u32| {
            Some(HostTarget {
                machine: app.clone(),
                port,
            })
        };
        let allocating = |port: Option<PortOrRange>, to: Option<Target>| port::AllocateRequest {
            range: "edge".to_owned(),
            protocol: Protocol::Tcp as i32,
            port,
            to,
            ..Default::default()
        };
        let creating = |port: Option<PortOrRange>| gateway::CreateRequest {
            range: "edge".to_owned(),
            port,
            ..Default::default()
        };
        let hosting = |to: Option<HostTarget>| host::CreateRequest {
            hostname: "app.example.com".to_owned(),
            to,
            ..Default::default()
        };
        let public = ports
            .allocate(allocating(one(8080), target(80)))
            .await
            .unwrap()
            .into_inner();
        let host = hosts
            .create(hosting(host_target(8080)))
            .await
            .unwrap()
            .into_inner();
        let pointing = |to: Option<Target>| port::PointRequest {
            port: public.id.clone(),
            to,
        };
        let repointing = |to: Option<HostTarget>| host::PointRequest {
            host: host.id.clone(),
            to,
        };

        let before = agreed(&api, &proof).await;
        let asked = [
            (one(65536), lone(65536)),
            (one(70000), lone(70000)),
            (span(100, 50), spanned(100, 50)),
            (span(65000, 65536), spanned(65000, 65536)),
        ];
        for (port, refused) in asked {
            assert_eq!(
                not_a_port(ports.allocate(allocating(port, target(80))).await),
                refused
            );
            assert_eq!(not_a_port(gateways.create(creating(port)).await), refused);
        }
        for number in [65536, 70000] {
            assert_eq!(
                not_a_port(ports.allocate(allocating(None, target(number))).await),
                lone(number)
            );
            assert_eq!(
                not_a_port(ports.point(pointing(target(number))).await),
                lone(number)
            );
            assert_eq!(
                not_a_port(hosts.create(hosting(host_target(number))).await),
                lone(number)
            );
            assert_eq!(
                not_a_port(hosts.point(repointing(host_target(number))).await),
                lone(number)
            );
        }
        assert_eq!(
            not_a_port(
                hosts
                    .create(host::CreateRequest {
                        mode: Some(Mode::Pass as i32),
                        certificate: Some(host::CertificateChoice {
                            choice: Some(host::certificate_choice::Choice::Issuer(
                                "nobody".to_owned()
                            )),
                        }),
                        to: Some(HostTarget {
                            machine: "mch_none".to_owned(),
                            port: 70000,
                        }),
                        ..hosting(None)
                    })
                    .await
            ),
            lone(70000)
        );
        assert_eq!(
            not_given(ports.allocate(allocating(one(0), target(80))).await),
            "port.port"
        );
        assert_eq!(
            not_given(ports.allocate(allocating(one(70000), target(0))).await),
            "to.port"
        );
        assert_eq!(
            not_given(gateways.create(creating(span(0, 70000))).await),
            "port.ports.from"
        );
        assert_eq!(not_given(ports.point(pointing(target(0))).await), "to.port");
        assert_eq!(
            not_given(hosts.create(hosting(host_target(0))).await),
            "to.port"
        );
        assert_eq!(
            not_given(hosts.point(repointing(host_target(0))).await),
            "to.port"
        );
        let after = agreed(&api, &proof).await;
        assert_eq!(after, before + 1, "nothing refused was proposed");

        ports
            .allocate(allocating(span(65000, 65535), target(65535)))
            .await
            .unwrap();
        ports.point(pointing(target(65535))).await.unwrap();
        gateways.create(creating(one(65535))).await.unwrap();
        hosts
            .create(host::CreateRequest {
                hostname: "edge.example.com".to_owned(),
                ..hosting(host_target(65535))
            })
            .await
            .unwrap();
        hosts.point(repointing(host_target(1))).await.unwrap();
    })
    .await
    .expect("the test ends in time");
}
