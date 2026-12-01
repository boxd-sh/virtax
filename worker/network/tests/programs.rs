use std::ffi::CString;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;

use aya::maps::{Array, HashMap, MapData};
use aya::programs::SchedClassifier;
use aya::{Ebpf, EbpfLoader, Pod};
use tempfile::TempDir;
use virtax_network_maps::{
    Address, Block, Config, Egress, Hardware, Host, MOST_NAME_SERVERS, MOST_RULES, Net, PortKey,
    Reply, Rule, Tap, Trace, flags, hardware, host, names, place, protocol, reason, verdict,
    wrapped,
};

// The TC actions of linux/pkt_cls.h.
const PASSED: i32 = 0;
const DROPPED: i32 = 2;
const REDIRECTED: i32 = 7;

// BPF_PROG_TEST_RUN in the bpf command enum of linux/bpf.h.
const TEST_RUN: libc::c_long = 10;

const LOOPBACK: u32 = 1;
const ELSEWHERE_TAP: u32 = 42;
const OTHER_NETWORK_TAP: u32 = 43;
const TUNNEL: u32 = 99;

const GATEWAY: Address = [10, 255, 255, 1];
const SERVICE: Address = [10, 255, 255, 53];
const THIS_HOST: Address = [192, 168, 0, 10];
const OTHER_WORKER: Address = [192, 168, 0, 11];
const NEW_WORKER: Address = [192, 168, 0, 12];
const INGRESS: Address = [192, 168, 0, 20];
const STRANGER: Address = [192, 168, 0, 99];

const SENDER: Address = [10, 0, 0, 2];
const NEIGHBOUR: Address = [10, 0, 0, 3];
const REMOTE: Address = [10, 0, 0, 4];
const MOVED: Address = [10, 0, 0, 5];
const FOREIGN: Address = [10, 0, 1, 2];
const FOREIGN_REMOTE: Address = [10, 0, 1, 3];

const OUTSIDE: Address = [203, 0, 113, 7];
const FAR_OUTSIDE: Address = [198, 51, 100, 9];
const UNSPECIFIED: Address = [0, 0, 0, 0];

const NETWORK: u64 = 1;
const OTHER_NETWORK: u64 = 2;
const PUBLISHED_PORT: u16 = 8080;

const UNTOUCHED: Trace = Trace {
    action: u32::MAX,
    ifindex: u32::MAX,
    remote: [0xff; 4],
    wrapped: u32::MAX,
    reason: u32::MAX,
};

#[derive(Clone, Copy)]
enum Program {
    AtTheMachine,
    FromOtherHosts,
    FromThisHost,
}

impl Program {
    const ALL: [Self; 3] = [Self::AtTheMachine, Self::FromOtherHosts, Self::FromThisHost];

    fn name(self) -> &'static str {
        match self {
            Self::AtTheMachine => "at_the_machine",
            Self::FromOtherHosts => "from_other_hosts",
            Self::FromThisHost => "from_this_host",
        }
    }
}

struct Pins {
    directory: TempDir,
}

impl Pins {
    fn mount() -> Self {
        let directory = tempfile::tempdir().expect("a directory for the pins");
        let path = CString::new(directory.path().as_os_str().as_bytes()).expect("a path");
        // SAFETY: every argument is a NUL-terminated string that outlives the call.
        let mounted = unsafe {
            libc::mount(
                c"bpf".as_ptr(),
                path.as_ptr(),
                c"bpf".as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        assert_eq!(
            mounted,
            0,
            "mounting a bpf filesystem for the pins: {}",
            std::io::Error::last_os_error()
        );
        Self { directory }
    }
}

impl Drop for Pins {
    fn drop(&mut self) {
        let path = CString::new(self.directory.path().as_os_str().as_bytes()).expect("a path");
        // SAFETY: the path is a NUL-terminated string that outlives the call.
        unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) };
    }
}

#[repr(C)]
#[derive(Default)]
struct SkBuff {
    before_ifindex: [u32; 10],
    ifindex: u32,
    tc_index: u32,
    cb: [u32; 5],
    after_cb: [u32; 31],
}

#[repr(C)]
#[derive(Default)]
struct TestRun {
    program: u32,
    retval: u32,
    size_in: u32,
    size_out: u32,
    data_in: u64,
    data_out: u64,
    repeat: u32,
    duration: u32,
    context_size_in: u32,
    context_size_out: u32,
    context_in: u64,
    context_out: u64,
    flags: u32,
    cpu: u32,
    batch_size: u32,
    pad: u32,
}

struct Run {
    action: i32,
    packet: Vec<u8>,
    trace: Trace,
}

struct Kernel {
    ebpf: Ebpf,
    _pins: Pins,
}

impl Kernel {
    fn new() -> Self {
        let pins = Pins::mount();
        let mut ebpf = EbpfLoader::new()
            .default_map_pin_directory(pins.directory.path())
            .load(virtax_network::programs())
            .expect("the programs load");
        for program in Program::ALL {
            let classifier: &mut SchedClassifier = ebpf
                .program_mut(program.name())
                .expect("the program is in the object")
                .try_into()
                .expect("the program is a classifier");
            classifier.load().expect("the verifier accepts the program");
        }
        let mut kernel = Self { ebpf, _pins: pins };
        kernel.fill();
        kernel
    }

    fn fill(&mut self) {
        let mut name_servers = [UNSPECIFIED; MOST_NAME_SERVERS];
        name_servers[0] = SERVICE;
        let config = Config {
            gateway: GATEWAY,
            this: THIS_HOST,
            tunnel: TUNNEL,
            mtu: 1450,
            servers: 1,
            flags: flags::TRACE,
            name_servers,
        };
        self.array(names::CONFIG)
            .set(0, &config, 0)
            .expect("config");

        let mut taps = self.hash::<u32, Tap>(names::TAPS);
        taps.insert(&LOOPBACK, &Tap { address: SENDER }, 0)
            .expect("tap");
        taps.insert(&ELSEWHERE_TAP, &Tap { address: NEIGHBOUR }, 0)
            .expect("tap");
        taps.insert(&OTHER_NETWORK_TAP, &Tap { address: FOREIGN }, 0)
            .expect("tap");

        let mut nets = self.hash::<Address, Net>(names::NETS);
        for (address, net) in [
            (SENDER, here(NETWORK, LOOPBACK)),
            (NEIGHBOUR, here(NETWORK, ELSEWHERE_TAP)),
            (REMOTE, there(NETWORK, OTHER_WORKER, false)),
            (MOVED, there(NETWORK, NEW_WORKER, true)),
            (FOREIGN, here(OTHER_NETWORK, OTHER_NETWORK_TAP)),
            (FOREIGN_REMOTE, there(OTHER_NETWORK, OTHER_WORKER, false)),
        ] {
            nets.insert(&address, &net, 0).expect("net");
        }

        let hosts = [
            (THIS_HOST, host::THIS),
            (OTHER_WORKER, host::WORKER),
            (NEW_WORKER, host::WORKER),
            (INGRESS, host::INGRESS),
        ];
        for map in [names::HOSTS, names::UNDERLAYS] {
            let mut known = self.hash::<Address, Host>(map);
            for (address, kind) in hosts {
                let entry = Host {
                    underlay: address,
                    kind,
                    _pad: [0; 3],
                };
                known.insert(&address, &entry, 0).expect("host");
            }
        }

        let mut services = self.hash::<Address, u8>(names::SERVICES);
        services.insert(&GATEWAY, &1, 0).expect("service");
        services.insert(&SERVICE, &1, 0).expect("service");

        let published = PortKey {
            address: SENDER,
            port: PUBLISHED_PORT.to_be_bytes(),
            protocol: protocol::TCP,
            _pad: 0,
        };
        self.hash::<PortKey, Reply>(names::REPLIES)
            .insert(&published, &Reply { ingress: INGRESS }, 0)
            .expect("reply");
    }

    fn hash<K: Pod, V: Pod>(&mut self, name: &str) -> HashMap<&mut MapData, K, V> {
        HashMap::try_from(self.ebpf.map_mut(name).expect("the map is in the object"))
            .expect("the map is a hash")
    }

    fn array<V: Pod>(&mut self, name: &str) -> Array<&mut MapData, V> {
        Array::try_from(self.ebpf.map_mut(name).expect("the map is in the object"))
            .expect("the map is an array")
    }

    fn egress(&mut self, address: Address, egress: Egress) {
        self.hash::<Address, Egress>(names::EGRESS)
            .insert(&address, &egress, 0)
            .expect("egress");
    }

    fn seen(&mut self, address: Address) -> Option<u64> {
        self.hash::<Address, u64>(names::SEEN).get(&address, 0).ok()
    }

    fn sent_by_the_machine(&mut self, packet: &[u8]) -> Run {
        let context = SkBuff {
            ifindex: LOOPBACK,
            ..SkBuff::default()
        };
        self.run(Program::AtTheMachine, packet, &context)
    }

    fn sent_by_another_host(&mut self, packet: &[u8], wrapper: Address, wrapping: u32) -> Run {
        let mut context = SkBuff::default();
        context.cb[0] = u32::from_be_bytes(wrapper);
        context.cb[1] = wrapping;
        self.run(Program::FromOtherHosts, packet, &context)
    }

    fn sent_by_this_host(&mut self, packet: &[u8]) -> Run {
        self.run(Program::FromThisHost, packet, &SkBuff::default())
    }

    fn run(&mut self, program: Program, packet: &[u8], context: &SkBuff) -> Run {
        self.array(names::TRACE)
            .set(0, &UNTOUCHED, 0)
            .expect("trace");
        let classifier: &SchedClassifier = self
            .ebpf
            .program(program.name())
            .expect("the program is in the object")
            .try_into()
            .expect("the program is a classifier");
        let fd = classifier
            .fd()
            .expect("the program is loaded")
            .as_fd()
            .as_raw_fd();
        let mut out = vec![0u8; 4096];
        let mut attr = TestRun {
            program: u32::try_from(fd).expect("a descriptor"),
            size_in: u32::try_from(packet.len()).expect("a packet size"),
            size_out: u32::try_from(out.len()).expect("a buffer size"),
            data_in: packet.as_ptr() as u64,
            data_out: out.as_mut_ptr() as u64,
            repeat: 1,
            context_size_in: u32::try_from(size_of::<SkBuff>()).expect("a context size"),
            context_in: (&raw const *context) as u64,
            ..TestRun::default()
        };
        // SAFETY: attr is a BPF_PROG_TEST_RUN request whose pointers address live buffers of the sizes it gives.
        let ran =
            unsafe { libc::syscall(libc::SYS_bpf, TEST_RUN, &raw mut attr, size_of::<TestRun>()) };
        assert_eq!(
            ran,
            0,
            "BPF_PROG_TEST_RUN: {}",
            std::io::Error::last_os_error()
        );
        out.truncate(usize::try_from(attr.size_out).expect("a packet size"));
        let trace = self.array::<Trace>(names::TRACE).get(&0, 0).expect("trace");
        Run {
            action: i32::try_from(attr.retval).expect("a TC action"),
            packet: out,
            trace,
        }
    }
}

fn here(network: u64, tap: u32) -> Net {
    Net {
        network,
        at: 1,
        place: tap,
        kind: place::HERE,
        moved: 0,
        _pad: [0; 2],
    }
}

fn there(network: u64, worker: Address, moved: bool) -> Net {
    Net {
        network,
        at: 1,
        place: u32::from_ne_bytes(worker),
        kind: place::THERE,
        moved: u8::from(moved),
        _pad: [0; 2],
    }
}

fn frame(destination: Hardware, source: Hardware, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.extend_from_slice(&destination);
    frame.extend_from_slice(&source);
    frame.extend_from_slice(&kind.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

const ETHERNET_IPV4: u16 = 0x0800;
const ETHERNET_ARP: u16 = 0x0806;
const ETHERNET_IPV6: u16 = 0x86dd;

fn ipv4(source: Address, destination: Address, protocol: u8, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(20 + payload.len()).expect("a packet size");
    let mut header = vec![0x45, 0];
    header.extend_from_slice(&length.to_be_bytes());
    header.extend_from_slice(&[0, 1, 0x40, 0, 64, protocol, 0, 0]);
    header.extend_from_slice(&source);
    header.extend_from_slice(&destination);
    let sum = header
        .chunks(2)
        .map(|word| u32::from(u16::from_be_bytes([word[0], word[1]])))
        .sum::<u32>();
    let folded = (sum & 0xffff) + (sum >> 16);
    let checksum = !u16::try_from((folded & 0xffff) + (folded >> 16)).expect("folded");
    header[10..12].copy_from_slice(&checksum.to_be_bytes());
    header.extend_from_slice(payload);
    header
}

fn tcp(source: u16, destination: u16) -> Vec<u8> {
    let mut segment = Vec::with_capacity(20);
    segment.extend_from_slice(&source.to_be_bytes());
    segment.extend_from_slice(&destination.to_be_bytes());
    segment.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0x50, 0x02, 0xff, 0xff, 0, 0, 0, 0]);
    segment
}

fn udp(source: u16, destination: u16, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(8 + payload.len()).expect("a datagram size");
    let mut datagram = Vec::with_capacity(8 + payload.len());
    datagram.extend_from_slice(&source.to_be_bytes());
    datagram.extend_from_slice(&destination.to_be_bytes());
    datagram.extend_from_slice(&length.to_be_bytes());
    datagram.extend_from_slice(&[0, 0]);
    datagram.extend_from_slice(payload);
    datagram
}

fn echo() -> Vec<u8> {
    vec![8, 0, 0xf7, 0xfe, 0, 1, 0, 0]
}

fn from_machine(source: Address, destination: Address, protocol: u8, payload: &[u8]) -> Vec<u8> {
    frame(
        hardware(GATEWAY),
        hardware(source),
        ETHERNET_IPV4,
        &ipv4(source, destination, protocol, payload),
    )
}

fn tcp_from_sender(destination: Address, port: u16) -> Vec<u8> {
    from_machine(SENDER, destination, protocol::TCP, &tcp(40000, port))
}

fn wrapped_packet(source: Address, destination: Address) -> Vec<u8> {
    frame(
        [0x02, 0, 0, 0, 0, 0x99],
        [0x02, 0, 0, 0, 0, 0x98],
        ETHERNET_IPV4,
        &ipv4(source, destination, protocol::TCP, &tcp(40000, 443)),
    )
}

fn arp_request(sender_hardware: Hardware, sender: Address, target: Address) -> Vec<u8> {
    let mut arp = vec![0, 1, 0x08, 0, 6, 4, 0, 1];
    arp.extend_from_slice(&sender_hardware);
    arp.extend_from_slice(&sender);
    arp.extend_from_slice(&[0; 6]);
    arp.extend_from_slice(&target);
    frame([0xff; 6], sender_hardware, ETHERNET_ARP, &arp)
}

fn rule(allow: bool, block: (Address, u8), protocol: u8, ports: (u16, u16)) -> Rule {
    let mask = u32::MAX
        .checked_shl(32 - u32::from(block.1))
        .unwrap_or(0)
        .to_be_bytes();
    Rule {
        block: Block {
            address: block.0,
            mask,
        },
        first: ports.0,
        last: ports.1,
        protocol,
        allow: u8::from(allow),
        _pad: [0; 2],
    }
}

fn rules(list: &[Rule]) -> Egress {
    let empty = rule(false, (UNSPECIFIED, 0), protocol::ANY, (0, 0));
    let mut rules = [empty; MOST_RULES];
    rules[..list.len()].copy_from_slice(list);
    Egress {
        verdict: verdict::RULES,
        count: u8::try_from(list.len()).expect("a rule count"),
        _pad: [0; 2],
        rules,
    }
}

fn every_port() -> (u16, u16) {
    (0, u16::MAX)
}

fn dropped(run: &Run, why: u32) {
    assert_eq!(run.action, DROPPED);
    assert_eq!(run.trace.action, DROPPED as u32);
    assert_eq!(run.trace.reason, why);
}

fn passed(run: &Run) {
    assert_eq!(run.action, PASSED);
    assert_eq!(
        run.trace,
        Trace {
            action: PASSED as u32,
            ..Trace::default()
        }
    );
}

fn redirected(run: &Run, ifindex: u32) {
    assert_eq!(run.action, REDIRECTED);
    assert_eq!(
        run.trace,
        Trace {
            action: REDIRECTED as u32,
            ifindex,
            ..Trace::default()
        }
    );
}

fn wrapped_to(run: &Run, remote: Address, wrapping: u32) {
    assert_eq!(run.action, REDIRECTED);
    assert_eq!(
        run.trace,
        Trace {
            action: REDIRECTED as u32,
            ifindex: TUNNEL,
            remote,
            wrapped: wrapping,
            reason: reason::NONE,
        }
    );
}

fn delivered_as_from_the_gateway(run: &Run, sent: &[u8], receiver: Address) {
    assert_eq!(run.packet.len(), sent.len());
    assert_eq!(run.packet[0..6], hardware(receiver));
    assert_eq!(run.packet[6..12], hardware(GATEWAY));
    assert_eq!(run.packet[12..], sent[12..]);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn an_arp_request_is_answered_with_the_gateway() {
    let mut kernel = Kernel::new();
    let run = kernel.sent_by_the_machine(&arp_request(hardware(SENDER), SENDER, NEIGHBOUR));
    redirected(&run, LOOPBACK);
    let mut answer = vec![0, 1, 0x08, 0, 6, 4, 0, 2];
    answer.extend_from_slice(&hardware(GATEWAY));
    answer.extend_from_slice(&NEIGHBOUR);
    answer.extend_from_slice(&hardware(SENDER));
    answer.extend_from_slice(&SENDER);
    assert_eq!(
        run.packet,
        frame(hardware(SENDER), hardware(GATEWAY), ETHERNET_ARP, &answer)
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn an_arp_probe_is_not_answered() {
    let mut kernel = Kernel::new();
    let run = kernel.sent_by_the_machine(&arp_request(hardware(SENDER), UNSPECIFIED, SENDER));
    dropped(&run, reason::ARP);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn an_arp_request_for_the_machines_own_address_is_not_answered() {
    let mut kernel = Kernel::new();
    let run = kernel.sent_by_the_machine(&arp_request(hardware(SENDER), SENDER, SENDER));
    dropped(&run, reason::ARP);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn an_arp_request_in_another_machines_name_is_dropped() {
    let mut kernel = Kernel::new();
    let run = kernel.sent_by_the_machine(&arp_request(hardware(NEIGHBOUR), NEIGHBOUR, GATEWAY));
    dropped(&run, reason::SPOOFED);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn ipv6_is_dropped() {
    let mut kernel = Kernel::new();
    let run = kernel.sent_by_the_machine(&frame(
        hardware(GATEWAY),
        hardware(SENDER),
        ETHERNET_IPV6,
        &[0x60; 40],
    ));
    dropped(&run, reason::NOT_IPV4);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_wrong_source_address_is_dropped() {
    let mut kernel = Kernel::new();
    let packet = frame(
        hardware(GATEWAY),
        hardware(SENDER),
        ETHERNET_IPV4,
        &ipv4(NEIGHBOUR, OUTSIDE, protocol::TCP, &tcp(40000, 443)),
    );
    dropped(&kernel.sent_by_the_machine(&packet), reason::SPOOFED);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_wrong_source_hardware_address_is_dropped() {
    let mut kernel = Kernel::new();
    let packet = frame(
        hardware(GATEWAY),
        hardware(NEIGHBOUR),
        ETHERNET_IPV4,
        &ipv4(SENDER, OUTSIDE, protocol::TCP, &tcp(40000, 443)),
    );
    dropped(&kernel.sent_by_the_machine(&packet), reason::SPOOFED);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn the_question_for_settings_reaches_dhcp() {
    let mut kernel = Kernel::new();
    let packet = frame(
        [0xff; 6],
        hardware(SENDER),
        ETHERNET_IPV4,
        &ipv4(
            UNSPECIFIED,
            [255; 4],
            protocol::UDP,
            &udp(68, 67, &[1; 240]),
        ),
    );
    let run = kernel.sent_by_the_machine(&packet);
    assert_eq!(run.trace.reason, reason::DHCP);
    assert_eq!(run.trace.action, run.action as u32);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_a_machine_here_is_delivered_to_its_tap() {
    let mut kernel = Kernel::new();
    let packet = tcp_from_sender(NEIGHBOUR, 22);
    let run = kernel.sent_by_the_machine(&packet);
    redirected(&run, ELSEWHERE_TAP);
    delivered_as_from_the_gateway(&run, &packet, NEIGHBOUR);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn sending_and_being_sent_to_update_seen() {
    let mut kernel = Kernel::new();
    assert_eq!(kernel.seen(SENDER), None);
    assert_eq!(kernel.seen(NEIGHBOUR), None);
    kernel.sent_by_the_machine(&tcp_from_sender(NEIGHBOUR, 22));
    let sent = kernel.seen(SENDER).expect("the sender was seen");
    let received = kernel.seen(NEIGHBOUR).expect("the receiver was seen");
    assert!(sent > 0 && received >= sent);
    kernel.sent_by_this_host(&wrapped_packet(SERVICE, NEIGHBOUR));
    assert!(kernel.seen(NEIGHBOUR).expect("seen again") >= received);
    assert_eq!(kernel.seen(REMOTE), None);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_a_net_on_another_network_is_dropped() {
    let mut kernel = Kernel::new();
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(FOREIGN, 22)),
        reason::OTHER_NETWORK,
    );
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(FOREIGN_REMOTE, 22)),
        reason::OTHER_NETWORK,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_a_machine_on_another_worker_is_wrapped_to_that_worker() {
    let mut kernel = Kernel::new();
    let packet = tcp_from_sender(REMOTE, 22);
    let run = kernel.sent_by_the_machine(&packet);
    wrapped_to(&run, OTHER_WORKER, wrapped::NORMAL);
    assert_eq!(run.packet, packet);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_a_host_service_is_passed_to_the_host() {
    let mut kernel = Kernel::new();
    let packet = from_machine(SENDER, SERVICE, protocol::UDP, &udp(5353, 53, &[0; 12]));
    let run = kernel.sent_by_the_machine(&packet);
    passed(&run);
    assert_eq!(run.packet, packet);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_gateway_is_passed_to_the_host() {
    let mut kernel = Kernel::new();
    passed(&kernel.sent_by_the_machine(&from_machine(SENDER, GATEWAY, protocol::ICMP, &echo())));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_this_host_is_passed_to_the_host() {
    let mut kernel = Kernel::new();
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(THIS_HOST, 22)));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_another_host_is_wrapped_to_it() {
    let mut kernel = Kernel::new();
    wrapped_to(
        &kernel.sent_by_the_machine(&tcp_from_sender(INGRESS, 443)),
        INGRESS,
        wrapped::NORMAL,
    );
    wrapped_to(
        &kernel.sent_by_the_machine(&tcp_from_sender(OTHER_WORKER, 443)),
        OTHER_WORKER,
        wrapped::NORMAL,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_reply_from_a_published_port_is_wrapped_to_the_ingress_node() {
    let mut kernel = Kernel::new();
    let reply = from_machine(SENDER, OUTSIDE, protocol::TCP, &tcp(PUBLISHED_PORT, 51000));
    wrapped_to(
        &kernel.sent_by_the_machine(&reply),
        INGRESS,
        wrapped::NORMAL,
    );
    let other_protocol = from_machine(
        SENDER,
        OUTSIDE,
        protocol::UDP,
        &udp(PUBLISHED_PORT, 51000, &[0; 8]),
    );
    passed(&kernel.sent_by_the_machine(&other_protocol));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_outside_without_rules_is_allowed() {
    let mut kernel = Kernel::new();
    let packet = tcp_from_sender(OUTSIDE, 443);
    let run = kernel.sent_by_the_machine(&packet);
    passed(&run);
    assert_eq!(run.packet, packet);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_outside_with_everything_allowed_is_allowed() {
    let mut kernel = Kernel::new();
    let mut everything = rules(&[]);
    everything.verdict = verdict::EVERYTHING;
    kernel.egress(SENDER, everything);
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_outside_with_nothing_allowed_is_denied() {
    let mut kernel = Kernel::new();
    let mut nothing = rules(&[rule(true, (UNSPECIFIED, 0), protocol::ANY, every_port())]);
    nothing.verdict = verdict::NOTHING;
    kernel.egress(SENDER, nothing);
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)),
        reason::EGRESS,
    );
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(SERVICE, 53)));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_outside_by_an_allow_rule_is_allowed() {
    let mut kernel = Kernel::new();
    kernel.egress(
        SENDER,
        rules(&[
            rule(true, (OUTSIDE, 24), protocol::TCP, (443, 443)),
            rule(false, (UNSPECIFIED, 0), protocol::ANY, every_port()),
        ]),
    );
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn to_the_outside_by_a_deny_rule_is_denied() {
    let mut kernel = Kernel::new();
    kernel.egress(
        SENDER,
        rules(&[rule(false, (OUTSIDE, 32), protocol::ANY, every_port())]),
    );
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)),
        reason::EGRESS,
    );
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(FAR_OUTSIDE, 443)));
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn egress_rules_match_by_protocol_and_port() {
    let mut kernel = Kernel::new();
    kernel.egress(
        SENDER,
        rules(&[
            rule(false, (UNSPECIFIED, 0), protocol::TCP, (20, 22)),
            rule(false, (UNSPECIFIED, 0), protocol::ANY, (53, 53)),
            rule(false, (FAR_OUTSIDE, 32), protocol::ICMP, every_port()),
        ]),
    );
    for denied in [20, 21, 22] {
        dropped(
            &kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, denied)),
            reason::EGRESS,
        );
    }
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 23)));
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 19)));
    let udp_22 = from_machine(SENDER, OUTSIDE, protocol::UDP, &udp(40000, 22, &[0; 8]));
    passed(&kernel.sent_by_the_machine(&udp_22));
    let udp_53 = from_machine(SENDER, OUTSIDE, protocol::UDP, &udp(40000, 53, &[0; 8]));
    dropped(&kernel.sent_by_the_machine(&udp_53), reason::EGRESS);
    let echo_outside = from_machine(SENDER, OUTSIDE, protocol::ICMP, &echo());
    passed(&kernel.sent_by_the_machine(&echo_outside));
    let echo_far = from_machine(SENDER, FAR_OUTSIDE, protocol::ICMP, &echo());
    dropped(&kernel.sent_by_the_machine(&echo_far), reason::EGRESS);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn the_first_matching_egress_rule_wins() {
    let mut kernel = Kernel::new();
    let allow_web = rule(true, (OUTSIDE, 24), protocol::TCP, (443, 443));
    let deny_all = rule(false, (UNSPECIFIED, 0), protocol::ANY, every_port());
    kernel.egress(SENDER, rules(&[allow_web, deny_all]));
    passed(&kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)));
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(FAR_OUTSIDE, 443)),
        reason::EGRESS,
    );
    kernel.egress(SENDER, rules(&[deny_all, allow_web]));
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)),
        reason::EGRESS,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn every_one_of_the_most_rules_is_tried() {
    let mut kernel = Kernel::new();
    let mut list = [rule(false, (FAR_OUTSIDE, 32), protocol::UDP, (1, 1)); MOST_RULES];
    list[MOST_RULES - 1] = rule(false, (OUTSIDE, 32), protocol::TCP, (443, 443));
    kernel.egress(SENDER, rules(&list));
    dropped(
        &kernel.sent_by_the_machine(&tcp_from_sender(OUTSIDE, 443)),
        reason::EGRESS,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_another_host_a_net_on_the_same_network_is_delivered() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(REMOTE, SENDER);
    let run = kernel.sent_by_another_host(&packet, OTHER_WORKER, wrapped::NORMAL);
    redirected(&run, LOOPBACK);
    delivered_as_from_the_gateway(&run, &packet, SENDER);
    assert!(kernel.seen(SENDER).is_some());
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_another_host_a_net_on_another_network_is_refused() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(FOREIGN_REMOTE, SENDER);
    dropped(
        &kernel.sent_by_another_host(&packet, OTHER_WORKER, wrapped::NORMAL),
        reason::OTHER_NETWORK,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_a_known_host_a_packet_from_outside_the_nets_is_delivered() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(OUTSIDE, SENDER);
    let run = kernel.sent_by_another_host(&packet, INGRESS, wrapped::NORMAL);
    redirected(&run, LOOPBACK);
    delivered_as_from_the_gateway(&run, &packet, SENDER);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_an_unknown_underlay_a_packet_from_outside_the_nets_is_dropped() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(OUTSIDE, SENDER);
    dropped(
        &kernel.sent_by_another_host(&packet, STRANGER, wrapped::NORMAL),
        reason::UNKNOWN_SOURCE,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_an_unknown_underlay_even_a_net_on_the_same_network_is_dropped() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(REMOTE, SENDER);
    dropped(
        &kernel.sent_by_another_host(&packet, STRANGER, wrapped::NORMAL),
        reason::UNKNOWN_SOURCE,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_packet_for_a_moved_machine_is_sent_on_once() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(REMOTE, MOVED);
    let run = kernel.sent_by_another_host(&packet, OTHER_WORKER, wrapped::NORMAL);
    wrapped_to(&run, NEW_WORKER, wrapped::SENT_ON);
    assert_eq!(run.packet, packet);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_packet_sent_on_is_not_sent_on_again() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(REMOTE, MOVED);
    dropped(
        &kernel.sent_by_another_host(&packet, OTHER_WORKER, wrapped::SENT_ON),
        reason::SENT_ON_TWICE,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_another_host_to_this_host_is_passed_to_the_host() {
    let mut kernel = Kernel::new();
    for destination in [THIS_HOST, SERVICE] {
        let packet = wrapped_packet(INGRESS, destination);
        let run = kernel.sent_by_another_host(&packet, INGRESS, wrapped::NORMAL);
        passed(&run);
        assert_eq!(run.packet, packet);
    }
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_another_host_to_an_unknown_address_is_dropped() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(INGRESS, FAR_OUTSIDE);
    dropped(
        &kernel.sent_by_another_host(&packet, INGRESS, wrapped::NORMAL),
        reason::NO_ROUTE,
    );
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_this_host_to_a_machine_here_is_delivered_to_its_tap() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(SERVICE, NEIGHBOUR);
    let run = kernel.sent_by_this_host(&packet);
    redirected(&run, ELSEWHERE_TAP);
    delivered_as_from_the_gateway(&run, &packet, NEIGHBOUR);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_this_host_to_a_machine_elsewhere_is_wrapped_to_its_worker() {
    let mut kernel = Kernel::new();
    let packet = wrapped_packet(OUTSIDE, REMOTE);
    let run = kernel.sent_by_this_host(&packet);
    wrapped_to(&run, OTHER_WORKER, wrapped::NORMAL);
    assert_eq!(run.packet, packet);
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn from_this_host_to_anything_but_a_machine_is_dropped() {
    let mut kernel = Kernel::new();
    dropped(
        &kernel.sent_by_this_host(&wrapped_packet(THIS_HOST, OUTSIDE)),
        reason::NO_ROUTE,
    );
}
