//! Whether this host gives the device every machine's net is served
//! through: a worker whose host cannot open it runs no machine, and says it
//! is held up, with why, until it can.

use std::path::Path;

/// The host's device a machine's nets are served through.
#[cfg(not(test))]
pub const PATH: &str = "/dev/vhost-net";
/// In this crate's tests, a device every host has, so that a worker tested
/// on a host without vhost-net is not held up for it; [`held`] is tested on
/// its own.
#[cfg(test)]
pub const PATH: &str = "/dev/null";

/// What holds this worker up for the device at `path`: why it cannot be
/// opened, in words, when the host has no such device or may not open it,
/// or nothing once it can. It is opened and closed again each time it is
/// asked. A passing want, such as of file descriptors or memory, holds
/// nothing: it is the machines' own starts' to say.
pub fn held(path: &Path) -> Option<String> {
    let error = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .err()?;
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ENODEV | libc::ENXIO | libc::EACCES | libc::EPERM) => {
            Some(format!(
                "this host cannot open {} ({error}), so it runs no machine",
                path.display()
            ))
        }
        _ => {
            tracing::warn!(path = %path.display(), "{error}: the worker is not held up for it");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_that_cannot_open_vhost_net_holds_its_worker_up_until_it_can() {
        let directory = tempfile::tempdir().unwrap();
        let device = directory.path().join("vhost-net");
        assert_eq!(
            held(&device),
            Some(format!(
                "this host cannot open {} (No such file or directory (os error 2)), so it runs no machine",
                device.display()
            ))
        );
        std::fs::write(&device, b"").unwrap();
        assert_eq!(
            held(&device),
            None,
            "once it opens, nothing holds the worker up"
        );
    }

    #[test]
    fn an_open_that_fails_for_another_reason_holds_nothing() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            held(directory.path()),
            None,
            "a directory opened for writing fails with EISDIR, which says nothing of vhost-net"
        );
    }
}
