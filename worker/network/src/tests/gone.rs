//! A machine that goes leaves no connection of its own behind in any map
//! the programs keep a machine's connections in: the address given to
//! another machine, left and walked late, or not named at the first apply
//! of a program that starts again.

use std::path::Path;

use super::*;
use crate::network::table;
use crate::{CardName, Edge};

const ADDRESS: [u8; 4] = [10, 1, 2, 3];

/// A connection a node of the cluster opened to the machine at `machine`.
fn by_a_node(machine: [u8; 4]) -> maps::FlowKey {
    maps::FlowKey {
        machine,
        caller: THIS.octets(),
        machine_port: [0x1f, 0x90],
        caller_port: [0x9c, 0x40],
        protocol: 17,
        _pad: [0; 3],
    }
}

/// A connection from the outside to the machine at `machine` through a
/// public port at this host's edge.
fn entered(machine: [u8; 4]) -> maps::FlowKey {
    maps::FlowKey {
        machine,
        caller: [198, 51, 100, 9],
        machine_port: [0, 80],
        caller_port: [0x9c, 0x41],
        protocol: 6,
        _pad: [0; 3],
    }
}

fn card(name: &str) -> CardName {
    Netlink::open()
        .expect("a netlink socket")
        .make_pair(name, &format!("{name}-p"))
        .expect("a card");
    name.parse().expect("a device name")
}

/// A connection of the machine at `machine` in every map that keeps one.
fn connections_of_every_kind(network: &mut Network, machine: [u8; 4]) {
    table::<maps::FlowKey, u64>(&mut network.ebpf, names::BY_NODES)
        .expect("the node's connections")
        .insert(&by_a_node(machine), &0, 0)
        .expect("a node's connection");
    let edge = network.edge.as_mut().expect("an edge");
    table::<maps::FlowKey, maps::Back>(edge, names::ENTERED)
        .expect("the connections entered")
        .insert(
            &entered(machine),
            &maps::Back {
                address: [203, 0, 113, 10],
                port: [0, 80],
                _pad: [0; 2],
            },
            0,
        )
        .expect("a connection entered");
    table::<maps::FlowKey, maps::Through>(edge, names::FLOWS)
        .expect("the edge's flows")
        .insert(
            &entered(machine),
            &maps::Through {
                ingress: [192, 168, 0, 20],
            },
            0,
        )
        .expect("a flow through the edge");
}

/// The maps that still keep a connection of the machine at `machine`.
fn kept_of(network: &mut Network, machine: [u8; 4]) -> Vec<&'static str> {
    let mut kept = Vec::new();
    if table::<maps::FlowKey, u64>(&mut network.ebpf, names::BY_NODES)
        .expect("the node's connections")
        .keys()
        .filter_map(Result::ok)
        .any(|key| key.machine == machine)
    {
        kept.push(names::BY_NODES);
    }
    let edge = network.edge.as_mut().expect("an edge");
    if table::<maps::FlowKey, maps::Back>(edge, names::ENTERED)
        .expect("the connections entered")
        .keys()
        .filter_map(Result::ok)
        .any(|key| key.machine == machine)
    {
        kept.push(names::ENTERED);
    }
    if table::<maps::FlowKey, maps::Through>(edge, names::FLOWS)
        .expect("the edge's flows")
        .keys()
        .filter_map(Result::ok)
        .any(|key| key.machine == machine)
    {
        kept.push(names::FLOWS);
    }
    kept
}

fn opened(settings: Settings, name: &str) -> Network {
    let mut settings = settings;
    settings.edges = vec![Edge { card: card(name) }];
    Network::open(settings).expect("the network opens")
}

fn walk(network: &mut Network, pins: &Path) {
    let addresses = std::mem::take(&mut network.to_forget().lock().expect("the marks").pending);
    for (map, key) in crate::connections_of(pins, &addresses).expect("walked") {
        network
            .forget_connection(map, key)
            .expect("forgotten or kept");
    }
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn an_address_given_to_another_machine_keeps_no_connection_of_the_one_before() {
    isolated("gone-passed", |settings| {
        let mut network = opened(settings, "vx-gone-a");
        let first = tap("vx-gone-a");
        network
            .tap(&first, crate::Scope::Cluster, Ipv4Addr::from(ADDRESS))
            .expect("the tap");
        let mut given = routes(&first);
        given.nets.truncate(1);
        given.nets[0].owner = String::from("mch_before");
        network.apply(&given).expect("apply");
        connections_of_every_kind(&mut network, ADDRESS);
        given.nets[0].owner = String::from("mch_after");
        network
            .apply(&given)
            .expect("another machine has the address");
        assert_eq!(kept_of(&mut network, ADDRESS), Vec::<&str>::new());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn an_address_that_left_its_machine_keeps_no_connection_of_it_once_walked() {
    isolated("gone-left", |settings| {
        let pins = settings.pins.clone();
        let mut network = opened(settings, "vx-gone-b");
        let first = tap("vx-gone-b");
        network
            .tap(&first, crate::Scope::Cluster, Ipv4Addr::from(ADDRESS))
            .expect("the tap");
        let mut given = routes(&first);
        given.nets.truncate(1);
        given.nets[0].owner = String::from("mch_before");
        network.apply(&given).expect("apply");
        connections_of_every_kind(&mut network, ADDRESS);
        given.nets.clear();
        network.apply(&given).expect("the address leaves");
        walk(&mut network, &pins);
        assert_eq!(kept_of(&mut network, ADDRESS), Vec::<&str>::new());
    });
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_machine_the_first_apply_does_not_name_keeps_no_connection_once_swept() {
    isolated("gone-swept", |settings| {
        let mut network = opened(settings, "vx-gone-c");
        let first = tap("vx-gone-c");
        network
            .tap(&first, crate::Scope::Cluster, Ipv4Addr::from(ADDRESS))
            .expect("the tap");
        let gone = [10, 1, 2, 9];
        connections_of_every_kind(&mut network, gone);
        connections_of_every_kind(&mut network, ADDRESS);
        let mut given = routes(&first);
        given.nets.truncate(1);
        given.nets[0].owner = String::from("mch_here");
        network.may_sweep();
        network.apply(&given).expect("apply");
        assert_eq!(kept_of(&mut network, gone), Vec::<&str>::new());
        assert_eq!(
            kept_of(&mut network, ADDRESS),
            vec![names::BY_NODES, names::ENTERED, names::FLOWS],
            "a machine named keeps its own"
        );
    });
}
