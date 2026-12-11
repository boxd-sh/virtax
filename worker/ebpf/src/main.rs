#![no_std]
#![no_main]
#![expect(
    clippy::not_unsafe_ptr_arg_deref,
    reason = "aya's program macros hand the kernel's context pointer to a safe function"
)]

mod answer;
mod arp;
mod decision;
mod deliver;
mod dhcp;
mod egress;
mod from_other_hosts;
mod from_this_host;
mod machine;
mod maps;
mod nodes;
mod packet;
mod wrap;

use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::macros::classifier;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::reason;

#[classifier]
pub fn at_the_machine(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => counted(machine::at_the_machine(ctx, config), reason::AT_THE_MACHINE),
        None => TC_ACT_SHOT,
    }
}

#[classifier]
pub fn from_other_hosts(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => counted(
            from_other_hosts::from_other_hosts(&ctx, config),
            reason::FROM_OTHER_HOSTS,
        ),
        None => TC_ACT_SHOT,
    }
}

#[classifier]
pub fn from_this_host(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => counted(
            from_this_host::from_this_host(&ctx, config),
            reason::FROM_THIS_HOST,
        ),
        None => TC_ACT_SHOT,
    }
}

/// `action`, with the packet counted under the program's `slot` when it is
/// dropped.
fn counted(action: i32, slot: u32) -> i32 {
    if action == TC_ACT_SHOT {
        maps::dropped(slot);
    }
    action
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 4] = *b"GPL\0";
