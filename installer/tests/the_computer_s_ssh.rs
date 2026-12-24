//! The installer reaches a host with the computer's own ssh client, found on
//! PATH as `ssh` (`ssh.exe` on Windows): each call is given BatchMode and the
//! host's name, shares one connection with the others where the client can
//! (not on Windows, whose OpenSSH has no ControlMaster), and sends the host
//! nothing with a carriage return in it. A host ssh cannot reach is said in
//! ssh's own words. This file's own program is the stand-in client: copied to
//! a directory put first on PATH under ssh's name, it writes down what it was
//! given and refuses the connection.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const INSTALLER: &str = env!("CARGO_BIN_EXE_virtax-install");
const CALLS: &str = "VIRTAX_TEST_SSH_CALLS";
const REFUSED: &str = "ssh: connect to host c1 port 22: Connection refused";

fn main() -> ExitCode {
    let me = std::env::current_exe().expect("this program's path");
    if me.file_stem().is_some_and(|stem| stem == "ssh") {
        return stand_in();
    }
    a_host_is_reached_with_the_computer_s_ssh();
    println!("test a_host_is_reached_with_the_computer_s_ssh ... ok");
    an_ssh_beside_the_installer_or_in_the_current_directory_is_never_run();
    println!("test an_ssh_beside_the_installer_or_in_the_current_directory_is_never_run ... ok");
    ExitCode::SUCCESS
}

/// What the stand-in client does: one file of its arguments, one per line,
/// and one of its input, numbered by the call; then ssh's refusal.
fn stand_in() -> ExitCode {
    let calls = PathBuf::from(std::env::var_os(CALLS).expect("where calls are written"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input = Vec::new();
    if !args.iter().any(|arg| arg == "-N") {
        let _ = std::io::stdin().read_to_end(&mut input);
    }
    let number = std::fs::read_dir(&calls).map_or(0, Iterator::count);
    let call = calls.join(format!("{number:04}-{}", std::process::id()));
    std::fs::write(
        call.with_extension("args"),
        serde_json::to_vec(&args).expect("arguments as JSON"),
    )
    .expect("the arguments are written");
    std::fs::write(call.with_extension("input"), &input).expect("the input is written");
    std::fs::write(
        call.with_extension("who"),
        std::env::current_exe()
            .expect("this program's path")
            .display()
            .to_string(),
    )
    .expect("which stand-in was run is written");
    let _ = writeln!(std::io::stderr(), "{REFUSED}");
    ExitCode::from(255)
}

/// A release server whose manifest names release r9.
fn release() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let at = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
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

fn calls(dir: &Path) -> Vec<(Vec<String>, Vec<u8>)> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("the calls read")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "args")
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|args| {
            (
                serde_json::from_slice(&std::fs::read(&args).expect("the arguments read"))
                    .expect("JSON"),
                std::fs::read(args.with_extension("input")).expect("the input reads"),
            )
        })
        .collect()
}

fn a_host_is_reached_with_the_computer_s_ssh() {
    let dir = tempfile::tempdir().expect("a directory");
    let bin = dir.path().join("bin");
    let recorded = dir.path().join("calls");
    std::fs::create_dir_all(&bin).expect("the test is set up");
    std::fs::create_dir_all(&recorded).expect("the test is set up");
    let ssh = bin.join(format!("ssh{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(std::env::current_exe().expect("this program"), &ssh)
        .expect("the stand-in is put on PATH");
    let cluster = dir.path().join("cluster.toml");
    std::fs::write(
        &cluster,
        format!(
            "[release]\nurl = \"{}\"\nversion = \"r9\"\n\n[[control]]\nname = \"ctl-0\"\nssh = \"c1\"\nat = \"10.0.0.1\"\n",
            release()
        ),
    )
    .expect("a cluster file");
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .expect("a PATH");
    let output = Command::new(INSTALLER)
        .arg("up")
        .arg(&cluster)
        .env("PATH", path)
        .env(CALLS, &recorded)
        .env("NO_COLOR", "1")
        .output()
        .expect("the installer runs");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(REFUSED),
        "ssh's own words are said: {stderr}"
    );
    let made = calls(&recorded);
    assert!(!made.is_empty(), "ssh was called: {stdout}\n{stderr}");
    for (args, input) in &made {
        let options: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-o")
            .map(|pair| pair[1].as_str())
            .collect();
        assert!(options.contains(&"BatchMode=yes"), "{args:?}");
        let shared = options.contains(&"ControlMaster=auto");
        assert_eq!(
            shared,
            cfg!(unix) && !args.iter().any(|arg| arg == "-N"),
            "the installer's own connection is shared where the client can, by no tunnel: {args:?}"
        );
        if !shared {
            assert!(
                options.contains(&"ControlMaster=no") && options.contains(&"ControlPath=none"),
                "a call that shares nothing takes no master of the person's either: {args:?}"
            );
        }
        let at = args
            .iter()
            .position(|arg| arg == "c1")
            .unwrap_or_else(|| panic!("the host is named: {args:?}"));
        assert_eq!(
            args[at - 1],
            "--",
            "the target, which the cluster file gives, follows the end of the options: {args:?}"
        );
        assert!(
            !input.contains(&b'\r') && !args.iter().any(|arg| arg.contains('\r')),
            "nothing sent holds a carriage return: {args:?}"
        );
    }
}

/// The installer is kept in a cluster's directory, and on Windows a program
/// named bare is looked for beside the program that starts it before PATH: an
/// ssh lying beside the installer, or in the directory it is run in, is never
/// the one run; the computer's own, found through PATH, is.
fn an_ssh_beside_the_installer_or_in_the_current_directory_is_never_run() {
    let dir = tempfile::tempdir().expect("a directory");
    let (bin, kept, here, recorded) = (
        dir.path().join("bin"),
        dir.path().join("kept"),
        dir.path().join("here"),
        dir.path().join("calls"),
    );
    for made in [&bin, &kept, &here, &recorded] {
        std::fs::create_dir_all(made).expect("the test is set up");
    }
    let name = format!("ssh{}", std::env::consts::EXE_SUFFIX);
    let me = std::env::current_exe().expect("this program");
    for at in [&bin, &kept, &here] {
        std::fs::copy(&me, at.join(&name)).expect("a stand-in is put there");
    }
    let installer = kept.join(format!("virtax-install{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(INSTALLER, &installer).expect("the installer is kept beside an ssh");
    let cluster = here.join("cluster.toml");
    std::fs::write(
        &cluster,
        format!(
            "[release]\nurl = \"{}\"\nversion = \"r9\"\n\n[[control]]\nname = \"ctl-0\"\nssh = \"c1\"\nat = \"10.0.0.1\"\n",
            release()
        ),
    )
    .expect("a cluster file");
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .expect("a PATH");
    let output = Command::new(&installer)
        .arg("up")
        .arg("cluster.toml")
        .current_dir(&here)
        .env("PATH", path)
        .env(CALLS, &recorded)
        .env("NO_COLOR", "1")
        .output()
        .expect("the installer runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(REFUSED), "ssh was reached: {stderr}");
    let ran: Vec<PathBuf> = std::fs::read_dir(&recorded)
        .expect("the calls read")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "who"))
        .map(|who| PathBuf::from(std::fs::read_to_string(who).expect("it reads")))
        .collect();
    assert!(!ran.is_empty(), "ssh was called: {stderr}");
    let ours = bin.join(&name).canonicalize().expect("there");
    for stand_in in &ran {
        assert_eq!(
            stand_in.canonicalize().expect("there"),
            ours,
            "only the ssh PATH finds is run"
        );
    }
}
