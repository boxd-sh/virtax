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

struct Run {
    dir: tempfile::TempDir,
    cluster: std::path::PathBuf,
    kek: String,
    node_key: String,
    certificate: String,
}

/// The file a run locks on Windows, which stays in the directory by design.
#[cfg(windows)]
const LOCK_FILE: &str = ".virtax-install.lock";

/// Holds the lock a run takes on `dir`, as a run that stopped part way would:
/// the directory itself on Unix, and on Windows, which locks no directory, the
/// file a run locks in it.
fn hold_the_lock_of(dir: &Path) -> std::fs::File {
    #[cfg(unix)]
    let held = std::fs::File::open(dir).expect("the directory opens");
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(7)
            .open(dir.join(LOCK_FILE))
            .expect("the lock opens")
    };
    held.lock().expect("a run that stopped holds the lock");
    held
}

const INSTALLER: &str = env!("CARGO_BIN_EXE_virtax-install");

fn cluster_file(dir: &Path) -> std::path::PathBuf {
    let cluster = dir.join("cluster.toml");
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
    cluster
}

fn dry_run(cluster: &Path, state: Option<&Path>) -> std::process::Output {
    let mut command = Command::new(INSTALLER);
    command.args(["up", "--dry-run"]);
    if let Some(state) = state {
        command.arg("--state").arg(state);
    }
    command
        .arg(cluster)
        .env("NO_COLOR", "1")
        .output()
        .expect("the installer runs")
}

/// A cluster file and the state a dry run made for it.
fn made() -> Run {
    let dir = tempfile::tempdir().expect("a directory");
    let cluster = cluster_file(dir.path());
    assert!(
        dry_run(&cluster, None).status.success(),
        "a dry run makes the state"
    );
    let state = dir.path().join(".virtax-state");
    let read = |name: &str| std::fs::read_to_string(state.join(name)).expect("the state reads");
    Run {
        kek: read("kek").trim().to_owned(),
        node_key: read("node-key").trim().to_owned(),
        certificate: read("ca.pem"),
        dir,
        cluster,
    }
}

impl Run {
    /// Hosts c1 and w1, each holding the files given, and a stand-in ssh that
    /// answers the sudo check and the look at the keys and refuses anything
    /// else, writing down that a host was to be changed.
    fn hosts(&self, held: &[(&str, &str, String)]) {
        let hosts = self.dir.path().join("hosts");
        for host in ["c1", "w1"] {
            std::fs::create_dir_all(hosts.join(host)).expect("the test is set up");
        }
        for (host, file, text) in held {
            std::fs::write(hosts.join(host).join(file), text).expect("the test is set up");
        }
        let bin = self.dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("the test is set up");
        executable(
            &bin.join("ssh"),
            &format!(
                r#"#!/bin/sh
for word; do target=$command; command=$word; done
input=$(cat)
printf '%s %s\n%s\n' "$target" "$command" "$input" >> {sent}
case "$input" in
*"passwordless sudo"*) exit 0 ;;
"set -eu"*) printf '%s\n' "$input" | sed "s#/etc/virtax/#{hosts}/$target/#" | sh; exit $? ;;
*) echo "$target $command" >> {changes}; exit 1 ;;
esac
"#,
                sent = self.sent().display(),
                hosts = hosts.display(),
                changes = self.changes().display(),
            ),
        );
    }

    fn sent(&self) -> std::path::PathBuf {
        self.dir.path().join("sent")
    }

    fn changes(&self) -> std::path::PathBuf {
        self.dir.path().join("changes")
    }

    fn up(&self) -> (Option<i32>, String, String) {
        let output = Command::new(INSTALLER)
            .arg("up")
            .arg(&self.cluster)
            .env("NO_COLOR", "1")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.dir.path().join("bin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .output()
            .expect("the installer runs");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn ours(&self) -> String {
        configuration(&self.kek, &self.node_key, &self.certificate)
    }
}

const THEIR_KEK: &str = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
const THEIR_NODE_KEY: &str = "f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6";

#[cfg_attr(
    windows,
    ignore = "up end to end and the computer's own refusal, but its stand-in hosts run the run's look at their keys through sh"
)]
#[test]
fn a_host_running_with_other_keys_refuses_the_whole_run_before_any_host_is_changed() {
    let run = made();
    run.hosts(&[
        ("c1", "control.toml", run.ours()),
        (
            "w1",
            "worker.toml",
            configuration(THEIR_KEK, THEIR_NODE_KEY, &run.certificate),
        ),
    ]);
    let (code, stdout, stderr) = run.up();
    assert_eq!(code, Some(4), "a conflict");
    assert!(
        stderr.ends_with(
            "error: the state is not the one this cluster was made with\n  nodes: worker-0\n"
        ),
        "the node running with other keys is named, and only it"
    );
    assert!(!run.changes().exists(), "no host is changed");
    let captured = [
        stdout,
        stderr,
        std::fs::read_to_string(run.sent()).expect("the hosts were looked at"),
    ]
    .join("\n");
    for secret in [
        run.kek.as_str(),
        run.node_key.as_str(),
        THEIR_KEK,
        THEIR_NODE_KEY,
        &body(&run.certificate),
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

#[cfg_attr(
    windows,
    ignore = "up end to end and the computer's own refusal, but its stand-in hosts run the run's look at their keys through sh"
)]
#[test]
fn another_cluster_s_configuration_under_another_node_s_file_refuses_the_run() {
    let run = made();
    run.hosts(&[
        ("c1", "control.toml", run.ours()),
        (
            "w1",
            "control.toml",
            configuration(THEIR_KEK, THEIR_NODE_KEY, &run.certificate),
        ),
    ]);
    let (code, _, stderr) = run.up();
    assert_eq!(code, Some(4), "a conflict");
    assert!(stderr.ends_with("  nodes: worker-0\n"), "{stderr}");
    assert!(!run.changes().exists(), "no host is changed");
}

#[cfg_attr(
    windows,
    ignore = "up end to end and the computer's own refusal, but its stand-in hosts run the run's look at their keys through sh"
)]
#[test]
fn a_host_with_the_state_s_keys_and_another_authority_refuses_the_run() {
    let run = made();
    let other = made();
    run.hosts(&[
        ("c1", "control.toml", run.ours()),
        (
            "w1",
            "worker.toml",
            configuration(&run.kek, &run.node_key, &other.certificate),
        ),
    ]);
    let (code, _, stderr) = run.up();
    assert_eq!(code, Some(4), "a conflict");
    assert!(stderr.ends_with("  nodes: worker-0\n"), "{stderr}");
    assert!(!run.changes().exists(), "no host is changed");
}

#[cfg_attr(
    windows,
    ignore = "up end to end and the computer's own refusal, but its stand-in hosts run the run's look at their keys through sh"
)]
#[test]
fn a_host_with_the_state_s_keys_and_no_certificate_is_this_cluster() {
    let run = made();
    let without_certificate = format!(
        "[common]\nkek = \"{}\"\nnode_key = \"{}\"\n\n[own]\nname = \"n\"\n",
        run.kek, run.node_key
    );
    run.hosts(&[
        ("c1", "control.toml", run.ours()),
        ("w1", "worker.toml", without_certificate),
    ]);
    let (code, _, stderr) = run.up();
    assert_ne!(code, Some(4), "{stderr}");
    assert!(!stderr.contains("not the one this cluster was made with"));
    assert!(
        run.changes().exists(),
        "the run goes past the look and on to change the hosts"
    );
}

/// The salt each host was asked with, in the order the looks were sent.
fn salts(sent: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut host = None;
    for line in sent.lines() {
        if let Some(target) = line.strip_suffix(" sudo -n sh -s") {
            host = Some(target.to_owned());
        } else if let Some(salt) = line.strip_prefix("salt=")
            && let Some(target) = host.take()
        {
            found.push((target, salt.trim_matches('\'').to_owned()));
        }
    }
    found
}

#[cfg_attr(
    windows,
    ignore = "up end to end and the computer's own refusal, but its stand-in hosts run the run's look at their keys through sh"
)]
#[test]
fn each_host_is_asked_with_a_salt_of_its_own_fresh_for_each_run() {
    let run = made();
    run.hosts(&[
        ("c1", "control.toml", run.ours()),
        ("w1", "worker.toml", run.ours()),
    ]);
    run.up();
    run.up();
    let asked = salts(&std::fs::read_to_string(run.sent()).expect("the hosts were looked at"));
    let mut hosts: Vec<&str> = asked.iter().map(|(host, _)| host.as_str()).collect();
    hosts.sort();
    assert_eq!(hosts, ["c1", "c1", "w1", "w1"], "two looks at each host");
    let distinct: std::collections::BTreeSet<&str> =
        asked.iter().map(|(_, salt)| salt.as_str()).collect();
    assert_eq!(distinct.len(), 4, "no salt is used twice");
    for (_, salt) in &asked {
        assert!(salt.len() == 64 && salt.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}

#[test]
fn a_state_cut_between_the_authority_s_two_puts_is_finished_by_the_next_run() {
    let run = made();
    let state = run.dir.path().join(".virtax-state");
    std::fs::rename(
        state.join("ca.pem"),
        state.join(".ca.pem.new-0123456789abcdef"),
    )
    .expect("the run is cut as it was between the two puts");
    let output = dry_run(&run.cluster, None);
    assert!(
        output.status.success(),
        "the next run goes on: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(state.join("ca.pem")).expect("put in place"),
        run.certificate
    );
    assert!(!state.join(".ca.pem.new-0123456789abcdef").exists());
}

#[test]
fn a_state_given_as_a_link_is_made_where_the_link_leads_and_nothing_is_left_beside() {
    for dangling in [false, true] {
        let dir = tempfile::tempdir().expect("a directory");
        let cluster = cluster_file(dir.path());
        let target = dir.path().join("kept");
        if !dangling {
            std::fs::create_dir(&target).expect("the test is set up");
        }
        let link = dir.path().join("state");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).expect("the test is set up");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&target, &link).expect("the test is set up");
        let output = dry_run(&cluster, Some(&link));
        assert!(
            output.status.success(),
            "made where the link leads: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut beside: Vec<String> = std::fs::read_dir(dir.path())
            .expect("the test is set up")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        beside.sort();
        #[cfg(windows)]
        beside.retain(|name| name != LOCK_FILE);
        assert_eq!(beside, ["cluster.toml", "kept", "state"]);
        for name in ["kek", "node-key", "ca.pem", "ca-key.pem"] {
            assert!(target.join(name).exists(), "{name}");
        }
    }
}

#[test]
fn a_run_says_it_waits_for_another_that_holds_the_state_and_goes_on_once_it_lets_go() {
    use std::io::BufRead;
    let dir = tempfile::tempdir().expect("a directory");
    let cluster = cluster_file(dir.path());
    let held = hold_the_lock_of(dir.path());
    let mut run = Command::new(INSTALLER)
        .args(["up", "--dry-run"])
        .arg(&cluster)
        .env("NO_COLOR", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the installer runs");
    let stderr = run.stderr.take().expect("its standard error");
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let _ = said.send(line);
        }
    });
    let line = heard
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the run says it waits");
    assert_eq!(
        line,
        format!(
            "virtax-install: waiting for another run of the installer to let go of {}",
            dir.path().display()
        )
    );
    assert!(
        run.try_wait().expect("it is there").is_none(),
        "it waits while the lock is held"
    );
    assert!(
        !dir.path().join(".virtax-state").exists(),
        "and makes nothing"
    );
    drop(held);
    assert!(
        run.wait().expect("it ends").success(),
        "it goes on once the lock is let go"
    );
    assert!(dir.path().join(".virtax-state").join("kek").exists());
}
