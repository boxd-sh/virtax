use aya_ebpf::EbpfContext;
use aya_ebpf::bindings::{BPF_FIB_LKUP_RET_FWD_DISABLED, BPF_FIB_LKUP_RET_NOT_FWDED};
use aya_ebpf::helpers::bpf_fib_lookup as fib_lookup;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Config, protocol};

use crate::maps;
use crate::packet::{End, Packet, same};

const AF_INET: u8 = 2;
const NAMES: [u8; 2] = 53u16.to_be_bytes();
const ACK: u8 = 0x10;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;

/// What a packet a machine sends to a node may be.
pub enum Claim {
    /// It can only open something: anything but TCP and UDP, a TCP segment
    /// that acknowledges nothing, as the one asking for a connection does,
    /// and a later fragment, whose ports and flags cannot be read.
    Opens,
    /// It may answer what the node opened: a TCP segment that acknowledges
    /// or resets, or a UDP datagram. It passes only for a flow the node
    /// opened.
    MayAnswer,
}

pub fn claim(packet: &Packet) -> Claim {
    match packet.ip.protocol {
        protocol::TCP if packet.tcp_flags() & (ACK | RST) != 0 => Claim::MayAnswer,
        protocol::UDP if packet.ports().is_some() => Claim::MayAnswer,
        _ => Claim::Opens,
    }
}

/// Whether `packet`, sent by this host to a machine, opens a flow whose
/// answers only a record lets through: a TCP segment that asks for a
/// connection, or a UDP datagram, from an address a machine opens nothing
/// to. What comes from the gateway's names, a host service or the outside
/// is answered by the machine through rules of its own, and recorded never.
pub fn host_opens(packet: &Packet, config: &Config) -> bool {
    let opens = match packet.ip.protocol {
        protocol::TCP => packet.tcp_flags() & (SYN | ACK) == SYN,
        protocol::UDP => true,
        _ => false,
    };
    opens && answered_only_by_a_record(packet, config)
}

fn answered_only_by_a_record(packet: &Packet, config: &Config) -> bool {
    let source = packet.ip.source;
    if same(&source, &config.gateway) {
        return !packet
            .ports()
            .is_some_and(|ports| same(&ports.source, &NAMES));
    }
    !maps::is_service(source)
        && (maps::node_kind(source) != 0
            || never_outside(source)
            || maps::in_a_wide_range_here(source))
}

/// Whether `packet`, from a machine, answers a flow this node opened to it.
pub fn answers_what_this_node_opened(packet: &Packet) -> bool {
    matches!(claim(packet), Claim::MayAnswer)
        && packet
            .flow(End::Source)
            .is_some_and(|flow| maps::node_opened_to(&flow))
}

/// Whether `address` is every address at once (the limited broadcast), every
/// address of the machines' network (its broadcast) or a group of addresses
/// (multicast): what a machine sends there reaches nobody, its question for
/// its settings aside.
pub fn reaches_many(address: [u8; 4], config: &Config) -> bool {
    let broadcast = u32::from_ne_bytes(config.gateway) | !u32::from_ne_bytes(config.mask);
    address == [255; 4]
        || u32::from_ne_bytes(address) == broadcast
        || matches!(address[0], 224..=239)
}

/// Whether `address` is one the host never sends out: its loopback, the
/// unspecified block, multicast and broadcast. Taken for the host's own.
pub fn never_outside(address: [u8; 4]) -> bool {
    matches!(address[0], 0 | 127 | 224..)
}

/// Whether `packet` asks the names the worker answers at the gateway.
pub fn asks_names(packet: &Packet) -> bool {
    matches!(packet.ip.protocol, protocol::UDP | protocol::TCP)
        && packet
            .ports()
            .is_some_and(|ports| same(&ports.destination, &NAMES))
}

/// Where the host would send what a machine sends to the packet's
/// destination, looked up as the host routes what the machines send, from
/// the device their traffic enters it by.
pub enum Destination {
    /// An address of the host's own, or one it has no route for at all: the
    /// host would not send it on either way.
    ThisHost,
    Elsewhere,
    /// The lookup could not be made.
    Unknown,
}

pub fn destination(ctx: &TcContext, config: &Config, packet: &Packet) -> Destination {
    let Some(params) = maps::fib() else {
        return Destination::Unknown;
    };
    // SAFETY: the pointer is this CPU's slot of the lookup map, valid for the program's run and used by nothing else meanwhile; bpf_fib_lookup is plain integers, for which zero is a valid value.
    let found = unsafe {
        params.write_bytes(0, 1);
        (*params).family = AF_INET;
        (*params).l4_protocol = packet.ip.protocol;
        (*params).ifindex = config.device;
        (*params).__bindgen_anon_2.tos = packet.ip.service;
        (*params).__bindgen_anon_3.ipv4_src = u32::from_ne_bytes(packet.ip.source);
        (*params).__bindgen_anon_4.ipv4_dst = u32::from_ne_bytes(packet.ip.destination);
        fib_lookup(
            ctx.as_ptr(),
            params,
            size_of::<aya_ebpf::bindings::bpf_fib_lookup>() as i32,
            0,
        )
    };
    match u32::try_from(found) {
        Ok(BPF_FIB_LKUP_RET_NOT_FWDED | BPF_FIB_LKUP_RET_FWD_DISABLED) => Destination::ThisHost,
        Ok(_) => Destination::Elsewhere,
        Err(_) => Destination::Unknown,
    }
}
