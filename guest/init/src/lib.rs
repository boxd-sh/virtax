#[allow(dead_code)]
mod abi;
mod channel;
pub mod files;
mod handoff;
mod library;
mod machine;
#[allow(dead_code)]
mod mount;

use std::ffi::c_uint;
use std::panic::AssertUnwindSafe;

/// # Safety
///
/// `root` points to a `Root` whose descriptors, bytes and context stay valid until this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn virtax_init_run(root: *const abi::Root) -> c_uint {
    // SAFETY: the root passes a valid `Root` that outlives the call.
    let root = unsafe { library::Root::from_abi(&*root) };
    match std::panic::catch_unwind(AssertUnwindSafe(|| library::run(root))) {
        Ok(ended) => ended.code(),
        Err(_) => abi::Ended::Ended.code(),
    }
}
