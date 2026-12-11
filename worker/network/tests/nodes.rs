//! A machine opens nothing to an address of the host it is on, whichever of
//! the host's cards holds it and whenever it came, while the outside beyond
//! that card stays reached and answers to what the host opened still pass;
//! behind a default route too, where every address at once and a group of
//! addresses reach nobody.

mod bench;

use std::process::Command;

use bench::{Bench, CALLER, GATEWAY, MACHINE, Shape, Transport, answer, ip_frame, outside_network};
use virtax_network_maps::{Address, hardware, protocol, reason};

const REDIRECTED: i32 = 7;
const DROPPED: i32 = 2;

/// The address `outside_network` gives the host's card.
const CARD_ADDRESS: Address = [198, 51, 100, 1];
/// An address the host is given after the programs are loaded.
const LATER_ADDRESS: Address = [192, 0, 2, 77];

const SYN: u8 = 0x02;

fn from_the_machine(protocol: u8, to: Address, segment: &[u8]) -> Vec<u8> {
    ip_frame(
        (hardware(MACHINE), hardware(GATEWAY)),
        protocol,
        MACHINE,
        to,
        segment,
        &Shape::default(),
    )
}

fn opening(to: Address, port: u16) -> Vec<u8> {
    let mut segment = Vec::new();
    segment.extend_from_slice(&40000u16.to_be_bytes());
    segment.extend_from_slice(&port.to_be_bytes());
    segment.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0x50, SYN, 0xff, 0xff, 0, 0, 0, 0]);
    from_the_machine(protocol::TCP, to, &segment)
}

fn echo(to: Address) -> Vec<u8> {
    from_the_machine(protocol::ICMP, to, &[8, 0, 0xf7, 0xfe, 0, 1, 0, 0])
}

fn datagram(to: Address, port: u16) -> Vec<u8> {
    let mut segment = Vec::new();
    segment.extend_from_slice(&40000u16.to_be_bytes());
    segment.extend_from_slice(&port.to_be_bytes());
    segment.extend_from_slice(&[0, 8, 0, 0]);
    from_the_machine(protocol::UDP, to, &segment)
}

fn ip(arguments: &[&str]) {
    let status = Command::new("ip")
        .args(arguments)
        .status()
        .expect("ip runs");
    assert!(status.success(), "ip {arguments:?}");
}

fn dropped_as_node(run: &bench::Run) {
    assert_eq!(
        (run.action, run.trace.reason),
        (DROPPED, reason::NODE),
        "{run:?}"
    );
}

fn into_the_host(run: &bench::Run) {
    assert_eq!(run.action, REDIRECTED, "{run:?}");
    assert_eq!(run.trace.reason, reason::NONE, "{run:?}");
}

#[test]
#[ignore = "needs CAP_NET_ADMIN and CAP_BPF: ./check runs it with sudo"]
fn a_machine_opens_nothing_to_an_address_of_the_host_it_is_on() {
    outside_network();
    let mut bench = Bench::new();
    dropped_as_node(&bench.sent_by_the_machine(&opening(CARD_ADDRESS, 22)));
    dropped_as_node(&bench.sent_by_the_machine(&echo(CARD_ADDRESS)));
    dropped_as_node(&bench.sent_by_the_machine(&datagram(CARD_ADDRESS, 53)));
    into_the_host(&bench.sent_by_the_machine(&answer(Transport::Tcp, 8080, (CARD_ADDRESS, 40000))));

    into_the_host(&bench.sent_by_the_machine(&opening(CALLER, 443)));
    into_the_host(&bench.sent_by_the_machine(&echo(CALLER)));
    into_the_host(&bench.sent_by_the_machine(&datagram(CALLER, 53)));

    let [a, b, c, d] = LATER_ADDRESS;
    ip(&[
        "route",
        "add",
        &format!("{a}.{b}.{c}.0/24"),
        "via",
        "198.51.100.9",
    ]);
    into_the_host(&bench.sent_by_the_machine(&opening(LATER_ADDRESS, 22)));
    ip(&[
        "address",
        "add",
        &format!("{a}.{b}.{c}.{d}/32"),
        "dev",
        "edge0",
    ]);
    dropped_as_node(&bench.sent_by_the_machine(&opening(LATER_ADDRESS, 22)));

    ip(&["route", "add", "default", "via", "198.51.100.9"]);
    dropped_as_node(&bench.sent_by_the_machine(&opening(CARD_ADDRESS, 22)));
    dropped_as_node(&bench.sent_by_the_machine(&datagram(CARD_ADDRESS, 53)));
    for many in [
        [255, 255, 255, 255],
        [10, 255, 255, 255],
        [224, 0, 0, 251],
        [239, 1, 2, 3],
    ] {
        dropped_as_node(&bench.sent_by_the_machine(&datagram(many, 9997)));
        dropped_as_node(&bench.sent_by_the_machine(&opening(many, 22)));
        dropped_as_node(&bench.sent_by_the_machine(&echo(many)));
    }
    into_the_host(&bench.sent_by_the_machine(&opening([203, 0, 113, 7], 443)));
    into_the_host(&bench.sent_by_the_machine(&datagram([203, 0, 113, 7], 443)));
}
