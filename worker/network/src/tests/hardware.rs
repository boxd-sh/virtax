//! The worker's devices have the gateway's hardware address from their
//! making, and a look gives it back to one that has another.

use super::*;

const OTHER: maps::Hardware = [0x12, 0xc0, 0x8f, 0x85, 0xe5, 0x1b];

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
        let gateway = maps::hardware(GATEWAY.octets()).to_vec();
        let mut netlink = Netlink::open().expect("a netlink socket");
        assert_eq!(hardware_of(&mut netlink, DEVICE), gateway);
        assert_eq!(hardware_of(&mut netlink, first.as_str()), gateway);
        assert_eq!(
            network.keep_the_hardware().expect("looked"),
            Vec::new(),
            "nothing to put right"
        );
        let device = system::index(DEVICE).expect("the device");
        netlink
            .set(device, Change::Hardware(OTHER))
            .expect("another, behind the worker");
        netlink
            .set(index, Change::Hardware(OTHER))
            .expect("another, behind the worker");
        let put_right = network.keep_the_hardware().expect("looked");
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
        assert_eq!(network.keep_the_hardware().expect("looked"), Vec::new());
    });
}
