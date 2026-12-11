use aya_ebpf::EbpfContext;
use aya_ebpf::bindings::{BPF_FIB_LKUP_RET_FWD_DISABLED, BPF_FIB_LKUP_RET_NOT_FWDED};
use aya_ebpf::helpers::bpf_fib_lookup as fib_lookup;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Config, protocol};

use crate::maps;
use crate::packet::{Packet, same};

const AF_INET: u8 = 2;
const NAMES: [u8; 2] = 53u16.to_be_bytes();
const ACK: u8 = 0x10;

/// Whether `packet` may open something rather than answer: anything but
/// TCP, and a TCP segment that acknowledges nothing, as the one asking for a
/// connection does (or a later fragment, whose flags cannot be read).
pub fn opens(packet: &Packet) -> bool {
    packet.ip.protocol != protocol::TCP || packet.tcp_flags() & ACK == 0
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
