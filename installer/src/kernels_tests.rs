use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

use crate::up::{ReleaseManifest, kernel_check};

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");

/// install-node.sh's `host_module_for`, as it stands in the script, run on its own.
pub(crate) fn host_module_for(unpack: &Path, running: &str) -> (bool, String, String) {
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

pub(crate) fn module(unpack: &Path, kernel: &str) {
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
pub(crate) fn checked(running: &str, kernels: &[&str]) -> (bool, String) {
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

/// Runs install-node.sh as a worker with stand-in commands: `uname` answers `running`, `curl` serves a release whose
/// manifest lists `listed`, and every command that changes a host only records that it was called.
pub(crate) fn install_node_as_worker(running: &str, listed: &[&str]) -> (i32, String, Vec<String>) {
    let dir = TempDir::new().expect("a directory");
    let bin = dir.path().join("bin");
    let served = dir.path().join("served");
    let called = dir.path().join("called");
    std::fs::create_dir_all(&bin).expect("a bin");
    std::fs::create_dir_all(&served).expect("a release");
    let kernels = listed
        .iter()
        .map(|kernel| format!("\"{kernel}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest = format!(
        "{{\n  \"version\": \"r1\",\n  \"kernel_release\": \"{}\",\n  \"kernel_releases\": [{kernels}],\n  \"guest_library\": \"g\"\n}}\n",
        listed.first().copied().unwrap_or("")
    );
    std::fs::write(served.join("manifest.json"), &manifest).expect("a manifest");
    let sum = Command::new("sha256sum")
        .arg(served.join("manifest.json"))
        .output()
        .expect("sha256sum runs");
    let sum = String::from_utf8_lossy(&sum.stdout);
    let sum = sum.split_whitespace().next().expect("a sum");
    std::fs::write(served.join("SHA256SUMS"), format!("{sum}  manifest.json\n")).expect("sums");
    let script = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a stand-in");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("an executable stand-in");
    };
    let record = |name: &str| format!("echo {name} \"$@\" >> {}; exit 0", called.display());
    script("id", "echo 0");
    script("uname", &format!("echo {running}"));
    script("dpkg", "exit 0");
    script(
        "curl",
        &format!(
            "echo curl \"$@\" >> {called}\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) dest=$2; shift 2 ;; http*) url=$1; shift ;; *) shift ;; esac; done\nsrc={served}/$(basename \"$url\")\n[ -f \"$src\" ] || exit 22\ncp \"$src\" \"$dest\"",
            called = called.display(),
            served = served.display()
        ),
    );
    for changing in [
        "mkdir",
        "chmod",
        "apt-get",
        "install",
        "systemctl",
        "tar",
        "depmod",
        "mv",
    ] {
        script(changing, &record(changing));
    }
    let output = Command::new("bash")
        .arg("-c")
        .arg(INSTALL_NODE)
        .arg("install-node.sh")
        .args([
            "--role",
            "worker",
            "--base-url",
            "http://release.example",
            "--version",
            "r1",
        ])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("bash runs");
    let calls = std::fs::read_to_string(&called)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        calls,
    )
}

pub(crate) fn changed(calls: &[String]) -> Vec<&String> {
    calls
        .iter()
        .filter(|call| !call.starts_with("curl "))
        .collect()
}

#[test]
fn a_worker_below_6_17_is_refused_before_anything_is_fetched_or_changed() {
    let (code, said, calls) = install_node_as_worker(
        "6.8.0-149-generic",
        &["6.17.0-41-generic", "6.17.0-42-generic"],
    );
    assert_eq!(code, 1);
    assert_eq!(
        said,
        "this host runs kernel 6.8.0-149-generic, and the host module needs 6.17 or later"
    );
    assert!(calls.is_empty(), "{calls:?}");
}

#[test]
fn a_worker_off_the_release_list_is_refused_before_anything_is_changed() {
    let (code, said, calls) = install_node_as_worker(
        "6.17.0-99-generic",
        &["6.17.0-42-generic", "6.17.0-41-generic"],
    );
    assert_eq!(code, 1);
    assert!(
        said.ends_with(
            "this host runs kernel 6.17.0-99-generic, and release r1 has the host module only for kernels 6.17.0-41-generic, 6.17.0-42-generic"
        ),
        "{said}"
    );
    assert!(changed(&calls).is_empty(), "{calls:?}");
    assert!(
        calls.iter().any(|call| call.contains("manifest.json")),
        "{calls:?}"
    );
}

#[test]
fn a_worker_on_a_listed_kernel_goes_on_to_change_the_host() {
    let (_, _, calls) = install_node_as_worker(
        "6.17.0-42-generic",
        &["6.17.0-41-generic", "6.17.0-42-generic"],
    );
    assert!(
        changed(&calls)
            .first()
            .is_some_and(|call| call.starts_with("mkdir ")),
        "{calls:?}"
    );
}

#[test]
fn every_worker_the_preflight_finds_wrong_is_named_in_one_refusal() {
    let refused = crate::up::preflight_refusal(vec![
        "preflight failed on node 'w2' (w2): this host runs kernel 6.8.0-149-generic, and the host module needs 6.17 or later".to_owned(),
        "preflight failed on node 'w1' (w1): this host runs kernel 6.8.0-149-generic, and the host module needs 6.17 or later".to_owned(),
    ])
    .expect_err("a refusal");
    let said = format!("{refused:#}");
    assert!(
        said.starts_with("preflight refused the rollout before any node was changed:"),
        "{said}"
    );
    assert!(said.contains("'w1'") && said.contains("'w2'"), "{said}");
    assert!(crate::up::preflight_refusal(Vec::new()).is_ok());
}
