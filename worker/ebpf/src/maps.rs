use aya_ebpf::bindings::{BPF_ANY, BPF_F_NO_PREALLOC};
use aya_ebpf::helpers::bpf_ktime_get_ns;
use aya_ebpf::macros::map;
use aya_ebpf::maps::{Array, HashMap};
use virtax_network_maps::{
    Address, Config, Egress, Host, Net, PortKey, Reply, Tap, Trace, flags, host, most,
};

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

#[map(name = "VIRTAX_REPLIES")]
static REPLIES: HashMap<PortKey, Reply> = HashMap::pinned(most::PORTS, 0);

#[map(name = "VIRTAX_EGRESS")]
static EGRESS: HashMap<Address, Egress> = HashMap::pinned(most::NETS, BPF_F_NO_PREALLOC);

#[map(name = "VIRTAX_SEEN")]
static SEEN: HashMap<Address, u64> = HashMap::pinned(most::NETS, 0);

#[map(name = "VIRTAX_CONFIG")]
static CONFIG: Array<Config> = Array::pinned(1, 0);

#[map(name = "VIRTAX_TRACE")]
static TRACE: Array<Trace> = Array::pinned(1, 0);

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

pub fn is_this_host(address: Address) -> bool {
    SERVICES.get_ptr(&address).is_some()
        || host(address).is_some_and(|host| host.kind == host::THIS)
}

pub fn reply(key: &PortKey) -> Option<Reply> {
    // SAFETY: as in net.
    unsafe { REPLIES.get(key).copied() }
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

pub fn trace(config: &Config, trace: Trace) {
    if config.flags & flags::TRACE == 0 {
        return;
    }
    if let Some(at) = TRACE.get_ptr_mut(0) {
        // SAFETY: the pointer is the array's only value, valid for the program's run.
        unsafe { at.write(trace) };
    }
}
