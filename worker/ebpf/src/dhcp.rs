use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Config};

pub fn answer(ctx: &mut TcContext, config: &Config, ifindex: u32, address: Address) -> i32 {
    let _ = (ctx, config, ifindex, address);
    TC_ACT_SHOT
}
