use core::intrinsics::{AtomicOrdering, atomic_xadd};

use aya_ebpf::bindings::{BPF_ANY, BPF_F_NO_PREALLOC, BPF_NOEXIST};
use aya_ebpf::helpers::bpf_ktime_get_ns;
use aya_ebpf::macros::map;
use aya_ebpf::maps::lpm_trie::Key;
use aya_ebpf::maps::{Array, HashMap, LpmTrie, LruHashMap, PerCpuArray};
use virtax_network_maps::{
    Address, Back, Block, Blocks, Config, Egress, FlowKey, Host, Left, MOST_BLOCKS, Net, Tap,
    Through, Trace, flags, host, most, reason,
};

use crate::packet::tcp;

#[map(name = "VIRTAX_NETS")]
static NETS: HashMap<Address, Net> = HashMap::pinned(most::NETS, 0);

#[map(name = "VIRTAX_TAPS")]
static TAPS: HashMap<u32, Tap> = HashMap::pinned(most::TAPS, 0);

#[map(name = "VIRTAX_HOSTS")]
static HOSTS: HashMap<Address, Host> = HashMap::pinned(most::HOSTS, 0);

#[map(name = "VIRTAX_UNDER")]
static UNDERLAYS: HashMap<Address, Host> = HashMap::pinned(most::HOSTS, 0);

#[map(name = "VIRTAX_SERVICES")]
static SERVICES: HashMap<Address, u8> = HashMap::pinned(most::SERVICES, 0);

#[map(name = "VIRTAX_NODES")]
static NODES: HashMap<Address, u8> = HashMap::pinned(most::HOSTS, 0);

#[map(name = "VIRTAX_BY_NODES")]
static BY_NODES: LruHashMap<FlowKey, u64> = LruHashMap::pinned(most::BY_NODES, 0);

#[map(name = "VIRTAX_WIDE")]
static WIDE: LpmTrie<Address, u8> = LpmTrie::pinned(most::WIDE, 0);

#[map(name = "VIRTAX_WIDE_N")]
static WIDE_HELD: Array<u32> = Array::pinned(1, 0);

#[map(name = "VIRTAX_BY_MADE")]
static BY_NODES_MADE: Array<u64> = Array::pinned(1, 0);

#[map(name = "VIRTAX_FLOWS")]
static FLOWS: LruHashMap<FlowKey, Through> = LruHashMap::pinned(most::FLOWS, 0);

/// The public port each call came to, for the flows whose answers leave
/// from this worker rather than back through the ingress node.
#[map(name = "VIRTAX_ANSWERS")]
static ANSWERS: LruHashMap<FlowKey, Back> = LruHashMap::pinned(most::FLOWS, 0);

/// The blocks of this worker's own ranges whose answers leave from the
/// worker: the only public addresses it sends answers out under.
#[map(name = "VIRTAX_ANSWERED_FROM")]
static ANSWERED_FROM: Array<Blocks> = Array::pinned(1, 0);

#[map(name = "VIRTAX_OPENED")]
static OPENED: LruHashMap<FlowKey, u64> = LruHashMap::pinned(most::FLOWS, 0);

#[map(name = "VIRTAX_LEFT")]
static LEFT: LruHashMap<FlowKey, Left> = LruHashMap::pinned(most::LEFT, 0);

#[map(name = "VIRTAX_EGRESS")]
static EGRESS: HashMap<Address, Egress> = HashMap::pinned(most::NETS, BPF_F_NO_PREALLOC);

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

/// Room for a Geneve option off the stack, which the programs that wrap
/// have little of.
#[map(name = "VIRTAX_OPTION")]
static OPTION: PerCpuArray<crate::wrap::Room> = PerCpuArray::with_max_entries(1, 0);

/// Room for a route lookup off the stack, which the machine's program has
/// little of.
#[map(name = "VIRTAX_FIB")]
static FIB: PerCpuArray<aya_ebpf::bindings::bpf_fib_lookup> = PerCpuArray::with_max_entries(1, 0);

pub fn option() -> Option<*mut crate::wrap::Room> {
    OPTION.get_ptr_mut(0)
}

pub fn fib() -> Option<*mut aya_ebpf::bindings::bpf_fib_lookup> {
    FIB.get_ptr_mut(0)
}

/// Whether any of this worker's ranges has its answers leave from it.
pub fn answers_leave_here() -> bool {
    // SAFETY: the pointer is the array's only value, valid for the program's run; a one-byte read cannot tear.
    ANSWERED_FROM
        .get_ptr(0)
        .is_some_and(|blocks| unsafe { (*blocks).count } != 0)
}

/// Whether `address` lies in one of this worker's ranges whose answers leave
/// from it.
pub fn answered_from_here(address: Address) -> bool {
    let Some(blocks) = ANSWERED_FROM.get_ptr(0) else {
        return false;
    };
    // SAFETY: as in answers_leave_here; the worker writes the value whole.
    let count = usize::from(unsafe { (*blocks).count });
    let address = u32::from_ne_bytes(address);
    let mut at = 0;
    while at < MOST_BLOCKS && at < count {
        // SAFETY: as above, and at is below the array's length.
        let (block, mask) = unsafe {
            let block: *const Block = &raw const (*blocks).blocks[at];
            (
                u32::from_ne_bytes((*block).address),
                u32::from_ne_bytes((*block).mask),
            )
        };
        if address & mask == block & mask {
            return true;
        }
        at += 1;
    }
    false
}

pub fn answer_here(key: &FlowKey, public: &Back) {
    let known = match ANSWERS.get_ptr(key) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run.
        Some(at) => unsafe { (*at).address == public.address && (*at).port == public.port },
        None => false,
    };
    if !known {
        let _ = ANSWERS.insert(key, public, u64::from(BPF_ANY));
    }
}

pub fn answer_through_ingress(key: &FlowKey) {
    if ANSWERS.get_ptr(key).is_some() {
        let _ = ANSWERS.remove(key);
    }
}

/// The public port the answers of flow `key` leave under from this worker,
/// read where it lies: none when they go back through the ingress node,
/// also when its address is no longer in this worker's own ranges whose
/// answers leave from it.
pub fn answer(key: &FlowKey) -> Option<*const Back> {
    let at = ANSWERS.get_ptr(key)?;
    // SAFETY: the pointer is the map's value for this key, valid for the program's run; the worker and the programs write it whole.
    answered_from_here(unsafe { (*at).address }).then_some(at)
}

pub fn config() -> Option<&'static Config> {
    CONFIG.get(0)
}

pub fn net(address: Address) -> Option<Net> {
    // SAFETY: the value is copied out at once; a concurrent update can only make it a mix of two entries the worker wrote.
    unsafe { NETS.get(&address).copied() }
}

pub fn tap(ifindex: u32) -> Option<Tap> {
    // SAFETY: as in net.
    unsafe { TAPS.get(&ifindex).copied() }
}

pub fn host(address: Address) -> Option<Host> {
    // SAFETY: as in net.
    unsafe { HOSTS.get(&address).copied() }
}

pub fn is_underlay(address: Address) -> bool {
    UNDERLAYS.get_ptr(&address).is_some()
}

/// Whether `address` is the underlay of a host of kind `kind`.
pub fn underlay_is(address: Address, kind: u8) -> bool {
    // SAFETY: as in net.
    unsafe {
        UNDERLAYS
            .get(&address)
            .is_some_and(|found| found.kind == kind)
    }
}

/// What `address` is of the cluster's nodes and of this host: the bits of
/// [`node`](virtax_network_maps::node), none for neither.
pub fn node_kind(address: Address) -> u8 {
    // SAFETY: as in net.
    unsafe { NODES.get(&address).copied().unwrap_or(0) }
}

/// Whether `address` is in a range the host's local table delivers here,
/// asked only while there is one.
pub fn in_a_wide_range_here(address: Address) -> bool {
    WIDE_HELD.get(0).is_some_and(|held| *held != 0)
        && WIDE.get(&Key::new(32, address)).is_some()
}

pub fn is_service(address: Address) -> bool {
    SERVICES.get_ptr(&address).is_some()
}

pub fn is_this_host(address: Address) -> bool {
    SERVICES.get_ptr(&address).is_some()
        || host(address).is_some_and(|host| host.kind == host::THIS)
}

pub fn entered(key: &FlowKey, through: Address) {
    let known = match FLOWS.get_ptr(key) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run.
        Some(at) => unsafe { (*at).ingress == through },
        None => false,
    };
    if !known {
        let _ = FLOWS.insert(key, &Through { ingress: through }, u64::from(BPF_ANY));
    }
}

pub fn through(key: &FlowKey) -> Option<Address> {
    // SAFETY: as in net.
    unsafe { FLOWS.get(key).map(|through| through.ingress) }
}

pub fn opened(key: &FlowKey) {
    // SAFETY: bpf_ktime_get_ns has no preconditions.
    let now = unsafe { bpf_ktime_get_ns() };
    match OPENED.get_ptr_mut(key) {
        // SAFETY: the pointer is the map's value for this key, valid for the program's run; an 8-byte store cannot tear.
        Some(at) => unsafe { at.write_volatile(now) },
        None => {
            let _ = OPENED.insert(key, &now, u64::from(BPF_ANY));
        }
    }
}

/// Records that this node opened `key` (its machine the destination) to a
/// machine, or refreshes the record of it. A record made into a full map puts
/// out the least recently used one, and is counted.
pub fn node_opened(key: &FlowKey) {
    if BY_NODES.get_ptr(key).is_some() {
        return;
    }
    // SAFETY: bpf_ktime_get_ns has no preconditions.
    let now = unsafe { bpf_ktime_get_ns() };
    if BY_NODES.insert(key, &now, u64::from(BPF_NOEXIST)).is_err() {
        return;
    }
    let Some(made) = BY_NODES_MADE.get_ptr_mut(0) else {
        return;
    };
    // SAFETY: the pointer is the array's only value, valid and 8-byte aligned for the program's run, and only ever changed atomically; BPF v1 has no fetching add, so the count is read after it.
    let after = unsafe {
        atomic_xadd::<u64, u64, { AtomicOrdering::Relaxed }>(made, 1);
        made.read_volatile()
    };
    if after > u64::from(most::BY_NODES) {
        dropped(reason::EVICTED);
    }
}

/// Whether this node opened `key` (its machine the source) to the machine
/// it is an answer from. Looking refreshes the record.
pub fn node_opened_to(key: &FlowKey) -> bool {
    BY_NODES.get_ptr(key).is_some()
}

pub fn left_behind(key: &FlowKey, flags: u8) -> Option<Address> {
    const CLOSING: u64 = 120_000_000_000;
    let at = LEFT.get_ptr_mut(key)?;
    // SAFETY: bpf_ktime_get_ns has no preconditions.
    let now = unsafe { bpf_ktime_get_ns() };
    // SAFETY: the pointer is the map's value for this key, valid for the program's run.
    let (worker, until) = unsafe { ((*at).worker, (*at).until) };
    if now >= until {
        let _ = LEFT.remove(key);
        return None;
    }
    if flags & tcp::RST != 0 {
        let _ = LEFT.remove(key);
    } else if flags & tcp::FIN != 0 && until > now + CLOSING {
        // SAFETY: as above; an 8-byte store cannot tear.
        unsafe { (&raw mut (*at).until).write_volatile(now + CLOSING) };
    }
    Some(worker)
}

pub fn egress(address: Address) -> Option<&'static Egress> {
    // SAFETY: the entry is read where it lies, since it is larger than the stack; the worker replaces entries whole.
    unsafe { EGRESS.get(&address) }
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

/// Counts a packet the program dropped under `slot`: its reason, or the
/// program's own slot where the decision's reason is not at hand (counting by
/// reason inside the decisions changes the code the verifier is given for the
/// machine's program).
pub fn dropped(slot: u32) {
    if let Some(count) = DROPS.get_ptr_mut(slot) {
        // SAFETY: the pointer is this processor's count for the slot, valid for the program's run.
        unsafe { *count += 1 };
    }
}

pub fn trace(config: &Config, trace: Trace) {
    if config.flags & flags::TRACE == 0 {
        return;
    }
    if let Some(at) = TRACE.get_ptr_mut(0) {
        // SAFETY: the pointer is the array's only value, valid for the program's run.
        unsafe { at.write(trace) };
    }
}
