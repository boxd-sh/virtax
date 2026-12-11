//! A run whose state is not the one a host of the cluster file already runs
//! with changes no host: every such node is named, and neither a key nor a
//! bare digest of one appears in anything the run prints or sends.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};

fn bare(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn body(pem: &str) -> String {
    pem.lines()
        .skip_while(|line| !line.contains("BEGIN CERTIFICATE"))
        .skip(1)
        .take_while(|line| !line.contains("END CERTIFICATE"))
        .collect()
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).expect("the stand-in is written");
    let status = Command::new("chmod")
        .arg("755")
        .arg(path)
        .status()
        .expect("chmod runs");
    assert!(status.success());
}

/// A release server that answers every request with release r9's manifest.
fn release() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let at = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let manifest = r#"{"version":"r9","kernel_releases":["6.17.0-1-generic"],"guest_library":"lib","knows":[]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{manifest}",
                manifest.len()
            );
        }
    });
    format!("http://{at}")
}

fn configuration(kek: &str, node_key: &str, certificate: &str) -> String {
    format!(
        "[common]\nkek = \"{kek}\"\nnode_key = \"{node_key}\"\n\n[[common.issuers]]\ncertificate = \"\"\"\n{certificate}\"\"\"\nkind = \"ca\"\nname = \"default\"\n\n[own]\nname = \"n\"\n"
    )
}

#[test]
fn a_host_running_with_other_keys_refuses_the_whole_run_before_any_host_is_changed() {
    let dir = tempfile::tempdir().expect("a directory");
    let cluster = dir.path().join("cluster.toml");
    std::fs::write(
        &cluster,
        format!(
            r#"
[release]
url = "{}"
version = "r9"

[[control]]
name = "ctl-0"
ssh = "c1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "w1"
at = "10.0.0.2"
outside = "eth0"
stretches = ["storage-1:0..512GiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "00000000-0000-4000-8000-000000000001"

[worker.storage.pools.storage-1]
nguid = "00000000-0000-4000-8000-0000000000aa"
"#,
            release()
        ),
    )
    .expect("a cluster file");
    let installer = env!("CARGO_BIN_EXE_virtax-install");
    let made = Command::new(installer)
        .args(["up", "--dry-run"])
        .arg(&cluster)
        .env("NO_COLOR", "1")
        .output()
        .expect("the installer runs");
    assert!(made.status.success(), "a dry run makes the state");
    let state = dir.path().join(".virtax-state");
    let read = |name: &str| std::fs::read_to_string(state.join(name)).expect("the state reads");
    let (kek, node_key, certificate) = (
        read("kek").trim().to_owned(),
        read("node-key").trim().to_owned(),
        read("ca.pem"),
    );
    let (their_kek, their_node_key) = ("e5".repeat(32), "f6".repeat(32));

    let hosts = dir.path().join("hosts");
    for (host, file, text) in [
        (
            "c1",
            "control.toml",
            configuration(&kek, &node_key, &certificate),
        ),
        (
            "w1",
            "worker.toml",
            configuration(&their_kek, &their_node_key, &certificate),
        ),
    ] {
        std::fs::create_dir_all(hosts.join(host)).unwrap();
        std::fs::write(hosts.join(host).join(file), text).unwrap();
    }
    let (bin, sent, changes) = (
        dir.path().join("bin"),
        dir.path().join("sent"),
        dir.path().join("changes"),
    );
    std::fs::create_dir(&bin).unwrap();
    executable(
        &bin.join("ssh"),
        &format!(
            r#"#!/bin/sh
for word; do target=$command; command=$word; done
input=$(cat)
printf '%s %s\n%s\n' "$target" "$command" "$input" >> {sent}
case "$input" in
*"passwordless sudo"*) exit 0 ;;
"set -eu
f="*) printf '%s\n' "$input" | sed "s#/etc/virtax/#{hosts}/$target/#" | sh; exit $? ;;
*) echo "$target $command" >> {changes}; exit 1 ;;
esac
"#,
            sent = sent.display(),
            hosts = hosts.display(),
            changes = changes.display(),
        ),
    );

    let output = Command::new(installer)
        .arg("up")
        .arg(&cluster)
        .env("NO_COLOR", "1")
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("the installer runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(4), "a conflict");
    assert!(
        stderr.ends_with(
            "error: the state is not the one this cluster was made with\n  nodes: worker-0\n"
        ),
        "the node running with other keys is named, and only it"
    );
    assert!(!changes.exists(), "no host is changed");
    let captured = [
        String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr,
        std::fs::read_to_string(&sent).expect("the hosts were looked at"),
    ]
    .join("\n");
    for secret in [
        kek.as_str(),
        node_key.as_str(),
        their_kek.as_str(),
        their_node_key.as_str(),
        &body(&certificate),
    ] {
        assert!(
            !captured.contains(secret),
            "no key appears in what the run prints or sends"
        );
        assert!(
            !captured.contains(&bare(secret)),
            "nor a bare digest of one"
        );
    }
}
