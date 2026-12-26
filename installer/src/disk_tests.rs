//! A worker's host is judged by the room of the file system its layers are on
//! (installer:enoughDisk), as its host answers the preflight's look.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

use crate::disk::{DiskLook, disk_check, disk_judged, disk_look};

const GIB: u64 = 1 << 30;

/// A host's answers to the look: the layers' file system free and of what
/// size, the device it is on, and the device and held bytes of a pool file.
struct Host {
    free: u64,
    total: u64,
    pool_device: u32,
    pool_held: u64,
}

/// What the host says to the look, run by sh against stand-ins for `sudo`
/// (which runs what it is given) and `stat` (which answers as `host`), for a
/// worker whose layers are in `dir`/storage and whose file pools are `pools`.
fn looked(dir: &Path, host: &Host, pools: &[(&str, u64)]) -> String {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    crate::stubs::executable(
        &bin.join("sudo"),
        "#!/bin/sh\n[ \"$1\" = -n ] && shift\nexec \"$@\"\n",
    );
    crate::stubs::executable(
        &bin.join("stat"),
        &format!(
            "#!/bin/sh\ncase \"$1 $2 $3\" in\n\"-f -c %a %S %b\") echo \"{} 4096 {}\" ;;\n\"-c %d \"*) case \"$3\" in *pools*) echo {} ;; *) echo 2049 ;; esac ;;\n\"-c %b %B \"*) echo \"{} 512\" ;;\n*) exit 1 ;;\nesac\n",
            host.free / 4096,
            host.total / 4096,
            host.pool_device,
            host.pool_held / 512,
        ),
    );
    let layers = dir.join("storage").display().to_string();
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("set -eu\n{}", disk_check(&layers, pools)))
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("sh runs");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("text")
}

fn judged(host: &Host, pools: &[(&str, u64)], installs: bool) -> (Option<String>, Vec<String>) {
    let dir = TempDir::new().expect("a directory");
    std::fs::create_dir_all(dir.path().join("pools")).expect("the pools' directory");
    let pools: Vec<(String, u64)> = pools
        .iter()
        .map(|(file, size)| (dir.path().join(file).display().to_string(), *size))
        .collect();
    if host.pool_held > 0 {
        for (file, _) in &pools {
            std::fs::write(file, "").expect("a pool file that holds something");
        }
    }
    let given: Vec<(&str, u64)> = pools
        .iter()
        .map(|(file, size)| (file.as_str(), *size))
        .collect();
    let said = looked(dir.path(), host, &given);
    let look = disk_look(&said).unwrap_or_else(|| panic!("the host said its room: {said}"));
    disk_judged("worker-0", "/var/lib/virtax/storage", &look, installs)
}

const SHORT: Host = Host {
    free: 13 * GIB,
    total: 72 * GIB,
    pool_device: 2049,
    pool_held: 0,
};

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn a_worker_this_run_installs_with_less_free_than_a_worker_keeps_is_refused() {
    let (refused, said) = judged(&SHORT, &[], true);
    assert_eq!(
        refused.as_deref(),
        Some(
            "worker 'worker-0' keeps its layers in /var/lib/virtax/storage, on a file system with 13 GiB free of 72 GiB, and a worker keeps 20 GiB of it free: under that, its machines' writes wait for room and do not go on. Free room on it, or give storage.local a file system with more"
        )
    );
    assert!(said.is_empty());
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn a_worker_that_runs_already_is_taken_and_told_that_its_machines_writes_wait_now() {
    let (refused, said) = judged(&SHORT, &[("pools/pool.img", 16 * GIB)], false);
    assert!(refused.is_none());
    assert_eq!(
        said,
        [
            "worker 'worker-0' has 13 GiB free where it keeps its layers (/var/lib/virtax/storage), under the 20 GiB it keeps free: its machines' writes wait for room now"
        ]
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn a_file_pool_on_the_same_file_system_whose_growing_would_leave_less_is_said() {
    let room = |free, pool_device, pool_held| Host {
        free,
        total: 200 * GIB,
        pool_device,
        pool_held,
    };
    let pools = [("pools/pool.img", 16 * GIB)];
    let (refused, said) = judged(&room(30 * GIB, 2049, 0), &pools, true);
    assert!(refused.is_none());
    let pool = said.first().expect("said");
    assert!(
        pool.starts_with("worker 'worker-0''s pool file /")
            && pool.ends_with(
                "/pools/pool.img, on the same file system as its layers, may still grow by 16 GiB, which would leave 14 GiB of the 20 GiB the worker keeps free: once it has grown, its machines' writes wait for room"
            ),
        "{pool}"
    );
    let (_, said) = judged(&room(30 * GIB, 2049, 12 * GIB), &pools, true);
    assert!(
        said.is_empty(),
        "what the pool file holds already takes nothing more: {said:?}"
    );
    let (_, said) = judged(&room(40 * GIB, 2049, 0), &pools, true);
    assert!(said.is_empty(), "room enough once it has grown: {said:?}");
    let (_, said) = judged(&room(30 * GIB, 2050, 0), &pools, true);
    assert!(
        said.is_empty(),
        "a pool file on another file system takes none of this one's: {said:?}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn a_host_whose_look_says_nothing_is_not_judged() {
    let dir = TempDir::new().expect("a directory");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    crate::stubs::executable(
        &bin.join("sudo"),
        "#!/bin/sh\n[ \"$1\" = -n ] && shift\nexec \"$@\"\n",
    );
    crate::stubs::executable(&bin.join("stat"), "#!/bin/sh\nexit 1\n");
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\n{}",
            disk_check(
                "/var/lib/virtax/storage",
                &[("/var/lib/virtax/pool.img", GIB)]
            )
        ))
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("sh runs");
    assert!(
        output.status.success(),
        "the look never fails the preflight: {output:?}"
    );
    assert_eq!(disk_look(&String::from_utf8_lossy(&output.stdout)), None);
}

#[test]
fn the_reserve_is_the_storage_server_s_own_figure_two_percent_of_a_large_disk() {
    let look = disk_look("disk 30000000000 3000000000000\n").expect("said");
    let kept = virtax_program::kept_free::kept_free(3_000_000_000_000);
    assert!(kept > 20 * GIB, "2% of 3 TB is more than 20 GiB");
    let (refused, _) = disk_judged("worker-0", "/data/storage", &look, true);
    assert!(
        refused.is_some_and(|refused| refused.contains("and a worker keeps 55.9 GiB of it free")),
        "the storage server's own reserve, not a copy of its numbers"
    );
    let _: DiskLook = look;
}

#[test]
fn a_figure_under_what_a_worker_keeps_never_reads_as_that_figure() {
    const MIB: u64 = 1 << 20;
    let look = disk_look(&format!("disk {} {}\n", 20 * GIB - MIB, 72 * GIB)).expect("said");
    let (refused, _) = disk_judged("worker-0", "/var/lib/virtax/storage", &look, true);
    assert!(
        refused.as_deref().is_some_and(|refused| refused.contains(
            "on a file system with 20479 MiB free of 72 GiB, and a worker keeps 20 GiB of it free"
        )),
        "{refused:?}"
    );
    let (_, said) = disk_judged("worker-0", "/var/lib/virtax/storage", &look, false);
    assert!(said[0].contains("has 20479 MiB free where"), "{said:?}");
    let pooled = disk_look(&format!(
        "disk {} {}\npool 1 {} /var/lib/virtax/pool.img\n",
        36 * GIB,
        200 * GIB,
        16 * GIB + MIB
    ))
    .expect("said");
    let (_, said) = disk_judged("worker-0", "/var/lib/virtax/storage", &pooled, true);
    assert!(
        said[0].contains("which would leave 20479 MiB of the 20 GiB"),
        "{said:?}"
    );
    let far = disk_look(&format!("disk {} {}\n", 13 * GIB + 990 * MIB, 72 * GIB)).expect("said");
    let (refused, _) = disk_judged("worker-0", "/var/lib/virtax/storage", &far, true);
    assert!(
        refused
            .as_deref()
            .is_some_and(|refused| refused.contains("with 13.9 GiB free of 72 GiB")),
        "rounded down to its tenth, not up to 14: {refused:?}"
    );
}
