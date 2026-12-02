use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::control_api::ControlSession;
use crate::render::{RenderedCluster, render_all};
use crate::spec::ClusterSpec;
use crate::ssh::{self, shell_quote};
use crate::state::ClusterState;

const INSTALL_NODE_SCRIPT: &str = include_str!("../node/install-node.sh");

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseManifest {
    pub(crate) version: String,
    /// The one kernel a release from before `kernel_releases` was built for.
    #[serde(default)]
    kernel_release: Option<String>,
    #[serde(default)]
    kernel_releases: Vec<String>,
    #[allow(dead_code)]
    guest_library: String,
}

impl ReleaseManifest {
    /// The kernels this release carries the host module for.
    pub(crate) fn kernels(&self) -> Vec<String> {
        if self.kernel_releases.is_empty() {
            self.kernel_release.iter().cloned().collect()
        } else {
            self.kernel_releases.clone()
        }
    }
}

/// The worker's check that the running kernel is one this release carries the host module for.
pub(crate) fn kernel_check(version: &str, kernels: &[String]) -> String {
    let allowed = kernels
        .iter()
        .map(|kernel| shell_quote(kernel))
        .collect::<Vec<_>>()
        .join("|");
    let named = kernels.join(", ");
    let refusal = shell_quote(&format!(
        "and release {version} has the host module only for kernels {named}"
    ));
    format!(
        r#"running=$(uname -r)
case "$running" in {allowed}) ;; *) echo "this host runs kernel $running, "{refusal} >&2; exit 1 ;; esac
"#
    )
}

pub async fn run(cluster_path: &Path, state_dir: Option<&Path>, dry_run: bool) -> Result<()> {
    let spec = ClusterSpec::load(cluster_path)?;
    let state_path = match state_dir {
        Some(path) => path.to_path_buf(),
        None => default_state_dir(cluster_path),
    };

    let need_default_ca = spec.cluster.issuers.is_empty();
    let mut state = ClusterState::load_or_init(&state_path, need_default_ca)?;
    let rendered = render_all(&spec, &state)?;

    if dry_run {
        print_dry_run(&spec, &state, &rendered);
        return Ok(());
    }

    let base_url = spec.release.url.trim_end_matches('/');
    let manifest = fetch_manifest(base_url, &spec.release.version).await?;
    println!(
        "virtax-install: target release {} (worker kernels {})",
        manifest.version,
        manifest.kernels().join(", ")
    );

    preflight(&spec, &manifest).await?;

    install_controls(&spec, &rendered, base_url, &manifest.version).await?;
    ensure_operator_key(&spec, &mut state).await?;

    let api_key = state
        .api_key
        .as_deref()
        .context("operator API key was not initialized")?;

    let session = ControlSession::connect_leader(&spec.control, api_key).await?;
    println!(
        "virtax-install: connected to control plane leader {}",
        session.leader_name()
    );

    install_workers(&spec, &rendered, base_url, &manifest.version, &session).await?;
    install_ingress(&spec, &rendered, base_url, &manifest.version, &session).await?;

    let nodes = session.nodes().await?;
    session.close().await;

    print_summary(&spec, &state, &manifest, nodes.members.len());
    Ok(())
}

fn default_state_dir(cluster_path: &Path) -> PathBuf {
    cluster_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(".virtax-state")
}

async fn fetch_manifest(base_url: &str, requested_version: &str) -> Result<ReleaseManifest> {
    let client = reqwest::Client::new();
    let version = if requested_version == "latest" {
        let url = format!("{base_url}/releases/latest");
        let text = client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("failed to fetch {url}"))?
            .error_for_status()
            .with_context(|| format!("unexpected HTTP status fetching {url}"))?
            .text()
            .await
            .with_context(|| format!("failed to read {url}"))?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            bail!("{url} returned an empty version");
        }
        trimmed.to_owned()
    } else {
        requested_version.to_owned()
    };

    let manifest_url = format!("{base_url}/releases/{version}/manifest.json");
    let manifest: ReleaseManifest = client
        .get(&manifest_url)
        .send()
        .await
        .with_context(|| format!("failed to fetch {manifest_url}"))?
        .error_for_status()
        .with_context(|| format!("unexpected HTTP status fetching {manifest_url}"))?
        .json()
        .await
        .with_context(|| format!("failed to parse {manifest_url}"))?;

    if manifest.version != version {
        bail!(
            "manifest version mismatch at {manifest_url}: expected {version:?}, got {:?}",
            manifest.version
        );
    }
    Ok(manifest)
}

async fn preflight(spec: &ClusterSpec, manifest: &ReleaseManifest) -> Result<()> {
    println!("virtax-install: running preflight checks over SSH...");
    let mut checks = tokio::task::JoinSet::new();

    for node in &spec.control {
        let name = node.name.clone();
        let target = node.ssh.clone();
        checks.spawn(async move { preflight_host(&name, &target, None).await });
    }
    for node in &spec.worker {
        let name = node.name.clone();
        let target = node.ssh.clone();
        let check = kernel_check(&manifest.version, &manifest.kernels());
        checks.spawn(async move { preflight_host(&name, &target, Some(&check)).await });
    }
    for node in &spec.ingress {
        let name = node.name.clone();
        let target = node.ssh.clone();
        checks.spawn(async move { preflight_host(&name, &target, None).await });
    }

    // Every node is checked before any is changed, and every failure is named, not only the first.
    let mut failed = Vec::new();
    while let Some(joined) = checks.join_next().await {
        if let Err(error) = joined.context("preflight task panicked")? {
            failed.push(format!("{error:#}"));
        }
    }
    preflight_refusal(failed)
}

/// One refusal naming every node the preflight found wrong, or none.
pub(crate) fn preflight_refusal(mut failed: Vec<String>) -> Result<()> {
    if failed.is_empty() {
        return Ok(());
    }
    failed.sort();
    bail!(
        "preflight refused the rollout before any node was changed:\n  {}",
        failed.join("\n  ")
    )
}

async fn preflight_host(name: &str, target: &str, worker_kernel: Option<&str>) -> Result<()> {
    let mut script = String::from(
        r#"set -eu
sudo -n true >/dev/null 2>&1 || { echo "passwordless sudo is required" >&2; exit 1; }
arch=$(uname -m)
[ "$arch" = "x86_64" ] || { echo "unsupported architecture: $arch (need x86_64)" >&2; exit 1; }
os_id=$(. /etc/os-release && echo "${ID:-}")
case "$os_id" in ubuntu|debian) ;; *) echo "unsupported OS: $os_id (need ubuntu or debian)" >&2; exit 1 ;; esac
command -v systemctl >/dev/null 2>&1 || { echo "systemd (systemctl) is required" >&2; exit 1; }
"#,
    );

    if let Some(kernel_check) = worker_kernel {
        script.push_str(
            r#"[ -e /dev/kvm ] || { echo "/dev/kvm is missing on worker host" >&2; exit 1; }
"#,
        );
        script.push_str(kernel_check);
    }

    ssh::run_stdin(target, "sh -s", script.as_bytes())
        .await
        .with_context(|| format!("preflight failed on node '{name}' ({target})"))?;
    println!("  ok: {name} ({target})");
    Ok(())
}

async fn install_controls(
    spec: &ClusterSpec,
    rendered: &RenderedCluster,
    base_url: &str,
    version: &str,
) -> Result<()> {
    for (node, files) in spec.control.iter().zip(&rendered.controls) {
        println!(
            "virtax-install: installing control node '{}' on {}...",
            node.name, node.ssh
        );
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/control.toml",
            &files.control_toml,
            "0600",
        )
        .await?;
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/console.env",
            &files.console_env,
            "0644",
        )
        .await?;
        run_node_installer(&node.ssh, "control", base_url, version).await?;
        wait_for_tcp(&node.ssh, &node.at, virtax_control_api::PORT, &node.name).await?;
    }
    Ok(())
}

async fn ensure_operator_key(spec: &ClusterSpec, state: &mut ClusterState) -> Result<()> {
    if state.api_key.is_some() {
        return Ok(());
    }
    let first = spec
        .control
        .first()
        .context("cluster has no control nodes")?;
    println!(
        "virtax-install: minting operator API key on '{}'...",
        first.name
    );

    let cmd = r#"sudo bash -euo pipefail -c '
for _ in $(seq 1 60); do
    if key=$(/usr/local/bin/virtax-control --config /etc/virtax/control.toml key --name virtax-install 2>/dev/null) && [ -n "$key" ]; then
        printf "%s\n" "$key"
        exit 0
    fi
    sleep 1
done
echo "failed to mint operator API key via virtax-control" >&2
exit 1
'"#;
    let output = ssh::run(&first.ssh, cmd)
        .await
        .with_context(|| format!("failed to mint operator API key on '{}'", first.name))?;
    let key = output.stdout.trim();
    if key.is_empty() {
        bail!("virtax-control returned an empty operator API key");
    }
    state.save_api_key(key)?;
    println!(
        "  saved operator API key to {}",
        state.api_key_path().display()
    );
    Ok(())
}

async fn install_workers(
    spec: &ClusterSpec,
    rendered: &RenderedCluster,
    base_url: &str,
    version: &str,
    session: &ControlSession,
) -> Result<()> {
    for (node, files) in spec.worker.iter().zip(&rendered.workers) {
        println!(
            "virtax-install: installing worker node '{}' on {}...",
            node.name, node.ssh
        );
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/worker.toml",
            &files.worker_toml,
            "0600",
        )
        .await?;
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/storage.toml",
            &files.storage_toml,
            "0600",
        )
        .await?;
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/worker.env",
            &files.worker_env,
            "0644",
        )
        .await?;
        run_node_installer(&node.ssh, "worker", base_url, version).await?;
        wait_for_tcp(
            &node.ssh,
            &node.at.to_string(),
            virtax_cluster::ports::WORKERS,
            &node.name,
        )
        .await?;

        let joined = session
            .join_worker(&node.name, &node.at.to_string())
            .await?;
        if joined {
            println!("  joined worker '{}' to cluster", node.name);
        } else {
            println!("  worker '{}' is already a cluster member", node.name);
        }
    }
    Ok(())
}

async fn install_ingress(
    spec: &ClusterSpec,
    rendered: &RenderedCluster,
    base_url: &str,
    version: &str,
    session: &ControlSession,
) -> Result<()> {
    for (node, files) in spec.ingress.iter().zip(&rendered.ingress) {
        println!(
            "virtax-install: installing ingress node '{}' on {}...",
            node.name, node.ssh
        );
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/ingress.toml",
            &files.ingress_toml,
            "0600",
        )
        .await?;
        ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/ingress.env",
            &files.ingress_env,
            "0644",
        )
        .await?;
        run_node_installer(&node.ssh, "ingress", base_url, version).await?;

        let joined = session.join_ingress(&node.name, &node.at).await?;
        if joined {
            println!("  joined ingress '{}' to cluster", node.name);
        } else {
            println!("  ingress '{}' is already a cluster member", node.name);
        }
    }
    Ok(())
}

async fn run_node_installer(target: &str, role: &str, base_url: &str, version: &str) -> Result<()> {
    let cmd = format!(
        "sudo bash -s -- --role {} --base-url {} --version {}",
        shell_quote(role),
        shell_quote(base_url),
        shell_quote(version)
    );
    let output = ssh::run_stdin(target, &cmd, INSTALL_NODE_SCRIPT.as_bytes())
        .await
        .with_context(|| format!("install-node.sh ({role}) failed on {target}"))?;
    for line in output.stdout.lines() {
        if !line.trim().is_empty() {
            println!("  {line}");
        }
    }
    Ok(())
}

async fn wait_for_tcp(target: &str, host: &str, port: u16, node_name: &str) -> Result<()> {
    let cmd = format!(
        "sh -eu -c 'host=$1; port=$2; for _ in $(seq 1 120); do out=$(ss -ltn); if printf \"%s\\n\" \"$out\" | grep -qE \"(^|[[:space:]])(\\[?$host\\]?|\\*|0\\.0\\.0\\.0|\\[::\\]):$port([[:space:]]|$)\"; then exit 0; fi; sleep 0.5; done; echo \"timed out waiting for $host:$port\" >&2; exit 1' _ {} {port}",
        shell_quote(host),
    );
    ssh::run(target, &cmd)
        .await
        .with_context(|| format!("node '{node_name}' did not listen on {host}:{port}"))?;
    Ok(())
}

fn print_dry_run(spec: &ClusterSpec, state: &ClusterState, rendered: &RenderedCluster) {
    println!("virtax-install dry run succeeded!");
    println!("  release: {} ({})", spec.release.url, spec.release.version);
    println!("  state:   {}", state.dir().display());
    println!("  control: {} node(s)", rendered.controls.len());
    println!("  worker:  {} node(s)", rendered.workers.len());
    println!("  ingress: {} node(s)", rendered.ingress.len());
}

fn print_summary(
    spec: &ClusterSpec,
    state: &ClusterState,
    manifest: &ReleaseManifest,
    member_count: usize,
) {
    println!();
    println!("Virtax {} is up!", manifest.version);
    println!("  control nodes: {}", spec.control.len());
    println!("  joined learners: {member_count}");
    println!("  state directory: {}", state.dir().display());
    println!("  operator API key: {}", state.api_key_path().display());
    if let Some(first) = spec.control.first() {
        println!("  control API: {}:{}", first.at, virtax_control_api::PORT);
        if let Ok(console_addr) = first.console_listen_addr() {
            println!("  web console: http://{console_addr}");
        }
    }
}
