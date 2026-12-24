use std::net::TcpListener;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

#[cfg(unix)]
pub(crate) const SSH_BASE_ARGS: &[&str] = &[
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ControlMaster=auto",
    "-o",
    "ControlPersist=60",
    "-o",
    "ControlPath=/tmp/virtax-ssh-%C",
];

/// Windows' OpenSSH client cannot share one connection between calls (it has
/// no ControlMaster): each call makes its own, whatever the person's ssh
/// configuration says of a master.
#[cfg(windows)]
pub(crate) const SSH_BASE_ARGS: &[&str] = &[
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
];

/// A tunnel's ssh: its own connection, never one shared. An ssh given a
/// master, the person's (their configuration's ControlMaster) or the
/// installer's own, hands the forward to it and ends at once, leaving the
/// forward with the master after the run.
pub(crate) fn tunnel_args<'a>(forward: &'a str, ssh_target: &'a str) -> Vec<&'a str> {
    vec![
        "-N",
        "-o",
        "BatchMode=yes",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-L",
        forward,
        "--",
        ssh_target,
    ]
}

/// The computer's own ssh client. On Unix, `ssh` as PATH finds it.
#[cfg(unix)]
pub(crate) fn client() -> std::path::PathBuf {
    std::path::PathBuf::from("ssh")
}

/// The computer's own ssh client. On Windows a program named bare is looked
/// for in the installer's own directory and in System32 before PATH, and the
/// installer is kept in a cluster's directory: so ssh.exe is found through
/// PATH alone, leaving out any directory that is relative, the installer's own
/// or the current one, and called by its path; else Windows' own OpenSSH.
#[cfg(windows)]
pub(crate) fn client() -> std::path::PathBuf {
    let own = |path: Option<std::path::PathBuf>| path.and_then(|path| path.canonicalize().ok());
    let left_out = [
        own(std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))),
        own(std::env::current_dir().ok()),
    ];
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .filter(|dir| {
            let dir = dir.canonicalize().ok();
            dir.is_some() && !left_out.contains(&dir)
        })
        .map(|dir| dir.join("ssh.exe"))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| {
            std::path::PathBuf::from(
                std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
            )
            .join("System32")
            .join("OpenSSH")
            .join("ssh.exe")
        })
}

pub struct CommandOutput {
    pub stdout: String,
}

pub async fn run(target: &str, remote_cmd: &str) -> Result<CommandOutput> {
    let output = Command::new(client())
        .args(SSH_BASE_ARGS)
        .arg("--")
        .arg(target)
        .arg(remote_cmd)
        .output()
        .await
        .with_context(|| format!("failed to spawn ssh for {target}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        bail!(
            "ssh command on {target} failed ({}):\nstdout: {}\nstderr: {}",
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(CommandOutput { stdout })
}

pub async fn run_stdin(target: &str, remote_cmd: &str, stdin_data: &[u8]) -> Result<CommandOutput> {
    let mut child = Command::new(client())
        .args(SSH_BASE_ARGS)
        .arg("--")
        .arg(target)
        .arg(remote_cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn ssh for {target}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_data)
            .await
            .with_context(|| format!("failed to stream stdin over ssh to {target}"))?;
    }

    let output = child
        .wait_with_output()
        .await
        .with_context(|| format!("failed waiting on ssh command for {target}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        bail!(
            "ssh command on {target} failed ({}):\nstdout: {}\nstderr: {}",
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(CommandOutput { stdout })
}

pub async fn write_root_file(
    target: &str,
    remote_path: &str,
    contents: &str,
    mode: &str,
) -> Result<bool> {
    let cmd = write_root_file_command(remote_path, mode);
    let output = run_stdin(target, &cmd, contents.as_bytes())
        .await
        .with_context(|| format!("failed to write {remote_path} on {target}"))?;
    Ok(output.stdout.trim() == "changed")
}

/// The node writer: what comes on its input is written aside, made whole on
/// disk, put in place, and the directory's entry made whole; a file that is
/// already so is left alone.
pub(crate) fn write_root_file_command(remote_path: &str, mode: &str) -> String {
    let expected_mode = mode.trim_start_matches('0');
    format!(
        "sudo sh -eu -c 'dest=$1; mode=$2; want_mode=$3; dir=$(dirname \"$dest\"); mkdir -p \"$dir\"; tmp=$(mktemp \"$dest.XXXXXX\"); trap \"rm -f \\\"$tmp\\\"\" EXIT; cat >\"$tmp\"; if [ -f \"$dest\" ] && cmp -s \"$tmp\" \"$dest\"; then cur_mode=$(stat -c \"%a\" \"$dest\" 2>/dev/null || echo \"\"); if [ \"$cur_mode\" = \"$want_mode\" ]; then echo unchanged; exit 0; fi; fi; chmod \"$mode\" \"$tmp\"; sync \"$tmp\"; mv -f \"$tmp\" \"$dest\"; trap - EXIT; sync \"$dir\"; echo changed' _ {} {} {}",
        shell_quote(remote_path),
        shell_quote(mode),
        shell_quote(expected_mode),
    )
}

pub struct Tunnel {
    local_port: u16,
    child: Child,
}

impl Tunnel {
    pub async fn open(ssh_target: &str, remote_host: &str, remote_port: u16) -> Result<Self> {
        let local_port = free_local_port()?;
        let forward = format!("127.0.0.1:{local_port}:{remote_host}:{remote_port}");

        let mut child = Command::new(client())
            .args(tunnel_args(&forward, ssh_target))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("failed to open ssh tunnel to {ssh_target}"))?;

        for _ in 0..100 {
            if let Some(status) = child.try_wait()? {
                let output = child.wait_with_output().await?;
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "ssh tunnel to {ssh_target} ({remote_host}:{remote_port}) exited early ({status}): {}",
                    stderr.trim()
                );
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", local_port))
                .await
                .is_ok()
            {
                return Ok(Self { local_port, child });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let _ = child.kill().await;
        bail!("timed out waiting for ssh tunnel to {ssh_target} ({remote_host}:{remote_port})");
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub async fn close(mut self) {
        let _ = self.child.kill().await;
    }
}

fn free_local_port() -> Result<u16> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).context("failed to reserve a local TCP port")?;
    Ok(listener.local_addr()?.port())
}

pub fn shell_quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for ch in text.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::{SSH_BASE_ARGS, client, tunnel_args};

    /// What the computer's own ssh would use for `host`, with `args` given
    /// and the configuration a person may have, where a master is opened
    /// and shared for every host: ssh -G says it without connecting.
    fn used(args: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().expect("a directory");
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            format!(
                "Host *\n  ControlMaster auto\n  ControlPath {}\n  ControlPersist yes\n",
                dir.path().join("%C.sock").display()
            ),
        )
        .expect("a configuration");
        let output = std::process::Command::new(client())
            .arg("-G")
            .arg("-F")
            .arg(&config)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the computer's ssh runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.starts_with("controlmaster ") || line.starts_with("controlpath "))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_tunnel_takes_no_part_in_a_master_the_person_s_configuration_opens() {
        assert_eq!(
            used(&tunnel_args("127.0.0.1:7400:10.0.0.1:7400", "host")),
            ["controlmaster false"],
            "no master is opened or used, and no path to one is known"
        );
    }

    #[test]
    fn every_other_call_shares_the_installer_s_own_master_or_none() {
        let mut args = SSH_BASE_ARGS.to_vec();
        args.extend(["--", "host"]);
        let used = used(&args);
        #[cfg(unix)]
        assert!(
            used.iter().any(|line| line == "controlmaster auto")
                && used
                    .iter()
                    .any(|line| line.starts_with("controlpath /tmp/virtax-ssh-")),
            "the installer's own master, never the person's: {used:?}"
        );
        #[cfg(windows)]
        assert_eq!(used, ["controlmaster false"], "Windows' ssh shares none");
    }
}
