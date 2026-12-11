use std::net::IpAddr;
use std::sync::Arc;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use virtax_cluster::configuration::SecretKey;
use virtax_cluster::proto::{self, learner};
use virtax_cluster::{NodeAddress, NodeName, Repository, kek};
use virtax_machine::proto::device;
use virtax_machine::{MachineId, Phase};

use crate::addresses::AddressBlock;
use crate::state::{
    Certificate, CertificateId, Challenge, DnsName, DnsRecord, Gateway, GatewayId, Held, Host,
    HostId, HostName, HostTarget, Learned, Machine, Mode, Net, NotAName, OwnName, PortTarget,
    Program, Protocol, PublicPort, Range, RangeConfig, RangeName, RangeUse, RecordKind, Span,
    SshKey, SshKeyId, View, Worker, Zone, ZoneId,
};

fn current(repository: &Repository, kek: Option<&SecretKey>, ranges: &[RangeConfig]) -> View {
    let (at, _) = repository.agreed();
    configured(
        View {
            at: at.0,
            ..view(&repository.merged(), kek)
        },
        ranges,
    )
}

pub fn configured(view: View, ranges: &[RangeConfig]) -> View {
    let ranges = ranges
        .iter()
        .map(|configured| Range {
            name: configured.name.clone(),
            range_use: configured.range_use,
            blocks: configured.blocks.clone(),
            only: configured.only.clone(),
            held: view
                .ranges
                .iter()
                .filter(|range| range.name == configured.name)
                .flat_map(|range| range.held.iter().cloned())
                .filter(|held| {
                    configured
                        .blocks
                        .iter()
                        .any(|block| block.contains(held.address))
                })
                .collect(),
        })
        .collect();
    View { ranges, ..view }
}

pub fn learn(
    repository: Arc<Repository>,
    kek: Option<SecretKey>,
    ranges: Vec<RangeConfig>,
    stop: CancellationToken,
) -> Learned {
    let (send, learned) = watch::channel(Arc::new(current(&repository, kek.as_ref(), &ranges)));
    let Some(mut moves) = repository.moves() else {
        return learned;
    };
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                moved = moves.moved() => if moved.is_none() {
                    return;
                },
            }
            let view = current(&repository, kek.as_ref(), &ranges);
            tracing::info!(
                at = view.at,
                hosts = view.hosts.len(),
                gateways = view.gateways.len(),
                zones = view.zones.len(),
                machines = view.machines.len(),
                "learned the cluster's state"
            );
            send.send_replace(Arc::new(view));
        }
    });
    learned
}

pub fn view(state: &virtax_cluster::state::State, kek: Option<&SecretKey>) -> View {
    View {
        ranges: state.ranges.iter().filter_map(range).collect(),
        workers: state
            .table::<virtax_cluster::state::Members>()
            .in_order()
            .filter_map(worker)
            .collect(),
        machines: state.machines.iter().map(machine).collect(),
        hosts: state.hosts.iter().filter_map(host).collect(),
        zones: state.zones.iter().filter_map(zone).collect(),
        certificates: state
            .certificates
            .iter()
            .filter_map(|kept| certificate(kept, &state.stores, kek))
            .collect(),
        gateways: state
            .gateways
            .iter()
            .filter_map(|kept| gateway(kept, kek))
            .collect(),
        challenges: state
            .challenges
            .iter()
            .map(|challenge| Challenge {
                token: challenge.token.clone(),
                answer: challenge.answer.clone(),
            })
            .collect(),
        ports: state.ports.iter().filter_map(port).collect(),
        ingresses: state
            .table::<virtax_cluster::state::Members>()
            .in_order()
            .filter_map(ingress)
            .collect(),
        own_names: state.own_names.iter().filter_map(own_name).collect(),
        at: 0,
    }
}

fn own_name(own: &proto::OwnName) -> Option<OwnName> {
    let read = (|| {
        Ok::<_, String>(OwnName {
            program: match own.program() {
                proto::own_name::Program::Api => Program::Api,
                proto::own_name::Program::Console => Program::Console,
            },
            hostname: own
                .hostname
                .parse()
                .map_err(|error: NotAName| error.to_string())?,
            certificate: CertificateId::from(own.certificate.as_str()),
            from: from(&own.from).map_err(|error| error.to_string())?,
        })
    })();
    skipped("own name", &own.hostname, read)
}

fn ingress(member: &proto::Member) -> Option<Worker> {
    match member.node.as_ref()?.kind.as_ref()? {
        learner::Kind::Ingress(ingress) => Some(Worker {
            name: NodeName::from(ingress.name.clone()),
            at: NodeAddress::from(ingress.at.clone()),
        }),
        learner::Kind::Worker(_) => None,
    }
}

fn port(port: &proto::PublicPort) -> Option<PublicPort> {
    let read = (|| {
        Ok::<_, String>(PublicPort {
            address: address(&port.address)?,
            port: u16::try_from(port.port).map_err(|_| format!("not a port: {}", port.port))?,
            protocol: match port.protocol() {
                proto::Protocol::Tcp => Protocol::Tcp,
                proto::Protocol::Udp => Protocol::Udp,
            },
            to: port
                .to
                .as_ref()
                .map(|to| {
                    Ok::<_, String>(PortTarget {
                        machine: MachineId::from(to.machine.as_str()),
                        net: to.net.clone(),
                        port: u16::try_from(to.port)
                            .map_err(|_| format!("not a port: {}", to.port))?,
                    })
                })
                .transpose()?,
            from: from(&port.from).map_err(|error| error.to_string())?,
        })
    })();
    skipped("public port", &port.id, read)
}

fn skipped<T, E: std::fmt::Display>(what: &str, id: &str, read: Result<T, E>) -> Option<T> {
    read.map_err(|error| tracing::warn!(what, id, %error, "left out of what this node serves"))
        .ok()
}

fn blocks(written: &[String]) -> Result<Vec<AddressBlock>, crate::addresses::NotABlock> {
    written.iter().map(|block| block.parse()).collect()
}

fn from(written: &[String]) -> Result<Option<Vec<AddressBlock>>, crate::addresses::NotABlock> {
    match written {
        [] => Ok(None),
        written => blocks(written).map(Some),
    }
}

fn address(written: &str) -> Result<IpAddr, String> {
    written
        .parse()
        .map_err(|_| format!("not an address: {written}"))
}

fn range(range: &proto::Range) -> Option<Range> {
    let read = (|| {
        Ok::<_, String>(Range {
            name: RangeName::from(range.name.as_str()),
            range_use: match range.r#use() {
                proto::RangeUse::Ports => RangeUse::Ports,
                proto::RangeUse::Hosts => RangeUse::Hosts,
            },
            blocks: blocks(&range.blocks).map_err(|error| error.to_string())?,
            only: range
                .only
                .iter()
                .map(|span| {
                    Ok::<_, String>(Span {
                        from: u16::try_from(span.from)
                            .map_err(|_| format!("not a port: {}", span.from))?,
                        to: u16::try_from(span.to)
                            .map_err(|_| format!("not a port: {}", span.to))?,
                    })
                })
                .collect::<Result<_, _>>()?,
            held: range
                .held
                .iter()
                .map(|held| {
                    Ok(Held {
                        address: address(&held.address)?,
                        by: NodeName::from(held.by.clone()),
                    })
                })
                .collect::<Result<_, String>>()?,
        })
    })();
    skipped("range", &range.name, read)
}

fn worker(member: &proto::Member) -> Option<Worker> {
    match member.node.as_ref()?.kind.as_ref()? {
        learner::Kind::Worker(worker) => Some(Worker {
            name: NodeName::from(worker.name.clone()),
            at: NodeAddress::from(worker.at.clone()),
        }),
        learner::Kind::Ingress(_) => None,
    }
}

fn machine(placed: &proto::Placed) -> Machine {
    let nets: Vec<&virtax_machine::proto::NetDevice> = placed
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Net(net)) => Some(net),
            _ => None,
        })
        .collect();
    let first = nets.first();
    Machine {
        id: MachineId::from(placed.id.as_str()),
        address: first
            .and_then(|net| net.address.as_deref())
            .and_then(|written| written.parse().ok()),
        on: placed.on.clone().map(NodeName::from),
        phase: match placed.phase() {
            virtax_machine::proto::Phase::Stopped => Phase::Stopped,
            virtax_machine::proto::Phase::Running => Phase::Running,
            virtax_machine::proto::Phase::Paused => Phase::Paused,
            virtax_machine::proto::Phase::Hibernated => Phase::Hibernated,
        },
        wanted: Some(match placed.wanted() {
            virtax_machine::proto::Phase::Stopped => Phase::Stopped,
            virtax_machine::proto::Phase::Running => Phase::Running,
            virtax_machine::proto::Phase::Paused => Phase::Paused,
            virtax_machine::proto::Phase::Hibernated => Phase::Hibernated,
        }),
        nets: nets
            .iter()
            .map(|net| Net {
                name: net.name.clone(),
                network: net.network.clone(),
                address: net
                    .address
                    .as_deref()
                    .and_then(|written| written.parse().ok()),
            })
            .collect(),
    }
}

fn host(host: &proto::Host) -> Option<Host> {
    let read = (|| {
        let certificate = || {
            host.certificate
                .as_deref()
                .map(CertificateId::from)
                .ok_or_else(|| "an http or tls host has no certificate".to_owned())
        };
        Ok::<_, String>(Host {
            id: HostId::from(host.id.as_str()),
            hostname: HostName::try_from(host.hostname.clone())
                .map_err(|error| error.to_string())?,
            mode: match host.mode() {
                proto::Mode::Http => Mode::Http {
                    certificate: certificate()?,
                },
                proto::Mode::Tls => Mode::Tls {
                    certificate: certificate()?,
                },
                proto::Mode::Pass => Mode::Pass,
            },
            to: host
                .to
                .as_ref()
                .map(|to| {
                    Ok::<_, String>(HostTarget {
                        machine: MachineId::from(to.machine.as_str()),
                        port: u16::try_from(to.port)
                            .map_err(|_| format!("not a port: {}", to.port))?,
                    })
                })
                .transpose()?,
            from: from(&host.from).map_err(|error| error.to_string())?,
            proxy_protocol: host.proxy_protocol.unwrap_or(false),
            wakes: host.wakes,
        })
    })();
    skipped("host", &host.id, read)
}

fn zone(zone: &proto::Zone) -> Option<Zone> {
    let read = (|| {
        Ok::<_, String>(Zone {
            id: ZoneId::from(zone.id.as_str()),
            domain: zone
                .domain
                .parse::<DnsName>()
                .map_err(|error| error.to_string())?,
            name_servers: zone
                .name_servers
                .iter()
                .map(|name| name.parse::<DnsName>().map_err(|error| error.to_string()))
                .collect::<Result<_, _>>()?,
            records: zone
                .records
                .iter()
                .map(|record| {
                    Ok(DnsRecord {
                        name: HostName::try_from(record.name.clone())
                            .map_err(|error| error.to_string())?,
                        kind: match record.kind() {
                            proto::RecordKind::A => RecordKind::A,
                            proto::RecordKind::Aaaa => RecordKind::Aaaa,
                            proto::RecordKind::Cname => RecordKind::Cname,
                            proto::RecordKind::Txt => RecordKind::Txt,
                            proto::RecordKind::Mx => RecordKind::Mx,
                            proto::RecordKind::Caa => RecordKind::Caa,
                        },
                        values: record.values.clone(),
                        ttl: u32::try_from(record.ttl).unwrap_or(u32::MAX),
                    })
                })
                .collect::<Result<_, String>>()?,
        })
    })();
    skipped("zone", &zone.id, read)
}

fn opened(kek: Option<&SecretKey>, sealed: &[u8]) -> Result<String, String> {
    let kek = kek.ok_or_else(|| "the configuration has no kek".to_owned())?;
    let plain = kek::open(kek, sealed).map_err(|error| error.to_string())?;
    String::from_utf8(plain).map_err(|_| "the key is not PEM".to_owned())
}

fn secret(
    stores: &[proto::KeptStore],
    kek: Option<&SecretKey>,
    reference: Option<&virtax_machine::proto::SecretRef>,
) -> Result<String, String> {
    let reference = reference.ok_or_else(|| "a secret is not named".to_owned())?;
    let sealed = stores
        .iter()
        .find(|kept| {
            kept.store
                .as_ref()
                .is_some_and(|store| store.id == reference.store)
        })
        .and_then(|kept| kept.sealed.get(&reference.name))
        .ok_or_else(|| format!("no secret {}/{}", reference.store, reference.name))?;
    opened(kek, sealed)
}

fn certificate(
    kept: &proto::KeptCertificate,
    stores: &[proto::KeptStore],
    kek: Option<&SecretKey>,
) -> Option<Certificate> {
    let described = kept.certificate.as_ref()?;
    let read = (|| {
        let (chain, key) = match &described.source {
            Some(proto::certificate::Source::Secrets(secrets)) => (
                secret(stores, kek, secrets.certificate.as_ref())?,
                secret(stores, kek, secrets.key.as_ref())?,
            ),
            Some(proto::certificate::Source::Issuer(_)) | None => {
                if kept.chain.is_empty() || kept.key.is_empty() {
                    return Err("not issued".to_owned());
                }
                (kept.chain.clone(), opened(kek, &kept.key)?)
            }
        };
        Ok::<_, String>(Certificate {
            id: CertificateId::from(described.id.as_str()),
            hostnames: described
                .hostnames
                .iter()
                .map(|name| HostName::try_from(name.clone()).map_err(|error| error.to_string()))
                .collect::<Result<_, _>>()?,
            chain,
            key,
        })
    })();
    skipped("certificate", &described.id, read)
}

fn gateway(kept: &proto::KeptGateway, kek: Option<&SecretKey>) -> Option<Gateway> {
    let described = kept.gateway.as_ref()?;
    let read = (|| {
        Ok::<_, String>(Gateway {
            id: GatewayId::from(described.id.as_str()),
            address: address(&described.address)?,
            port: u16::try_from(described.port)
                .map_err(|_| format!("not a port: {}", described.port))?,
            to: described.to.as_deref().map(MachineId::from),
            from: from(&described.from).map_err(|error| error.to_string())?,
            host_key: opened(kek, &kept.host_key)?,
            keys: described
                .keys
                .iter()
                .map(|key| SshKey {
                    id: SshKeyId::from(key.id.as_str()),
                    key: key.key.clone(),
                    users: (!key.users.is_empty()).then(|| key.users.clone()),
                })
                .collect(),
        })
    })();
    skipped("gateway", &described.id, read)
}

#[cfg(test)]
mod nothing_tests;

#[cfg(test)]
mod tests {
    use virtax_machine::proto::{Device, NetDevice, Shape};

    use super::*;

    /// A state of `rest` with `members` put in their order.
    fn with_members(
        mut state: virtax_cluster::state::State,
        members: impl IntoIterator<Item = proto::Member>,
    ) -> virtax_cluster::state::State {
        for member in members {
            let Ok(_) = state.put::<virtax_cluster::state::Members>(member);
        }
        state
    }

    fn kek() -> SecretKey {
        toml::Value::String("kek".to_owned()).try_into().unwrap()
    }

    fn state() -> virtax_cluster::state::State {
        let kek = kek();
        with_members(
            virtax_cluster::state::State::from(proto::State {
                ranges: vec![proto::Range {
                    name: "web".to_owned(),
                    r#use: proto::RangeUse::Hosts.into(),
                    blocks: vec!["198.51.100.0/28".to_owned()],
                    held: vec![proto::range::Held {
                        address: "198.51.100.1".to_owned(),
                        by: "ingress-0".to_owned(),
                    }],
                    only: Vec::new(),
                }],
                machines: vec![proto::Placed {
                    id: "m1".to_owned(),
                    shape: Some(Shape {
                        devices: vec![Device {
                            kind: Some(device::Kind::Net(NetDevice {
                                name: "eth0".to_owned(),
                                address: Some("10.1.0.2".to_owned()),
                                ..Default::default()
                            })),
                        }],
                        ..Default::default()
                    }),
                    on: Some("worker-0".to_owned()),
                    phase: virtax_machine::proto::Phase::Running.into(),
                    ..Default::default()
                }],
                hosts: vec![
                    proto::Host {
                        id: "h1".to_owned(),
                        hostname: "*.app.example.test".to_owned(),
                        mode: proto::Mode::Http.into(),
                        to: Some(proto::HostTarget {
                            machine: "m1".to_owned(),
                            port: 8080,
                        }),
                        certificate: Some("c1".to_owned()),
                        ..Default::default()
                    },
                    proto::Host {
                        id: "h2".to_owned(),
                        hostname: "broken.example.test".to_owned(),
                        mode: proto::Mode::Tls.into(),
                        ..Default::default()
                    },
                ],
                certificates: vec![proto::KeptCertificate {
                    certificate: Some(proto::Certificate {
                        id: "c1".to_owned(),
                        hostnames: vec!["*.app.example.test".to_owned()],
                        ..Default::default()
                    }),
                    key: kek::seal(&kek, b"KEY PEM").unwrap(),
                    chain: "CHAIN PEM".to_owned(),
                    ..Default::default()
                }],
                gateways: vec![proto::KeptGateway {
                    gateway: Some(proto::Gateway {
                        id: "g1".to_owned(),
                        address: "198.51.100.4".to_owned(),
                        port: 2200,
                        to: Some("m1".to_owned()),
                        keys: vec![proto::SshKey {
                            id: "k1".to_owned(),
                            key: "ssh-ed25519 AAAA".to_owned(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    host_key: kek::seal(&kek, b"HOST KEY PEM").unwrap(),
                }],
                zones: vec![proto::Zone {
                    id: "z1".to_owned(),
                    domain: "example.test".to_owned(),
                    name_servers: vec!["ns1.example.test".to_owned()],
                    records: vec![proto::DnsRecord {
                        name: "*.app.example.test".to_owned(),
                        kind: proto::RecordKind::A.into(),
                        values: vec!["198.51.100.1".to_owned()],
                        ttl: 60,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                challenges: vec![proto::Http01 {
                    token: "t".to_owned(),
                    answer: "t.print".to_owned(),
                    hostname: "a.example.test".to_owned(),
                    certificate: String::new(),
                }],
                own_names: vec![
                    proto::OwnName {
                        program: proto::own_name::Program::Api.into(),
                        hostname: "api.example.test".to_owned(),
                        certificate: "c1".to_owned(),
                        from: vec!["192.0.2.0/24".to_owned()],
                    },
                    proto::OwnName {
                        program: proto::own_name::Program::Console.into(),
                        hostname: "not a name".to_owned(),
                        certificate: "c1".to_owned(),
                        from: Vec::new(),
                    },
                ],
                ..Default::default()
            }),
            vec![proto::Member {
                node: Some(proto::Learner {
                    kind: Some(learner::Kind::Worker(proto::Worker {
                        name: "worker-0".to_owned(),
                        at: "10.0.0.7".to_owned(),
                    })),
                }),
                ..Default::default()
            }],
        )
    }

    #[test]
    fn reads_what_the_ingress_serves_from_the_clusters_state() {
        let view = view(&state(), Some(&kek()));
        let node = NodeName::from("ingress-0".to_owned());
        assert_eq!(
            view.held_by(&node).collect::<Vec<_>>(),
            vec![("198.51.100.1".parse().unwrap(), RangeUse::Hosts)]
        );
        let machine = view.machine(&MachineId::from("m1")).unwrap();
        assert_eq!(machine.address, Some("10.1.0.2".parse().unwrap()));
        assert_eq!(machine.phase, Phase::Running);
        assert_eq!(
            view.worker(&NodeName::from("worker-0".to_owned()))
                .unwrap()
                .at
                .as_str(),
            "10.0.0.7"
        );
        assert_eq!(view.hosts.len(), 1);
        let host = view
            .host_for(&"b.app.example.test".parse().unwrap())
            .unwrap();
        assert_eq!(
            host.mode,
            Mode::Http {
                certificate: CertificateId::from("c1")
            }
        );
        let certificate = view.certificate(&CertificateId::from("c1")).unwrap();
        assert_eq!(certificate.key, "KEY PEM");
        assert_eq!(certificate.chain, "CHAIN PEM");
        assert_eq!(view.gateways[0].host_key, "HOST KEY PEM");
        assert_eq!(view.gateways[0].keys[0].users, None);
        assert_eq!(view.zones[0].records.len(), 1);
        assert_eq!(view.challenge("t").unwrap().answer, "t.print");
        assert_eq!(view.own_names.len(), 1);
        let api = &view.own_names[0];
        assert_eq!(api.program, Program::Api);
        assert_eq!(api.certificate, CertificateId::from("c1"));
        assert_eq!(api.from.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn takes_what_a_range_is_from_the_configuration_and_only_who_holds_it_from_the_state() {
        let mut state = state();
        state.ranges[0].r#use = proto::RangeUse::Ports.into();
        state.ranges[0].blocks.clear();
        state.ranges[0].held.push(proto::range::Held {
            address: "203.0.113.9".to_owned(),
            by: "ingress-0".to_owned(),
        });
        let ranges = vec![RangeConfig {
            name: RangeName::from("web"),
            range_use: RangeUse::Hosts,
            blocks: vec!["198.51.100.0/28".parse().unwrap()],
            only: Vec::new(),
        }];
        let view = configured(view(&state, Some(&kek())), &ranges);
        let node = NodeName::from("ingress-0".to_owned());
        assert_eq!(
            view.held_by(&node).collect::<Vec<_>>(),
            vec![("198.51.100.1".parse().unwrap(), RangeUse::Hosts)]
        );
    }

    #[test]
    fn reads_a_certificate_made_elsewhere_from_its_secrets() {
        let kek = kek();
        let mut state = state();
        state.certificates[0].chain.clear();
        state.certificates[0].key.clear();
        state.certificates[0].certificate.as_mut().unwrap().source = Some(
            proto::certificate::Source::Secrets(proto::certificate::FromSecrets {
                certificate: Some(virtax_machine::proto::SecretRef {
                    store: "sto_1".to_owned(),
                    name: "cert".to_owned(),
                }),
                key: Some(virtax_machine::proto::SecretRef {
                    store: "sto_1".to_owned(),
                    name: "key".to_owned(),
                }),
            }),
        );
        state.stores.push(proto::KeptStore {
            store: Some(virtax_machine::proto::SecretStore {
                id: "sto_1".to_owned(),
                ..Default::default()
            }),
            sealed: [
                ("cert".to_owned(), kek::seal(&kek, b"SECRET CHAIN").unwrap()),
                ("key".to_owned(), kek::seal(&kek, b"SECRET KEY").unwrap()),
            ]
            .into(),
            set: Default::default(),
        });
        let view = view(&state, Some(&kek));
        let certificate = view.certificate(&CertificateId::from("c1")).unwrap();
        assert_eq!(certificate.chain, "SECRET CHAIN");
        assert_eq!(certificate.key, "SECRET KEY");
    }

    #[test]
    fn leaves_out_keys_it_cannot_open() {
        let other: SecretKey = toml::Value::String("other".to_owned()).try_into().unwrap();
        let view = view(&state(), Some(&other));
        assert!(view.certificates.is_empty());
        assert!(view.gateways.is_empty());
        assert_eq!(view.hosts.len(), 1);
    }
}
