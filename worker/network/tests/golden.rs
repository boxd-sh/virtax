//! Public ports whose ranges say nothing about their answers, byte for byte
//! as the build before this one handled them: every packet below, sent
//! through the ingress node's programs and the worker's, gives the action,
//! the trace and the packet that build gave, recorded in golden/before.txt.
//!
//! The record was written by this same file run against the build before
//! (`VIRTAX_GOLDEN_WRITE=<file>`), not by the code it checks.
//!
//! Left out, each held elsewhere: the Geneve options as the real tunnel
//! carries them (the record gives the programs what a tunnel said through
//! the trace's context; src/tests/geneve.rs sends real ones), coalesced
//! packets on this path (tests/edge.rs, tests/answers.rs), ARP, DHCP and
//! egress rules (tests/programs.rs, tests/dhcp.rs), and frames too short or
//! not IPv4.

mod bench;

use std::fmt::Write as _;

use bench::{
    Bench, CALLER, CALLER_HARDWARE, CALLER_PORT, CARD_HARDWARE, FOREIGN, GATEWAY, GUARDED_PORT,
    INGRESS, LOCAL_PORT, MACHINE, MACHINE_PORT, MOVED, NEW_WORKER, OPEN_PORT, OTHER_CALLER,
    OTHER_WORKER, PUBLIC, REMOTE, Run, SAME_TARGET_PORT, STRANGER, Shape, Transport, UNREACHABLE,
    WORKER, answer, call, echo, hash, largest_segment, opening, outside_network, packet, shaped,
    wrapped_call,
};
use virtax_network_maps::{Address, FlowKey, Left, hardware, names, protocol, wrapped};

const BEFORE: &str = include_str!("golden/before.txt");

/// The lines this build changes on purpose, as it now writes them: a caller
/// offering a segment larger than its port's cap.
const CHANGED: &str = include_str!("golden/changed.txt");

const NONE: ([u8; 4], u16) = ([0; 4], 0);
const UDP: Transport = Transport::Udp { checksummed: true };
const BARE_UDP: Transport = Transport::Udp { checksummed: false };

fn line(name: &str, run: &Run) -> String {
    let trace = &run.trace;
    let mut hex = String::with_capacity(run.packet.len() * 2);
    for byte in &run.packet {
        write!(hex, "{byte:02x}").expect("a string takes it");
    }
    format!(
        "{name} action={} trace={},{},{:?},{},{},{:?} packet={hex}",
        run.action,
        trace.action,
        trace.ifindex,
        trace.remote,
        trace.wrapped,
        trace.reason,
        trace.ingress,
    )
}

/// Every case, in order, run on one bench: later cases depend on the flows
/// earlier ones entered.
fn cases() -> Vec<String> {
    let mut bench = Bench::new();
    let mut lines = Vec::new();
    let mut record = |name: &str, run: Run| lines.push(line(name, &run));
    let caller = (CALLER, CALLER_PORT);

    for (name, transport) in [
        ("tcp", Transport::Tcp),
        ("udp", UDP),
        ("bare-udp", BARE_UDP),
    ] {
        record(
            &format!("edge: a {name} call to a guarded port"),
            bench.at_the_edge(&call(transport, caller, (PUBLIC, GUARDED_PORT))),
        );
    }
    record(
        "edge: a call from outside the port's from",
        bench.at_the_edge(&call(
            Transport::Tcp,
            (OTHER_CALLER, CALLER_PORT),
            (PUBLIC, GUARDED_PORT),
        )),
    );
    record(
        "edge: a call to an open port",
        bench.at_the_edge(&call(Transport::Tcp, (CALLER, 40001), (PUBLIC, OPEN_PORT))),
    );
    record(
        "edge: a call to a second port to the same target",
        bench.at_the_edge(&call(
            Transport::Tcp,
            (CALLER, 40002),
            (PUBLIC, SAME_TARGET_PORT),
        )),
    );
    record(
        "edge: a call to a port to a machine on the node",
        bench.at_the_edge(&call(Transport::Tcp, caller, (PUBLIC, LOCAL_PORT))),
    );
    record(
        "edge: a call to no public port",
        bench.at_the_edge(&call(Transport::Tcp, caller, (PUBLIC, 9999))),
    );
    for (name, transport) in [
        ("tcp", Transport::Tcp),
        ("udp", UDP),
        ("bare-udp", BARE_UDP),
    ] {
        record(
            &format!("edge: the machine's {name} answer"),
            bench.back_out(
                &answer(transport, MACHINE_PORT, caller),
                WORKER,
                wrapped::PUBLIC,
            ),
        );
    }
    record(
        "edge: the answer under the second port to the same target",
        bench.back_out(
            &answer(Transport::Tcp, MACHINE_PORT, (CALLER, 40002)),
            WORKER,
            wrapped::PUBLIC,
        ),
    );
    record(
        "edge: an answer to no call",
        bench.back_out(
            &answer(Transport::Tcp, MACHINE_PORT, (CALLER, 40999)),
            WORKER,
            wrapped::PUBLIC,
        ),
    );
    record(
        "edge: an answer wrapped by no host",
        bench.back_out(
            &answer(Transport::Tcp, MACHINE_PORT, caller),
            STRANGER,
            wrapped::PUBLIC,
        ),
    );

    for (name, transport) in [
        ("tcp", Transport::Tcp),
        ("udp", UDP),
        ("bare-udp", BARE_UDP),
    ] {
        record(
            &format!("worker: a {name} call wrapped by the ingress node"),
            bench.sent_to_the_worker(
                &wrapped_call(transport, caller),
                INGRESS,
                wrapped::PUBLIC,
                [0; 4],
                NONE,
            ),
        );
        record(
            &format!("worker: the machine's {name} answer"),
            bench.sent_by_the_machine(&answer(transport, MACHINE_PORT, caller)),
        );
    }
    record(
        "worker: a call sent on naming its ingress node",
        bench.sent_to_the_worker(
            &wrapped_call(Transport::Tcp, (CALLER, 40003)),
            OTHER_WORKER,
            wrapped::SENT_ON,
            INGRESS,
            NONE,
        ),
    );
    record(
        "worker: the answer to the call sent on",
        bench.sent_by_the_machine(&answer(Transport::Tcp, MACHINE_PORT, (CALLER, 40003))),
    );
    record(
        "worker: a call wrapped by a worker",
        bench.sent_to_the_worker(
            &wrapped_call(Transport::Tcp, (CALLER, 40004)),
            OTHER_WORKER,
            wrapped::PUBLIC,
            [0; 4],
            NONE,
        ),
    );
    record(
        "worker: the answer to the call a worker wrapped",
        bench.sent_by_the_machine(&answer(Transport::Tcp, MACHINE_PORT, (CALLER, 40004))),
    );
    record(
        "worker: a public call for a machine that moved",
        bench.sent_to_the_worker(
            &packet(
                (hardware(WORKER), hardware(MOVED)),
                Transport::Tcp,
                caller,
                (MOVED, MACHINE_PORT),
                b"hello, machine",
            ),
            INGRESS,
            wrapped::PUBLIC,
            [0; 4],
            NONE,
        ),
    );
    record(
        "worker: the machine opens a connection to the outside",
        bench.sent_by_the_machine(&answer(Transport::Tcp, 50000, caller)),
    );
    record(
        "worker: the machine sends from its public port to another caller",
        bench.sent_by_the_machine(&answer(Transport::Tcp, MACHINE_PORT, (UNREACHABLE, 1))),
    );
    record(
        "worker: the machine sends to a machine on another worker",
        bench.sent_by_the_machine(&answer(Transport::Tcp, MACHINE_PORT, (REMOTE, 22))),
    );
    more_cases(&mut bench, &mut record);
    let drops = bench.drops();
    lines.push(format!("drops counted: {drops:?}"));
    lines
}

/// The cases the first record left out: what a worker a machine moved from
/// carries for it, what the host sends to machines, full-size and refused
/// packets, IP options, fragments and ICMP.
fn more_cases(bench: &mut Bench, record: &mut impl FnMut(&str, Run)) {
    let caller = (CALLER, CALLER_PORT);
    let machine = (hardware(MACHINE), hardware(GATEWAY));
    let options = Shape {
        options: vec![1, 1, 1, 0],
        fragment_at: 0,
    };
    let later = Shape {
        options: Vec::new(),
        fragment_at: 185,
    };
    let left = |from: Address, to: (Address, u16)| {
        packet(
            (hardware(from), hardware(GATEWAY)),
            Transport::Tcp,
            (from, MACHINE_PORT),
            to,
            b"left behind",
        )
    };
    record(
        "worker: what a machine that moved left here leaves through this worker",
        bench.sent_to_the_worker(
            &left(REMOTE, caller),
            OTHER_WORKER,
            wrapped::LEFT,
            [0; 4],
            NONE,
        ),
    );
    record(
        "worker: what a worker the machine is not on says it left",
        bench.sent_to_the_worker(
            &left(REMOTE, caller),
            NEW_WORKER,
            wrapped::LEFT,
            [0; 4],
            NONE,
        ),
    );
    let flow = FlowKey {
        machine: MACHINE,
        caller: CALLER,
        machine_port: 50001u16.to_be_bytes(),
        caller_port: CALLER_PORT.to_be_bytes(),
        protocol: protocol::TCP,
        _pad: [0; 3],
    };
    let until = Left {
        worker: NEW_WORKER,
        _pad: [0; 4],
        until: u64::MAX,
    };
    hash::<FlowKey, Left>(&mut bench.worker, names::LEFT)
        .insert(&flow, &until, 0)
        .expect("a flow left behind");
    record(
        "worker: the machine's flow opened on the worker it left",
        bench.sent_by_the_machine(&answer(Transport::Tcp, 50001, caller)),
    );
    record(
        "worker: a full-size public call for a machine that moved",
        bench.sent_to_the_worker(
            &packet(
                (hardware(WORKER), hardware(MOVED)),
                Transport::Tcp,
                (CALLER, 40005),
                (MOVED, MACHINE_PORT),
                &[0x5a; 1410],
            ),
            INGRESS,
            wrapped::PUBLIC,
            [0; 4],
            NONE,
        ),
    );
    record(
        "worker: a call sent on twice",
        bench.sent_to_the_worker(
            &packet(
                (hardware(WORKER), hardware(MOVED)),
                Transport::Tcp,
                (CALLER, 40006),
                (MOVED, MACHINE_PORT),
                b"hello, machine",
            ),
            OTHER_WORKER,
            wrapped::SENT_ON,
            INGRESS,
            NONE,
        ),
    );
    record(
        "worker: the machine sends to a machine of another network",
        bench.sent_by_the_machine(&answer(Transport::Tcp, MACHINE_PORT, (FOREIGN, 22))),
    );
    record(
        "worker: a machine of another network sends to the machine",
        bench.sent_to_the_worker(
            &packet(
                (hardware(FOREIGN), hardware(MACHINE)),
                Transport::Tcp,
                (FOREIGN, 22),
                (MACHINE, MACHINE_PORT),
                b"hello, machine",
            ),
            OTHER_WORKER,
            wrapped::NORMAL,
            [0; 4],
            NONE,
        ),
    );
    record(
        "worker: the machine's answer with IP options",
        bench.sent_by_the_machine(&shaped(
            machine,
            Transport::Tcp,
            (MACHINE, MACHINE_PORT),
            caller,
            b"hello, caller",
            &options,
        )),
    );
    record(
        "worker: a later fragment of the machine's answer",
        bench.sent_by_the_machine(&shaped(
            machine,
            Transport::Tcp,
            (MACHINE, MACHINE_PORT),
            caller,
            b"hello, caller",
            &later,
        )),
    );
    record(
        "worker: the machine pings the caller",
        bench.sent_by_the_machine(&echo(machine, MACHINE, CALLER)),
    );
    record(
        "worker: the host sends to the machine",
        bench.sent_by_the_host(&packet(
            (hardware(GATEWAY), hardware(MACHINE)),
            Transport::Tcp,
            (GATEWAY, 40007),
            (MACHINE, MACHINE_PORT),
            b"from the host",
        )),
    );
    record(
        "worker: the host sends to a machine on another worker",
        bench.sent_by_the_host(&packet(
            (hardware(GATEWAY), hardware(REMOTE)),
            Transport::Tcp,
            (GATEWAY, 40008),
            (REMOTE, MACHINE_PORT),
            b"from the host",
        )),
    );
    record(
        "worker: the host sends to no machine",
        bench.sent_by_the_host(&packet(
            (hardware(GATEWAY), hardware(UNREACHABLE)),
            Transport::Tcp,
            (GATEWAY, 40009),
            (UNREACHABLE, 1),
            b"from the host",
        )),
    );
    let edge = (CALLER_HARDWARE, CARD_HARDWARE);
    record(
        "edge: a call with IP options",
        bench.at_the_edge(&shaped(
            edge,
            Transport::Tcp,
            (CALLER, 40010),
            (PUBLIC, OPEN_PORT),
            b"hello, machine",
            &options,
        )),
    );
    record(
        "edge: a later fragment of a call",
        bench.at_the_edge(&shaped(
            edge,
            Transport::Tcp,
            (CALLER, 40011),
            (PUBLIC, OPEN_PORT),
            b"hello, machine",
            &later,
        )),
    );
    record(
        "edge: a ping to the public address",
        bench.at_the_edge(&echo(edge, CALLER, PUBLIC)),
    );
    record(
        "edge: a full-size call",
        bench.at_the_edge(&packet(
            edge,
            Transport::Tcp,
            (CALLER, 40012),
            (PUBLIC, OPEN_PORT),
            &[0x5a; 1410],
        )),
    );
    for (name, options) in [
        ("offering a larger segment", largest_segment(1460).to_vec()),
        ("offering a smaller segment", largest_segment(1200).to_vec()),
        ("offering no segment", Vec::new()),
    ] {
        record(
            &format!("edge: a caller opens a connection {name}"),
            bench.at_the_edge(&opening(
                (CALLER, 40013),
                (PUBLIC, OPEN_PORT),
                0x02,
                &options,
            )),
        );
    }
    record(
        "edge: the machine's answer with IP options",
        bench.back_out(
            &shaped(
                machine,
                Transport::Tcp,
                (MACHINE, MACHINE_PORT),
                (CALLER, 40010),
                b"hello, caller",
                &options,
            ),
            WORKER,
            wrapped::PUBLIC,
        ),
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn public_ports_that_say_nothing_are_handled_as_by_the_build_before() {
    outside_network();
    let now = cases();
    if let Ok(path) = std::env::var("VIRTAX_GOLDEN_WRITE") {
        std::fs::write(&path, now.join("\n") + "\n").expect("the record is written");
        return;
    }
    let before: Vec<&str> = BEFORE.lines().collect();
    let changed: Vec<&str> = CHANGED.lines().collect();
    assert_eq!(now.len(), before.len(), "as many cases as recorded");
    let name = |line: &str| {
        let line = line.split(" action=").next().unwrap_or(line);
        line.split(": [").next().unwrap_or(line).to_owned()
    };
    for (now, before) in now.iter().zip(before) {
        match changed.iter().find(|line| name(line) == name(before)) {
            Some(changed) => {
                assert_ne!(
                    *changed, before,
                    "a changed line differs from the build before"
                );
                assert_eq!(now, changed, "as this build changes it on purpose");
            }
            None => assert_eq!(now, before, "as the build before"),
        }
    }
    for line in changed {
        assert!(
            BEFORE.lines().any(|before| name(before) == name(line)),
            "{line}: a case of the record"
        );
    }
}
