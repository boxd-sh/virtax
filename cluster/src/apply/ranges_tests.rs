use super::*;
use model::port_or_range::PortOrRange;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

const SHARED: &str = "109.94.97.83";

fn run(state: &mut State, change: Change) -> Outcome {
    apply(
        state,
        proto::Change {
            change: Some(change),
        },
    )
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn refused(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Done(answer) => panic!("done: {answer:?}"),
        Outcome::Refused(refusal) => refusal,
    }
}

fn span(from: u32, to: u32) -> model::PortRange {
    model::PortRange { from, to }
}

fn staging() -> Vec<model::PortRange> {
    vec![span(20_000, 29_999), span(61_000, 65_535)]
}

fn held(range: &str, use_: proto::RangeUse, only: Vec<model::PortRange>) -> proto::RangeHeld {
    proto::RangeHeld {
        range: String::from(range),
        address: String::from(SHARED),
        r#use: use_ as i32,
        blocks: vec![format!("{SHARED}/32")],
        only,
    }
}

fn shared(dns: bool) -> State {
    let mut state = State::default();
    let held = run(
        &mut state,
        Change::HoldAddresses(proto::HoldAddresses {
            node: String::from("ctl-0"),
            held: vec![
                held("public", proto::RangeUse::Ports, staging()),
                held("web", proto::RangeUse::Hosts, Vec::new()),
            ],
            dns: dns.then(|| proto::Dns {
                address: String::from(SHARED),
                name: String::from("ns1.example.com"),
            }),
        }),
    );
    assert!(matches!(held, Outcome::Done(_)), "{held:?}");
    state
}

fn range(blocks: &str, only: Vec<model::PortRange>) -> proto::RangeConfig {
    proto::RangeConfig {
        name: String::from("public"),
        r#use: proto::RangeUse::Ports as i32,
        blocks: vec![String::from(blocks)],
        only,
    }
}

fn allocate(
    state: &mut State,
    id: &str,
    range: proto::RangeConfig,
    protocol: proto::Protocol,
    port: Option<PortOrRange>,
    seed: u64,
) -> Outcome {
    run(
        state,
        Change::AllocatePort(proto::AllocatePort {
            id: String::from(id),
            ask: Some(proto::Allocation {
                range: Some(range),
                protocol: protocol as i32,
                address: None,
                port: port.map(|port| model::PortOrRange {
                    port_or_range: Some(port),
                }),
                seed,
            }),
            ..Default::default()
        }),
    )
}

#[test]
fn an_address_in_a_hosts_range_and_a_ports_range_is_held_in_both_with_the_spans_given() {
    let state = shared(false);
    let names: Vec<(&str, &str)> = state
        .ranges
        .iter()
        .flat_map(|range| {
            range
                .held
                .iter()
                .map(move |held| (range.name.as_str(), held.address.as_str()))
        })
        .collect();
    assert_eq!(names, vec![("public", SHARED), ("web", SHARED)]);
    assert_eq!(state.ranges[0].only, staging());
    assert!(state.ranges[1].only.is_empty());
}

#[test]
fn any_port_is_picked_inside_the_spans_given() {
    let mut state = shared(false);
    for seed in 0..64 {
        let port: proto::PublicPort = done(allocate(
            &mut state,
            &format!("p-{seed}"),
            range(SHARED, staging()),
            proto::Protocol::Tcp,
            None,
            seed,
        ));
        assert!(
            (20_000..=29_999).contains(&port.port) || (61_000..=65_535).contains(&port.port),
            "{}",
            port.port
        );
    }
}

#[test]
fn a_port_outside_the_spans_is_never_given() {
    let mut state = shared(false);
    let ssh = refused(allocate(
        &mut state,
        "p-1",
        range(SHARED, staging()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Port(22)),
        1,
    ));
    assert_eq!(ssh.code(), tonic::Code::InvalidArgument);
    assert_eq!(
        ssh.decode::<proto::PortNotGiven>().unwrap(),
        proto::PortNotGiven {
            range: String::from("public"),
            port: 22,
        }
    );
    let given: proto::PublicPort = done(allocate(
        &mut state,
        "p-2",
        range(SHARED, staging()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Port(20_000)),
        1,
    ));
    assert_eq!(given.port, 20_000);
}

#[test]
fn a_span_asked_for_is_cut_down_to_the_spans_given() {
    let mut state = shared(false);
    for seed in 0..8 {
        let port: proto::PublicPort = done(allocate(
            &mut state,
            &format!("p-{seed}"),
            range(SHARED, staging()),
            proto::Protocol::Udp,
            Some(PortOrRange::Ports(span(100, 20_007))),
            seed,
        ));
        assert!((20_000..=20_007).contains(&port.port), "{}", port.port);
    }
    let none = refused(allocate(
        &mut state,
        "p-9",
        range(SHARED, staging()),
        proto::Protocol::Udp,
        Some(PortOrRange::Ports(span(100, 20_007))),
        9,
    ));
    assert_eq!(none.detail_type, "virtax.cluster.NoFreePort");
    let outside = refused(allocate(
        &mut state,
        "p-10",
        range(SHARED, staging()),
        proto::Protocol::Udp,
        Some(PortOrRange::Ports(span(100, 200))),
        10,
    ));
    assert_eq!(outside.detail_type, "virtax.cluster.NoFreePort");
}

#[test]
fn an_address_with_hosts_and_a_dns_listener_never_gives_out_80_443_or_53() {
    let mut state = shared(true);
    let every = || vec![span(1, 65_535)];
    for (port, protocol) in [
        (80, proto::Protocol::Tcp),
        (443, proto::Protocol::Tcp),
        (443, proto::Protocol::Udp),
        (53, proto::Protocol::Tcp),
        (53, proto::Protocol::Udp),
    ] {
        let kept = refused(allocate(
            &mut state,
            "p-1",
            range(SHARED, every()),
            protocol,
            Some(PortOrRange::Port(port)),
            1,
        ));
        assert_eq!(
            kept.decode::<proto::PortNotGiven>().unwrap(),
            proto::PortNotGiven {
                range: String::from("public"),
                port,
            }
        );
    }
    for seed in 0..2 {
        let port: proto::PublicPort = done(allocate(
            &mut state,
            &format!("p-{seed}"),
            range(SHARED, every()),
            proto::Protocol::Tcp,
            Some(PortOrRange::Ports(span(79, 81))),
            seed,
        ));
        assert_ne!(port.port, 80);
    }
    let gone = refused(allocate(
        &mut state,
        "p-gone",
        range(SHARED, every()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Ports(span(79, 81))),
        3,
    ));
    assert_eq!(gone.detail_type, "virtax.cluster.NoFreePort");
    let taken = refused(allocate(
        &mut state,
        "p-taken",
        range(SHARED, every()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Port(81)),
        3,
    ));
    assert_eq!(taken.detail_type, "virtax.cluster.PortTaken");
    let elsewhere: proto::PublicPort = done(allocate(
        &mut state,
        "p-elsewhere",
        range("203.0.113.1", every()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Port(80)),
        1,
    ));
    assert_eq!(
        (elsewhere.address.as_str(), elsewhere.port),
        ("203.0.113.1", 80)
    );
}

#[test]
fn a_port_a_gateway_has_on_a_shared_address_is_not_given() {
    let mut state = shared(false);
    state.gateways.push(proto::KeptGateway {
        gateway: Some(proto::Gateway {
            id: String::from("g-1"),
            address: String::from(SHARED),
            port: 20_022,
            ..Default::default()
        }),
        ..Default::default()
    });
    let kept = refused(allocate(
        &mut state,
        "p-1",
        range(SHARED, staging()),
        proto::Protocol::Tcp,
        Some(PortOrRange::Port(20_022)),
        1,
    ));
    assert_eq!(kept.detail_type, "virtax.cluster.PortNotGiven");
    let udp: proto::PublicPort = done(allocate(
        &mut state,
        "p-2",
        range(SHARED, staging()),
        proto::Protocol::Udp,
        Some(PortOrRange::Port(20_022)),
        1,
    ));
    assert_eq!(udp.port, 20_022);
}

#[test]
fn a_dns_port_is_given_where_no_listener_is() {
    let mut state = shared(false);
    let port: proto::PublicPort = done(allocate(
        &mut state,
        "p-1",
        range(SHARED, vec![span(53, 53)]),
        proto::Protocol::Udp,
        None,
        1,
    ));
    assert_eq!(port.port, 53);
}
