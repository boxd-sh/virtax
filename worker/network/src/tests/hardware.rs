//! The worker's devices have the gateway's hardware address from their
//! making, and a look gives it back to one that has another.

use super::*;

const OTHER: maps::Hardware = [0x12, 0xc0, 0x8f, 0x85, 0xe5, 0x1b];

/// Waits out the looks a tap's setting up has soon after, so that what a
/// test sets behind the worker is found by its own look alone.
fn past_the_soon_looks() {
    let soon: Duration = crate::network::HARDWARE_SOON.iter().sum();
    std::thread::sleep(soon + Duration::from_millis(500));
}

fn look(network: &Network) -> crate::HardwareLooked {
    crate::keep_the_hardware(&network.hardware_wanted())
}

fn hardware_of(netlink: &mut Netlink, name: &str) -> Vec<u8> {
    let index = system::index(name).expect("the device");
    netlink
        .hardware(index)
        .expect("read")
        .expect("a hardware address")
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_made_with_a_hardware_address_has_it_from_its_making() {
    isolated("hardware-made", |_| {
        let mut netlink = Netlink::open().expect("a netlink socket");
        let given = maps::hardware(GATEWAY.octets());
        let mut kinds = vec![("vx-made-tun", crate::netlink::Kind::Tunnel { port: 6082 })];
        if dummies() {
            kinds.push(("vx-made-dum", crate::netlink::Kind::Dummy));
        }
        for (name, kind) in kinds {
            assert!(
                netlink.make(name, kind, Some(given)).expect("made"),
                "{name} is new"
            );
            assert_eq!(
                hardware_of(&mut netlink, name),
                given.to_vec(),
                "{name} has it before anything else is set"
            );
        }
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_given_another_hardware_address_behind_the_worker_has_the_gateway_s_again_at_the_look() {
    isolated("hardware-kept", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let first = tap("vx-hw");
        let index = network
            .tap(&first, crate::Scope::Cluster, Ipv4Addr::new(10, 1, 2, 3))
            .expect("the tap");
        past_the_soon_looks();
        let gateway = maps::hardware(GATEWAY.octets()).to_vec();
        let mut netlink = Netlink::open().expect("a netlink socket");
        assert_eq!(hardware_of(&mut netlink, DEVICE), gateway);
        assert_eq!(hardware_of(&mut netlink, first.as_str()), gateway);
        assert_eq!(
            look(&network),
            crate::HardwareLooked::default(),
            "nothing to put right"
        );
        let device = system::index(DEVICE).expect("the device");
        netlink
            .set(device, Change::Hardware(OTHER))
            .expect("another, behind the worker");
        netlink
            .set(index, Change::Hardware(OTHER))
            .expect("another, behind the worker");
        let put_right = look(&network).put_right;
        let had = String::from("12:c0:8f:85:e5:1b");
        assert_eq!(
            put_right,
            vec![
                (DEVICE.to_owned(), had.clone()),
                (first.as_str().to_owned(), had)
            ],
            "each is named, with what it had"
        );
        assert_eq!(hardware_of(&mut netlink, DEVICE), gateway);
        assert_eq!(hardware_of(&mut netlink, first.as_str()), gateway);
        assert_eq!(look(&network), crate::HardwareLooked::default());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_device_that_cannot_be_put_right_is_said_and_the_ones_after_it_are_looked_at_still() {
    isolated("hardware-failed", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let second = tap("vx-hw-two");
        let index = network
            .tap(&second, crate::Scope::Cluster, Ipv4Addr::new(10, 1, 2, 5))
            .expect("the tap");
        past_the_soon_looks();
        let mut netlink = Netlink::open().expect("a netlink socket");
        let device = system::index(DEVICE).expect("the device");
        for one in [device, index] {
            netlink
                .set(one, Change::Hardware(OTHER))
                .expect("another, behind the worker");
        }
        let mut wanted = network.hardware_wanted();
        wanted.devices.insert(0, (String::from("vx-gone"), 9999));
        // A multicast address is one no device takes: each setting fails.
        let given = wanted.gateway;
        wanted.gateway = [0x03, 0, 0, 0, 0, 1];
        let looked = crate::keep_the_hardware(&wanted);
        assert_eq!(
            looked
                .failed
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            vec![DEVICE, second.as_str()],
            "each that fails is named, the one after a failure is tried still, and one gone is passed over: {looked:?}"
        );
        assert!(looked.put_right.is_empty(), "{looked:?}");
        wanted.gateway = given;
        assert_eq!(
            crate::keep_the_hardware(&wanted)
                .put_right
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            vec![DEVICE.to_owned(), second.as_str().to_owned()]
        );
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_tap_given_another_hardware_address_just_after_its_setting_up_has_the_gateway_s_again_soon() {
    isolated("hardware-soon", |settings| {
        let mut network = Network::open(settings).expect("the network opens");
        let soon = tap("vx-soon");
        let index = network
            .tap(&soon, crate::Scope::Cluster, Ipv4Addr::new(10, 1, 2, 4))
            .expect("the tap");
        let mut netlink = Netlink::open().expect("a netlink socket");
        // As udev's own address, written over the one the worker gave.
        netlink
            .set(index, Change::Hardware(OTHER))
            .expect("another, behind the worker");
        let gateway = maps::hardware(GATEWAY.octets()).to_vec();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while hardware_of(&mut netlink, soon.as_str()) != gateway {
            assert!(
                std::time::Instant::now() < deadline,
                "put right within seconds of its setting up, with no look of the worker's"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        // And once more a few seconds later.
        netlink
            .set(index, Change::Hardware(OTHER))
            .expect("another again");
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while hardware_of(&mut netlink, soon.as_str()) != gateway {
            assert!(
                std::time::Instant::now() < deadline,
                "put right by the second look"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}
