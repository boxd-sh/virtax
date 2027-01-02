//! The devices for names, for real: two machines of two scopes at one
//! address on one worker ask the gateway at the same moment, and each is
//! answered by the sockets of its own scope alone, over UDP and TCP.

use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::process::Command;

use super::*;

const SHARED: Ipv4Addr = Ipv4Addr::new(10, 9, 0, 7);
const VNI: u32 = 10042;
const OTHER_VNI: u32 = 10043;

fn sh(script: &str) {
    let status = Command::new("sh")
        .args(["-c", &format!("set -e\n{script}")])
        .status()
        .expect("sh runs");
    assert!(status.success(), "{script}");
}

fn vni(number: u32) -> crate::Vni {
    crate::Vni::new(number).expect("a number")
}

/// A socket of `kind` bound to `device` and then to the gateway's port 53,
/// as the names server binds each of its own.
fn bound(kind: libc::c_int, device: &str) -> OwnedFd {
    // SAFETY: socket has no memory preconditions.
    let raw = unsafe { libc::socket(libc::AF_INET, kind, 0) };
    assert!(raw >= 0, "a socket: {}", io::Error::last_os_error());
    // SAFETY: raw is a socket just made and owned by nothing else.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    // SAFETY: the option is the device's name, of the length given.
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            device.as_ptr().cast(),
            libc::socklen_t::try_from(device.len()).expect("a length"),
        )
    };
    assert_eq!(set, 0, "bound to {device}: {}", io::Error::last_os_error());
    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 53u16.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(GATEWAY).to_be(),
        },
        sin_zero: [0; 8],
    };
    // SAFETY: the address is a sockaddr_in of the size given.
    let tied = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    assert_eq!(tied, 0, "at the gateway: {}", io::Error::last_os_error());
    socket
}

/// The network with a machine of the cluster's own and one of the routed
/// network `VNI` at one address, each with its tap's queue open.
fn two_scopes_at_one_address(settings: Settings) -> (Network, std::fs::File, std::fs::File) {
    let mut network = Network::open(settings).expect("the network opens");
    let (own_queue, connected_queue) = tapped_at_one_address(&mut network);
    (network, own_queue, connected_queue)
}

/// The taps of [`two_scopes_at_one_address`] on `network`, opened already,
/// carried by an apply: their queues.
fn tapped_at_one_address(network: &mut Network) -> (std::fs::File, std::fs::File) {
    let own = tap("vx-names-own");
    let connected = tap("vx-names-con");
    network
        .tap(&own, crate::Scope::Cluster, SHARED)
        .expect("the tap of the cluster's own");
    network
        .tap(&connected, crate::Scope::Evpn(vni(VNI)), SHARED)
        .expect("the tap of a connected network");
    network
        .apply(&at_one_address(&own, &connected))
        .expect("apply");
    let own_queue = system::queue(&own).expect("a queue");
    let connected_queue = system::queue(&connected).expect("a queue");
    carries(&mut network.netlink, &own);
    carries(&mut network.netlink, &connected);
    (own_queue, connected_queue)
}

fn at_one_address(own: &TapName, connected: &TapName) -> Routes {
    let mut given = routes(own);
    given.nets.truncate(1);
    given.nets[0].address = SHARED;
    given.nets[0].egress = Egress::Everything;
    let mut net = given.nets[0].clone();
    net.scope = crate::Scope::Evpn(vni(VNI));
    net.network = NetworkId::new("network-c");
    net.place = Place::Here {
        tap: connected.clone(),
    };
    given.nets.push(net);
    given
}

fn answer_as(socket: &OwnedFd, said: &'static [u8]) -> std::thread::JoinHandle<()> {
    let socket = std::net::UdpSocket::from(socket.try_clone().expect("the socket"));
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("a timeout");
    std::thread::spawn(move || {
        let mut buffer = [0; 64];
        while let Ok((_, from)) = socket.recv_from(&mut buffer) {
            drop(socket.send_to(said, from));
        }
    })
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn two_machines_of_two_scopes_at_one_address_are_each_answered_by_their_own_names() {
    isolated("names-two", |settings| {
        sh("for k in all default; do echo 0 > /proc/sys/net/ipv4/conf/$k/rp_filter; done");
        let (_network, own, connected) = two_scopes_at_one_address(settings);
        let device = crate::names_device(vni(VNI));
        assert!(
            crate::names_device_ready(vni(VNI)),
            "the device for names is made"
        );
        let own_udp = bound(libc::SOCK_DGRAM, DEVICE);
        let connected_udp = bound(libc::SOCK_DGRAM, &device);
        let own_answers = answer_as(&own_udp, b"own");
        let connected_answers = answer_as(&connected_udp, b"connected");
        let question = udp_frame((SHARED, 5353), (GATEWAY, 53), b"who");
        let heard = |queue: &std::fs::File, said: &[u8]| {
            receive(queue, Duration::from_millis(400), |seen| {
                seen.from == GATEWAY && seen.to == (SHARED, 5353) && seen.payload == said
            })
            .is_some()
        };
        let mut both = false;
        for _ in 0..10 {
            std::io::Write::write_all(&mut &own, &question).expect("the own machine asks");
            std::io::Write::write_all(&mut &connected, &question)
                .expect("the connected machine asks");
            if heard(&own, b"own") && heard(&connected, b"connected") {
                both = true;
                break;
            }
        }
        assert!(
            both,
            "each machine is answered by its own scope's names over UDP"
        );
        std::io::Write::write_all(&mut &own, &question).expect("asks again");
        assert!(!heard(&own, b"connected"), "never by the other's");
        std::io::Write::write_all(&mut &connected, &question).expect("asks again");
        assert!(!heard(&connected, b"own"), "never by the other's");
        drop((own_udp, connected_udp));
        own_answers.join().expect("the own names");
        connected_answers.join().expect("the connected names");

        let own_tcp = bound(libc::SOCK_STREAM, DEVICE);
        let connected_tcp = bound(libc::SOCK_STREAM, &device);
        for listener in [&own_tcp, &connected_tcp] {
            // SAFETY: the listener is a bound socket of ours.
            assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 8) }, 0);
        }
        let opening = tcp_frame((SHARED, 40000), (GATEWAY, 53), 0x02);
        let opened = |queue: &std::fs::File| {
            let deadline = std::time::Instant::now() + Duration::from_millis(400);
            let mut buffer = vec![0; 65_536];
            while std::time::Instant::now() < deadline {
                let mut wait = libc::pollfd {
                    fd: queue.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll reads and writes one pollfd that lives across the call.
                if unsafe { libc::poll(&raw mut wait, 1, 100) } <= 0 {
                    continue;
                }
                let read = std::io::Read::read(&mut &*queue, &mut buffer).expect("a frame");
                if let Some(seen) = tcp_answer(&buffer[..read])
                    && seen.from == (GATEWAY, 53)
                    && seen.to == (SHARED, 40000)
                    && seen.flags & 0x12 == 0x12
                {
                    return true;
                }
            }
            false
        };
        let mut both = false;
        for _ in 0..10 {
            std::io::Write::write_all(&mut &own, &opening).expect("the own machine opens");
            std::io::Write::write_all(&mut &connected, &opening)
                .expect("the connected machine opens");
            if opened(&own) && opened(&connected) {
                both = true;
                break;
            }
        }
        assert!(
            both,
            "each machine's connection for names, of one address and port, is taken by its own scope's listener"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_comes_with_the_first_tap_or_net_of_its_routed_network_and_goes_after_the_last()
 {
    isolated("names-life", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings.clone());
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let third = tap("vx-names-3rd");
        network
            .tap(&third, crate::Scope::Evpn(vni(OTHER_VNI)), SHARED)
            .expect("a third scope's tap");
        let mut given = at_one_address(&own, &connected);
        let mut net = given.nets[1].clone();
        net.scope = crate::Scope::Evpn(vni(OTHER_VNI));
        net.network = NetworkId::new("network-d");
        net.place = Place::Here { tap: third.clone() };
        given.nets.push(net);
        network.apply(&given).expect("a third scope arrives");
        assert!(crate::names_device_ready(vni(OTHER_VNI)));
        let devices: Vec<(u32, u32)> = read(&mut network, names::NAMES_DEVICES);
        assert_eq!(devices.len(), 2);
        assert_eq!(
            attached(
                system::index(&crate::names_device(vni(OTHER_VNI))).expect("the device"),
                TcAttachType::Egress
            ),
            vec![kernel_name("from_the_names")]
        );

        given.nets.pop();
        network.untap(&third).expect("the third scope's tap goes");
        network.apply(&given).expect("the third scope leaves");
        assert!(!crate::names_device_ready(vni(OTHER_VNI)));
        assert_eq!(system::index(&crate::names_device(vni(OTHER_VNI))), None);
        let devices: Vec<(u32, u32)> = read(&mut network, names::NAMES_DEVICES);
        assert_eq!(devices.len(), 1);

        let index = system::index(&crate::names_device(vni(VNI))).expect("the device");
        drop(network);
        let mut network = Network::open(settings).expect("the network opens again");
        assert_eq!(
            system::index(&crate::names_device(vni(VNI))),
            Some(index),
            "the device stays while the worker's program is down"
        );
        network.apply(&given).expect("apply again");
        assert_eq!(
            read::<u32, u32>(&mut network, names::NAMES_DEVICES),
            vec![(VNI, index)],
            "and is taken again, the same device"
        );
        given.nets.truncate(1);
        network
            .untap(&connected)
            .expect("the last connected tap goes");
        network
            .apply(&given)
            .expect("the last connected net leaves");
        assert!(!crate::names_device_ready(vni(VNI)));
        assert!(read::<u32, u32>(&mut network, names::NAMES_DEVICES).is_empty());
        assert!(read::<u32, u32>(&mut network, names::NAMES_SCOPES).is_empty());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_of_a_names_devices_name_that_is_not_the_workers_is_never_taken() {
    isolated("names-not-ours", |settings| {
        let name = crate::names_device(vni(VNI));
        system::make_tap(&name.parse().expect("a device's name")).expect("someone else's tap");
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        assert!(!crate::names_device_ready(vni(VNI)));
        assert!(
            read::<u32, u32>(&mut network, names::NAMES_DEVICES).is_empty(),
            "its names are not answered here"
        );
        let index = system::index(&name).expect("the tap stays");
        assert!(
            attached(index, TcAttachType::Egress).is_empty(),
            "and it is given no program"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_left_half_made_is_made_whole_and_only_then_ready() {
    isolated("names-half", |settings| {
        let name = crate::names_device(vni(VNI));
        system::make_tap(&name.parse().expect("a device's name")).expect("a tap");
        sh(&format!(
            "ip link set dev {name} alias 'virtax names of routed network {VNI}'"
        ));
        assert!(
            !crate::names_device_ready(vni(VNI)),
            "a device down is not ready, though it is the worker's own"
        );
        let index = system::index(&name).expect("the tap");
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        assert_eq!(
            system::index(&name),
            Some(index),
            "the same device is taken"
        );
        assert!(crate::names_device_ready(vni(VNI)));
        assert_eq!(
            attached(index, TcAttachType::Egress),
            vec![kernel_name("from_the_names")]
        );
        let link = network.netlink.link(index).expect("its link");
        assert!(link.header.flags.contains(LinkFlags::Up));
        assert!(link.header.flags.contains(LinkFlags::Noarp));
        assert!(link.attributes.contains(&LinkAttribute::Mtu(1450)));
        assert_eq!(
            read::<u32, u32>(&mut network, names::NAMES_DEVICES),
            vec![(VNI, index)]
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_is_made_with_the_first_tap_of_its_routed_network_before_any_net_is_placed_here()
 {
    isolated("names-at-tap", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        assert!(!crate::names_device_ready(vni(OTHER_VNI)));
        network
            .tap(
                &tap("vx-names-exp"),
                crate::Scope::Evpn(vni(OTHER_VNI)),
                SHARED,
            )
            .expect("the tap of a machine expected here");
        assert!(
            crate::names_device_ready(vni(OTHER_VNI)),
            "made with the tap, before any apply places the net here"
        );
        let index = system::index(&crate::names_device(vni(OTHER_VNI))).expect("the device");
        assert_eq!(
            attached(index, TcAttachType::Egress),
            vec![kernel_name("from_the_names")]
        );
        assert_eq!(
            read::<u32, u32>(&mut network, names::NAMES_DEVICES),
            vec![(OTHER_VNI, index)]
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn the_apply_that_places_the_first_net_of_a_routed_network_here_takes_the_device_its_tap_made() {
    isolated("names-taken", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let coming = tap("vx-names-come");
        network
            .tap(&coming, crate::Scope::Evpn(vni(OTHER_VNI)), SHARED)
            .expect("the tap of a machine expected here");
        let index = system::index(&crate::names_device(vni(OTHER_VNI))).expect("made at the tap");
        let mut given = at_one_address(&own, &connected);
        let mut net = given.nets[1].clone();
        net.scope = crate::Scope::Evpn(vni(OTHER_VNI));
        net.network = NetworkId::new("network-d");
        net.place = Place::Here {
            tap: coming.clone(),
        };
        given.nets.push(net);
        network.apply(&given).expect("the machine is switched here");
        assert_eq!(
            system::index(&crate::names_device(vni(OTHER_VNI))),
            Some(index),
            "the switch's apply makes no device: it takes the one its tap made"
        );
        assert!(read::<u32, u32>(&mut network, names::NAMES_DEVICES).contains(&(OTHER_VNI, index)));
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_made_for_a_move_called_off_goes_with_its_tap() {
    isolated("names-called-off", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let coming = tap("vx-names-off");
        network
            .tap(&coming, crate::Scope::Evpn(vni(OTHER_VNI)), SHARED)
            .expect("the tap of a machine expected here");
        assert!(crate::names_device_ready(vni(OTHER_VNI)));
        let given = at_one_address(&own, &connected);
        network
            .apply(&given)
            .expect("an apply while it is still expected");
        assert!(
            crate::names_device_ready(vni(OTHER_VNI)),
            "kept while its tap is there, though no net of it is placed here"
        );
        network.untap(&coming).expect("the move is called off");
        network.apply(&given).expect("the next apply");
        assert!(!crate::names_device_ready(vni(OTHER_VNI)));
        assert_eq!(system::index(&crate::names_device(vni(OTHER_VNI))), None);
        assert!(
            !read::<u32, u32>(&mut network, names::NAMES_DEVICES)
                .iter()
                .any(|(vni, _)| *vni == OTHER_VNI)
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_connected_machine_is_answered_its_names_where_new_devices_are_checked_strictly_and_the_way_out_is_another_card()
 {
    isolated("names-strict", |settings| {
        // As the installer leaves an endpoint's host: no check for every
        // device, and the strict one given to every device made from now on.
        sh(
            "echo 0 > /proc/sys/net/ipv4/conf/all/rp_filter; echo 1 > /proc/sys/net/ipv4/conf/default/rp_filter
            ip link add vx-way type veth peer name vx-way-p
            ip address add 198.51.100.1/24 dev vx-way
            ip link set vx-way up
            ip link set vx-way-p up
            ip route add default via 198.51.100.2 dev vx-way",
        );
        let (_network, _own, connected) = two_scopes_at_one_address(settings);
        let device = crate::names_device(vni(VNI));
        let checked =
            std::fs::read_to_string(format!("/proc/sys/net/ipv4/conf/{device}/rp_filter"))
                .expect("the device's check");
        assert_eq!(
            checked.trim(),
            "0",
            "the device for names is unchecked, as the taps are"
        );
        let connected_udp = bound(libc::SOCK_DGRAM, &device);
        let answers = answer_as(&connected_udp, b"connected");
        let question = udp_frame((SHARED, 5353), (GATEWAY, 53), b"who");
        let answered = (0..10).any(|_| {
            std::io::Write::write_all(&mut &connected, &question).expect("the machine asks");
            receive(&connected, Duration::from_millis(400), |seen| {
                seen.from == GATEWAY && seen.to == (SHARED, 5353) && seen.payload == b"connected"
            })
            .is_some()
        });
        assert!(
            answered,
            "its question passes the host's check, and its answer comes back"
        );
        drop(connected_udp);
        answers.join().expect("the names");
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_taken_away_from_outside_is_made_again_by_the_next_tap_of_its_network() {
    isolated("names-retap", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let held = tap("vx-names-held");
        network
            .tap(&held, crate::Scope::Evpn(vni(OTHER_VNI)), SHARED)
            .expect("a tap of a routed network");
        let device = crate::names_device(vni(OTHER_VNI));
        assert!(crate::names_device_ready(vni(OTHER_VNI)));
        sh(&format!("ip link delete {device}"));
        assert!(!crate::names_device_ready(vni(OTHER_VNI)));
        network
            .tap(&held, crate::Scope::Evpn(vni(OTHER_VNI)), SHARED)
            .expect("the tap, set up as it was");
        assert!(
            crate::names_device_ready(vni(OTHER_VNI)),
            "made again with the tap, not at the next apply"
        );
        let index = system::index(&device).expect("the device");
        assert_eq!(
            read::<u32, u32>(&mut network, names::NAMES_DEVICES),
            vec![(OTHER_VNI, index)],
            "and the programs hand its questions to the new one"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn an_apply_that_changes_nothing_of_a_connected_network_writes_nothing_for_it() {
    isolated("connected-unchanged", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let mut given = at_one_address(&own, &connected);
        let written = network.connected_writes;
        for round in 0..5 {
            for net in &mut given.nets {
                net.at = Position(100 + round);
            }
            network
                .apply(&given)
                .expect("an apply with only the positions moved");
        }
        assert_eq!(
            network.connected_writes, written,
            "the scopes, scoped nets, rules, devices for names and ranges are not written again"
        );
        given.nets[0].address = Ipv4Addr::new(10, 9, 0, 8);
        network
            .apply(&given)
            .expect("a net of the cluster's own changes");
        assert_eq!(
            network.connected_writes, written,
            "nor for a change of the cluster's own"
        );
        let mut connected_net = given.nets[1].clone();
        connected_net.address = Ipv4Addr::new(10, 9, 0, 9);
        connected_net.place = Place::On {
            worker: Ipv4Addr::new(192, 168, 0, 11),
        };
        given.nets.push(connected_net);
        network
            .apply(&given)
            .expect("a net of a connected network comes");
        assert_eq!(
            network.connected_writes,
            written + 1,
            "written when it changes"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_connected_nets_moved_mark_clears_once_the_state_caught_up_though_nothing_else_changed() {
    isolated("scoped-mark", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        // A worker whose view follows, as the worker lets it sweep then.
        network.may_sweep();
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let mut given = at_one_address(&own, &connected);
        let at = |given: &mut Routes, at: u64| {
            for net in &mut given.nets {
                net.at = Position(at);
            }
        };
        at(&mut given, 5);
        network.apply(&given).expect("apply at 5");
        network
            .moved(
                crate::Scope::Evpn(vni(VNI)),
                SHARED,
                &Place::Here {
                    tap: connected.clone(),
                },
                Position(50),
            )
            .expect("moved where the state already has it, as a call-off does");
        at(&mut given, 10);
        network
            .apply(&given)
            .expect("a pass whose routes were read before the move");
        for later in [60, 61, 62] {
            at(&mut given, later);
            network.apply(&given).expect("a later pass");
        }
        let entry = read::<maps::Scoped, maps::Net>(&mut network, names::SCOPED_NETS)
            .into_iter()
            .find(|(key, _)| key.vni == VNI && key.address == SHARED.octets())
            .map(|(_, net)| (net.at, net.moved))
            .expect("the connected net's entry");
        assert_eq!(
            entry,
            (60, 0),
            "the mark is cleared by the first pass of the state that caught up; the passes after change nothing of it"
        );
        assert!(
            !network.wants_again(),
            "and the passes after apply only what changes"
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_removed_behind_the_network_is_found_and_made_again_by_the_next_apply() {
    isolated("drift-names", |settings| {
        let (mut network, _own, _connected) = two_scopes_at_one_address(settings);
        let own = tap("vx-names-own");
        let connected = tap("vx-names-con");
        let given = at_one_address(&own, &connected);
        assert_eq!(network.drifted().expect("compared"), None);
        sh(&format!("ip link delete {}", crate::names_device(vni(VNI))));
        let why = network.drifted().expect("compared").expect("found");
        assert!(why.contains("names"), "{why}");
        network.redo();
        network.apply(&given).expect("the next apply");
        assert!(crate::names_device_ready(vni(VNI)), "made again");
        assert_eq!(network.drifted().expect("compared"), None);
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_for_names_given_another_hardware_address_has_the_gateway_s_again_at_the_look() {
    isolated("hardware-names", |settings| {
        let (network, _own, _connected) = two_scopes_at_one_address(settings);
        // Past the looks soon after each device's setting up, so that this
        // look alone finds the address set behind the worker.
        let soon: Duration = crate::network::HARDWARE_SOON.iter().sum();
        std::thread::sleep(soon + Duration::from_millis(500));
        let name = crate::names_device(vni(VNI));
        let gateway = maps::hardware(GATEWAY.octets()).to_vec();
        let mut netlink = Netlink::open().expect("a netlink socket");
        let index = system::index(&name).expect("the device for names");
        assert_eq!(
            netlink.hardware(index).expect("read"),
            Some(gateway.clone())
        );
        sh(&format!("ip link set {name} address 12:c0:8f:85:e5:1b"));
        let put_right = crate::keep_the_hardware(&network.hardware_wanted()).put_right;
        assert!(
            put_right.iter().any(|(device, _)| *device == name),
            "{put_right:?}"
        );
        assert_eq!(netlink.hardware(index).expect("read"), Some(gateway));
    });
}

/// As udev does: watches for `device` to appear and, when the host says the
/// address it was born with was not set but made up (`addr_assign_type` 1,
/// a tap's at its making), writes another over it a moment later, whatever
/// was given in between. Ends once it has seen the device, or after `within`;
/// gives how the device was born, and how long it waited for it.
fn writes_its_own_address_as_udev_does(
    device: String,
    within: Duration,
) -> std::thread::JoinHandle<(Option<u8>, Duration)> {
    std::thread::spawn(move || {
        // The host's /sys shows the devices of the namespace it was mounted
        // in: this thread mounts one of its own, in a mount namespace of its
        // own, to see those of the test's.
        let sys = std::env::temp_dir().join(format!("vx-sys-{}", std::process::id()));
        std::fs::create_dir_all(&sys).expect("a place for a sysfs");
        let at = std::ffi::CString::new(sys.to_str().expect("a path")).expect("a path");
        // SAFETY: unshare touches no memory; the flags move only this thread.
        let unshared = unsafe { libc::unshare(libc::CLONE_FS | libc::CLONE_NEWNS) };
        assert_eq!(unshared, 0, "unshare: {}", io::Error::last_os_error());
        // SAFETY: each pointer is a NUL-ended string that lives across its call.
        let mounted = unsafe {
            libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) == 0
                && libc::mount(
                    c"sysfs".as_ptr(),
                    at.as_ptr(),
                    c"sysfs".as_ptr(),
                    0,
                    std::ptr::null(),
                ) == 0
        };
        assert!(
            mounted,
            "a sysfs of the test's: {}",
            io::Error::last_os_error()
        );
        let kind = sys.join(format!("class/net/{device}/addr_assign_type"));
        let began = std::time::Instant::now();
        let mut seen = None;
        while began.elapsed() < within {
            let Ok(born) = std::fs::read_to_string(&kind) else {
                continue;
            };
            let born: u8 = born.trim().parse().unwrap_or(u8::MAX);
            if born == 1 {
                std::thread::sleep(Duration::from_millis(20));
                sh(&format!(
                    "ip link set dev {device} address 02:5e:5e:5e:5e:5e"
                ));
            }
            seen = Some(born);
            break;
        }
        let waited = began.elapsed();
        // SAFETY: the pointer is a NUL-ended string that lives across the call.
        unsafe { libc::umount2(at.as_ptr(), libc::MNT_DETACH) };
        drop(std::fs::remove_dir(&sys));
        (seen, waited)
    })
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_question_in_a_new_device_for_names_first_moment_is_answered_whatever_udev_writes() {
    isolated("names-first", |settings| {
        if !dummies() {
            eprintln!(
                "LACKING {}: this host's kernel has no dummy driver, so its device for names is a tap: worker/kernel/try/in-stock-vm runs it",
                std::thread::current().name().unwrap_or("a test")
            );
            return;
        }
        sh("for k in all default; do echo 0 > /proc/sys/net/ipv4/conf/$k/rp_filter; done");
        let device = crate::names_device(vni(VNI));
        // Its clock starts once the programs are loaded: the device comes
        // with the first tap of its routed network, after.
        let mut network = Network::open(settings).expect("the network opens");
        let udev = writes_its_own_address_as_udev_does(device.clone(), Duration::from_secs(30));
        let (_own, connected) = tapped_at_one_address(&mut network);
        let made = std::time::Instant::now();
        let (born, waited) = udev.join().expect("the stand-in for udev");
        eprintln!("the device for names appeared {waited:?} after the network opened");
        let connected_udp = bound(libc::SOCK_DGRAM, &device);
        let answers = answer_as(&connected_udp, b"connected");
        let question = udp_frame((SHARED, 5353), (GATEWAY, 53), b"who");
        assert!(
            made.elapsed() < Duration::from_millis(100),
            "asked in the device's first 100 ms: {:?}",
            made.elapsed()
        );
        std::io::Write::write_all(&mut &connected, &question).expect("the machine asks once");
        let heard = receive(&connected, Duration::from_millis(400), |seen| {
            seen.from == GATEWAY && seen.to == (SHARED, 5353) && seen.payload == b"connected"
        });
        assert!(
            heard.is_some(),
            "the one question, asked at once, is answered (the device was born with its address {})",
            match born {
                Some(1) => "made up, and udev wrote its own",
                Some(3) => "set",
                _ => "of a kind unknown",
            }
        );
        assert_eq!(
            born,
            Some(3),
            "the device is born with its address set, so udev leaves it (1 is made up, 3 set)"
        );
        drop(connected_udp);
        answers.join().expect("the names");
    });
}
/// Offers the tap of `queue` the offloads `flags` (TUN_F_CSUM, TUN_F_TSO4
/// …), as a vmm does for what its guest's driver takes: 0 for none.
fn offered(queue: &std::fs::File, flags: libc::c_uint) {
    // SAFETY: TUNSETOFFLOAD takes an integer argument and touches no memory of ours.
    let set = unsafe {
        libc::ioctl(
            queue.as_raw_fd(),
            libc::TUNSETOFFLOAD,
            libc::c_ulong::from(flags),
        )
    };
    assert_eq!(set, 0, "the offloads: {}", io::Error::last_os_error());
}

/// The sum of `bytes` as the Internet's checksum adds them, folded, not
/// complemented.
fn added(bytes: &[u8]) -> u16 {
    let sum = bytes
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum::<u32>();
    let folded = (sum & 0xffff) + (sum >> 16);
    u16::try_from((folded & 0xffff) + (folded >> 16)).expect("folded")
}

/// How a frame read from a tap carries its transport's checksum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Summed {
    /// In full, in the segment.
    Whole,
    /// Left for the guest to finish (NEEDS_CSUM in the vnet header).
    Partial,
}

/// Whether the TCP or UDP segment of `frame` (a vnet header, then Ethernet)
/// has a right checksum, as its guest would take it: one left partial is
/// finished at the header's start and offset first, as a guest's driver
/// does. Gives how it was carried, or none when the sum is wrong.
fn summed_right(frame: &[u8]) -> Option<Summed> {
    let header = frame.get(..VIRTIO_NET_HEADER)?;
    let partial = header[0] & 1 == 1;
    let mut ethernet = frame.get(VIRTIO_NET_HEADER..)?.to_vec();
    if partial {
        let start = usize::from(u16::from_le_bytes([header[6], header[7]]));
        let offset = usize::from(u16::from_le_bytes([header[8], header[9]]));
        let finished = !added(ethernet.get(start..)?);
        let at = start + offset;
        ethernet
            .get_mut(at..at + 2)?
            .copy_from_slice(&finished.to_be_bytes());
    }
    let ip = ethernet.get(14..)?;
    let length = usize::from(u16::from_be_bytes([*ip.get(2)?, *ip.get(3)?]));
    let header_length = usize::from(ip.first()? & 0x0f) * 4;
    let protocol = *ip.get(9)?;
    let segment = ip.get(header_length..length)?;
    if protocol == 17 && segment.get(6..8)? == [0, 0] {
        return None;
    }
    let mut pseudo = Vec::with_capacity(12 + segment.len());
    pseudo.extend(ip.get(12..20)?);
    pseudo.extend([0, protocol]);
    pseudo.extend(u16::try_from(segment.len()).ok()?.to_be_bytes());
    pseudo.extend(segment);
    (checksum(&pseudo) == 0).then_some(match partial {
        true => Summed::Partial,
        false => Summed::Whole,
    })
}

/// Reads frames of `queue` for `within` until `wanted` takes one, whole.
fn frame_of(
    queue: &std::fs::File,
    within: Duration,
    wanted: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    let deadline = std::time::Instant::now() + within;
    let mut buffer = vec![0; 65_536 + VIRTIO_NET_HEADER];
    while std::time::Instant::now() < deadline {
        let mut wait = libc::pollfd {
            fd: queue.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes one pollfd that lives across the call.
        if unsafe { libc::poll(&raw mut wait, 1, 100) } <= 0 {
            continue;
        }
        let read = std::io::Read::read(&mut &*queue, &mut buffer).expect("a frame");
        if wanted(&buffer[..read]) {
            return Some(buffer[..read].to_vec());
        }
    }
    None
}

/// A UDP answer of a connected network's names reaches its machine with a
/// right checksum, summed in full for a guest that takes no checksums, and
/// whole or left partial for one that does: never wrong. It says which it
/// met, and LACKING for the partial sum where the host gave it whole.
#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_names_answer_over_udp_is_summed_right_for_a_guest_that_takes_checksums_and_one_that_does_not()
{
    isolated("names-sums", |settings| {
        sh("for k in all default; do echo 0 > /proc/sys/net/ipv4/conf/$k/rp_filter; done");
        let (_network, _own, connected) = two_scopes_at_one_address(settings);
        let device = crate::names_device(vni(VNI));
        let socket = bound(libc::SOCK_DGRAM, &device);
        let answers = answer_as(
            &socket,
            b"an answer of the names, long enough to be summed in parts",
        );
        let mut seen = Vec::new();
        for (offers, port) in [(0, 5353), (libc::TUN_F_CSUM, 5354)] {
            offered(&connected, offers);
            let question = udp_frame((SHARED, port), (GATEWAY, 53), b"who");
            let mut frame = None;
            for _ in 0..10 {
                std::io::Write::write_all(&mut &connected, &question).expect("the machine asks");
                frame = frame_of(&connected, Duration::from_millis(400), |frame| {
                    parse(frame)
                        .is_some_and(|seen| seen.from == GATEWAY && seen.to == (SHARED, port))
                });
                if frame.is_some() {
                    break;
                }
            }
            let frame = frame.expect("answered");
            let summed = summed_right(&frame);
            assert!(
                summed.is_some(),
                "offered {offers}: the answer's checksum is right"
            );
            seen.push((offers, summed));
        }
        assert_eq!(
            seen[0],
            (0, Some(Summed::Whole)),
            "a guest that takes no checksums is given them whole"
        );
        // The partial path runs only where the host gives a checksumming guest
        // the sum partial: a green with it whole proves nothing of finishing.
        match seen[1].1 {
            Some(Summed::Partial) => {
                eprintln!("a guest that takes checksums was given its sum partial, finished right")
            }
            _ => eprintln!(
                "LACKING tests::naming::a_names_answer_over_udp_is_summed_right_for_a_guest_that_takes_checksums_and_one_that_does_not: this host gave a guest that takes checksums its UDP sum whole, so no partial sum was finished here: in-stock-vm's kernels give it partial"
            ),
        }
        drop(socket);
        answers.join().expect("the names");
    });
}

/// A TCP segment from the machine's side, with `seq`, `ack`, `flags`, a
/// window of 64 KiB, the options `options` and `payload`.
fn tcp_segment(
    from: (Ipv4Addr, u16),
    to: (Ipv4Addr, u16),
    (seq, ack, flags): (u32, u32, u8),
    options: &[u8],
    payload: &[u8],
) -> Vec<u8> {
    let header = 20 + options.len();
    let mut segment = Vec::with_capacity(header + payload.len());
    segment.extend(from.1.to_be_bytes());
    segment.extend(to.1.to_be_bytes());
    segment.extend(seq.to_be_bytes());
    segment.extend(ack.to_be_bytes());
    segment.push(u8::try_from(header / 4).expect("small") << 4);
    segment.push(flags);
    segment.extend([0xff, 0xff, 0, 0, 0, 0]);
    segment.extend(options);
    segment.extend(payload);
    let mut pseudo = Vec::with_capacity(12 + segment.len());
    pseudo.extend(from.0.octets());
    pseudo.extend(to.0.octets());
    pseudo.extend([0, 6]);
    pseudo.extend(u16::try_from(segment.len()).expect("small").to_be_bytes());
    pseudo.extend(&segment);
    let sum = checksum(&pseudo);
    segment[16..18].copy_from_slice(&sum.to_be_bytes());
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

/// The sequence number, the flags and the payload of a TCP frame of `queue`.
fn tcp_of(frame: &[u8]) -> Option<(u32, u8, Vec<u8>)> {
    let ethernet = frame.get(VIRTIO_NET_HEADER..)?;
    let ip = ethernet.get(14..)?;
    if ethernet.get(12..14)? != [0x08, 0x00] || *ip.get(9)? != 6 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([*ip.get(2)?, *ip.get(3)?]));
    let tcp = ip.get(usize::from(ip.first()? & 0x0f) * 4..length)?;
    let seq = u32::from_be_bytes(tcp.get(4..8)?.try_into().ok()?);
    let offset = usize::from(tcp.get(12)? >> 4) * 4;
    Some((seq, *tcp.get(13)?, tcp.get(offset..)?.to_vec()))
}

/// A TCP answer of a connected network's names larger than the MTU reaches
/// its machine whole, each frame's sum right: within the MTU for a guest
/// that takes no offloads, of any size for one that takes checksums and
/// segmentation.
#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_names_answer_over_tcp_larger_than_the_mtu_reaches_its_machine_whole() {
    isolated("names-large", |settings| {
        sh("for k in all default; do echo 0 > /proc/sys/net/ipv4/conf/$k/rp_filter; done");
        let mtu = usize::from(settings.mtu);
        let (_network, _own, connected) = two_scopes_at_one_address(settings);
        let device = crate::names_device(vni(VNI));
        let listener = bound(libc::SOCK_STREAM, &device);
        // SAFETY: the listener is a bound socket of ours.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 8) }, 0);
        let listener = std::net::TcpListener::from(listener);
        let answer: Vec<u8> = (0..6_000u32)
            .map(|n| u8::try_from(n % 251).expect("a byte"))
            .collect();
        let given = answer.clone();
        let serving = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("the machine's connection");
                std::io::Write::write_all(&mut stream, &given).expect("the answer");
            }
        });
        let offloads = [0, libc::TUN_F_CSUM | libc::TUN_F_TSO4];
        for (turn, offers) in offloads.into_iter().enumerate() {
            offered(&connected, offers);
            let port = 40100 + u16::try_from(turn).expect("small");
            let from = (SHARED, port);
            let to = (GATEWAY, 53);
            // The most a segment may carry, as the machine's MTU allows.
            let most = u16::try_from(mtu - 40).expect("small").to_be_bytes();
            let mss = [2, 4, most[0], most[1]];
            let mut synack = None;
            for _ in 0..10 {
                std::io::Write::write_all(
                    &mut &connected,
                    &tcp_segment(from, to, (1000, 0, 0x02), &mss, &[]),
                )
                .expect("the machine opens");
                synack = frame_of(&connected, Duration::from_millis(400), |frame| {
                    tcp_answer(frame)
                        .is_some_and(|seen| seen.to == from && seen.flags & 0x12 == 0x12)
                });
                if synack.is_some() {
                    break;
                }
            }
            let (server, _, _) = tcp_of(&synack.expect("taken")).expect("a segment");
            std::io::Write::write_all(
                &mut &connected,
                &tcp_segment(from, to, (1001, server.wrapping_add(1), 0x10), &[], &[]),
            )
            .expect("the machine acknowledges");
            let first = server.wrapping_add(1);
            let mut got = vec![None::<u8>; answer.len()];
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while got.iter().any(Option::is_none) && std::time::Instant::now() < deadline {
                let Some(frame) = frame_of(&connected, Duration::from_millis(200), |frame| {
                    tcp_answer(frame).is_some_and(|seen| seen.to == from)
                }) else {
                    continue;
                };
                assert!(
                    summed_right(&frame).is_some(),
                    "offered {offers}: every frame's sum is right"
                );
                if offers == 0 {
                    assert!(
                        frame.len() - VIRTIO_NET_HEADER <= mtu + 14,
                        "a guest that takes no segmentation is given frames within its MTU: {}",
                        frame.len()
                    );
                }
                let (seq, _, payload) = tcp_of(&frame).expect("a segment");
                let at = usize::try_from(seq.wrapping_sub(first)).expect("an offset");
                for (n, byte) in payload.into_iter().enumerate() {
                    if let Some(slot) = got.get_mut(at + n) {
                        *slot = Some(byte);
                    }
                }
            }
            let got: Option<Vec<u8>> = got.into_iter().collect();
            assert_eq!(
                got.as_deref(),
                Some(&answer[..]),
                "offered {offers}: the answer whole"
            );
        }
        serving.join().expect("the names");
    });
}
