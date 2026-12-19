//! The shape of a cluster on two small arm64 hosts: the control node beside a worker on the first, a worker alone on
//! the second, the pool a target on the first, and no ingress node, so no range and neither the API nor the console
//! published. The installer takes it as two hosts, not a single node, and gives each host its own nodes' files and
//! units, none twice.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use tempfile::TempDir;

use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::stubs::executable;
use crate::up::{
    ReleaseManifest, addresses, addresses_by_host, control_probe_script, host_check,
    worker_probe_script,
};

const VERSION: &str = "0.1.15";

fn worker(name: &str, host: u8) -> String {
    format!(
        r#"
[[worker]]
name = "{name}"
ssh = "ubuntu@10.0.0.{host}"
at = "10.0.0.{host}"

[worker.storage.target]
paths = ["10.0.0.1:4420"]
subsystem = "nqn.2026-12.example:pool"
host_nqn = "nqn.2014-08.example:{name}"
host_id = "00000000-0000-4000-8000-0000000000{host:02}"

[worker.storage.pools.storage-1]
nguid = "00000000-0000-4000-8000-0000000000aa"
"#
    )
}

fn pi_shape() -> String {
    format!(
        r#"
[release]
url = "https://releases.example.com/virtax"
version = "{VERSION}"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
{}{}"#,
        worker("worker-0", 1),
        worker("worker-1", 2)
    )
}

/// What the probe of a host's nodes checks there: each file by its path, each service by its unit.
fn checked(scripts: &[String]) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let mut units = Vec::new();
    for line in scripts.iter().flat_map(|script| script.lines()) {
        let mut words = line.split_whitespace();
        match (words.next(), words.next()) {
            (Some("check_file"), Some(path)) => files.push(path.trim_matches('\'').to_owned()),
            (Some("check_service"), Some(unit)) => units.push(unit.to_owned()),
            _ => {}
        }
    }
    (files, units)
}

#[test]
fn two_arm64_hosts_with_control_beside_a_worker_and_no_ingress_node_are_two_hosts_each_with_its_own_files()
 {
    let spec = ClusterSpec::parse(&pi_shape()).expect("the file is taken");
    assert!(spec.ingress.is_empty() && spec.cluster.ranges.is_empty());
    assert!(spec.cluster.api.is_none() && spec.cluster.console.is_none());
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("state");
    let rendered = render_all(&spec, &state).expect("renders");
    assert!(rendered.ingress.is_empty());

    let first = "machine 1111 boot-a";
    let second = "machine 2222 boot-b";
    let hosts: BTreeMap<String, String> =
        [("ctl-0", first), ("worker-0", first), ("worker-1", second)]
            .into_iter()
            .map(|(node, host)| (node.to_owned(), host.to_owned()))
            .collect();
    let said: Vec<&str> = hosts.values().map(String::as_str).collect();
    assert!(
        !crate::one_host::all_on_one(&said),
        "two hosts are not a single node"
    );
    assert_eq!(
        addresses_by_host(&hosts, &addresses(&spec)),
        Vec::<String>::new(),
        "the control node and the worker beside it share their host's one address"
    );

    let control = control_probe_script(VERSION, &rendered.controls[0]);
    let worker = |index: usize| worker_probe_script(VERSION, &rendered.workers[index]);
    let (first_files, first_units) = checked(&[control, worker(0)]);
    let (second_files, second_units) = checked(&[worker(1)]);
    for (files, units) in [(&first_files, &first_units), (&second_files, &second_units)] {
        let once: BTreeSet<&String> = files.iter().collect();
        assert_eq!(
            once.len(),
            files.len(),
            "no file twice on one host: {files:?}"
        );
        let once: BTreeSet<&String> = units.iter().collect();
        assert_eq!(
            once.len(),
            units.len(),
            "no unit twice on one host: {units:?}"
        );
        assert!(
            !files
                .iter()
                .chain(units)
                .any(|it| it.contains("ingress") || it.contains("single-node")),
            "nothing of an ingress node or a single node: {files:?} {units:?}"
        );
    }
    for path in [
        "/etc/virtax/control.toml",
        "/etc/virtax/console.env",
        "/etc/virtax/worker.toml",
        "/etc/virtax/storage.toml",
    ] {
        assert!(
            first_files.iter().any(|file| file == path),
            "{path} on the first host: {first_files:?}"
        );
    }
    for unit in [
        "virtax-control.service",
        "virtax-console.service",
        "virtax-worker.service",
        "virtax-storage.service",
    ] {
        assert!(
            first_units.iter().any(|it| it == unit),
            "{unit} on the first host: {first_units:?}"
        );
    }
    assert!(second_files.contains(&"/etc/virtax/worker.toml".to_owned()));
    assert!(
        !second_files
            .iter()
            .chain(&second_units)
            .any(|it| it.contains("control") || it.contains("console")),
        "the second host is a worker alone: {second_files:?} {second_units:?}"
    );
    let worker_files: Vec<&String> = first_files
        .iter()
        .filter(|file| second_files.contains(file))
        .collect();
    assert_eq!(
        worker_files.len(),
        second_files.len(),
        "each worker has the same files at the same paths on its own host"
    );

    let manifest: ReleaseManifest = serde_json::from_str(&format!(
        r#"{{"version":"{VERSION}","guest_library":"g","glibc":"2.34","architectures":{{"x86-64":{{"glibc":"2.34"}},"arm64":{{"glibc":"2.34"}}}}}}"#
    ))
    .expect("a manifest");
    let dir = TempDir::new().expect("a directory");
    executable(&dir.path().join("uname"), "#!/bin/sh\necho aarch64\n");
    executable(
        &dir.path().join("getconf"),
        "#!/bin/sh\necho 'glibc 2.43'\n",
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nexport PATH={}:$PATH\n{}",
            dir.path().display(),
            host_check(&manifest.version, &manifest.carried())
        ))
        .output()
        .expect("sh runs");
    assert!(
        output.status.success(),
        "an arm64 host with Ubuntu 26.04's glibc is taken: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
