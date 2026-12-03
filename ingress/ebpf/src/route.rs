use aya_ebpf::EbpfContext;
use aya_ebpf::bindings::{BPF_FIB_LKUP_RET_NO_NEIGH, BPF_FIB_LKUP_RET_SUCCESS, bpf_fib_lookup};
use aya_ebpf::helpers::bpf_fib_lookup as fib_lookup;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Hardware};

use crate::flow::{Flow, Point};

const AF_INET: u8 = 2;

pub enum Route {
    Neighbour {
        ifindex: u32,
        next_hop: Address,
        source: Hardware,
        destination: Hardware,
    },
    Unresolved {
        ifindex: u32,
    },
}

/// The route out for `flow` sent from `from`. No length is given to the
/// lookup: the kernel then checks the packet itself against the card's size,
/// segment by segment for a packet it coalesced, where a given length would
/// be the whole coalesced packet's, refused as too big.
pub fn out(ctx: &TcContext, ifindex: u32, flow: &Flow, from: Point) -> Option<Route> {
    // SAFETY: bpf_fib_lookup is plain integers, for which zero is a valid value.
    let mut params: bpf_fib_lookup = unsafe { core::mem::zeroed() };
    params.family = AF_INET;
    params.l4_protocol = flow.transport.protocol();
    params.sport = u16::from_ne_bytes(from.port);
    params.dport = u16::from_ne_bytes(flow.destination.port);
    params.ifindex = ifindex;
    params.__bindgen_anon_2.tos = flow.service;
    params.__bindgen_anon_3.ipv4_src = u32::from_ne_bytes(from.address);
    params.__bindgen_anon_4.ipv4_dst = u32::from_ne_bytes(flow.destination.address);
    // SAFETY: the context is the program's own skb, and params is a live stack value of the size given.
    let found = unsafe {
        fib_lookup(
            ctx.as_ptr(),
            &raw mut params,
            size_of::<bpf_fib_lookup>() as i32,
            0,
        )
    };
    match u32::try_from(found) {
        Ok(BPF_FIB_LKUP_RET_SUCCESS) => {
            // SAFETY: a successful lookup fills the next hop's IPv4 address and both hardware addresses.
            let (next_hop, hardware) = unsafe {
                (
                    params.__bindgen_anon_4.ipv4_dst,
                    params.__bindgen_anon_6.__bindgen_anon_2,
                )
            };
            Some(Route::Neighbour {
                ifindex: params.ifindex,
                next_hop: next_hop.to_ne_bytes(),
                source: hardware.smac,
                destination: hardware.dmac,
            })
        }
        Ok(BPF_FIB_LKUP_RET_NO_NEIGH) => Some(Route::Unresolved {
            ifindex: params.ifindex,
        }),
        _ => None,
    }
}
