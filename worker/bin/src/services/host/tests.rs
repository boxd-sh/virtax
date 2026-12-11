use std::sync::Mutex;

use super::*;

const SERVE: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$OUT/args.$$"
env > "$OUT/env.$$"
pwd > "$OUT/pwd.$$"
id -u > "$OUT/uid.$$"
id -G > "$OUT/groups.$$"
if [ -n "$END" ]; then exit 3; fi
exec sleep 600
"#;

struct Fake;

impl Fetch for Fake {
    fn resolve(&self, _: &str) -> anyhow::Result<String> {
        Ok("sha256:abc1".to_owned())
    }

    fn unpack(&self, _: &str, _: &str, into: &Path) -> anyhow::Result<Says> {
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
        }
    }

    fn hosts(&self) -> Arc<Hosts> {
        self.hosts_as(Arc::new(Unchanged))
    }

    fn hosts_as(&self, users: Arc<dyn Users>) -> Arc<Hosts> {
        let secrets = Arc::clone(&self.secrets);
        Arc::new(Hosts {
            root: self.place.path().join("host"),
            pids: self.place.path().join("pids"),
            fetch: Arc::new(Fake),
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
        found(&self.place.path().join("pids/echo"))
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

#[tokio::test]
async fn a_host_service_starts_with_its_arguments_then_the_workers_and_its_variables() {
    crate::probe_log();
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
            format!("--worker={}", directory.join("worker.sock").display()),
        ]
    );
    let env = &trial.started("env")[0];
    assert!(env.lines().any(|line| line == "TOKEN=s3cret"), "{env}");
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
    crate::probe_log();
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
    crate::probe_log();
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
    crate::probe_log();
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
    crate::probe_log();
    assert_eq!(
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()),
        0,
        "the test starts a process as another user, so it runs as root"
    );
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
    crate::probe_log();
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
    let refused = may_listen_on_low_ports(&files, &files.join("bin/away")).unwrap_err();
    assert!(refused.to_string().contains("leads outside"), "{refused}");
    assert!(capability(Path::new("/usr/bin/true")).is_empty());
}

#[test]
fn the_capability_is_cap_net_bind_service_alone_permitted_and_effective() {
    assert_eq!(
        low_ports(),
        [1, 0, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}
