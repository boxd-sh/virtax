use std::os::unix::ffi::OsStrExt;
use std::sync::Mutex;

use super::*;

const SERVE: &str = r#"#!/bin/sh
env > "$OUT/env.$$"
pwd > "$OUT/pwd.$$"
cat /proc/self/oom_score_adj > "$OUT/oom.$$"
id -u > "$OUT/uid.$$"
id -G > "$OUT/groups.$$"
printf '%s\n' "$@" > "$OUT/.args.$$"
mv "$OUT/.args.$$" "$OUT/args.$$"
if [ -n "$END" ]; then exit 3; fi
if [ -n "$STUBBORN" ]; then trap '' TERM; fi
exec sleep 600
"#;

/// What is done with where an image's files go, just before they go there.
type Before = Arc<Mutex<Option<Box<dyn Fn(&Path) + Send>>>>;

/// A registry whose tag can move and whose pulls can fail, counting them.
#[derive(Clone)]
struct Fake {
    digest: Arc<Mutex<String>>,
    pull_fails: Arc<std::sync::atomic::AtomicBool>,
    /// The registry does not answer at all, not even what a tag names.
    down: Arc<std::sync::atomic::AtomicBool>,
    pulls: Arc<std::sync::atomic::AtomicUsize>,
    /// Run with where the files go, just before they are unpacked there.
    before: Before,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            digest: Arc::new(Mutex::new("sha256:abc1".to_owned())),
            pull_fails: Arc::default(),
            down: Arc::default(),
            pulls: Arc::default(),
            before: Arc::default(),
        }
    }
}

impl Fetch for Fake {
    fn resolve(&self, _: &str) -> anyhow::Result<String> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            bail!("the registry does not answer");
        }
        Ok(self.digest.lock().unwrap().clone())
    }

    fn unpack(&self, _: &str, _: &str, into: &Path) -> anyhow::Result<Says> {
        if self.pull_fails.load(std::sync::atomic::Ordering::SeqCst) {
            bail!("the registry is down");
        }
        self.pulls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(before) = self.before.lock().unwrap().as_ref() {
            before(into);
        }
        fs::create_dir_all(into.join("bin"))?;
        fs::write(into.join("bin/serve"), SERVE)?;
        fs::set_permissions(into.join("bin/serve"), fs::Permissions::from_mode(0o755))?;
        Ok(Says {
            command: vec!["/bin/serve".to_owned()],
            args: vec!["--from-the-image".to_owned()],
        })
    }
}

type Secrets = Arc<Mutex<BTreeMap<(String, String), Vec<u8>>>>;

struct Trial {
    place: tempfile::TempDir,
    out: PathBuf,
    secrets: Secrets,
    fake: Fake,
}

impl Trial {
    fn new() -> Self {
        let place = tempfile::tempdir().unwrap();
        let out = place.path().join("out");
        fs::create_dir_all(&out).unwrap();
        Self {
            place,
            out,
            secrets: Secrets::default(),
            fake: Fake::default(),
        }
    }

    fn hosts(&self) -> Arc<Hosts> {
        self.hosts_as(Arc::new(Unchanged))
    }

    fn hosts_as(&self, users: Arc<dyn Users>) -> Arc<Hosts> {
        let secrets = Arc::clone(&self.secrets);
        Arc::new(Hosts {
            node: "worker-7".to_owned(),
            root: self.place.path().join("host"),
            pids: self.place.path().join("pids"),
            fetch: Arc::new(self.fake.clone()),
            users,
            secret: Arc::new(move |store, name| {
                secrets
                    .lock()
                    .unwrap()
                    .get(&(store.to_owned(), name.to_owned()))
                    .cloned()
            }),
            answering: None,
        })
    }

    fn service(&self, more: &str) -> HostService {
        self.service_at("127.0.0.1", more)
    }

    fn service_at(&self, at: &str, more: &str) -> HostService {
        toml::from_str(&format!(
            r#"
            name = "echo"
            at = "{at}"
            image = "registry.test/echo:1"
            args = ["--own"]
            config = {{ greeting = "hi" }}
            variables = {{ OUT = "{}", TOKEN = {{ store = "st", name = "tok" }} {more} }}
            "#,
            self.out.display()
        ))
        .unwrap()
    }

    fn started(&self, what: &str) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(&self.out)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&format!("{what}.")))
            .collect();
        found.sort();
        found
            .iter()
            .map(|name| fs::read_to_string(self.out.join(name)).unwrap())
            .collect()
    }

    async fn until_started(&self, times: usize) -> Vec<String> {
        for _ in 0..1000 {
            let started = self.started("args");
            if started.len() >= times {
                return started;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the host service is never started {times} times");
    }

    fn pid(&self) -> Option<u32> {
        found(&self.place.path().join("pids/echo")).map(|(pid, _)| pid)
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap()),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

/// A host service, the user's program, is ended by the kernel as any program
/// of the host is, never kept from it as the worker that starts it is: this
/// test's own process is raised first, so that the service's 0 is the
/// worker's doing and not what it inherited.
#[tokio::test]
async fn a_host_service_is_ended_as_any_program_of_the_host() {
    std::fs::write("/proc/self/oom_score_adj", "100").expect("a process may raise its own");
    let trial = Trial::new();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s3cret".to_vec());
    let stop = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &stop);
    trial.until_started(1).await;
    assert_eq!(trial.started("oom")[0].trim(), "0");
}

#[tokio::test]
async fn a_host_service_starts_with_its_arguments_then_the_workers_and_its_variables() {
    let trial = Trial::new();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s3cret".to_vec());
    let stop = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &stop);
    let started = trial.until_started(1).await;
    let directory = trial.place.path().join("host/echo");
    assert_eq!(
        started[0].lines().collect::<Vec<_>>(),
        [
            "--own".to_owned(),
            "--listen=127.0.0.1".to_owned(),
            format!("--config={}", directory.join("config.json").display()),
            format!(
                "--worker={}",
                directory.join("hosted/worker.sock").display()
            ),
        ]
    );
    let env = &trial.started("env")[0];
    assert!(env.lines().any(|line| line == "TOKEN=s3cret"), "{env}");
    assert!(
        env.lines().any(|line| line == "VIRTAX_NODE=worker-7"),
        "the worker's name, beside the configuration's variables: {env}"
    );
    assert!(env.lines().any(|line| line.starts_with("PATH=")), "{env}");
    assert_eq!(
        trial.started("pwd")[0].trim(),
        directory.join("files").display().to_string()
    );
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("config.json")).unwrap()).unwrap();
    assert_eq!(config, serde_json::json!({ "greeting": "hi" }));
    stop.cancel();
}

#[tokio::test]
async fn a_host_service_whose_secret_does_not_exist_starts_once_it_does() {
    let trial = Trial::new();
    let stop = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &stop);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(trial.started("args").is_empty());
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"late".to_vec());
    trial.until_started(1).await;
    stop.cancel();
}

#[tokio::test]
async fn a_host_service_that_ends_is_started_again() {
    let trial = Trial::new();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s".to_vec());
    let stop = CancellationToken::new();
    trial
        .hosts()
        .keep(&[trial.service(r#", END = "yes""#)], &stop);
    trial.until_started(2).await;
    stop.cancel();
}

#[tokio::test]
async fn a_restarted_worker_finds_its_host_service_running_and_starts_no_other() {
    let trial = Trial::new();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s".to_vec());
    let first = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &first);
    trial.until_started(1).await;
    let pid = trial.pid().unwrap();
    first.cancel();

    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(trial.started("args").len(), 1);
    assert_eq!(trial.pid(), Some(pid));
    again.cancel();
}

impl Trial {
    fn secret(&self, value: &[u8]) {
        self.secrets
            .lock()
            .unwrap()
            .insert(("st".to_owned(), "tok".to_owned()), value.to_vec());
    }

    /// A copy started by one worker, which then stops as a worker restarting
    /// does: its copy runs on.
    async fn started_by_a_worker_before(&self, service: &HostService) -> u32 {
        let first = CancellationToken::new();
        self.hosts().keep(std::slice::from_ref(service), &first);
        self.until_started(1).await;
        let pid = self.pid().unwrap();
        first.cancel();
        pid
    }

    fn directory(&self) -> PathBuf {
        self.place.path().join("host/echo")
    }
}

/// Whether `pid` still runs, a zombie of the test's own not counted.
fn runs(pid: u32) -> bool {
    stat(pid).is_some_and(|stat| !matches!(stat.state, 'Z' | 'X'))
}

async fn until_ended(pid: u32) {
    for _ in 0..500 {
        if !runs(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the copy {pid} never ends");
}

#[tokio::test]
async fn a_restarted_worker_replaces_a_copy_whose_config_changed() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;

    let mut changed = trial.service("");
    changed.config = Some(serde_json::json!({ "greeting": "hello" }));
    let again = CancellationToken::new();
    trial.hosts().keep(&[changed], &again);
    trial.until_started(2).await;
    until_ended(old).await;
    let new = trial.pid().unwrap();
    assert_ne!(new, old);
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(trial.directory().join("config.json")).unwrap()).unwrap();
    assert_eq!(config, serde_json::json!({ "greeting": "hello" }));
    again.cancel();
}

#[tokio::test]
async fn a_restarted_worker_replaces_a_copy_whose_secret_changed_and_keeps_no_value() {
    let trial = Trial::new();
    trial.secret(b"first-value");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    let record = fs::read_to_string(trial.place.path().join("pids/.started/echo")).unwrap();
    assert!(!record.contains("first-value"), "{record}");
    assert!(record.contains(r#""store":"st","name":"tok""#), "{record}");

    trial.secret(b"second-value");
    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    trial.until_started(2).await;
    until_ended(old).await;
    assert!(
        trial.started("env")[1]
            .lines()
            .any(|line| line == "TOKEN=second-value")
    );
    again.cancel();
}

#[tokio::test]
async fn a_restarted_worker_that_cannot_read_a_secret_yet_keeps_the_copy_until_it_can() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    trial.secrets.lock().unwrap().clear();

    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(trial.pid(), Some(old));
    trial.secret(b"s");
    tokio::time::sleep(RECHECK + Duration::from_secs(2)).await;
    assert_eq!(trial.pid(), Some(old));
    assert_eq!(trial.started("args").len(), 1);
    again.cancel();
}

#[tokio::test]
async fn a_restarted_worker_ends_a_service_no_longer_listed_and_removes_its_directory() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    assert!(trial.directory().is_dir());

    let again = CancellationToken::new();
    trial.hosts().keep(&[], &again);
    until_ended(old).await;
    for _ in 0..100 {
        if !trial.directory().exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!trial.directory().exists());
    assert!(!trial.place.path().join("pids/echo").exists());
    assert!(!trial.place.path().join("pids/.started/echo").exists());
    assert_eq!(trial.started("args").len(), 1);
    again.cancel();
}

#[tokio::test]
async fn a_copy_that_does_not_end_when_asked_is_killed_after_the_patience() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial
        .started_by_a_worker_before(&trial.service(r#", STUBBORN = "yes""#))
        .await;

    let since = Instant::now();
    let again = CancellationToken::new();
    trial.hosts().keep(&[], &again);
    tokio::time::sleep(PATIENCE / 2).await;
    assert!(
        runs(old),
        "it ignores the signal, so it runs until the patience is over"
    );
    until_ended(old).await;
    assert!(since.elapsed() >= PATIENCE);
    again.cancel();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn what_a_copy_was_started_with_is_open_to_the_worker_alone() {
    let trial = Trial::new();
    trial.secret(b"s");
    let pids = trial.place.path().join("pids");
    fs::create_dir_all(pids.join(".started")).unwrap();
    fs::set_permissions(&pids, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(pids.join(".started"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(pids.join(".started/echo"), "{}").unwrap();
    fs::set_permissions(
        pids.join(".started/echo"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    let stop = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &stop);
    trial.until_started(1).await;
    assert_eq!(mode(&pids), 0o700);
    assert_eq!(mode(&pids.join(".started")), 0o700);
    assert_eq!(mode(&pids.join(".started/echo")), 0o600);
    assert_eq!(mode(&pids.join("echo")), 0o600);
    assert_eq!(mode(&pids.join(".key")), 0o600);
    stop.cancel();
}

#[tokio::test]
async fn a_copy_compared_again_later_and_found_to_differ_is_replaced() {
    let trial = Trial::new();
    trial.secret(b"first");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    trial.secrets.lock().unwrap().clear();

    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(trial.pid(), Some(old), "kept while it cannot be compared");
    trial.secret(b"second");
    trial.until_started(2).await;
    until_ended(old).await;
    assert_ne!(trial.pid(), Some(old));
    assert!(
        trial.started("env")[1]
            .lines()
            .any(|line| line == "TOKEN=second")
    );
    again.cancel();
}

#[tokio::test]
async fn a_restarted_worker_replaces_a_copy_whose_tag_moved() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    *trial.fake.digest.lock().unwrap() = "sha256:abc2".to_owned();

    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    trial.until_started(2).await;
    until_ended(old).await;
    assert_eq!(
        trial.fake.pulls.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert_eq!(
        fs::read_to_string(trial.directory().join(DIGEST)).unwrap(),
        "sha256:abc2"
    );
    again.cancel();
}

#[tokio::test]
async fn a_copy_whose_new_image_cannot_be_pulled_runs_on_until_it_can() {
    let trial = Trial::new();
    trial.secret(b"s");
    let old = trial.started_by_a_worker_before(&trial.service("")).await;
    *trial.fake.digest.lock().unwrap() = "sha256:abc2".to_owned();
    trial
        .fake
        .pull_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let again = CancellationToken::new();
    trial.hosts().keep(&[trial.service("")], &again);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        runs(old),
        "the old copy is not ended for a new one that cannot start"
    );
    assert_eq!(trial.pid(), Some(old));
    assert_eq!(trial.started("args").len(), 1);

    trial
        .fake
        .pull_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    trial.until_started(2).await;
    until_ended(old).await;
    again.cancel();
}

#[test]
fn the_keyed_digest_is_hmac_sha256() {
    assert_eq!(
        hex(&keyed(
            b"key",
            b"The quick brown fox jumps over the lazy dog"
        )),
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
    );
}

#[test]
fn a_program_is_always_taken_inside_the_services_files() {
    let files = Path::new("/keep/host/echo/files");
    assert_eq!(inside(files, "/bin/serve"), files.join("bin/serve"));
    assert_eq!(inside(files, "bin/serve"), files.join("bin/serve"));
    assert_eq!(inside(files, "../../etc/evil"), files.join("etc/evil"));
}

const NOBODY: u32 = 65534;

struct Nobody;

impl Users for Nobody {
    fn user(&self, _: &str) -> anyhow::Result<Option<(u32, u32)>> {
        Ok(Some((NOBODY, NOBODY)))
    }
}

#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_a_host_service_runs_as_its_own_user_and_in_no_other_group() {
    assert_eq!(
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()),
        0,
        "the test starts a process as another user, so it runs as root"
    );
    // As the worker's unit has it: the service, given its user, is still at 0.
    fs::write("/proc/self/oom_score_adj", "-900").expect("root may lower its own");
    let trial = Trial::new();
    fs::set_permissions(trial.place.path(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&trial.out, fs::Permissions::from_mode(0o777)).unwrap();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s".to_vec());
    let stop = CancellationToken::new();
    trial
        .hosts_as(Arc::new(Nobody))
        .keep(&[trial.service("")], &stop);
    trial.until_started(1).await;
    assert_eq!(trial.started("uid")[0].trim(), NOBODY.to_string());
    assert_eq!(trial.started("groups")[0].trim(), NOBODY.to_string());
    assert_eq!(trial.started("oom")[0].trim(), "0");
    let directory = trial.place.path().join("host/echo");
    assert_eq!(
        std::os::unix::fs::MetadataExt::uid(&fs::metadata(directory.join("files")).unwrap()),
        NOBODY
    );
    assert_eq!(capability(&directory.join("files/bin/serve")), low_ports());
    stop.cancel();
}

#[tokio::test]
async fn a_host_service_whose_address_is_not_on_the_worker_waits_and_is_not_started() {
    let trial = Trial::new();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s".to_vec());
    let stop = CancellationToken::new();
    trial
        .hosts()
        .keep(&[trial.service_at("192.0.2.250", "")], &stop);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(trial.started("args").is_empty());
    assert_eq!(trial.pid(), None);
    let error = on_this_worker(&trial.service_at("192.0.2.250", "")).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("192.0.2.250 is not on this worker"),
        "{error}"
    );
    on_this_worker(&trial.service("")).unwrap();
    stop.cancel();
}

fn capability(program: &Path) -> Vec<u8> {
    let path = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(program.as_os_str()))
        .unwrap();
    let mut value = vec![0u8; 64];
    // SAFETY: the path and the name are NUL-terminated and live across the call,
    // and the buffer is live and as long as the length given.
    let read = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"security.capability".as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
        )
    };
    value.truncate(usize::try_from(read).unwrap_or(0));
    value
}

#[test]
fn a_program_that_leads_outside_the_services_files_gets_no_capability() {
    let place = tempfile::tempdir().unwrap();
    let files = place.path().join("files");
    fs::create_dir_all(files.join("bin")).unwrap();
    std::os::unix::fs::symlink("/usr/bin/true", files.join("bin/away")).unwrap();
    let refused = may_listen_on_low_ports(&Held::open(&files).unwrap(), "/bin/away", held::own().0)
        .unwrap_err();
    assert!(
        format!("{refused:#}").contains("cannot be found inside the service's files"),
        "{refused:#}"
    );
    assert!(capability(Path::new("/usr/bin/true")).is_empty());
}

#[test]
fn the_capability_is_cap_net_bind_service_alone_permitted_and_effective() {
    assert_eq!(
        low_ports(),
        [1, 0, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}

/// A host service's files are whole only once made safe: after a power loss
/// of either kind once they are kept, they are as unpacked and are not
/// fetched again; files a build before kept under a digest not made safe,
/// which a power loss may have cut, are fetched again.
#[test]
fn a_host_service_s_files_are_kept_only_once_made_safe() {
    use crate::work::durable::power_loss::{Lost, PowerLoss};
    for lost in [Lost::Names, Lost::Bytes] {
        let trial = Trial::new();
        let hosts = trial.hosts();
        let service = trial.service("");
        let place = hosts.place(&service);
        fs::create_dir_all(&place.directory).unwrap();
        let steps = PowerLoss::default();
        steps.written_by_others(&place.directory);
        keep_files(
            &place,
            &service,
            &trial.fake,
            &steps,
            None,
            Fresh::IfChanged,
        )
        .unwrap();
        steps.lose(lost);
        let (digest, says, how) = keep_files(
            &place,
            &service,
            &trial.fake,
            &steps,
            None,
            Fresh::IfChanged,
        )
        .unwrap();
        assert_eq!(how, FilesKept::Safe, "{lost:?}");
        assert_eq!(digest, "sha256:abc1", "{lost:?}");
        assert_eq!(says.command, ["/bin/serve"], "{lost:?}");
        assert_eq!(
            trial.fake.pulls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "{lost:?}: files made safe are kept, not fetched again"
        );
        assert_eq!(
            fs::read_to_string(place.files().join("bin/serve")).unwrap(),
            SERVE,
            "{lost:?}: the files are as unpacked"
        );
    }
    // The first start after an upgrade, its registry down: the files a build
    // before kept, not made safe, are used as they are, and the service is
    // held against its registry until they can be fetched again.
    let trial = Trial::new();
    let hosts = trial.hosts();
    let service = trial.service("");
    let place = hosts.place(&service);
    fs::create_dir_all(place.files().join("bin")).unwrap();
    fs::write(place.files().join("bin/serve"), "from before").unwrap();
    fs::write(
        place.directory.join("says.json"),
        b"{\"command\":[\"/bin/serve\"],\"args\":[]}",
    )
    .unwrap();
    fs::write(place.directory.join("digest"), "sha256:abc1").unwrap();
    trial
        .fake
        .down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (digest, _, how) = keep_files(
        &place,
        &service,
        &trial.fake,
        &crate::work::durable::Disk,
        None,
        Fresh::IfChanged,
    )
    .unwrap();
    assert_eq!((digest.as_str(), how), ("sha256:abc1", FilesKept::Before));
    assert_eq!(
        fs::read_to_string(place.files().join("bin/serve")).unwrap(),
        "from before",
        "used as they are while the registry is down"
    );
    assert!(
        matches!(hosts.compare(&service), Compared::Unknown(_)),
        "held against its registry while it is down"
    );
    trial
        .fake
        .down
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(
        matches!(hosts.compare(&service), Compared::Differs(_)),
        "it differs once the registry answers, and is replaced"
    );
    let (_, _, how) = keep_files(
        &place,
        &service,
        &trial.fake,
        &crate::work::durable::Disk,
        None,
        Fresh::IfChanged,
    )
    .unwrap();
    assert_eq!(how, FilesKept::Safe);
    assert_eq!(
        trial.fake.pulls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "fetched again and made safe"
    );
    assert_eq!(
        fs::read_to_string(place.files().join("bin/serve")).unwrap(),
        SERVE
    );
    assert!(
        !place.directory.join("digest").exists(),
        "the digest from before is removed"
    );
}

/// Runs `act` on a thread of its own as the service's user, nobody, as a
/// process of that user would: the credentials are the thread's alone.
fn as_the_services_user<T: Send + 'static>(
    act: impl FnOnce() -> T + Send + 'static,
) -> std::thread::JoinHandle<T> {
    std::thread::spawn(move || {
        let nobody = libc::c_long::from(NOBODY);
        // SAFETY: the raw calls change this thread's credentials alone, which
        // is what is wanted; none touches memory.
        unsafe {
            assert_eq!(
                libc::syscall(libc::SYS_setgroups, 0, std::ptr::null::<libc::gid_t>()),
                0
            );
            assert_eq!(
                libc::syscall(libc::SYS_setresgid, nobody, nobody, nobody),
                0
            );
            assert_eq!(
                libc::syscall(libc::SYS_setresuid, nobody, nobody, nobody),
                0
            );
        }
        act()
    })
}

/// A file of the worker's outside every service's directory, to see that
/// nothing a service does there reaches it.
struct Outside {
    _place: tempfile::TempDir,
    directory: PathBuf,
}

impl Outside {
    fn new() -> Self {
        let place = tempfile::tempdir().unwrap();
        let directory = place.path().join("outside");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(place.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["file", "serve", "x"] {
            fs::write(directory.join(name), "the worker's own\n").unwrap();
            fs::set_permissions(directory.join(name), fs::Permissions::from_mode(0o644)).unwrap();
        }
        Self {
            _place: place,
            directory,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    /// Every file here as it was made: the worker's, 0644, its own words, no
    /// capability.
    fn untouched(&self) {
        for name in ["file", "serve", "x"] {
            let path = self.directory.join(name);
            let found = fs::symlink_metadata(&path).unwrap();
            assert_eq!(std::os::unix::fs::MetadataExt::uid(&found), 0, "{name}");
            assert_eq!(found.permissions().mode() & 0o7777, 0o644, "{name}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                "the worker's own\n",
                "{name}"
            );
            assert!(capability(&path).is_empty(), "{name}");
        }
        let names: BTreeSet<String> = fs::read_dir(&self.directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            BTreeSet::from(["file", "serve", "x"].map(String::from))
        );
    }
}

fn as_root_trial() -> Trial {
    assert_eq!(
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()),
        0,
        "the test acts as another user, so it runs as root"
    );
    let trial = Trial::new();
    fs::set_permissions(trial.place.path(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&trial.out, fs::Permissions::from_mode(0o777)).unwrap();
    trial
        .secrets
        .lock()
        .unwrap()
        .insert(("st".to_owned(), "tok".to_owned()), b"s".to_vec());
    trial
}

fn kill(pid: u32) {
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap()),
        nix::sys::signal::Signal::SIGKILL,
    );
}

/// Where the descriptor `fd` of the process `pid` leads. The stand-in sends
/// its standard output elsewhere a moment as it starts; its standard error is
/// always what it was handed.
fn handed(pid: u32, fd: u32) -> PathBuf {
    fs::read_link(format!("/proc/{pid}/fd/{fd}")).unwrap()
}

/// What only the worker may change in a service's directory is its own: the
/// directory, its config (of the service's group), its log, the directory of
/// its socket (of the service's group); the files alone are the service's.
fn laid_out(directory: &Path) {
    let of = |name: &str| fs::symlink_metadata(directory.join(name)).unwrap();
    let owned = |found: &fs::Metadata| {
        (
            std::os::unix::fs::MetadataExt::uid(found),
            std::os::unix::fs::MetadataExt::gid(found),
            found.permissions().mode() & 0o7777,
        )
    };
    assert_eq!(
        owned(&fs::symlink_metadata(directory).unwrap()),
        (0, 0, 0o755)
    );
    assert!(of("config.json").is_file());
    assert_eq!(owned(&of("config.json")), (0, NOBODY, 0o640));
    assert!(of("log").is_file());
    assert_eq!(owned(&of("log")), (0, 0, 0o600));
    assert!(of("hosted").is_dir());
    assert_eq!(owned(&of("hosted")), (0, NOBODY, 0o750));
    assert_eq!(std::os::unix::fs::MetadataExt::uid(&of("files")), NOBODY);
    assert!(!directory.join("worker.sock").exists());
}

/// A service whose user puts links where the worker writes its config and
/// its log, and then ends, moves the worker to touch nothing outside its
/// directory: the copy started again is handed its own log.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_a_service_moves_the_worker_to_touch_nothing_outside_its_directory_at_its_restart()
{
    let trial = as_root_trial();
    let outside = Outside::new();
    let stop = CancellationToken::new();
    trial
        .hosts_as(Arc::new(Nobody))
        .keep(&[trial.service("")], &stop);
    trial.until_started(1).await;
    let directory = trial.place.path().join("host/echo");
    let (config, log) = (outside.file("file"), outside.file("x"));
    let at = directory.clone();
    let planted = as_the_services_user(move || {
        [("config.json", config), ("log", log)].map(|(name, to)| {
            let _ = fs::remove_file(at.join(name));
            std::os::unix::fs::symlink(&to, at.join(name)).is_ok()
        })
    })
    .join()
    .unwrap();
    kill(trial.pid().unwrap());
    trial.until_started(2).await;
    let pid = trial.pid().unwrap();
    outside.untouched();
    // Its standard error: the stand-in sends its standard output elsewhere a
    // moment as it starts.
    assert_eq!(handed(pid, 2), directory.join("log"));
    laid_out(&directory);
    assert_eq!(
        planted,
        [false, false],
        "the service's user cannot replace them"
    );
    stop.cancel();
}

/// Whatever the service's user swaps in its files while the worker starts
/// it, the worker gives nothing outside them to that user and sets no
/// capability outside them.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_what_the_worker_gives_and_sets_in_a_services_files_stays_inside_them() {
    let trial = as_root_trial();
    let outside = Outside::new();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let service = trial.service("");
    let first = hosts.prepare(&service).unwrap();
    kill(first.process.pid());
    let files = trial.place.path().join("host/echo/files");
    let swapped: Vec<String> = (0..64)
        .map(|at| format!("d{at}"))
        .chain([String::from("bin")])
        .collect();
    for name in &swapped[..64] {
        fs::create_dir(files.join(name)).unwrap();
        fs::write(files.join(name).join("x"), "the service's").unwrap();
        std::os::unix::fs::chown(files.join(name), Some(NOBODY), Some(NOBODY)).unwrap();
        std::os::unix::fs::chown(files.join(name).join("x"), Some(NOBODY), Some(NOBODY)).unwrap();
    }
    let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let racing = {
        let (files, to, stopping) = (
            files.clone(),
            outside.directory.clone(),
            Arc::clone(&stopping),
        );
        as_the_services_user(move || {
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                for name in &swapped {
                    let (real, aside) = (files.join(name), files.join(format!("{name}.aside")));
                    if fs::rename(&real, &aside).is_ok() {
                        let _ = std::os::unix::fs::symlink(&to, &real);
                        std::thread::sleep(Duration::from_micros(20));
                        let _ = fs::remove_file(&real);
                        let _ = fs::rename(&aside, &real);
                    }
                }
            }
        })
    };
    for _ in 0..300 {
        let _ = fs::remove_file(trial.place.path().join("pids/echo"));
        if let Ok(started) = hosts.prepare(&service) {
            kill(started.process.pid());
        }
    }
    stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    racing.join().unwrap();
    outside.untouched();
}

/// A new image's files are unpacked where no one but the worker can reach
/// them, whatever modes the image gives its directories: no one holds a
/// directory of the tree open across its giving, puts a link, a file or a
/// FIFO in it, or links through it.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_a_new_image_is_unpacked_where_no_one_but_the_worker_can_reach_it() {
    let trial = as_root_trial();
    let outside = Outside::new();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let service = trial.service("");
    let first = hosts.prepare(&service).unwrap();
    kill(first.process.pid());
    let _ = fs::remove_file(trial.place.path().join("pids/echo"));
    let to = outside.directory.clone();
    let held: Arc<Mutex<Option<i32>>> = Arc::default();
    let tried = Arc::new(Mutex::new(Vec::new()));
    let (keep, said) = (Arc::clone(&held), Arc::clone(&tried));
    *trial.fake.before.lock().unwrap() = Some(Box::new(move |into: &Path| {
        // As an image's /tmp is: a directory every user may write in.
        fs::create_dir_all(into.join("tmp")).unwrap();
        fs::set_permissions(into.join("tmp"), fs::Permissions::from_mode(0o777)).unwrap();
        let (into, to) = (into.to_owned(), to.clone());
        let (fd, planted) = as_the_services_user(move || {
            let at = std::ffi::CString::new(into.join("tmp").as_os_str().as_bytes()).unwrap();
            // SAFETY: the path is NUL-terminated and lives across the call.
            let fd = unsafe { libc::open(at.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
            let planted = [
                std::os::unix::fs::symlink(&to, into.join("link")).is_ok(),
                fs::write(into.join("tmp/planted"), "nobody's").is_ok(),
                nix::unistd::mkfifo(&into.join("tmp/fifo"), nix::sys::stat::Mode::S_IRWXU).is_ok(),
            ];
            ((fd >= 0).then_some(fd), planted)
        })
        .join()
        .unwrap();
        *keep.lock().unwrap() = fd;
        said.lock().unwrap().extend(planted);
    }));
    *trial.fake.digest.lock().unwrap() = "sha256:abc2".to_owned();
    let second = hosts.prepare(&service);
    // What a descriptor held from before could do once the files are given.
    let through = held.lock().unwrap().map(|fd| {
        let to = outside.file("file");
        as_the_services_user(move || {
            let name = |text: &str| std::ffi::CString::new(text).unwrap();
            let target = std::ffi::CString::new(to.as_os_str().as_bytes()).unwrap();
            // SAFETY: the names are NUL-terminated and live across each call.
            unsafe {
                [
                    libc::symlinkat(target.as_ptr(), fd, name("through").as_ptr()) == 0,
                    libc::mkfifoat(fd, name("fifo-through").as_ptr(), 0o600) == 0,
                    libc::linkat(
                        libc::AT_FDCWD,
                        target.as_ptr(),
                        fd,
                        name("linked").as_ptr(),
                        0,
                    ) == 0,
                ]
            }
        })
        .join()
        .unwrap()
    });
    if let Ok(second) = &second {
        kill(second.process.pid());
    }
    outside.untouched();
    second.unwrap();
    let files = trial.place.path().join("host/echo/files");
    let in_tmp: Vec<_> = fs::read_dir(files.join("tmp"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(
        in_tmp.is_empty(),
        "nothing put in the image's /tmp: {in_tmp:?}"
    );
    assert!(!files.join("link").exists());
    assert_eq!(
        through, None,
        "no directory of the tree was held open from outside"
    );
    assert_eq!(
        *tried.lock().unwrap(),
        [false, false, false],
        "nothing could be put there"
    );
}

/// The capability goes only on a file the service's user owns: a program
/// named inside the files that is a link of a file of the host's own gets
/// none, and the service is not started.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_only_a_file_the_services_user_owns_is_let_listen_on_a_low_port() {
    let trial = as_root_trial();
    let outside = Outside::new();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let first = hosts.prepare(&trial.service("")).unwrap();
    kill(first.process.pid());
    let _ = fs::remove_file(trial.place.path().join("pids/echo"));
    // A hard link to a file of the host's, as one is made where the kernel
    // does not keep a user from linking what it does not own.
    let files = trial.place.path().join("host/echo/files");
    fs::hard_link(outside.file("serve"), files.join("bin/linked")).unwrap();
    let mut service = trial.service("");
    service.command = Some(vec!["/bin/linked".to_owned()]);
    let refused = hosts
        .prepare(&service)
        .map(|started| kill(started.process.pid()));
    fs::remove_file(files.join("bin/linked")).unwrap();
    outside.untouched();
    let refused = refused.unwrap_err();
    assert!(
        format!("{refused:#}").contains("is not the service's own file"),
        "{refused:#}"
    );
}

/// A service's directory of a layout before, given whole to its user, with
/// links that user put where the worker writes, and that user's process
/// putting them back as fast as it can: the worker brings it to the layout
/// where only the worker writes, and touches nothing outside it.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_a_services_directory_of_a_layout_before_is_taken_back_touching_nothing_outside_it()
{
    let trial = as_root_trial();
    let outside = Outside::new();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let service = trial.service("");
    let directory = trial.place.path().join("host/echo");
    let laid_before = trial.hosts().prepare(&service).unwrap();
    kill(laid_before.process.pid());
    let _ = fs::remove_file(trial.place.path().join("pids/echo"));
    // As a build before left it: everything the service's user's, 0700.
    for name in ["config.json", "log", "hosted"] {
        let path = directory.join(name);
        if path.is_dir() {
            fs::remove_dir_all(&path).unwrap();
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    let mut pending = vec![directory.clone()];
    while let Some(path) = pending.pop() {
        std::os::unix::fs::lchown(&path, Some(NOBODY), Some(NOBODY)).unwrap();
        if fs::symlink_metadata(&path).unwrap().is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        }
    }
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let links = [
        ("config.json", outside.file("file")),
        ("log", outside.file("x")),
        ("worker.sock", outside.file("serve")),
        (".files.making", outside.directory.clone()),
        ("says.json", outside.file("serve")),
    ];
    let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let putting = {
        let (at, stopping) = (directory.clone(), Arc::clone(&stopping));
        as_the_services_user(move || {
            let mut put = 0_u32;
            loop {
                for (name, to) in &links {
                    let _ = fs::remove_file(at.join(name));
                    if std::os::unix::fs::symlink(to, at.join(name)).is_ok() {
                        put += 1;
                    }
                }
                if stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return put;
                }
            }
        })
    };
    while fs::symlink_metadata(directory.join("config.json")).is_err() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let started = hosts.prepare(&service);
    stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        putting.join().unwrap() > 0,
        "the links were there before the worker came"
    );
    let log = started
        .as_ref()
        .map(|started| handed(started.process.pid(), 2))
        .ok();
    if let Ok(started) = &started {
        kill(started.process.pid());
    }
    outside.untouched();
    started.unwrap();
    assert_eq!(log, Some(directory.join("log")));
    laid_out(&directory);
}

/// The socket the worker answers a service on is where the service's user
/// cannot put a link: across a worker's restart, its copy running on and
/// putting one back as fast as it can, nothing outside its directory is
/// opened to anyone.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_the_socket_a_service_is_answered_on_is_where_its_user_cannot_lead_the_worker() {
    let trial = as_root_trial();
    let outside = Outside::new();
    let answered = |trial: &Trial| {
        let mut hosts = Arc::into_inner(trial.hosts_as(Arc::new(Nobody))).unwrap();
        hosts.answering = Some(super::super::hosted::Answering {
            who: Arc::new(|_| None),
            sockets: Arc::default(),
        });
        Arc::new(hosts)
    };
    let before = CancellationToken::new();
    answered(&trial).keep(&[trial.service("")], &before);
    trial.until_started(1).await;
    before.cancel();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let directory = trial.place.path().join("host/echo");
    let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let putting = {
        let (at, to, stopping) = (
            directory.clone(),
            outside.file("file"),
            Arc::clone(&stopping),
        );
        as_the_services_user(move || {
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                for socket in [at.join("worker.sock"), at.join("hosted/worker.sock")] {
                    let _ = fs::remove_file(&socket);
                    let _ = std::os::unix::fs::symlink(&to, &socket);
                }
            }
        })
    };
    for _ in 0..8 {
        let restarted = CancellationToken::new();
        answered(&trial).keep(&[trial.service("")], &restarted);
        tokio::time::sleep(Duration::from_millis(700)).await;
        restarted.cancel();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    putting.join().unwrap();
    outside.untouched();
    let hosted = fs::symlink_metadata(directory.join("hosted")).unwrap();
    assert_eq!(hosted.permissions().mode() & 0o7777, 0o750);
    assert_eq!(std::os::unix::fs::MetadataExt::uid(&hosted), 0);
    assert_eq!(std::os::unix::fs::MetadataExt::gid(&hosted), NOBODY);
}

/// Files a service's user was not given yet are given each by what was
/// opened, never by a name: a user that swaps a name for a link of another
/// file as fast as it can, in a directory of the files it may write in, is
/// given nothing outside them.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_files_given_again_give_nothing_a_name_is_swapped_for() {
    let trial = as_root_trial();
    let outside = Outside::new();
    // A file of the worker's that every user may read and write, which the
    // kernel lets anyone link.
    let victim = outside.directory.parent().unwrap().join("shared");
    fs::write(&victim, "the worker's own\n").unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o666)).unwrap();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let service = trial.service("");
    let first = hosts.prepare(&service).unwrap();
    kill(first.process.pid());
    let files = trial.place.path().join("host/echo/files");
    let open = files.join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
    // Files not the user's yet, one link each, as files kept for another
    // user are.
    let names: Vec<String> = (0..200).map(|at| format!("f{at}")).collect();
    for name in &names {
        fs::write(open.join(name), "kept").unwrap();
    }
    let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let racing = {
        let (open, victim, stopping) = (open.clone(), victim.clone(), Arc::clone(&stopping));
        as_the_services_user(move || {
            // Beside each name, a link of the victim, the two exchanged as
            // fast as can be: each name is always there, now the one file,
            // now the other.
            for name in &names {
                fs::hard_link(&victim, open.join(format!("{name}.v"))).unwrap();
            }
            let pairs: Vec<_> = names
                .iter()
                .map(|name| {
                    let at = |text: String| {
                        std::ffi::CString::new(open.join(text).as_os_str().as_bytes()).unwrap()
                    };
                    (at(name.clone()), at(format!("{name}.v")))
                })
                .collect();
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                for (one, other) in &pairs {
                    // SAFETY: both names are NUL-terminated and live across the call.
                    unsafe {
                        libc::renameat2(
                            libc::AT_FDCWD,
                            one.as_ptr(),
                            libc::AT_FDCWD,
                            other.as_ptr(),
                            libc::RENAME_EXCHANGE,
                        );
                    }
                }
            }
        })
    };
    // Files that are not the user's are unpacked anew when the image can be
    // had; given as they are only while it cannot, which this test takes.
    trial
        .fake
        .down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let victim_inode = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&victim).unwrap());
    for _ in 0..2000 {
        // As files left the worker's, or another user's, are found again.
        std::os::unix::fs::chown(&files, Some(0), Some(0)).unwrap();
        for entry in fs::read_dir(&open).unwrap().flatten() {
            if fs::symlink_metadata(entry.path())
                .is_ok_and(|found| std::os::unix::fs::MetadataExt::ino(&found) != victim_inode)
            {
                let _ = std::os::unix::fs::lchown(entry.path(), Some(0), Some(0));
            }
        }
        let _ = fs::remove_file(trial.place.path().join("pids/echo"));
        if let Ok(started) = hosts.prepare(&service) {
            kill(started.process.pid());
        }
    }
    stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    racing.join().unwrap();
    let found = fs::symlink_metadata(&victim).unwrap();
    assert_eq!(
        std::os::unix::fs::MetadataExt::uid(&found),
        0,
        "the file outside is still the worker's"
    );
    outside.untouched();
}

/// A program of the service's own under more than one name starts without
/// the low ports, its capability left as it is: setting it would replace
/// what each of its names is let.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_a_program_with_more_than_one_link_starts_without_the_low_ports() {
    let trial = as_root_trial();
    let hosts = trial.hosts_as(Arc::new(Nobody));
    let first = hosts.prepare(&trial.service("")).unwrap();
    kill(first.process.pid());
    let _ = fs::remove_file(trial.place.path().join("pids/echo"));
    let files = trial.place.path().join("host/echo/files");
    let _ = fs::remove_file(files.join("bin/serve"));
    fs::write(files.join("bin/serve"), SERVE).unwrap();
    fs::set_permissions(files.join("bin/serve"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::chown(files.join("bin/serve"), Some(NOBODY), Some(NOBODY)).unwrap();
    fs::hard_link(files.join("bin/serve"), files.join("bin/applet")).unwrap();
    let started = hosts.prepare(&trial.service("")).expect("it starts");
    kill(started.process.pid());
    assert!(
        capability(&files.join("bin/serve")).is_empty(),
        "no capability set on a file of two names"
    );
}

/// Files that are not the service's user's, as after its user was made
/// again with another uid, are unpacked anew: nothing of the other user's
/// is left in them, a file of many links included.
#[tokio::test]
#[ignore = "needs root: ./check runs it with sudo"]
async fn as_root_files_of_another_user_are_unpacked_anew() {
    let trial = as_root_trial();
    let first = trial
        .hosts_as(Arc::new(Other))
        .prepare(&trial.service(""))
        .unwrap();
    kill(first.process.pid());
    let _ = fs::remove_file(trial.place.path().join("pids/echo"));
    let files = trial.place.path().join("host/echo/files");
    fs::write(files.join("bin/kept"), "the other user's").unwrap();
    fs::hard_link(files.join("bin/kept"), files.join("bin/kept-too")).unwrap();
    std::os::unix::fs::chown(files.join("bin/kept"), Some(OTHER), Some(OTHER)).unwrap();
    let pulls = trial.fake.pulls.load(std::sync::atomic::Ordering::SeqCst);
    let started = trial
        .hosts_as(Arc::new(Nobody))
        .prepare(&trial.service(""))
        .unwrap();
    kill(started.process.pid());
    assert_eq!(
        trial.fake.pulls.load(std::sync::atomic::Ordering::SeqCst),
        pulls + 1,
        "unpacked anew"
    );
    let mut pending = vec![files.clone()];
    while let Some(path) = pending.pop() {
        let found = fs::symlink_metadata(&path).unwrap();
        assert_eq!(
            std::os::unix::fs::MetadataExt::uid(&found),
            NOBODY,
            "{}",
            path.display()
        );
        if found.is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        }
    }
    assert!(!files.join("bin/kept").exists());
}

const OTHER: u32 = 65533;

struct Other;

impl Users for Other {
    fn user(&self, _: &str) -> anyhow::Result<Option<(u32, u32)>> {
        Ok(Some((OTHER, OTHER)))
    }
}
