use aya_ebpf::bindings::BPF_ANY;
use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::helpers::bpf_ktime_get_ns;
use aya_ebpf::macros::map;
use aya_ebpf::maps::{Array, HashMap, LruHashMap, PerCpuArray};
use virtax_network_maps::{
    Address, Back, Config, FlowKey, Host, Net, PortKey, Public, Through, Trace, flags, most, reason,
};

#[map(name = "VIRTAX_NETS")]
static NETS: HashMap<Address, Net> = HashMap::pinned(most::NETS, 0);

#[map(name = "VIRTAX_UNDER")]
static UNDERLAYS: HashMap<Address, Host> = HashMap::pinned(most::HOSTS, 0);

#[map(name = "VIRTAX_PUBLIC")]
static PUBLIC: HashMap<PortKey, Public> = HashMap::pinned(most::PORTS, 0);

#[map(name = "VIRTAX_ENTERED")]
static ENTERED: LruHashMap<FlowKey, Back> = LruHashMap::pinned(most::FLOWS, 0);

#[map(name = "VIRTAX_FLOWS")]
static FLOWS: LruHashMap<FlowKey, Through> = LruHashMap::pinned(most::FLOWS, 0);

/// The public ports whose answers leave from the workers: what arrives at
/// one is wrapped with the public option.
#[map(name = "VIRTAX_FROM_WORKER")]
static FROM_WORKER: HashMap<PortKey, u8> = HashMap::pinned(most::PORTS, 0);

/// Room for the public option off the stack, which the edge's program has
/// little of.
#[map(name = "VIRTAX_OPTION")]
static OPTION: PerCpuArray<crate::wrap::PublicOption> = PerCpuArray::with_max_entries(1, 0);

/// The largest TCP segment a caller may offer through each public port
/// that caps it.
#[map(name = "VIRTAX_SEGMENTS")]
static SEGMENTS: HashMap<PortKey, u16> = HashMap::pinned(most::PORTS, 0);

#[map(name = "VIRTAX_SEEN")]
static SEEN: HashMap<Address, u64> = HashMap::pinned(most::NETS, 0);

#[map(name = "VIRTAX_CONFIG")]
static CONFIG: Array<Config> = Array::pinned(1, 0);

#[map(name = "VIRTAX_TRACE")]
static TRACE: Array<Trace> = Array::pinned(1, 0);

/// The packets the programs dropped, by reason, for the node to say: kept
/// whether or not tracing is on.
#[map(name = "VIRTAX_DROPS")]
static DROPS: PerCpuArray<u64> = PerCpuArray::with_max_entries(reason::MOST, 0);

pub fn config() -> Option<&'static Config> {
    CONFIG.get(0)
}

pub fn net(address: Address) -> Option<Net> {
    // SAFETY: the value is copied out at once; a concurrent update can only make it a mix of two entries the worker wrote.
    unsafe { NETS.get(&address).copied() }
}

pub fn is_underlay(address: Address) -> bool {
    UNDERLAYS.get_ptr(&address).is_some()
}

pub fn public(key: &PortKey) -> Option<&'static Public> {
    // SAFETY: the entry is read where it lies, since its blocks make it large; the ingress node replaces entries whole.
    unsafe { PUBLIC.get(key) }
}

/// Whether the answers to what arrives at the public port `key` leave from
/// the workers.
pub fn from_worker(key: &PortKey) -> bool {
    FROM_WORKER.get_ptr(key).is_some()
}

/// The largest TCP segment a caller may offer through the public port
/// `key`, when it caps it.
pub fn segment(key: &PortKey) -> Option<u16> {
    // SAFETY: the pointer is the map's value for this key, valid for the program's run; a two-byte read cannot tear.
    SEGMENTS.get_ptr(key).map(|at| unsafe { *at })
}

pub fn option() -> Option<*mut crate::wrap::PublicOption> {
    OPTION.get_ptr_mut(0)
}

pub fn entered(key: &FlowKey, public: Back) {
    let known = match ENTERED.get_ptr(key) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run.
        Some(at) => unsafe { (*at).address == public.address && (*at).port == public.port },
        None => false,
    };
    if !known {
        let _ = ENTERED.insert(key, &public, u64::from(BPF_ANY));
    }
}

pub fn back(key: &FlowKey) -> Option<Back> {
    // SAFETY: as in net.
    unsafe { ENTERED.get(key).copied() }
}

pub fn through(key: &FlowKey, ingress: Address) {
    let known = match FLOWS.get_ptr(key) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run.
        Some(at) => unsafe { (*at).ingress == ingress },
        None => false,
    };
    if !known {
        let _ = FLOWS.insert(key, &Through { ingress }, u64::from(BPF_ANY));
    }
}

pub fn seen(address: Address) {
    // SAFETY: bpf_ktime_get_ns has no preconditions.
    let now = unsafe { bpf_ktime_get_ns() };
    match SEEN.get_ptr_mut(&address) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run; an 8-byte store cannot tear.
        Some(at) => unsafe { at.write_volatile(now) },
        None => {
            let _ = SEEN.insert(&address, &now, u64::from(BPF_ANY));
        }
    }
}

/// Counts a packet under `reason`.
pub fn dropped(reason: u32) {
    if let Some(count) = DROPS.get_ptr_mut(reason) {
        // SAFETY: the pointer is this processor's count for the reason, valid for the program's run.
        unsafe { *count += 1 };
    }
}

pub fn trace(config: &Config, trace: Trace) {
    if trace.action == TC_ACT_SHOT as u32 {
        dropped(reason::counted(trace.reason));
    }
    if config.flags & flags::TRACE == 0 {
        return;
    }
    if let Some(at) = TRACE.get_ptr_mut(0) {
        // SAFETY: the pointer is the array's only value, valid for the program's run.
        unsafe { at.write(trace) };
    }
}

/// Where the running kernel keeps what [`partial_elsewhere`] reads: set as
/// the program loads, from the kernel's BTF, and none (known 0) where it has
/// none, so that the read below is never made.
#[unsafe(no_mangle)]
static VIRTAX_SKB: virtax_network_maps::checksum::SkbLayout =
    virtax_network_maps::checksum::SkbLayout {
        known: 0,
        summed_mask: 0,
        summed_shift: 0,
        _pad: 0,
        summed: 0,
        csum_start: 0,
        head: 0,
        data: 0,
    };

/// Whether the packet is one whose checksum still to be finished is not its
/// own transport header's at `transport`
/// ([`virtax_network_maps::checksum::partial_elsewhere`]): read from the
/// kernel's own record of it, only the fields the layout names.
#[inline(always)]
pub fn partial_elsewhere(ctx: &aya_ebpf::programs::TcContext, transport: usize) -> bool {
    // SAFETY: the layout is a value of this program's own, read as it was set at its load.
    let layout = unsafe { core::ptr::read_volatile(&raw const VIRTAX_SKB) };
    let record = aya_ebpf::EbpfContext::as_ptr(ctx).cast::<u8>();
    virtax_network_maps::checksum::partial_elsewhere(&layout, transport, |at, bytes| {
        // SAFETY: a probe read copies kernel memory into `bytes` or fails, touching nothing else.
        unsafe {
            aya_ebpf::helpers::bpf_probe_read_kernel_buf(
                record.wrapping_add(usize::from(at)),
                bytes,
            )
        }
        .is_ok()
    })
}

/// An address and a port, packed for [`finished_by_hand`].
#[inline(always)]
pub fn point(address: [u8; 4], port: [u8; 2]) -> u64 {
    (u64::from(u32::from_be_bytes(address)) << 16) | u64::from(u16::from_be_bytes(port))
}

/// What [`finished_by_hand`] did.
pub mod by_hand {
    /// The packet is not one for it: the kernel's helper changes its
    /// checksum, as ever.
    pub const NOT: u32 = 0;
    pub const DONE: u32 = 1;
    pub const FAILED: u32 = 2;
}

/// Finishes, by hand, the change of the UDP checksum at `checksum` of a
/// datagram whose address and port go from `from` to `to` ([`point`]), when
/// the kernel still has another header's checksum to finish in it and so
/// would leave this one wrong; says [`by_hand::NOT`] for every other packet,
/// a TCP one, one with no checksum, and anything where nothing is known of
/// the kernel.
#[inline(always)]
pub fn finished_by_hand(
    ctx: &aya_ebpf::programs::TcContext,
    checksum: usize,
    transport: usize,
    from: u64,
    to: u64,
) -> u32 {
    let Ok(sum) = ctx.load::<[u8; 2]>(checksum) else {
        return by_hand::NOT;
    };
    if sum == [0, 0] || !partial_elsewhere(ctx, transport) {
        return by_hand::NOT;
    }
    let words = |point: u64| [(point >> 32) as u16, (point >> 16) as u16, point as u16];
    let changed =
        virtax_network_maps::checksum::finished(u16::from_be_bytes(sum), &words(from), &words(to));
    match ctx.store(checksum, &changed.to_be_bytes(), 0) {
        Ok(()) => by_hand::DONE,
        Err(_) => by_hand::FAILED,
    }
}
