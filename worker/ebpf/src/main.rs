#![no_std]
#![no_main]
#![expect(
    clippy::not_unsafe_ptr_arg_deref,
    reason = "aya's program macros hand the kernel's context pointer to a safe function"
)]

mod arp;
mod decision;
mod deliver;
mod dhcp;
mod egress;
mod from_other_hosts;
mod from_this_host;
mod machine;
mod maps;
mod packet;
mod wrap;

use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::macros::classifier;
use aya_ebpf::programs::TcContext;

#[classifier]
pub fn at_the_machine(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => machine::at_the_machine(ctx, config),
        None => TC_ACT_SHOT,
    }
}

#[classifier]
pub fn from_other_hosts(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => from_other_hosts::from_other_hosts(&ctx, config),
        None => TC_ACT_SHOT,
    }
}

#[classifier]
pub fn from_this_host(ctx: TcContext) -> i32 {
    match maps::config() {
        Some(config) => from_this_host::from_this_host(&ctx, config),
        None => TC_ACT_SHOT,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 4] = *b"GPL\0";
