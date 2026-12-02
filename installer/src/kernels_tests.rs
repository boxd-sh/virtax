use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

use crate::up::{ReleaseManifest, kernel_check};

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");

/// install-node.sh's `host_module_for`, as it stands in the script, run on its own.
fn host_module_for(unpack: &Path, running: &str) -> (bool, String, String) {
    let start = INSTALL_NODE
        .find("host_module_for() {")
        .expect("install-node.sh has host_module_for");
    let end = start
        + INSTALL_NODE[start..]
            .find("\n}\n")
            .expect("host_module_for ends")
        + 3;
    let script = format!(
        "set -euo pipefail\nversion=r1\n{}\nhost_module_for \"$1\" \"$2\"\n",
        &INSTALL_NODE[start..end]
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .arg("bash")
        .arg(unpack)
        .arg(running)
        .output()
        .expect("bash runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

fn module(unpack: &Path, kernel: &str) {
    let dir = unpack.join("modules").join(kernel);
    std::fs::create_dir_all(&dir).expect("a module directory");
    std::fs::write(dir.join("virtax_host.ko"), b"ko").expect("a module");
}

#[test]
fn the_installer_picks_the_module_built_for_the_running_kernel() {
    let unpack = TempDir::new().expect("a directory");
    module(unpack.path(), "6.17.0-42-generic");
    module(unpack.path(), "6.17.0-41-generic");
    let (ok, chosen, _) = host_module_for(unpack.path(), "6.17.0-41-generic");
    assert!(ok);
    assert_eq!(
        chosen,
        unpack
            .path()
            .join("modules/6.17.0-41-generic/virtax_host.ko")
            .display()
            .to_string()
    );
}

#[test]
fn a_kernel_without_a_module_is_refused_in_one_sentence() {
    let unpack = TempDir::new().expect("a directory");
    module(unpack.path(), "6.17.0-42-generic");
    module(unpack.path(), "6.17.0-41-generic");
    let (ok, chosen, said) = host_module_for(unpack.path(), "6.8.0-151-generic");
    assert!(!ok);
    assert!(chosen.is_empty());
    assert_eq!(
        said,
        "this host runs kernel 6.8.0-151-generic, and release r1 has the host module only for kernels 6.17.0-41-generic, 6.17.0-42-generic"
    );
}

#[test]
fn a_release_from_before_modules_keeps_its_one_module() {
    let unpack = TempDir::new().expect("a directory");
    std::fs::write(unpack.path().join("virtax_host.ko"), b"ko").expect("a module");
    let (ok, chosen, _) = host_module_for(unpack.path(), "6.17.0-42-generic");
    assert!(ok);
    assert_eq!(
        chosen,
        unpack.path().join("virtax_host.ko").display().to_string()
    );
}

#[test]
fn the_manifest_lists_kernels_and_still_reads_an_older_one() {
    let new: ReleaseManifest = serde_json::from_str(
        r#"{"version":"r2","kernel_release":"6.17.0-41-generic","kernel_releases":["6.17.0-41-generic","6.17.0-42-generic"],"guest_library":"g"}"#,
    )
    .expect("a manifest with a list");
    assert_eq!(new.kernels(), ["6.17.0-41-generic", "6.17.0-42-generic"]);
    let old: ReleaseManifest = serde_json::from_str(
        r#"{"version":"r1","kernel_release":"6.17.0-42-generic","guest_library":"g"}"#,
    )
    .expect("an older manifest");
    assert_eq!(old.kernels(), ["6.17.0-42-generic"]);
}

/// The worker preflight's kernel check, run with a stand-in `uname` that answers `running`.
fn checked(running: &str, kernels: &[&str]) -> (bool, String) {
    let bin = TempDir::new().expect("a directory");
    let uname = bin.path().join("uname");
    std::fs::write(&uname, format!("#!/bin/sh\necho {running}\n")).expect("a uname");
    std::fs::set_permissions(&uname, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("an executable uname");
    let kernels: Vec<String> = kernels.iter().map(|kernel| (*kernel).to_owned()).collect();
    let output = Command::new("sh")
        .arg("-c")
        .arg(kernel_check("r2", &kernels))
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.path().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn the_preflight_accepts_a_listed_kernel_and_refuses_another_in_the_same_words() {
    let kernels = ["6.17.0-41-generic", "6.17.0-42-generic"];
    assert_eq!(
        checked("6.17.0-42-generic", &kernels),
        (true, String::new())
    );
    assert_eq!(
        checked("6.8.0-151-generic", &kernels),
        (
            false,
            "this host runs kernel 6.8.0-151-generic, and release r2 has the host module only for kernels 6.17.0-41-generic, 6.17.0-42-generic".to_owned()
        )
    );
}
