use super::*;
use prost::Message;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn report(state: &mut State, reported: Reported) -> Outcome {
    apply(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })),
    )
}

fn transition(state: &mut State, machine: &str, to: Phase) {
    done::<proto::Placed>(report(
        state,
        Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to as i32,
            on: String::from("w1"),
        }),
    ));
}

fn cluster() -> State {
    let mut state = State::default();
    done::<proto::Member>(apply(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    done::<model::Network>(apply(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            extern_: None,
            own: None,
            id: String::from("n1"),
            made: None,
            described: None,
            range: None,
        })),
    ));
    state
}

fn efi_machine(
    id: &str,
    disk: &str,
    address: &str,
    egress: Option<model::Egress>,
) -> proto::Change {
    change(Change::CreateMachine(proto::CreateMachine {
        id: String::from(id),
        made: None,
        start: Some(model::Start {
            from: Some(model::start::From::Efi(model::FromEfi {
                architecture: None,
                disk: String::from(disk),
                size: Some(model::Size {
                    cpus: 2,
                    memory: 1 << 30,
                    most: None,
                }),
            })),
        }),
        described: None,
        devices: vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                name: String::from("eth0"),
                network: String::from("n1"),
                address: String::from(address),
                egress,
                names: Vec::new(),
                ..Default::default()
            })),
        }],
        on: String::from("w1"),
    }))
}

fn disk(state: &mut State, id: &str) {
    done::<model::Disk>(apply(
        state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
        })),
    ));
    done::<model::Disk>(report(
        state,
        Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            layer: String::new(),
            disk: String::from(id),
            size: 0,
            says: None,
        }),
    ));
}

fn capture(state: &mut State, point: &str) -> model::Point {
    done(apply(
        state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from(point),
            made: None,
            described: None,
            disks: vec![proto::CapturedDisk {
                name: String::from("boot"),
                disk: format!("{point}-disk"),
                live: format!("{point}-live"),
            }],
        })),
    ))
}

fn from_point(
    id: &str,
    point: &str,
    disk: &str,
    net: &str,
    egress: Option<model::Egress>,
) -> proto::Change {
    change(Change::CreateMachine(proto::CreateMachine {
        id: String::from(id),
        start: Some(model::Start {
            from: Some(model::start::From::Point(model::FromPoint {
                point: String::from(point),
                disk: String::from(disk),
            })),
        }),
        devices: vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                name: String::from(net),
                network: String::from("n1"),
                address: String::from("10.1.0.3"),
                egress,
                ..Default::default()
            })),
        }],
        on: String::from("w1"),
        ..Default::default()
    }))
}

fn ran() -> model::Inside {
    model::Inside {
        run: Some(model::Run {
            command: vec![String::from("/usr/bin/setup-done")],
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn template(egress: Option<model::Egress>) -> State {
    let mut state = cluster();
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(
        &mut state,
        efi_machine("m1", "d1", "10.1.0.2", egress),
    ));
    held::change(&mut state, 0, |machine| machine.inside = Some(ran()));
    transition(&mut state, "m1", Phase::Running);
    let point = capture(&mut state, "p1");
    assert_eq!(
        point.inside,
        Some(ran()),
        "the point keeps what its machine ran"
    );
    done::<proto::Noted>(report(
        &mut state,
        Reported::Taken(proto::TakenHere {
            point: String::from("p1"),
            of: Some(proto::Taken::default()),
            machine: String::new(),
        }),
    ));
    done::<proto::Noted>(report(
        &mut state,
        Reported::Granted(proto::reported::Granted {
            runs: Vec::new(),
            granted: Some(proto::Segment {
                on: String::from("pool-a"),
                at: 0,
                r#use: None,
            }),
            to: Some(proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::State(String::from("p1"))),
            }),
            by: String::from("w1"),
            also: Vec::new(),
        }),
    ));
    done::<proto::Noted>(report(&mut state, Reported::Kept(String::from("p1"))));
    disk(&mut state, "d2");
    disk(&mut state, "d3");
    state
}

fn none() -> Option<model::Egress> {
    Some(model::Egress {
        egress: Some(model::egress::Egress::Everything(false)),
    })
}

fn everything() -> Option<model::Egress> {
    Some(model::Egress {
        egress: Some(model::egress::Egress::Everything(true)),
    })
}

fn a_rule() -> Option<model::Egress> {
    Some(model::Egress {
        egress: Some(model::egress::Egress::Rules(model::Rules {
            rules: vec![model::Rule {
                action: model::rule::Action::Allow as i32,
                to: String::from("10.0.0.0/8"),
                ..Default::default()
            }],
        })),
    })
}

/// What the one net of a machine made from the point of a machine whose net
/// let out `before`, at `rules`, is given, as `net` with `egress`.
fn made(
    rules: u32,
    before: Option<model::Egress>,
    net: &str,
    egress: Option<model::Egress>,
) -> Option<model::Egress> {
    let mut state = template(before);
    state.set_rules(rules);
    let made: proto::Placed = done(apply_to(
        &mut state,
        from_point("m2", "p1", "d2", net, egress),
    ));
    devices(made.shape.as_ref()).find_map(|kind| match kind {
        model::device::Kind::Net(net) => net.egress.clone(),
        _ => None,
    })
}

#[test]
fn from_the_eleventh_rules_a_net_given_without_egress_lets_out_what_the_point_s_net_did() {
    assert_eq!(made(11, none(), "eth0", None), none());
    assert_eq!(made(11, a_rule(), "eth0", None), a_rule());
    assert_eq!(
        made(11, None, "eth0", None),
        everything(),
        "a point's net that let out everything"
    );
}

#[test]
fn below_the_eleventh_rules_a_net_given_without_egress_lets_out_everything_as_before() {
    assert_eq!(made(10, none(), "eth0", None), everything());
    assert_eq!(made(10, a_rule(), "eth0", None), everything());
}

#[test]
fn a_net_given_its_egress_keeps_it_at_either_rules() {
    for rules in [10, 11] {
        assert_eq!(
            made(rules, none(), "eth0", everything()),
            everything(),
            "rules {rules}"
        );
        assert_eq!(
            made(rules, a_rule(), "eth0", none()),
            none(),
            "rules {rules}"
        );
    }
}
