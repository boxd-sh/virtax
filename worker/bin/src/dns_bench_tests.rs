//! The resolver's rate, as the nightly's network stage measures it from a
//! machine: worker/try/net-paths.py's dns probe asks one question at a time,
//! as fast as it is answered, from an asking machine's own address. A bench
//! that says figures and judges nothing: run alone, as root, on each build
//! compared.

use std::process::Command;

use super::*;

/// The cluster as the resolver reads it: the agreed state, which never
/// changes here, and nothing else.
struct Held {
    node: crate::names::NodeName,
    local: Arc<crate::state::State>,
    agreed: virtax_cluster::state::State,
    changed: watch::Sender<u64>,
}

impl Cluster for Held {
    fn node(&self) -> &crate::names::NodeName {
        &self.node
    }

    fn state(&self) -> Arc<crate::state::State> {
        Arc::clone(&self.local)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn position(&self) -> u64 {
        0
    }

    fn register(&self, _change: crate::state::Change) {}

    async fn decide(&self, _change: crate::state::Change) -> Result<(), String> {
        Ok(())
    }

    async fn grant(
        &self,
        _layer: &crate::state::AnyLayer,
    ) -> Result<crate::state::Placed, crate::state::Refused> {
        Err(crate::state::Refused::NoSuchMachine("none".into()))
    }

    async fn usage(&self, _usage: virtax_cluster::Usage) {}

    fn directory(&self, _previous: &Directory) -> Directory {
        Directory::new(&self.agreed, "worker-0")
    }
}

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("{program}: {error}"));
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn placed(id: &str, address: &str, names: &[&str]) -> cluster::Placed {
    cluster::Placed {
        id: id.into(),
        phase: model::Phase::Running.into(),
        on: Some("worker-0".into()),
        shape: Some(model::Shape {
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Net(model::NetDevice {
                    scope: None,
                    name: "eth0".into(),
                    network: "net_a".into(),
                    address: Some(address.into()),
                    egress: Some(model::Egress {
                        egress: Some(model::egress::Egress::Everything(true)),
                    }),
                    names: names.iter().map(|name| (*name).to_owned()).collect(),
                })),
            }],
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The nightly's `b-for-np-a`: a machine asks its worker for a net's name on
/// its own network; and, where the build answers the cluster's zones, a
/// zone's host. Each for five seconds, three times.
#[test]
#[ignore = "a bench: needs root, run alone"]
fn the_resolvers_rate_for_a_nets_name_and_a_zones_name() {
    let (resolver, asker) = ("vxdns-r", "vxdns-a");
    for ns in [resolver, asker] {
        let _ = Command::new("ip").args(["netns", "del", ns]).status();
        run("ip", &["netns", "add", ns]);
    }
    run(
        "ip",
        &[
            "link", "add", "vxr", "netns", resolver, "type", "veth", "peer", "name", "vxa",
            "netns", asker,
        ],
    );
    for (ns, card, address) in [
        (resolver, "vxr", "10.64.0.1/24"),
        (asker, "vxa", "10.64.0.6/24"),
    ] {
        run("ip", &["-n", ns, "addr", "add", address, "dev", card]);
        run("ip", &["-n", ns, "link", "set", card, "up"]);
        run("ip", &["-n", ns, "link", "set", "lo", "up"]);
    }
    let mut agreed = crate::machines_held::with(
        cluster::State::default(),
        vec![
            placed("mch_a", "10.64.0.2", &["np-a.netpaths.test"]),
            placed("mch_b", "10.64.0.6", &[]),
        ],
    );
    let _ = agreed.put::<virtax_cluster::state::Zones>(cluster::Zone {
        id: "z1".into(),
        domain: "cluster.test".into(),
        name_servers: vec!["ns1.cluster.test".into()],
        records: vec![cluster::DnsRecord {
            name: "web.cluster.test".into(),
            kind: cluster::RecordKind::A.into(),
            values: vec!["198.51.100.10".into()],
            ttl: 60,
            ..Default::default()
        }],
        ..Default::default()
    });
    let held = Arc::new(Held {
        node: "worker-0".into(),
        local: Arc::new(crate::state::State::new(1 << 26, Vec::new())),
        agreed,
        changed: watch::Sender::new(0),
    });
    let stop = CancellationToken::new();
    let serving = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let at = std::fs::File::open(format!("/run/netns/{resolver}")).expect("the namespace");
            nix::sched::setns(at, nix::sched::CloneFlags::CLONE_NEWNET).expect("into it");
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(serve(
                Ipv4Addr::new(10, 64, 0, 1),
                None,
                vec![SocketAddr::from((Ipv4Addr::new(10, 64, 0, 9), PORT))],
                held,
                stop,
            ));
        })
    };
    std::thread::sleep(Duration::from_secs(1));
    let probe = concat!(env!("CARGO_MANIFEST_DIR"), "/../try/net-paths.py");
    for (name, want) in [
        ("np-a.netpaths.test", "10.64.0.2"),
        ("web.cluster.test", "198.51.100.10"),
    ] {
        for round in 1..=3 {
            let said = run(
                "ip",
                &[
                    "netns",
                    "exec",
                    asker,
                    "python3",
                    "-I",
                    probe,
                    "dns",
                    "10.64.0.1",
                    name,
                    want,
                    "5",
                ],
            );
            eprintln!("BENCH {name} round {round}: {}", said.trim());
        }
    }
    stop.cancel();
    let _ = serving.join();
    for ns in [resolver, asker] {
        let _ = Command::new("ip").args(["netns", "del", ns]).status();
    }
}
