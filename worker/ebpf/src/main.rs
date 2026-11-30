#![no_std]
#![no_main]
#![expect(
    clippy::not_unsafe_ptr_arg_deref,
    reason = "aya's program macros hand the kernel's context pointer to a safe function"
)]

use aya_ebpf::bindings::TC_ACT_PIPE;
use aya_ebpf::macros::classifier;
use aya_ebpf::programs::TcContext;

#[classifier]
pub fn at_the_machine(_: TcContext) -> i32 {
    TC_ACT_PIPE
}

#[classifier]
pub fn at_the_card(_: TcContext) -> i32 {
    TC_ACT_PIPE
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 4] = *b"GPL\0";
