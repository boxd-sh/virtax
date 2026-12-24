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
/// opened, in words, or nothing once it can. It is opened and closed again,
/// each time it is asked.
pub fn held(path: &Path) -> Option<String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .err()
        .map(|error| {
            format!(
                "this host cannot open {} ({error}), so it runs no machine",
                path.display()
            )
        })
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
}
