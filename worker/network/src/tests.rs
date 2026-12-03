mod edge;

use std::ffi::CString;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aya::programs::tc::{SchedClassifier, TcAttachType};
use netlink_packet_core::Nla;
use netlink_packet_route::link::{InfoData, InfoTun, LinkAttribute, LinkFlags, LinkInfo};
use virtax_network_maps::{self as maps, Address, names};

use crate::netlink::{Change, Netlink};
use crate::network::{TAPS, table};
use crate::{
    Action, Block, CardName, DEVICE, Egress, Error, HostKind, HostRoute, NetRoute, Network,
    NetworkId, Outside, Place, Ports, Position, Protocol, ReplyRoute, Routes, Rule, Settings,
    TUNNEL, TapName, Transport, entries, system,
};

const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
const THIS: Ipv4Addr = Ipv4Addr::new(10, 50, 0, 1);
const OTHER: Ipv4Addr = Ipv4Addr::new(10, 50, 0, 2);
const INGRESS: Ipv4Addr = Ipv4Addr::new(10, 50, 0, 9);

struct Pins(PathBuf);

impl Drop for Pins {
    fn drop(&mut self) {
        if self.0.exists() {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }
}

fn mount_bpf() {
    let bpf = Path::new("/sys/fs/bpf");
    if system::is_bpf(bpf).expect("/sys/fs/bpf can be read") {
        return;
    }
    let target = CString::new("/sys/fs/bpf").expect("no NUL");
    let kind = CString::new("bpf").expect("no NUL");
    // SAFETY: every pointer is a NUL-terminated string that lives across the call, and no data is passed.
    let mounted = unsafe {
        libc::mount(
            kind.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    assert!(
        mounted == 0 || system::is_bpf(bpf).expect("/sys/fs/bpf can be read"),
        "mounting bpf on /sys/fs/bpf: {}",
        io::Error::last_os_error()
    );
}

fn dummies() -> bool {
    let mut netlink = Netlink::open().expect("a netlink socket");
    let made = netlink.make("vx-probe", crate::netlink::Kind::Dummy);
    if let Some(index) = system::index("vx-probe") {
        netlink.remove(index).expect("the probe removed");
    }
    made.is_ok()
}

fn isolated<T: Send>(name: &str, test: impl FnOnce(Settings) -> T + Send) -> T {
    mount_bpf();
    let pins = Pins(PathBuf::from(format!(
        "/sys/fs/bpf/virtax-net-test-{}-{name}",
        std::process::id()
    )));
    let settings = Settings {
        addresses: "10.0.0.0/16".parse().expect("a block"),
        gateway: GATEWAY,
        this: THIS,
        mtu: 1450,
        name_servers: vec![Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)],
        underlay: THIS,
        pins: pins.0.clone(),
        outside: None,
        edges: Vec::new(),
    };
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: unshare touches no memory; CLONE_NEWNET moves only this thread to a network namespace of its own.
                let unshared = unsafe { libc::unshare(libc::CLONE_NEWNET) };
                assert_eq!(unshared, 0, "unshare: {}", io::Error::last_os_error());
                std::fs::write("/proc/sys/net/ipv4/conf/all/rp_filter", "1")
                    .expect("the namespace checks every packet's way back strictly");
                let mut netlink = Netlink::open().expect("a netlink socket");
                let lo = system::index("lo").expect("lo");
                netlink.set(lo, Change::Up).expect("lo up");
                netlink
                    .add_address(lo, THIS)
                    .expect("this host's address on lo");
                if !dummies() {
                    netlink
                        .make_pair(DEVICE, "virtax-net0p")
                        .expect("a pair in place of the dummy");
                    let pair = system::index(DEVICE).expect("the pair");
                    netlink
                        .without_arp(pair)
                        .expect("a pair that answers no ARP, as a dummy");
                }
                test(settings)
            })
            .join()
            .expect("the test's thread")
    })
}

fn tap(name: &str) -> TapName {
    name.parse().expect("a device name")
}

fn attached(index: u32, hook: TcAttachType) -> Vec<String> {
    let (_, programs) = SchedClassifier::query_tcx(index, hook).expect("tcx can be asked");
    programs
        .iter()
        .map(|program| program.name_as_str().unwrap_or_default().to_owned())
        .collect()
}

fn kernel_name(name: &str) -> String {
    name.chars().take(15).collect()
}

fn read<K: aya::Pod, V: aya::Pod>(network: &mut Network, name: &'static str) -> Vec<(K, V)> {
    table::<K, V>(&mut network.ebpf, name)
        .expect("the map")
        .iter()
        .collect::<Result<_, _>>()
        .expect("the map can be read")
}

fn ordered<K: aya::Pod + Ord, V: aya::Pod>(
    network: &mut Network,
    name: &'static str,
) -> Vec<(K, V)> {
    let mut entries = read::<K, V>(network, name);
    entries.sort_unstable_by_key(|entry| entry.0);
    entries
}

fn programs(hooks: &[(u32, TcAttachType)]) -> Vec<u32> {
    hooks
        .iter()
        .flat_map(|(index, hook)| {
            let (_, programs) =
                SchedClassifier::query_tcx(*index, *hook).expect("tcx can be asked");
            programs
                .iter()
                .map(|program| program.id())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_network_opens_only_with_a_gateway_among_the_hosts_of_the_range() {
    for (addresses, gateway) in [
        ("10.64.0.0/10", Ipv4Addr::new(10, 128, 0, 1)),
        ("10.64.0.0/10", Ipv4Addr::new(10, 64, 0, 0)),
        ("10.64.0.0/31", Ipv4Addr::new(10, 64, 0, 1)),
    ] {
        let opened = Network::open(Settings {
            addresses: addresses.parse().expect("a block"),
            gateway,
            this: THIS,
            mtu: 1450,
            name_servers: Vec::new(),
            underlay: THIS,
            pins: PathBuf::from("/nowhere"),
            outside: None,
            edges: Vec::new(),
        });
        assert!(
            matches!(opened, Err(Error::Gateway { .. })),
            "{addresses} {gateway}"
        );
    }
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn open_makes_the_devices_pins_the_maps_and_links_and_writes_the_configuration() {
    isolated("open", |settings| {
        let pins = settings.pins.clone();
        let mut network = Network::open(settings).expect("the network opens");
        let tunnel = system::index(TUNNEL).expect("the tunnel exists");
        let device = system::index(DEVICE).expect("the device exists");
        assert_eq!(
            attached(tunnel, TcAttachType::Ingress),
            [kernel_name("from_other_hosts")]
        );
        assert_eq!(
            attached(device, TcAttachType::Egress),
            [kernel_name("from_this_host")]
        );
        assert_eq!(
            network.netlink.addresses(device).expect("addresses"),
            [GATEWAY]
        );
        for name in [
            names::NETS,
            names::CONFIG,
            names::SEEN,
            "from_other_hosts",
            "from_this_host",
            TAPS,
        ] {
            assert!(pins.join(name).exists(), "{name} is pinned");
        }
        let map = network
            .ebpf
            .map_mut(names::CONFIG)
            .expect("the configuration");
        let config = aya::maps::Array::<_, maps::Config>::try_from(map)
            .expect("an array")
            .get(&0, 0)
            .expect("the configuration can be read");
        assert_eq!(
            config,
            maps::Config {
                gateway: GATEWAY.octets(),
                mask: [255, 255, 0, 0],
                this: THIS.octets(),
                underlay: THIS.octets(),
                tunnel,
                device,
                mtu: 1450,
                servers: 2,
                flags: 0,
                name_servers: [[1, 1, 1, 1], [8, 8, 8, 8], [0; 4], [0; 4]],
            }
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_tap_carries_its_net_and_untap_takes_it_all_away() {
    isolated("tap", |settings| {
        let pins = settings.pins.clone();
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-tap-1");
        let index = network
            .tap(&name, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        assert_eq!(system::index("vx-tap-1"), Some(index));
        let link = network.netlink.link(index).expect("the tap's link");
        assert!(link.attributes.contains(&LinkAttribute::Mtu(1450)));
        assert!(
            link.attributes
                .contains(&LinkAttribute::Address(vec![2, 0, 10, 0, 0, 1]))
        );
        assert!(link.header.flags.contains(LinkFlags::Up));
        let tun: Vec<(u16, Vec<u8>)> = link
            .attributes
            .iter()
            .filter_map(|attribute| match attribute {
                LinkAttribute::LinkInfo(infos) => Some(infos),
                _ => None,
            })
            .flatten()
            .filter_map(|info| match info {
                LinkInfo::Data(InfoData::Tun(tun)) => Some(tun),
                _ => None,
            })
            .flatten()
            .filter_map(|tun| match tun {
                InfoTun::Other(nla) => {
                    let mut value = vec![0; nla.value_len()];
                    nla.emit_value(&mut value);
                    Some((nla.kind(), value))
                }
                _ => None,
            })
            .collect();
        // IFLA_TUN_TYPE (IFF_TAP), IFLA_TUN_PI, IFLA_TUN_VNET_HDR, IFLA_TUN_PERSIST and IFLA_TUN_MULTI_QUEUE from linux/if_link.h.
        for (kind, value) in [(3, 2), (4, 0), (5, 1), (6, 1), (7, 1)] {
            assert!(
                tun.contains(&(kind, vec![value])),
                "IFLA_TUN {kind} is {value}: {tun:?}"
            );
        }
        let ipv6 = std::fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
        assert!(
            !ipv6.lines().any(|line| line.ends_with(" vx-tap-1")),
            "the tap makes no IPv6 address of its own: {ipv6}"
        );
        assert_eq!(
            attached(index, TcAttachType::Ingress),
            [kernel_name("at_the_machine")]
        );
        assert!(pins.join(TAPS).join("vx-tap-1").exists());
        let taps: Vec<(u32, maps::Tap)> = ordered(&mut network, names::TAPS);
        assert_eq!(
            taps,
            [(
                index,
                maps::Tap {
                    address: [10, 1, 2, 3]
                }
            )]
        );

        assert_eq!(
            network
                .tap(&name, Ipv4Addr::new(10, 1, 2, 3))
                .expect("again"),
            index
        );
        assert_eq!(
            attached(index, TcAttachType::Ingress),
            [kernel_name("at_the_machine")]
        );

        network.untap(&name).expect("untap");
        assert_eq!(system::index("vx-tap-1"), None);
        assert!(!pins.join(TAPS).join("vx-tap-1").exists());
        assert!(read::<u32, maps::Tap>(&mut network, names::TAPS).is_empty());
        network.untap(&name).expect("untap of what is gone");
    });
}

fn routes(first: &TapName) -> Routes {
    Routes {
        nets: vec![
            NetRoute {
                address: Ipv4Addr::new(10, 1, 2, 3),
                network: NetworkId::new("network-a"),
                place: Place::Here { tap: first.clone() },
                egress: Egress::Rules(vec![Rule {
                    action: Action::Deny,
                    to: Block::new(Ipv4Addr::new(192, 168, 0, 0), 16).expect("a block"),
                    protocol: Some(Protocol::Tcp),
                    ports: vec![
                        Ports::one(22).expect("a port"),
                        Ports::new(80, 90).expect("a span"),
                    ],
                }]),
                at: Position(5),
            },
            NetRoute {
                address: Ipv4Addr::new(10, 1, 2, 4),
                network: NetworkId::new("network-a"),
                place: Place::On { worker: OTHER },
                egress: Egress::Everything,
                at: Position(5),
            },
        ],
        hosts: vec![
            HostRoute {
                address: THIS,
                underlay: THIS,
                kind: HostKind::Worker,
            },
            HostRoute {
                address: OTHER,
                underlay: OTHER,
                kind: HostKind::Worker,
            },
            HostRoute {
                address: INGRESS,
                underlay: INGRESS,
                kind: HostKind::Ingress,
            },
        ],
        services: vec![Ipv4Addr::new(10, 0, 0, 53)],
        replies: vec![ReplyRoute {
            address: Ipv4Addr::new(10, 1, 2, 3),
            protocol: Transport::Tcp,
            port: 8080,
            ingress: INGRESS,
        }],
        public: vec![],
    }
}

fn underlay(address: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(address.octets())
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn apply_brings_every_map_the_routes_and_the_addresses_to_the_routes_given() {
    isolated("apply", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let first = tap("vx-apply");
        let index = network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        let device = system::index(DEVICE).expect("the device");
        let number = entries::number(&NetworkId::new("network-a"));
        let mut given = routes(&first);
        network.apply(&given).expect("apply");

        let nets: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        let nets: Vec<_> = nets
            .iter()
            .map(|(address, net)| {
                (
                    *address,
                    net.network,
                    net.kind,
                    net.place,
                    net.at,
                    net.moved,
                )
            })
            .collect();
        assert_eq!(
            nets,
            [
                ([10, 1, 2, 3], number, maps::place::HERE, index, 5, 0),
                (
                    [10, 1, 2, 4],
                    number,
                    maps::place::THERE,
                    underlay(OTHER),
                    5,
                    0
                ),
            ]
        );
        let hosts: Vec<(Address, maps::Host)> = ordered(&mut network, names::HOSTS);
        let kinds: Vec<_> = hosts
            .iter()
            .map(|(address, host)| (*address, host.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                (THIS.octets(), maps::host::THIS),
                (OTHER.octets(), maps::host::WORKER),
                (INGRESS.octets(), maps::host::INGRESS),
            ]
        );
        assert_eq!(
            read::<Address, maps::Host>(&mut network, names::UNDERLAYS).len(),
            3
        );
        let services: Vec<(Address, u8)> = ordered(&mut network, names::SERVICES);
        assert_eq!(services, [([10, 0, 0, 1], 1), ([10, 0, 0, 53], 1)]);
        let egress: Vec<(Address, maps::Egress)> = ordered(&mut network, names::EGRESS);
        let verdicts: Vec<_> = egress
            .iter()
            .map(|(address, egress)| (*address, egress.verdict, egress.count))
            .collect();
        assert_eq!(
            verdicts,
            [
                ([10, 1, 2, 3], maps::verdict::RULES, 2),
                ([10, 1, 2, 4], maps::verdict::EVERYTHING, 0)
            ]
        );
        let mut routed = network.netlink.routes(device).expect("routes");
        routed.sort_unstable();
        assert_eq!(
            routed,
            [Ipv4Addr::new(10, 1, 2, 3), Ipv4Addr::new(10, 1, 2, 4)]
        );
        let mut held = network.netlink.addresses(device).expect("addresses");
        held.sort_unstable();
        assert_eq!(held, [GATEWAY, Ipv4Addr::new(10, 0, 0, 53)]);

        given.nets.remove(0);
        given.nets[0].place = Place::On { worker: INGRESS };
        given.nets[0].at = Position(6);
        given.services.clear();
        given.replies.clear();
        given.hosts.remove(2);
        network.apply(&given).expect("apply again");
        let nets: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        assert_eq!(nets.len(), 1);
        assert_eq!(
            (nets[0].0, nets[0].1.place, nets[0].1.at),
            ([10, 1, 2, 4], underlay(INGRESS), 6)
        );
        assert_eq!(
            read::<Address, maps::Egress>(&mut network, names::EGRESS).len(),
            1
        );
        assert_eq!(
            read::<Address, maps::Host>(&mut network, names::HOSTS).len(),
            2
        );
        assert_eq!(
            read::<Address, u8>(&mut network, names::SERVICES),
            [([10, 0, 0, 1], 1)]
        );
        assert_eq!(
            network.netlink.routes(device).expect("routes"),
            [Ipv4Addr::new(10, 1, 2, 4)]
        );
        assert_eq!(
            network.netlink.addresses(device).expect("addresses"),
            [GATEWAY]
        );

        let older = Routes {
            nets: vec![NetRoute {
                at: Position(4),
                place: Place::On { worker: OTHER },
                ..given.nets[0].clone()
            }],
            ..given.clone()
        };
        network.apply(&older).expect("apply an older state");
        let nets: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        assert_eq!((nets[0].1.place, nets[0].1.at), (underlay(INGRESS), 6));

        let missing = Routes {
            nets: vec![
                NetRoute {
                    address: Ipv4Addr::new(10, 1, 2, 9),
                    place: Place::Here {
                        tap: tap("vx-none"),
                    },
                    ..given.nets[0].clone()
                },
                older.nets[0].clone(),
            ],
            ..given.clone()
        };
        assert!(matches!(
            network.apply(&missing),
            Err(crate::Error::NoTap(_))
        ));
        let nets: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        assert_eq!(
            nets.iter().map(|(address, _)| *address).collect::<Vec<_>>(),
            [older.nets[0].address.octets()],
            "a net whose tap is missing leaves the others routed"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_move_holds_until_the_cluster_has_the_net_in_the_same_place() {
    isolated("moved", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let first = tap("vx-moved");
        let index = network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        let given = routes(&first);
        network.apply(&given).expect("apply");
        let address = Ipv4Addr::new(10, 1, 2, 3);
        network
            .moved(address, &Place::On { worker: OTHER }, Position(6))
            .expect("moved");
        let entry = |network: &mut Network| {
            let nets: Vec<(Address, maps::Net)> = ordered(network, names::NETS);
            let net = nets[0].1;
            (net.kind, net.place, net.at, net.moved)
        };
        assert_eq!(
            entry(&mut network),
            (maps::place::THERE, underlay(OTHER), 6, 1)
        );

        let mut later = given.clone();
        later.nets[0].at = Position(7);
        network
            .apply(&later)
            .expect("apply a state that has not caught up");
        assert_eq!(
            entry(&mut network),
            (maps::place::THERE, underlay(OTHER), 6, 1)
        );

        later.nets[0].place = Place::On { worker: OTHER };
        later.nets[0].at = Position(8);
        network
            .apply(&later)
            .expect("apply the state that caught up");
        assert_eq!(
            entry(&mut network),
            (maps::place::THERE, underlay(OTHER), 8, 0)
        );

        network
            .moved(address, &Place::Here { tap: first }, Position(9))
            .expect("moved back");
        assert_eq!(entry(&mut network), (maps::place::HERE, index, 9, 1));
        assert!(matches!(
            network.moved(
                Ipv4Addr::new(10, 9, 9, 9),
                &Place::On { worker: OTHER },
                Position(9)
            ),
            Err(crate::Error::NoNet(_))
        ));
    });
}

fn pin_a_map(path: &Path, key_size: u32, value_size: u32) {
    const MAP_CREATE: libc::c_long = 0;
    const OBJ_PIN: libc::c_long = 6;
    const HASH: u32 = 1;
    let mut create = [0u32; 32];
    create[..4].copy_from_slice(&[HASH, key_size, value_size, 16]);
    // SAFETY: create is a BPF_MAP_CREATE request of the size given, all zero but its type and sizes.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_bpf,
            MAP_CREATE,
            create.as_mut_ptr(),
            size_of_val(&create),
        )
    };
    assert!(fd >= 0, "a map: {}", io::Error::last_os_error());
    let name = CString::new(path.as_os_str().as_encoded_bytes()).expect("no NUL");
    let mut pin = [0u64; 4];
    pin[0] = name.as_ptr() as u64;
    pin[1] = u64::try_from(fd).expect("a descriptor");
    // SAFETY: pin is a BPF_OBJ_PIN request naming a live path and the map's descriptor.
    let pinned =
        unsafe { libc::syscall(libc::SYS_bpf, OBJ_PIN, pin.as_mut_ptr(), size_of_val(&pin)) };
    assert_eq!(pinned, 0, "pinning: {}", io::Error::last_os_error());
    // SAFETY: fd is the map's descriptor, owned here; the pin keeps the map.
    unsafe { libc::close(i32::try_from(fd).expect("a descriptor")) };
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_pinned_map_of_another_layout_is_made_anew_and_one_no_longer_used_goes() {
    isolated("layouts", |settings| {
        let pins = settings.pins.clone();
        std::fs::create_dir_all(&pins).expect("the pin directory");
        pin_a_map(&pins.join(names::NETS), 4, 3);
        pin_a_map(&pins.join(names::FLOWS), 8, 4);
        pin_a_map(&pins.join("VIRTAX_REPLIES"), 8, 4);
        let mut network = Network::open(settings).expect("the network opens over old pins");
        let first = tap("vx-layouts");
        network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        network.apply(&routes(&first)).expect("apply");
        let nets: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        assert!(!nets.is_empty());
        assert!(!pins.join("VIRTAX_REPLIES").exists());
        assert!(pins.join(names::FLOWS).exists());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn reopening_keeps_what_the_maps_hold_and_the_links_in_place() {
    isolated("reopen", |settings| {
        let pins = settings.pins.clone();
        let mut network = Network::open(settings.clone()).expect("the network opens");
        let first = tap("vx-reopen");
        let index = network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        network.apply(&routes(&first)).expect("apply");
        let tunnel = system::index(TUNNEL).expect("the tunnel");
        let device = system::index(DEVICE).expect("the device");
        let hooks = [
            (tunnel, TcAttachType::Ingress),
            (device, TcAttachType::Egress),
            (index, TcAttachType::Ingress),
        ];
        let before = programs(&hooks);
        let nets_before: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        drop(network);
        assert_eq!(programs(&hooks), before);

        let mut network = Network::open(settings).expect("the network opens again");
        let nets_after: Vec<(Address, maps::Net)> = ordered(&mut network, names::NETS);
        assert_eq!(nets_before, nets_after);
        assert_eq!(
            network
                .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
                .expect("the tap again"),
            index
        );
        let after = programs(&hooks);
        assert_eq!(after.len(), 3);
        assert!(after.iter().zip(&before).all(|(new, old)| new != old));
        for path in [
            pins.join("from_other_hosts"),
            pins.join("from_this_host"),
            pins.join(TAPS).join("vx-reopen"),
        ] {
            assert!(path.exists(), "{} is pinned", path.display());
        }
        assert_eq!(
            attached(tunnel, TcAttachType::Ingress),
            [kernel_name("from_other_hosts")]
        );
        assert_eq!(
            attached(device, TcAttachType::Egress),
            [kernel_name("from_this_host")]
        );
        assert_eq!(
            attached(index, TcAttachType::Ingress),
            [kernel_name("at_the_machine")]
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn seen_says_how_long_ago_each_net_here_had_a_packet() {
    isolated("seen", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        network
            .tap(&tap("vx-seen-1"), Ipv4Addr::new(10, 1, 2, 3))
            .expect("a tap");
        network
            .tap(&tap("vx-seen-2"), Ipv4Addr::new(10, 1, 2, 4))
            .expect("a tap");
        let ten_seconds_ago = system::monotonic().saturating_sub(Duration::from_secs(10));
        let at = u64::try_from(ten_seconds_ago.as_nanos()).expect("fits");
        table::<Address, u64>(&mut network.ebpf, names::SEEN)
            .expect("the map")
            .insert(&[10, 1, 2, 3], &at, 0)
            .expect("written");
        let seen = network.seen().expect("seen");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, Ipv4Addr::new(10, 1, 2, 3));
        assert!(seen[0].1 >= Duration::from_secs(10) && seen[0].1 < Duration::from_secs(20));
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn remove_takes_away_every_device_route_address_link_and_pin() {
    isolated("remove", |settings| {
        let pins = settings.pins.clone();
        let mut network = Network::open(settings).expect("the network opens");
        let first = tap("vx-remove");
        network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        network.apply(&routes(&first)).expect("apply");
        network.remove().expect("remove");
        assert_eq!(system::index(TUNNEL), None);
        assert_eq!(system::index(DEVICE), None);
        assert_eq!(system::index("vx-remove"), None);
        assert!(!pins.exists());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn more_than_four_name_servers_is_an_error() {
    isolated("servers", |mut settings| {
        settings.name_servers = vec![Ipv4Addr::LOCALHOST; 5];
        assert!(matches!(
            Network::open(settings),
            Err(crate::Error::NameServers(5))
        ));
    });
}

fn nft(arguments: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("nft")
        .args(arguments)
        .output()
        .expect("nft runs");
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_outside_card_translates_every_net_and_no_other_table_is_touched() {
    isolated("outside", |mut settings| {
        let mut netlink = Netlink::open().expect("a netlink socket");
        netlink
            .make_pair("vx-card", "vx-card-peer")
            .expect("a card");
        nft(&["add", "table", "ip", "other"]).expect("another table");
        let card: CardName = "vx-card".parse().expect("a device name");
        settings.outside = Some(Outside { card });
        let mut network = Network::open(settings.clone()).expect("the network opens");
        let first = tap("vx-outside");
        network
            .tap(&first, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        let mut given = routes(&first);
        network.apply(&given).expect("apply");
        let table = nft(&["list", "table", "ip", "virtax-net"]).expect("the table");
        assert!(
            table.contains("oifname \"vx-card\" ip saddr @nets masquerade"),
            "{table}"
        );
        assert!(
            table.contains("10.1.2.3") && table.contains("10.1.2.4"),
            "{table}"
        );

        given.nets.remove(0);
        network.apply(&given).expect("apply again");
        let table = nft(&["list", "table", "ip", "virtax-net"]).expect("the table");
        assert!(
            !table.contains("10.1.2.3") && table.contains("10.1.2.4"),
            "{table}"
        );

        drop(network);
        let network = Network::open(settings).expect("the network opens again");
        let table = nft(&["list", "table", "ip", "virtax-net"]).expect("the table");
        assert!(table.contains("10.1.2.4"), "{table}");
        assert_eq!(table.matches("masquerade").count(), 1, "{table}");

        network.remove().expect("remove");
        assert!(nft(&["list", "table", "ip", "virtax-net"]).is_err());
        assert!(nft(&["list", "table", "ip", "other"]).is_ok());
    });
}

const VIRTIO_NET_HEADER: usize = 10;

fn checksum(header: &[u8]) -> u16 {
    let sum = header
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum::<u32>();
    let folded = (sum & 0xffff) + (sum >> 16);
    !u16::try_from((folded & 0xffff) + (folded >> 16)).expect("folded")
}

fn udp_frame(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), payload: &[u8]) -> Vec<u8> {
    let udp_length = u16::try_from(8 + payload.len()).expect("small");
    let ip_length = 20 + udp_length;
    let mut ip = vec![0x45, 0];
    ip.extend(ip_length.to_be_bytes());
    ip.extend([0, 0, 0x40, 0, 64, 17, 0, 0]);
    ip.extend(from.0.octets());
    ip.extend(to.0.octets());
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    let mut frame = vec![0; VIRTIO_NET_HEADER];
    frame.extend(maps::hardware(GATEWAY.octets()));
    frame.extend(maps::hardware(from.0.octets()));
    frame.extend([0x08, 0x00]);
    frame.extend(ip);
    frame.extend(from.1.to_be_bytes());
    frame.extend(to.1.to_be_bytes());
    frame.extend(udp_length.to_be_bytes());
    frame.extend([0, 0]);
    frame.extend(payload);
    frame
}

fn tcp_frame(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), flags: u8) -> Vec<u8> {
    let mut segment = Vec::with_capacity(20);
    segment.extend(from.1.to_be_bytes());
    segment.extend(to.1.to_be_bytes());
    segment.extend([0, 0, 0, 1, 0, 0, 0, 0, 0x50, flags, 0xff, 0xff, 0, 0, 0, 0]);
    let mut pseudo = Vec::with_capacity(12 + segment.len());
    pseudo.extend(from.0.octets());
    pseudo.extend(to.0.octets());
    pseudo.extend([0, 6]);
    pseudo.extend(u16::try_from(segment.len()).expect("small").to_be_bytes());
    pseudo.extend(&segment);
    segment[16..18].copy_from_slice(&checksum(&pseudo).to_be_bytes());
    let mut ip = vec![0x45, 0];
    ip.extend(
        u16::try_from(20 + segment.len())
            .expect("small")
            .to_be_bytes(),
    );
    ip.extend([0, 0, 0x40, 0, 64, 6, 0, 0]);
    ip.extend(from.0.octets());
    ip.extend(to.0.octets());
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    let mut frame = vec![0; VIRTIO_NET_HEADER];
    frame.extend(maps::hardware(GATEWAY.octets()));
    frame.extend(maps::hardware(from.0.octets()));
    frame.extend([0x08, 0x00]);
    frame.extend(ip);
    frame.extend(segment);
    frame
}

#[derive(Debug, PartialEq, Eq)]
struct TcpSeen {
    from: (Ipv4Addr, u16),
    to: (Ipv4Addr, u16),
    flags: u8,
}

fn tcp_answer(frame: &[u8]) -> Option<TcpSeen> {
    let ethernet = frame.get(VIRTIO_NET_HEADER..)?;
    if ethernet.get(12..14)? != [0x08, 0x00] {
        return None;
    }
    let ip = ethernet.get(14..)?;
    if *ip.get(9)? != 6 {
        return None;
    }
    let tcp = ip.get(usize::from(ip.first()? & 0x0f) * 4..)?;
    let address = |at: usize| -> Option<Ipv4Addr> {
        Some(Ipv4Addr::from(
            <[u8; 4]>::try_from(ip.get(at..at + 4)?).ok()?,
        ))
    };
    let port =
        |at: usize| -> Option<u16> { Some(u16::from_be_bytes([*tcp.get(at)?, *tcp.get(at + 1)?])) };
    Some(TcpSeen {
        from: (address(12)?, port(0)?),
        to: (address(16)?, port(2)?),
        flags: *tcp.get(13)?,
    })
}

struct Seen {
    destination: [u8; 6],
    source: [u8; 6],
    from: Ipv4Addr,
    to: (Ipv4Addr, u16),
    payload: Vec<u8>,
}

fn parse(frame: &[u8]) -> Option<Seen> {
    let ethernet = frame.get(VIRTIO_NET_HEADER..)?;
    if ethernet.get(12..14)? != [0x08, 0x00] {
        return None;
    }
    let ip = ethernet.get(14..)?;
    let header = usize::from(ip.first()? & 0x0f) * 4;
    if *ip.get(9)? != 17 {
        return None;
    }
    let udp = ip.get(header..)?;
    let address = |at: usize| -> Option<Ipv4Addr> {
        Some(Ipv4Addr::from(
            <[u8; 4]>::try_from(ip.get(at..at + 4)?).ok()?,
        ))
    };
    Some(Seen {
        destination: ethernet.get(0..6)?.try_into().ok()?,
        source: ethernet.get(6..12)?.try_into().ok()?,
        from: address(12)?,
        to: (
            address(16)?,
            u16::from_be_bytes([*udp.get(2)?, *udp.get(3)?]),
        ),
        payload: udp.get(8..)?.to_vec(),
    })
}

fn carries(netlink: &mut Netlink, tap: &TapName) {
    use netlink_packet_route::link::State;
    let index = system::index(tap.as_str()).expect("the tap");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let link = netlink.link(index).expect("the tap's link");
        let up = link
            .attributes
            .iter()
            .any(|attribute| matches!(attribute, LinkAttribute::OperState(State::Up)));
        if up {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the tap carries packets once a queue is open"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn receive(
    queue: &std::fs::File,
    within: Duration,
    wanted: impl Fn(&Seen) -> bool,
) -> Option<Seen> {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    let deadline = std::time::Instant::now() + within;
    let mut buffer = vec![0; 65_536];
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let mut wait = libc::pollfd {
            fd: queue.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let milliseconds = libc::c_int::try_from(left.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: poll reads and writes one pollfd, which lives across the call.
        let ready = unsafe { libc::poll(&raw mut wait, 1, milliseconds) };
        if ready <= 0 {
            continue;
        }
        let read = (&*queue).read(&mut buffer).expect("a frame from the tap");
        if let Some(seen) = parse(&buffer[..read]).filter(|seen| wanted(seen)) {
            return Some(seen);
        }
    }
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_host_and_a_machine_reach_each_other_through_its_tap() {
    isolated("through", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-through");
        let address = Ipv4Addr::new(10, 1, 2, 3);
        network.tap(&name, address).expect("the tap");
        network.apply(&routes(&name)).expect("apply");
        let machine = system::queue(&name).expect("a queue of the tap, as a vmm opens it");

        let host = std::net::UdpSocket::bind((THIS, 0)).expect("a socket on the host");
        let seen = (0..15)
            .find_map(|_| {
                host.send_to(b"to the machine", (address, 9999))
                    .expect("sent");
                receive(&machine, Duration::from_millis(200), |seen| {
                    seen.to == (address, 9999)
                })
            })
            .expect("the machine hears the host once its tap has a queue");
        assert_eq!(seen.destination, maps::hardware(address.octets()));
        assert_eq!(seen.source, maps::hardware(GATEWAY.octets()));
        assert_eq!(seen.from, THIS);
        assert_eq!(seen.payload, b"to the machine");

        let service = std::net::UdpSocket::bind((GATEWAY, 9998)).expect("a service on the gateway");
        service
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("a timeout");
        let frame = udp_frame((address, 4444), (GATEWAY, 9998), b"from the machine");
        std::io::Write::write_all(&mut &machine, &frame).expect("the machine sends");
        let mut buffer = [0; 64];
        let (read, from) = service
            .recv_from(&mut buffer)
            .expect("the service hears the machine");
        assert_eq!(&buffer[..read], b"from the machine");
        assert_eq!(from, (address, 4444).into());

        let seen = network.seen().expect("seen");
        assert_eq!(seen.len(), 1);
        assert!(seen[0].1 < Duration::from_secs(3));
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_host_hears_a_machine_on_another_worker_through_the_tunnel_under_a_strict_check() {
    isolated("tunnel-host", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-tunhost");
        network
            .tap(&name, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        network.apply(&routes(&name)).expect("apply");
        let lo = system::index("lo").expect("lo");
        network
            .netlink
            .add_address(lo, OTHER)
            .expect("the other worker's address, to wrap from");

        let service = std::net::UdpSocket::bind((THIS, 9997)).expect("a service on the host");
        service
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("a timeout");
        let remote = Ipv4Addr::new(10, 1, 2, 4);
        let mut inner = udp_frame((remote, 4444), (THIS, 9997), b"through the tunnel")
            [VIRTIO_NET_HEADER..]
            .to_vec();
        inner[..6].copy_from_slice(&[0x02, 0, 0, 0, 0, 0x99]);
        let vni = maps::wrapped::NORMAL.to_be_bytes();
        let mut wrapped = vec![0, 0, 0x65, 0x58, vni[1], vni[2], vni[3], 0];
        wrapped.extend(inner);
        let other = std::net::UdpSocket::bind((OTHER, 0)).expect("a socket on the other worker");
        let mut buffer = [0; 64];
        let heard = (0..10).find_map(|_| {
            other
                .send_to(&wrapped, (THIS, maps::GENEVE_PORT))
                .expect("sent wrapped");
            service.recv_from(&mut buffer).ok()
        });
        let (read, from) = heard.expect("the host hears the machine on the other worker");
        assert_eq!(&buffer[..read], b"through the tunnel");
        assert_eq!(from, (remote, 4444).into());
    });
}

fn forwarded() -> u64 {
    let snmp = std::fs::read_to_string("/proc/thread-self/net/snmp").expect("the snmp counters");
    let mut lines = snmp.lines().filter(|line| line.starts_with("Ip:"));
    let names = lines.next().expect("the names");
    let values = lines.next().expect("the values");
    names
        .split_whitespace()
        .zip(values.split_whitespace())
        .find(|(name, _)| *name == "ForwDatagrams")
        .and_then(|(_, value)| value.parse().ok())
        .expect("ForwDatagrams")
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn what_a_machine_sends_to_the_outside_is_forwarded_under_a_strict_check() {
    isolated("outside-strict", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-strict");
        let address = Ipv4Addr::new(10, 1, 2, 3);
        network.tap(&name, address).expect("the tap");
        network.apply(&routes(&name)).expect("apply");
        std::fs::write("/proc/sys/net/ipv4/ip_forward", "1").expect("forwarding on");
        let far = Ipv4Addr::new(198, 51, 100, 9);
        network
            .netlink
            .make_pair("vx-out", "vx-outp")
            .expect("a card to the outside");
        for card in ["vx-out", "vx-outp"] {
            let index = system::index(card).expect("the card");
            network.netlink.set(index, Change::Up).expect("up");
        }
        let card = system::index("vx-out").expect("the card");
        let near = Ipv4Addr::new(198, 51, 100, 1);
        network.netlink.add_address(card, near).expect("an address");
        network
            .netlink
            .add_route(card, far, near)
            .expect("a route to the outside");
        let machine = system::queue(&name).expect("a queue of the tap, as a vmm opens it");

        let before = forwarded();
        let frame = udp_frame((address, 4444), (far, 9999), b"to the outside");
        let sent = (0..10).any(|_| {
            std::io::Write::write_all(&mut &machine, &frame).expect("the machine sends");
            std::thread::sleep(Duration::from_millis(100));
            forwarded() > before
        });
        assert!(
            sent,
            "the host forwards what the machine sends to the outside"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_connections_of_a_machine_are_carried_to_the_worker_it_moves_to() {
    use crate::{Connections, Flow, OutsideFlow, PublicFlow};
    isolated("carried", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let machine = Ipv4Addr::new(10, 1, 2, 3);
        let flow = |port: u16, transport| Flow {
            machine,
            machine_port: port,
            other: Ipv4Addr::new(203, 0, 113, 7),
            other_port: 443,
            transport,
        };
        let hour = Duration::from_secs(3600);
        let given = Connections {
            public: vec![PublicFlow {
                flow: flow(80, Transport::Tcp),
                ingress: INGRESS,
            }],
            outside: vec![
                OutsideFlow {
                    flow: flow(40000, Transport::Tcp),
                    card_of: OTHER,
                    idle: Duration::from_secs(5),
                    left: None,
                },
                OutsideFlow {
                    flow: flow(40001, Transport::Udp),
                    card_of: OTHER,
                    idle: Duration::ZERO,
                    left: Some(Duration::from_secs(60)),
                },
                OutsideFlow {
                    flow: flow(40002, Transport::Tcp),
                    card_of: THIS,
                    idle: Duration::from_secs(1),
                    left: None,
                },
                OutsideFlow {
                    flow: flow(40003, Transport::Tcp),
                    card_of: OTHER,
                    idle: hour * 2,
                    left: None,
                },
            ],
        };
        network.carry(&given, hour).expect("carried");

        let carried = network.connections(machine).expect("the connections");
        assert_eq!(carried.public, given.public);
        let mut outside = carried.outside.clone();
        outside.sort_by_key(|outside| outside.flow.machine_port);
        let ports: Vec<u16> = outside
            .iter()
            .map(|outside| outside.flow.machine_port)
            .collect();
        assert_eq!(ports, [40000, 40001, 40002]);
        assert_eq!(outside[0].card_of, OTHER);
        let left = outside[0].left.expect("left behind");
        assert!(
            left <= hour && left > hour - Duration::from_secs(60),
            "{left:?}"
        );
        assert_eq!(outside[1].card_of, OTHER);
        assert!(outside[1].left.expect("left behind") <= Duration::from_secs(60));
        assert_eq!(outside[2].card_of, THIS);
        assert!(outside[2].left.is_none());
        assert!(outside[2].idle >= Duration::from_secs(1));

        let elsewhere = network
            .connections(Ipv4Addr::new(10, 1, 2, 4))
            .expect("the connections of another machine");
        assert_eq!(elsewhere, Connections::default());
    });
}

/// A machine that left this worker keeps its outside connections leaving
/// through it; when it moves back and that move is called off, undoing the
/// move's carry removes only what the carry added and what its waiting
/// packets entered, never what the machine left here before.
#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn undoing_a_carry_keeps_what_the_machine_left_here_from_an_earlier_stay() {
    use crate::{Connections, Flow, OutsideFlow, PublicFlow};
    isolated("uncarried", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let machine = Ipv4Addr::new(10, 1, 2, 3);
        let other = Ipv4Addr::new(10, 1, 2, 4);
        let flow = |at: Ipv4Addr, port: u16| Flow {
            machine: at,
            machine_port: port,
            other: Ipv4Addr::new(203, 0, 113, 7),
            other_port: 443,
            transport: Transport::Tcp,
        };
        let hour = Duration::from_secs(3600);
        let left = |at, port| OutsideFlow {
            flow: flow(at, port),
            card_of: OTHER,
            idle: Duration::from_secs(1),
            left: None,
        };
        network
            .carry(
                &Connections {
                    public: vec![PublicFlow {
                        flow: flow(machine, 80),
                        ingress: INGRESS,
                    }],
                    outside: vec![left(machine, 41000)],
                },
                hour,
            )
            .expect("what the machine left here from its earlier stay");
        network
            .carry(
                &Connections {
                    public: vec![PublicFlow {
                        flow: flow(other, 81),
                        ingress: INGRESS,
                    }],
                    outside: Vec::new(),
                },
                hour,
            )
            .expect("another machine's");
        let carried = network
            .carry_for(
                &[machine],
                &Connections {
                    public: vec![PublicFlow {
                        flow: flow(machine, 8080),
                        ingress: INGRESS,
                    }],
                    outside: vec![
                        left(machine, 41000),
                        left(machine, 42000),
                        OutsideFlow {
                            flow: flow(machine, 43000),
                            card_of: THIS,
                            idle: Duration::from_secs(1),
                            left: None,
                        },
                    ],
                },
                hour,
            )
            .expect("this move's carry");
        network
            .carry(
                &Connections {
                    public: vec![PublicFlow {
                        flow: flow(machine, 9090),
                        ingress: INGRESS,
                    }],
                    outside: Vec::new(),
                },
                hour,
            )
            .expect("a public flow entered by a packet that waited here");

        let removed = network.uncarry(&carried).expect("the carry is undone");
        assert_eq!(
            removed, 4,
            "two public flows, the new left-behind flow and the one opened here"
        );
        let kept = network.connections(machine).expect("the connections");
        let ports = |flows: Vec<u16>| {
            let mut flows = flows;
            flows.sort_unstable();
            flows
        };
        assert_eq!(
            ports(
                kept.public
                    .iter()
                    .map(|public| public.flow.machine_port)
                    .collect()
            ),
            [80],
            "the public flow from the earlier stay stays"
        );
        assert_eq!(
            ports(
                kept.outside
                    .iter()
                    .map(|outside| outside.flow.machine_port)
                    .collect()
            ),
            [41000],
            "the flow it left here from its earlier stay still leaves through here"
        );
        assert_eq!(
            network
                .connections(other)
                .expect("the other's")
                .public
                .len(),
            1,
            "another machine's connections stay"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_tap_of_a_machine_on_its_way_holds_more_frames_a_queue() {
    isolated("lengthen", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-lengthen");
        network
            .tap(&name, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        network.lengthen(&name, 10_000).expect("lengthened");
        let shown = std::process::Command::new("ip")
            .args(["-o", "link", "show", name.as_str()])
            .output()
            .expect("ip runs");
        let shown = String::from_utf8_lossy(&shown.stdout);
        assert!(shown.contains("qlen 10000"), "{shown}");
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_machine_reaches_a_host_service_at_its_address_and_is_known_by_its_own() {
    isolated("service", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let name = tap("vx-service");
        let address = Ipv4Addr::new(10, 1, 2, 3);
        network.tap(&name, address).expect("the tap");
        network.apply(&routes(&name)).expect("apply");
        let machine = system::queue(&name).expect("a queue of the tap, as a vmm opens it");
        carries(&mut network.netlink, &name);

        let at = Ipv4Addr::new(10, 0, 0, 53);
        let service =
            std::net::UdpSocket::bind((at, 5353)).expect("the service listens at its address");
        service
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("a timeout");
        let frame = udp_frame((address, 4444), (at, 5353), b"to the service");
        std::io::Write::write_all(&mut &machine, &frame).expect("the machine sends");
        let mut buffer = [0; 64];
        let (read, from) = service
            .recv_from(&mut buffer)
            .expect("the service hears the machine");
        assert_eq!(&buffer[..read], b"to the service");
        assert_eq!(from, (address, 4444).into());

        let seen = (0..15)
            .find_map(|_| {
                service
                    .send_to(b"from the service", from)
                    .expect("the service answers");
                receive(&machine, Duration::from_millis(200), |seen| {
                    seen.to == (address, 4444)
                })
            })
            .expect("the machine hears the service");
        assert_eq!(seen.from, at);
        assert_eq!(seen.payload, b"from the service");
    });
}
