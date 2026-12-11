//! The installer keeps what it writes whole: its state is made once and
//! refused when it is not whole, a host's files are written aside and synced
//! before they are put in place, and the record of what is installed carries
//! what each installed file must be. No test prints a key.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use rcgen::KeyPair;
use tempfile::TempDir;

use crate::failure::{Failure, Lack};
use crate::state::{ClusterState, Disk, Steps};
use crate::up::{Identity, certificate_body, identity_script, judge};

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");

fn install_node_function(name: &str) -> &'static str {
    let start = INSTALL_NODE
        .find(&format!("\n{name}() {{"))
        .unwrap_or_else(|| panic!("install-node.sh has {name}"))
        + 1;
    let end = start
        + INSTALL_NODE[start..]
            .find("\n}\n")
            .unwrap_or_else(|| panic!("{name} ends"))
        + 3;
    &INSTALL_NODE[start..end]
}

/// Every file under `dir`: its bytes, mode and time of change, compared
/// without ever being printed.
fn files(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u32, i64, i64)> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("the state reads") {
        let entry = entry.expect("an entry");
        let meta = entry.metadata().expect("its metadata");
        found.insert(
            entry.path(),
            (
                std::fs::read(entry.path()).unwrap_or_default(),
                meta.mode(),
                meta.mtime(),
                meta.mtime_nsec(),
            ),
        );
    }
    found
}

fn whole_state() -> (TempDir, PathBuf) {
    let parent = TempDir::new().expect("a directory");
    let dir = parent.path().join("state");
    ClusterState::load_or_init(&dir, true).expect("a state is made");
    (parent, dir)
}

fn refusal(dir: &Path, need_default_ca: bool) -> Vec<Lack> {
    match ClusterState::load_or_init(dir, need_default_ca) {
        Ok(_) => panic!("a state that is not whole is taken"),
        Err(error) => match error.downcast::<Failure>() {
            Ok(Failure::StateNotWhole { state, lacks }) => {
                assert_eq!(state, dir);
                lacks
            }
            Ok(other) => panic!("refused otherwise: {}", other.reason()),
            Err(error) => panic!("failed otherwise: {error:#}"),
        },
    }
}

#[test]
fn an_empty_sealing_key_is_refused_and_no_file_of_the_state_is_touched() {
    let (_parent, dir) = whole_state();
    std::fs::write(dir.join("kek"), b"").expect("the sealing key is emptied");
    let before = files(&dir);
    assert_eq!(refusal(&dir, true), vec![Lack::SealingKey]);
    assert!(
        files(&dir) == before,
        "no file of the state is written, made or removed"
    );
    let failure = Failure::StateNotWhole {
        state: dir.clone(),
        lacks: vec![Lack::SealingKey],
    };
    assert_eq!(
        failure.problem(false),
        format!(
            "error: the installer's state lacks something it made for this cluster\n  state: {}\n  lacks: sealing-key\n",
            dir.display()
        )
    );
    assert_eq!(failure.exit(), 3);
}

#[test]
fn a_sealing_key_that_is_not_64_hex_characters_is_refused() {
    let (_parent, dir) = whole_state();
    std::fs::write(dir.join("kek"), b"not a key\n").expect("the sealing key is spoiled");
    assert_eq!(refusal(&dir, true), vec![Lack::SealingKey]);
}

#[test]
fn a_missing_node_key_is_refused() {
    let (_parent, dir) = whole_state();
    std::fs::remove_file(dir.join("node-key")).expect("the node key goes");
    let before = files(&dir);
    assert_eq!(refusal(&dir, true), vec![Lack::NodeKey]);
    assert!(files(&dir) == before, "nothing is made anew");
    assert!(!dir.join("node-key").exists());
}

#[test]
fn one_of_the_authority_s_pair_alone_is_refused_when_the_cluster_needs_it() {
    let (_parent, dir) = whole_state();
    std::fs::remove_file(dir.join("ca-key.pem")).expect("the authority's key goes");
    let before = files(&dir);
    assert_eq!(refusal(&dir, true), vec![Lack::Authority]);
    assert!(files(&dir) == before, "no new authority is made");
    assert!(
        ClusterState::load_or_init(&dir, false).is_ok(),
        "a cluster with issuers of its own does not need it"
    );
}

#[test]
fn a_certificate_and_a_key_that_do_not_belong_together_are_refused() {
    let (_parent, dir) = whole_state();
    let other = KeyPair::generate().expect("another key");
    std::fs::write(dir.join("ca-key.pem"), other.serialize_pem()).expect("another key is put");
    assert_eq!(refusal(&dir, true), vec![Lack::Authority]);
}

#[test]
fn everything_a_state_lacks_is_named_at_once() {
    let (_parent, dir) = whole_state();
    std::fs::write(dir.join("kek"), b"").expect("emptied");
    std::fs::remove_file(dir.join("node-key")).expect("gone");
    std::fs::remove_file(dir.join("ca.pem")).expect("gone");
    assert_eq!(
        refusal(&dir, true),
        vec![Lack::SealingKey, Lack::NodeKey, Lack::Authority]
    );
}

#[test]
fn the_authority_is_made_only_when_neither_of_its_files_is_there_and_the_cluster_first_needs_it() {
    let parent = TempDir::new().expect("a directory");
    let dir = parent.path().join("state");
    let first = ClusterState::load_or_init(&dir, false).expect("a state without an authority");
    assert!(!dir.join("ca.pem").exists() && !dir.join("ca-key.pem").exists());
    let second = ClusterState::load_or_init(&dir, true).expect("the authority is made");
    assert!(second.ca_cert_pem.is_some() && second.ca_key_pem.is_some());
    assert!(first.kek == second.kek && first.node_key == second.node_key);
    for name in ["ca.pem", "ca-key.pem"] {
        let mode = std::fs::metadata(dir.join(name))
            .expect("made")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
    let third = ClusterState::load_or_init(&dir, true).expect("the same state");
    assert!(
        third.ca_cert_pem == second.ca_cert_pem,
        "the authority is made once"
    );
}

#[test]
fn a_state_made_by_the_build_before_reads_as_whole() {
    let parent = TempDir::new().expect("a directory");
    let dir = parent.path().join("state");
    std::fs::create_dir(&dir).expect("a state directory");
    let pair = KeyPair::generate().expect("a key");
    let mut params = rcgen::CertificateParams::default();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let certificate = params.self_signed(&pair).expect("a certificate");
    std::fs::write(dir.join("kek"), format!("{}\n", "a1".repeat(32))).expect("written");
    std::fs::write(dir.join("node-key"), format!("{}\n", "b2".repeat(32))).expect("written");
    std::fs::write(dir.join("ca.pem"), certificate.pem()).expect("written");
    std::fs::write(dir.join("ca-key.pem"), pair.serialize_pem()).expect("written");
    std::fs::write(dir.join("api-key"), "vx_key\n").expect("written");
    let state = ClusterState::load_or_init(&dir, true).expect("whole");
    assert!(state.kek == "a1".repeat(32) && state.node_key == "b2".repeat(32));
    assert!(state.ca_cert_pem.as_deref() == Some(certificate.pem().as_str()));
    assert!(state.api_key.as_deref() == Some("vx_key"));
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    CreateDir(PathBuf),
    CreateFile(PathBuf),
    SyncDir(PathBuf),
    Rename(PathBuf, PathBuf),
}

/// The disk's steps, recorded, and refused from the `cut`-th on, as a run
/// cut there would leave them.
struct Recorded {
    steps: Mutex<Vec<Step>>,
    cut: Option<usize>,
}

impl Recorded {
    fn new(cut: Option<usize>) -> Self {
        Self {
            steps: Mutex::new(Vec::new()),
            cut,
        }
    }

    fn take(&self, step: Step) -> io::Result<()> {
        let mut steps = self.steps.lock().unwrap();
        if self.cut.is_some_and(|cut| steps.len() >= cut) {
            return Err(io::Error::other("the run is cut here"));
        }
        steps.push(step);
        Ok(())
    }
}

impl Steps for Recorded {
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.take(Step::CreateDir(path.to_owned()))?;
        Disk.create_dir(path)
    }

    fn create_file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.take(Step::CreateFile(path.to_owned()))?;
        Disk.create_file(path, bytes)
    }

    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        self.take(Step::SyncDir(path.to_owned()))?;
        Disk.sync_dir(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.take(Step::Rename(from.to_owned(), to.to_owned()))?;
        Disk.rename(from, to)
    }
}

#[test]
fn an_empty_state_directory_is_made_whole_aside_and_put_in_place_as_one() {
    let parent = TempDir::new().expect("a directory");
    let dir = parent.path().join("state");
    std::fs::create_dir(&dir).expect("an empty state directory");
    let recorded = Recorded::new(None);
    let state = ClusterState::load_or_make(&dir, true, &recorded).expect("made");
    let steps = recorded.steps.lock().unwrap().clone();
    let Step::CreateDir(making) = &steps[0] else {
        panic!("the state is made aside first: {steps:?}");
    };
    assert_eq!(making.parent(), Some(parent.path()));
    assert_eq!(
        steps[1..],
        [
            Step::CreateFile(making.join("kek")),
            Step::CreateFile(making.join("node-key")),
            Step::CreateFile(making.join("ca-key.pem")),
            Step::CreateFile(making.join("ca.pem")),
            Step::SyncDir(making.clone()),
            Step::Rename(making.clone(), dir.clone()),
            Step::SyncDir(parent.path().to_owned()),
        ]
    );
    let mode = |path: &Path| std::fs::metadata(path).expect("there").permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    for name in ["kek", "node-key", "ca.pem", "ca-key.pem"] {
        assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
    }
    let again = ClusterState::load_or_init(&dir, true).expect("whole");
    assert!(again.kek == state.kek && again.node_key == state.node_key);
}

#[test]
fn a_run_cut_after_any_step_of_the_making_leaves_nothing_that_reads_as_a_state() {
    let total = {
        let parent = TempDir::new().expect("a directory");
        let recorded = Recorded::new(None);
        ClusterState::load_or_make(&parent.path().join("state"), true, &recorded).expect("made");
        recorded.steps.lock().unwrap().len()
    };
    for cut in 0..total {
        let parent = TempDir::new().expect("a directory");
        let dir = parent.path().join("state");
        let cut_short = ClusterState::load_or_make(&dir, true, &Recorded::new(Some(cut)));
        assert!(cut_short.is_err(), "the run is cut after {cut} steps");
        let empty = std::fs::read_dir(&dir).map(|mut entries| entries.next().is_none());
        match empty {
            Err(_) | Ok(true) => {}
            Ok(false) => assert!(
                ClusterState::load_or_init(&dir, true).is_ok(),
                "a state left by a run cut after {cut} steps is whole"
            ),
        }
        let state = ClusterState::load_or_init(&dir, true);
        assert!(
            state.is_ok(),
            "the next run after a cut at {cut} has a whole state"
        );
        let left: Vec<_> = std::fs::read_dir(parent.path())
            .expect("the parent reads")
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().contains(".making-"))
            .collect();
        assert!(left.is_empty(), "nothing of a cut making is left: {left:?}");
    }
}

/// Stand-in programs that write down how they were called and then do what
/// the real one does.
fn logging(bin: &Path, log: &Path, names: &[&str]) {
    for name in names {
        let real = Command::new("sh")
            .arg("-c")
            .arg(format!("command -v {name}"))
            .output()
            .expect("sh runs");
        let real = String::from_utf8_lossy(&real.stdout).trim().to_owned();
        assert!(!real.is_empty(), "{name} is on this machine");
        crate::stubs::executable(
            &bin.join(name),
            &format!(
                "#!/bin/sh\necho \"{name} $*\" >> {}\nexec {real} \"$@\"\n",
                log.display()
            ),
        );
    }
}

fn path_with(bin: &Path) -> String {
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[test]
fn the_node_writer_syncs_the_file_before_it_is_put_in_place_and_the_directory_after() {
    let dir = TempDir::new().expect("a directory");
    let (bin, log) = (dir.path().join("bin"), dir.path().join("log"));
    std::fs::create_dir(&bin).expect("a bin");
    logging(&bin, &log, &["sync", "mv"]);
    let dest = dir.path().join("etc").join("worker.toml");
    let command = crate::ssh::write_root_file_command(&dest.display().to_string(), "0600");
    let command = command.strip_prefix("sudo ").expect("run as root");
    let run = |text: &[u8]| {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("PATH", path_with(&bin))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh runs");
        use std::io::Write as _;
        child.stdin.take().unwrap().write_all(text).unwrap();
        let output = child.wait_with_output().expect("it ends");
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    assert_eq!(run(b"a = 1\n"), "changed");
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .expect("logged")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(calls.len(), 3, "{calls:?}");
    let aside = calls[0]
        .strip_prefix("sync ")
        .expect("the file aside is synced first");
    assert!(aside.starts_with(&format!("{}.", dest.display())));
    assert_eq!(calls[1], format!("mv -f {aside} {}", dest.display()));
    assert_eq!(
        calls[2],
        format!("sync {}", dest.parent().unwrap().display())
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"a = 1\n");
    assert_eq!(
        std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::remove_file(&log).unwrap();
    assert_eq!(run(b"a = 1\n"), "unchanged");
    assert!(!log.exists(), "a file that is already so is left alone");
}

#[test]
fn the_script_syncs_each_file_before_it_is_put_in_place_and_its_directory_after() {
    let dir = TempDir::new().expect("a directory");
    let (bin, log) = (dir.path().join("bin"), dir.path().join("log"));
    std::fs::create_dir(&bin).expect("a bin");
    logging(&bin, &log, &["install", "sync", "mv"]);
    let src = dir.path().join("virtax-worker");
    std::fs::write(&src, b"program").unwrap();
    let dest = dir.path().join("usr").join("virtax-worker");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let output = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\n{}\nput_whole \"$1\" \"$2\" 0755\n",
            install_node_function("put_whole")
        ))
        .arg("bash")
        .arg(&src)
        .arg(&dest)
        .env("PATH", path_with(&bin))
        .output()
        .expect("bash runs");
    assert!(output.status.success());
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .expect("logged")
        .lines()
        .map(str::to_owned)
        .collect();
    let (src, dest) = (src.display(), dest.display());
    assert_eq!(
        calls,
        [
            format!("install -m 0755 {src} {dest}.new"),
            format!("sync {dest}.new"),
            format!("mv -f {dest}.new {dest}"),
            format!(
                "sync {}",
                Path::new(&dest.to_string()).parent().unwrap().display()
            ),
        ]
    );
}

#[test]
fn the_record_of_what_is_installed_is_written_last_after_every_file_it_names() {
    for bundle in ["install_server_bundle", "install_guest_bundle"] {
        let body = install_node_function(bundle);
        let record = body
            .find("write_record ")
            .expect("the bundle writes its record");
        for step in [
            "install_binary ",
            "install_unit ",
            "install_host_module ",
            "note_installed ",
            "mv \"$staging\"",
        ] {
            if let Some(last) = body.rfind(step) {
                assert!(
                    last < record,
                    "{bundle}: the record is written after {step}"
                );
            }
        }
        assert!(
            !body.contains("printf '%s\\n' \"$version\" >\"$stamp\""),
            "{bundle}: the record is not written in place"
        );
    }
}

/// A record naming `named`, each with the sum the release's file had, and
/// one of them emptied since.
fn record_beside(dir: &Path, emptied: bool) -> (PathBuf, PathBuf) {
    let program = dir.join("virtax-ingress");
    std::fs::write(&program, b"the release's program").unwrap();
    let lines = dir.join("lines");
    std::fs::write(&lines, b"").unwrap();
    let noted = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\n{}\nnote_installed \"$1\" \"$2\" \"$2\"\n",
            install_node_function("note_installed")
        ))
        .arg("bash")
        .arg(&lines)
        .arg(&program)
        .output()
        .expect("bash runs");
    assert!(noted.status.success());
    let record = dir.join("installed-server-version-ingress");
    let written = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\n{}\nwrite_record \"$1\" r2 \"$2\"\n",
            install_node_function("write_record")
        ))
        .arg("bash")
        .arg(&record)
        .arg(&lines)
        .output()
        .expect("bash runs");
    assert!(written.status.success());
    if emptied {
        std::fs::write(&program, b"").unwrap();
    }
    (record, program)
}

fn record_holds(record: &Path) -> bool {
    Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\n{}\nrecord_holds \"$1\" r2\n",
            install_node_function("record_holds")
        ))
        .arg("bash")
        .arg(record)
        .status()
        .expect("bash runs")
        .success()
}

fn probed(record: &Path) -> String {
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "{}\ncheck_record \"$1\" r2 'server release'\n",
            crate::up::probe_helpers()
        ))
        .arg("sh")
        .arg(record)
        .output()
        .expect("sh runs");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_host_whose_program_is_empty_beside_a_good_record_is_installed_again() {
    let dir = TempDir::new().expect("a directory");
    let (record, program) = record_beside(dir.path(), false);
    assert!(
        record_holds(&record),
        "a record whose files are the release's holds"
    );
    assert_eq!(probed(&record), "");
    std::fs::write(&program, b"").unwrap();
    assert!(
        !record_holds(&record),
        "an emptied program is installed again"
    );
    assert_eq!(
        probed(&record),
        format!(
            "drain:an installed file that is not the release's own: {}",
            program.display()
        )
    );
}

#[test]
fn a_record_of_the_build_before_names_no_file_and_is_installed_once_more() {
    let dir = TempDir::new().expect("a directory");
    let record = dir.path().join("installed-server-version-worker");
    std::fs::write(&record, b"r2\n").unwrap();
    assert!(!record_holds(&record));
    assert_eq!(
        probed(&record),
        "drain:an installed file that is not the release's own: none is recorded"
    );
    let (whole, _) = record_beside(dir.path(), false);
    assert_eq!(probed(&whole), "", "once installed again it has its sums");
}

#[test]
fn a_record_is_written_only_once_every_file_it_names_is_the_release_s_own() {
    let dir = TempDir::new().expect("a directory");
    let (record, program) = record_beside(dir.path(), false);
    std::fs::remove_file(&record).unwrap();
    std::fs::write(&program, b"something else").unwrap();
    let output = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\n{}\nwrite_record \"$1\" r2 \"$2\"\n",
            install_node_function("write_record")
        ))
        .arg("bash")
        .arg(&record)
        .arg(dir.path().join("lines"))
        .output()
        .expect("bash runs");
    assert!(!output.status.success());
    assert!(
        !record.exists(),
        "no record is written for files that are not the release's"
    );
}

fn state_with(kek: &str, node_key: &str) -> ClusterState {
    let parent = TempDir::new().expect("a directory");
    let dir = parent.path().join("state");
    std::fs::create_dir(&dir).unwrap();
    let pair = KeyPair::generate().expect("a key");
    let mut params = rcgen::CertificateParams::default();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let certificate = params.self_signed(&pair).expect("a certificate");
    std::fs::write(dir.join("kek"), kek).unwrap();
    std::fs::write(dir.join("node-key"), node_key).unwrap();
    std::fs::write(dir.join("ca.pem"), certificate.pem()).unwrap();
    std::fs::write(dir.join("ca-key.pem"), pair.serialize_pem()).unwrap();
    ClusterState::load_or_init(&dir, true).expect("whole")
}

fn configuration(state: &ClusterState) -> String {
    let certificate = state.ca_cert_pem.clone().unwrap();
    format!(
        "[common]\nkek = \"{}\"\nnode_key = \"{}\"\n\n[[common.controls]]\nname = \"ctl-0\"\n\n[[common.issuers]]\ncertificate = \"\"\"\n{certificate}\"\"\"\nkey = \"x\"\nkind = \"ca\"\n\n[own]\nname = \"w\"\n",
        state.kek, state.node_key
    )
}

fn said(config: &Path, salt: &str) -> String {
    let output = Command::new("sh")
        .arg("-c")
        .arg(identity_script(&config.display().to_string(), salt, true))
        .output()
        .expect("sh runs");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn bare(value: &str) -> String {
    crate::up::sha256_hex(value)
}

#[test]
fn a_host_tells_whether_it_runs_with_the_state_s_keys_without_telling_a_key() {
    let ours = state_with(&"c3".repeat(32), &"d4".repeat(32));
    let theirs = state_with(&"e5".repeat(32), &"f6".repeat(32));
    let dir = TempDir::new().expect("a directory");
    let config = dir.path().join("worker.toml");
    let salt = "5a".repeat(32);

    assert_eq!(
        judge(&said(&config, &salt), &salt, &ours, true),
        Identity::Fresh
    );

    std::fs::write(&config, configuration(&ours)).unwrap();
    let told = said(&config, &salt);
    assert_eq!(judge(&told, &salt, &ours, true), Identity::Same);
    assert_eq!(judge(&told, &salt, &theirs, true), Identity::Other);
    let script = identity_script(&config.display().to_string(), &salt, true);
    for state in [&ours, &theirs] {
        let body = certificate_body(state.ca_cert_pem.as_deref().unwrap());
        for secret in [state.kek.as_str(), state.node_key.as_str(), body.as_str()] {
            for text in [&told, &script] {
                assert!(!text.contains(secret), "no key is told or sent");
                assert!(!text.contains(&bare(secret)), "nor a bare digest of one");
            }
        }
    }

    let other_authority = state_with(&ours.kek, &ours.node_key);
    assert_eq!(
        judge(&told, &salt, &other_authority, true),
        Identity::Other,
        "another authority is another cluster"
    );
    assert_eq!(
        judge(&told, &salt, &other_authority, false),
        Identity::Same,
        "the authority is asked only where the cluster has its own"
    );
}

#[test]
fn not_this_cluster_names_every_such_node_as_a_conflict() {
    let refused =
        crate::up::not_this_cluster(vec!["worker-2".into(), "ctl-0".into()]).expect_err("refused");
    let failure = refused
        .downcast::<Failure>()
        .expect("named as the spec does");
    assert_eq!(
        failure.problem(false),
        "error: the state is not the one this cluster was made with\n  nodes: ctl-0, worker-2\n"
    );
    assert_eq!(failure.exit(), 4);
    assert!(crate::up::not_this_cluster(Vec::new()).is_ok());
}
