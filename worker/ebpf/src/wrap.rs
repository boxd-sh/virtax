use core::mem::offset_of;

use aya_ebpf::EbpfContext;
use aya_ebpf::bindings::{__sk_buff, BPF_F_ZERO_CSUM_TX, bpf_tunnel_key};
use aya_ebpf::helpers::{bpf_skb_get_tunnel_key, bpf_skb_set_tunnel_key};
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Config, flags};

const TTL: u8 = 64;
const KEY: u32 = offset_of!(bpf_tunnel_key, __bindgen_anon_3) as u32;

pub struct Wrapping {
    pub source: Address,
    pub wrapped: u32,
}

pub fn wrap(ctx: &TcContext, remote: Address, wrapped: u32) -> Result<(), ()> {
    // SAFETY: bpf_tunnel_key is plain integers, for which zero is a valid value.
    let mut key: bpf_tunnel_key = unsafe { core::mem::zeroed() };
    key.tunnel_id = wrapped;
    key.__bindgen_anon_1.remote_ipv4 = u32::from_be_bytes(remote);
    key.tunnel_ttl = TTL;
    // SAFETY: the context is the program's own skb, and the key is a live stack value of the size given.
    let set = unsafe {
        bpf_skb_set_tunnel_key(
            ctx.as_ptr().cast::<__sk_buff>(),
            &raw mut key,
            KEY,
            u64::from(BPF_F_ZERO_CSUM_TX),
        )
    };
    if set < 0 { Err(()) } else { Ok(()) }
}

pub fn unwrapped(ctx: &TcContext, config: &Config, traced: [u32; 2]) -> Option<Wrapping> {
    if config.flags & flags::TRACE != 0 {
        return Some(Wrapping {
            source: traced[0].to_be_bytes(),
            wrapped: traced[1],
        });
    }
    // SAFETY: bpf_tunnel_key is plain integers, for which zero is a valid value.
    let mut key: bpf_tunnel_key = unsafe { core::mem::zeroed() };
    // SAFETY: the context is the program's own skb, and the key is a live stack value of the size given.
    let got =
        unsafe { bpf_skb_get_tunnel_key(ctx.as_ptr().cast::<__sk_buff>(), &raw mut key, KEY, 0) };
    if got < 0 {
        return None;
    }
    // SAFETY: the helper fills remote_ipv4 for a tunnel over IPv4, the only kind virtax makes.
    let remote = unsafe { key.__bindgen_anon_1.remote_ipv4 };
    Some(Wrapping {
        source: remote.to_be_bytes(),
        wrapped: key.tunnel_id,
    })
}
