//! What the kernel ends first when the host runs out of memory. Every unit of
//! virtax runs at -900, ended only when nothing else is left, and a child
//! inherits its parent's value: so what the worker starts for long is set as
//! it starts, before it runs anything of its own.

/// A machine's vmm: ended before any other program of the host, so that one
/// machine is lost, never what every machine depends on.
pub const VMM: &[u8] = b"500";

/// A host service: the user's program, ended as any program of the host is.
pub const HOST_SERVICE: &[u8] = b"0";

/// Sets this process's own `oom_score_adj` to `score`, with nothing but
/// `open`, `write` and `close`, so that it may run between fork and exec.
/// Raising it needs no privilege; a process whose /proc cannot be written is
/// left as it was, as starting it matters more. Async-signal-safe: it
/// allocates nothing and takes no lock.
pub fn set_own(score: &[u8]) {
    // SAFETY: the path is NUL-terminated and static; the buffer is live for
    // the call and of the length given.
    unsafe {
        let fd = libc::open(
            c"/proc/self/oom_score_adj".as_ptr(),
            libc::O_WRONLY | libc::O_CLOEXEC,
        );
        if fd >= 0 {
            let _ = libc::write(fd, score.as_ptr().cast(), score.len());
            libc::close(fd);
        }
    }
}

#[cfg(test)]
mod tests;
