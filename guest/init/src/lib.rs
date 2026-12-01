pub mod files;

use std::ffi::c_int;
use std::fs::File;
use std::io::Read;
use std::os::fd::BorrowedFd;

/// # Safety
///
/// `channel` and `stop` are open file descriptors that stay open until this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn virtax_init_run(channel: c_int, stop: c_int) -> c_int {
    // SAFETY: the root keeps both descriptors open while the library runs.
    let (_channel, stop) = unsafe {
        (
            BorrowedFd::borrow_raw(channel),
            BorrowedFd::borrow_raw(stop),
        )
    };
    match stop.try_clone_to_owned().map(File::from) {
        Ok(mut stop) => match stop.read(&mut [0]) {
            Ok(_) => 0,
            Err(_) => 1,
        },
        Err(_) => 1,
    }
}
