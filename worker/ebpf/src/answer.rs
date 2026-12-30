use aya_ebpf::EbpfContext;
use aya_ebpf::bindings::{BPF_F_MARK_MANGLED_0, BPF_F_PSEUDO_HDR, BPF_FIB_LKUP_RET_SUCCESS};
use aya_ebpf::helpers::bpf_fib_lookup as fib_lookup;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Back, Config, FlowKey, protocol};

use crate::maps;

const AF_INET: u8 = 2;
const ETHERNET: usize = 14;
const IP_CHECKSUM: usize = ETHERNET + 10;
const IP_SOURCE: usize = ETHERNET + 12;
const TCP_CHECKSUM: usize = 16;
const UDP_CHECKSUM: usize = 6;
const ADDRESS_SIZE: u64 = 4;
const PORT_SIZE: u64 = 2;

/// Why a machine's answer did not leave from this worker: whether it can
/// still go back through the ingress node it came through, untouched.
pub enum NotSent {
    Untouched,
    Spoilt,
}

/// Has a machine's answer of flow `flow`, whose transport header starts at
/// `transport`, leave by this worker's card under the public port's address
/// and port `public`, as an ingress node would send it, and says the card to
/// redirect it to. A route whose next hop the host has not resolved leaves
/// the answer untouched, to go through the ingress node. Everything it
/// keeps lies in maps, not on the machine's program's stack.
#[inline(always)]
pub fn send(
    ctx: &TcContext,
    config: &Config,
    flow: &FlowKey,
    service: u8,
    transport: usize,
    public: *const Back,
) -> Result<u32, NotSent> {
    let (checksum, mangled) = match flow.protocol {
        protocol::TCP => (TCP_CHECKSUM, 0),
        protocol::UDP => (UDP_CHECKSUM, u64::from(BPF_F_MARK_MANGLED_0)),
        _ => return Err(NotSent::Untouched),
    };
    let route = out(ctx, config, flow, service, public).ok_or(NotSent::Untouched)?;
    let spoilt = |_| NotSent::Spoilt;
    // SAFETY: public and route are map values, valid for the program's run.
    unsafe {
        let old = u64::from(u32::from_ne_bytes(flow.machine));
        let new = u64::from(u32::from_ne_bytes((*public).address));
        ctx.l3_csum_replace(IP_CHECKSUM, old, new, ADDRESS_SIZE)
            .map_err(spoilt)?;
        let by_hand = match mangled {
            0 => maps::by_hand::NOT,
            _ => maps::finished_by_hand(
                ctx,
                transport + checksum,
                transport,
                maps::point(flow.machine, flow.machine_port),
                maps::point((*public).address, (*public).port),
            ),
        };
        if by_hand == maps::by_hand::FAILED {
            return Err(NotSent::Spoilt);
        }
        if by_hand == maps::by_hand::NOT {
            ctx.l4_csum_replace(
                transport + checksum,
                old,
                new,
                u64::from(BPF_F_PSEUDO_HDR) | mangled | ADDRESS_SIZE,
            )
            .map_err(spoilt)?;
            ctx.l4_csum_replace(
                transport + checksum,
                u64::from(u16::from_ne_bytes(flow.machine_port)),
                u64::from(u16::from_ne_bytes((*public).port)),
                mangled | PORT_SIZE,
            )
            .map_err(spoilt)?;
        }
        ctx.store(IP_SOURCE, &(*public).address, 0)
            .map_err(spoilt)?;
        ctx.store(transport, &(*public).port, 0).map_err(spoilt)?;
        let hardware = &(*route).__bindgen_anon_6.__bindgen_anon_2;
        ctx.store(0, &hardware.dmac, 0).map_err(spoilt)?;
        ctx.store(6, &hardware.smac, 0).map_err(spoilt)?;
        Ok((*route).ifindex)
    }
}

/// The route out for the answer as it will leave, under `public`, looked up
/// as the host would route what the machine sends: from the device the
/// machines' traffic enters the host by. No length is given, as at the
/// ingress node's edge: the kernel checks each segment against the card.
/// The lookup's answer, card and hardware addresses, stays in its map.
fn out(
    ctx: &TcContext,
    config: &Config,
    flow: &FlowKey,
    service: u8,
    public: *const Back,
) -> Option<*const aya_ebpf::bindings::bpf_fib_lookup> {
    let params = maps::fib()?;
    // SAFETY: the pointer is this CPU's slot of the lookup map, valid for the program's run and used by nothing else meanwhile; bpf_fib_lookup is plain integers, for which zero is a valid value; public is a map value.
    let found = unsafe {
        params.write_bytes(0, 1);
        (*params).family = AF_INET;
        (*params).l4_protocol = flow.protocol;
        (*params).sport = u16::from_ne_bytes((*public).port);
        (*params).dport = u16::from_ne_bytes(flow.caller_port);
        (*params).ifindex = config.device;
        (*params).__bindgen_anon_2.tos = service;
        (*params).__bindgen_anon_3.ipv4_src = u32::from_ne_bytes((*public).address);
        (*params).__bindgen_anon_4.ipv4_dst = u32::from_ne_bytes(flow.caller);
        fib_lookup(
            ctx.as_ptr(),
            params,
            size_of::<aya_ebpf::bindings::bpf_fib_lookup>() as i32,
            0,
        )
    };
    (u32::try_from(found) == Ok(BPF_FIB_LKUP_RET_SUCCESS)).then_some(params.cast_const())
}
