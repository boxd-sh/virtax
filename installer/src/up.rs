use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use virtax_cluster::proto::{Member, Membership};

use crate::control_api::{ControlSession, MemberKind, member_name_and_kind};
use crate::render::{
    RenderedCluster, RenderedControl, RenderedIngress, RenderedWorker, render_all,
};
use crate::spec::ClusterSpec;
use crate::ssh::{self, shell_quote};
use crate::state::ClusterState;

const INSTALL_NODE_SCRIPT: &str = include_str!("../node/install-node.sh");
const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(120);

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

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ProbeResult {
    /// Reasons requiring a restart/reload (and therefore a worker drain first).
    pub(crate) drain_reasons: Vec<String>,
    /// Reasons requiring only starting inactive services or mounting prerequisites.
    pub(crate) start_reasons: Vec<String>,
}

impl ProbeResult {
    pub(crate) fn is_up_to_date(&self) -> bool {
        self.drain_reasons.is_empty() && self.start_reasons.is_empty()
    }

    pub(crate) fn needs_drain(&self) -> bool {
        !self.drain_reasons.is_empty()
    }

    pub(crate) fn summary(&self) -> String {
        self.drain_reasons
            .iter()
            .chain(&self.start_reasons)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconcilePlan {
    pub(crate) workers_to_add: Vec<String>,
    pub(crate) workers_existing: Vec<String>,
    pub(crate) workers_to_remove: Vec<String>,
    pub(crate) ingress_to_add: Vec<String>,
    pub(crate) ingress_existing: Vec<String>,
    pub(crate) ingress_to_remove: Vec<String>,
}

pub(crate) fn plan_reconcile(spec: &ClusterSpec, members: &[Member]) -> ReconcilePlan {
    let mut member_workers = BTreeSet::new();
    let mut member_ingress = BTreeSet::new();
    for member in members {
        match member_name_and_kind(member) {
            Some((name, MemberKind::Worker)) => {
                member_workers.insert(name);
            }
            Some((name, MemberKind::Ingress)) => {
                member_ingress.insert(name);
            }
            None => {}
        }
    }

    let mut plan = ReconcilePlan::default();

    let mut spec_workers = BTreeSet::new();
    for node in &spec.worker {
        spec_workers.insert(node.name.as_str());
        if member_workers.contains(node.name.as_str()) {
            plan.workers_existing.push(node.name.clone());
        } else {
            plan.workers_to_add.push(node.name.clone());
        }
    }
    for existing in &member_workers {
        if !spec_workers.contains(existing) {
            plan.workers_to_remove.push((*existing).to_owned());
        }
    }

    let mut spec_ingress = BTreeSet::new();
    for node in &spec.ingress {
        spec_ingress.insert(node.name.as_str());
        if member_ingress.contains(node.name.as_str()) {
            plan.ingress_existing.push(node.name.clone());
        } else {
            plan.ingress_to_add.push(node.name.clone());
        }
    }
    for existing in &member_ingress {
        if !spec_ingress.contains(existing) {
            plan.ingress_to_remove.push((*existing).to_owned());
        }
    }

    plan
}

pub async fn run(
    cluster_path: &Path,
    state_dir: Option<&Path>,
    dry_run: bool,
    drain_timeout: Duration,
) -> Result<()> {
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

    let initial_nodes = session.nodes().await?;
    let plan = plan_reconcile(&spec, &initial_nodes.members);

    reconcile_workers(
        &spec,
        &rendered,
        &plan,
        base_url,
        &manifest.version,
        &session,
        drain_timeout,
    )
    .await?;
    reconcile_ingress(
        &spec,
        &rendered,
        &plan,
        base_url,
        &manifest.version,
        &session,
    )
    .await?;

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
        let probe = probe_control(&node.ssh, version, files)
            .await
            .with_context(|| format!("failed to probe control node '{}'", node.name))?;
        if probe.is_up_to_date() {
            println!(
                "virtax-install: control node '{}' is already up to date (release {version})",
                node.name
            );
            continue;
        }
        println!(
            "virtax-install: converging control node '{}' on {} ({})...",
            node.name,
            node.ssh,
            probe.summary()
        );
        let control_changed = ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/control.toml",
            &files.control_toml,
            "0600",
        )
        .await?;
        let console_changed = ssh::write_root_file(
            &node.ssh,
            "/etc/virtax/console.env",
            &files.console_env,
            "0644",
        )
        .await?;
        let mut restarts = Vec::new();
        if control_changed {
            restarts.push("virtax-control.service");
        }
        if console_changed {
            restarts.push("virtax-console.service");
        }
        run_node_installer(&node.ssh, "control", base_url, version, &restarts, false).await?;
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

async fn reconcile_workers(
    spec: &ClusterSpec,
    rendered: &RenderedCluster,
    plan: &ReconcilePlan,
    base_url: &str,
    version: &str,
    session: &ControlSession,
    drain_timeout: Duration,
) -> Result<()> {
    let by_name: BTreeMap<&str, (&crate::spec::WorkerNode, &RenderedWorker)> = spec
        .worker
        .iter()
        .zip(&rendered.workers)
        .map(|(node, files)| (node.name.as_str(), (node, files)))
        .collect();

    // 1. Add and join new workers first so capacity is online before draining any existing or removed worker.
    for name in &plan.workers_to_add {
        let &(node, files) = by_name
            .get(name.as_str())
            .with_context(|| format!("worker '{name}' missing from cluster spec"))?;
        println!(
            "virtax-install: adding worker node '{}' on {}...",
            node.name, node.ssh
        );
        let restarts = write_worker_configs(&node.ssh, files).await?;
        run_node_installer(&node.ssh, "worker", base_url, version, &restarts, false).await?;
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
        session
            .wait_for_worker_ready(&node.name, WORKER_READY_TIMEOUT)
            .await?;
        println!("  worker '{}' is healthy and ready", node.name);
    }

    // 2. Converge existing workers one by one, skipping unchanged ones and draining before any upgrade/restart.
    for name in &plan.workers_existing {
        let &(node, files) = by_name
            .get(name.as_str())
            .with_context(|| format!("worker '{name}' missing from cluster spec"))?;
        let probe = probe_worker(&node.ssh, version, files)
            .await
            .with_context(|| format!("failed to probe worker node '{}'", node.name))?;
        if probe.is_up_to_date() {
            println!(
                "virtax-install: worker '{}' is already up to date (release {version})",
                node.name
            );
            continue;
        }

        if probe.needs_drain() {
            println!(
                "virtax-install: upgrading worker '{}' on {} ({})...",
                node.name,
                node.ssh,
                probe.summary()
            );

            let current_nodes = session.nodes().await?;
            let was_serving = current_nodes
                .members
                .iter()
                .find(|member| {
                    member_name_and_kind(member) == Some((node.name.as_str(), MemberKind::Worker))
                })
                .is_some_and(|member| member.membership() == Membership::Serving);

            session.drain_and_wait(&node.name, drain_timeout).await?;

            let restarts = write_worker_configs(&node.ssh, files).await?;
            run_node_installer(&node.ssh, "worker", base_url, version, &restarts, true).await?;
            wait_for_tcp(
                &node.ssh,
                &node.at.to_string(),
                virtax_cluster::ports::WORKERS,
                &node.name,
            )
            .await?;
            session
                .wait_for_worker_ready(&node.name, WORKER_READY_TIMEOUT)
                .await?;

            if was_serving {
                session.undrain_worker(&node.name).await?;
                println!("  undrained worker '{}'", node.name);
            } else {
                println!(
                    "  worker '{}' was already drained before rollout; leaving it drained (run 'vx node undrain {}' to return it to service)",
                    node.name, node.name
                );
            }
        } else {
            println!(
                "virtax-install: converging worker '{}' on {} ({})...",
                node.name,
                node.ssh,
                probe.summary()
            );
            run_node_installer(&node.ssh, "worker", base_url, version, &[], false).await?;
            wait_for_tcp(
                &node.ssh,
                &node.at.to_string(),
                virtax_cluster::ports::WORKERS,
                &node.name,
            )
            .await?;
            session
                .wait_for_worker_ready(&node.name, WORKER_READY_TIMEOUT)
                .await?;
        }
    }

    // 3. Drain and leave workers removed from cluster.toml.
    for name in &plan.workers_to_remove {
        println!("virtax-install: removing worker '{name}' (no longer in cluster.toml)...");
        session.drain_and_wait(name, drain_timeout).await?;
        if session.leave(name).await? {
            println!("  worker '{name}' left cluster");
        } else {
            println!("  worker '{name}' was already removed from cluster");
        }
    }

    Ok(())
}

async fn write_worker_configs(target: &str, files: &RenderedWorker) -> Result<Vec<&'static str>> {
    let worker_toml_changed = ssh::write_root_file(
        target,
        "/etc/virtax/worker.toml",
        &files.worker_toml,
        "0600",
    )
    .await?;
    let storage_toml_changed = ssh::write_root_file(
        target,
        "/etc/virtax/storage.toml",
        &files.storage_toml,
        "0600",
    )
    .await?;
    let worker_env_changed =
        ssh::write_root_file(target, "/etc/virtax/worker.env", &files.worker_env, "0644").await?;

    let mut restarts = Vec::new();
    if storage_toml_changed {
        restarts.push("virtax-storage.service");
    }
    if worker_toml_changed || worker_env_changed {
        restarts.push("virtax-worker.service");
    }
    Ok(restarts)
}

async fn reconcile_ingress(
    spec: &ClusterSpec,
    rendered: &RenderedCluster,
    plan: &ReconcilePlan,
    base_url: &str,
    version: &str,
    session: &ControlSession,
) -> Result<()> {
    let by_name: BTreeMap<&str, (&crate::spec::IngressNode, &RenderedIngress)> = spec
        .ingress
        .iter()
        .zip(&rendered.ingress)
        .map(|(node, files)| (node.name.as_str(), (node, files)))
        .collect();

    for name in &plan.ingress_to_add {
        let &(node, files) = by_name
            .get(name.as_str())
            .with_context(|| format!("ingress '{name}' missing from cluster spec"))?;
        println!(
            "virtax-install: adding ingress node '{}' on {}...",
            node.name, node.ssh
        );
        let restarts = write_ingress_configs(&node.ssh, files).await?;
        run_node_installer(&node.ssh, "ingress", base_url, version, &restarts, false).await?;

        let joined = session.join_ingress(&node.name, &node.at).await?;
        if joined {
            println!("  joined ingress '{}' to cluster", node.name);
        } else {
            println!("  ingress '{}' is already a cluster member", node.name);
        }
    }

    for name in &plan.ingress_existing {
        let &(node, files) = by_name
            .get(name.as_str())
            .with_context(|| format!("ingress '{name}' missing from cluster spec"))?;
        let probe = probe_ingress(&node.ssh, version, files)
            .await
            .with_context(|| format!("failed to probe ingress node '{}'", node.name))?;
        if probe.is_up_to_date() {
            println!(
                "virtax-install: ingress '{}' is already up to date (release {version})",
                node.name
            );
            continue;
        }
        println!(
            "virtax-install: converging ingress node '{}' on {} ({})...",
            node.name,
            node.ssh,
            probe.summary()
        );
        let restarts = write_ingress_configs(&node.ssh, files).await?;
        run_node_installer(&node.ssh, "ingress", base_url, version, &restarts, false).await?;
    }

    for name in &plan.ingress_to_remove {
        println!("virtax-install: removing ingress '{name}' (no longer in cluster.toml)...");
        if session.leave(name).await? {
            println!("  ingress '{name}' left cluster");
        } else {
            println!("  ingress '{name}' was already removed from cluster");
        }
    }

    Ok(())
}

async fn write_ingress_configs(target: &str, files: &RenderedIngress) -> Result<Vec<&'static str>> {
    let ingress_toml_changed = ssh::write_root_file(
        target,
        "/etc/virtax/ingress.toml",
        &files.ingress_toml,
        "0600",
    )
    .await?;
    let ingress_env_changed = ssh::write_root_file(
        target,
        "/etc/virtax/ingress.env",
        &files.ingress_env,
        "0644",
    )
    .await?;
    let mut restarts = Vec::new();
    if ingress_toml_changed || ingress_env_changed {
        restarts.push("virtax-ingress.service");
    }
    Ok(restarts)
}

async fn run_node_installer(
    target: &str,
    role: &str,
    base_url: &str,
    version: &str,
    restarts: &[&str],
    drained: bool,
) -> Result<()> {
    let mut cmd = format!(
        "sudo bash -s -- --role {} --base-url {} --version {}",
        shell_quote(role),
        shell_quote(base_url),
        shell_quote(version)
    );
    for service in restarts {
        cmd.push_str(" --restart ");
        cmd.push_str(&shell_quote(service));
    }
    if drained {
        cmd.push_str(" --drained");
    }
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

pub(crate) fn sha256_hex(contents: &str) -> String {
    let digest = Sha256::digest(contents.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn file_check_snippet(path: &str, contents: &str, mode: &str, label: &str) -> String {
    let expected_sum = sha256_hex(contents);
    let expected_mode = mode.trim_start_matches('0');
    format!(
        "check_file {} {} {} {}\n",
        shell_quote(path),
        shell_quote(&expected_sum),
        shell_quote(expected_mode),
        shell_quote(label),
    )
}

const PROBE_HELPERS: &str = r#"set -eu
check_file() {
    path=$1
    want_sum=$2
    want_mode=$3
    label=$4
    if [ ! -f "$path" ]; then
        echo "drain:$label missing"
        return
    fi
    cur_sum=$(sha256sum "$path" | awk '{print $1}')
    cur_mode=$(stat -c '%a' "$path" 2>/dev/null || echo "")
    if [ "$cur_sum" != "$want_sum" ] || [ "$cur_mode" != "$want_mode" ]; then
        echo "drain:$label changed"
    fi
}
check_stamp() {
    stamp=$1
    want=$2
    label=$3
    if [ ! -f "$stamp" ]; then
        echo "drain:$label not installed"
        return
    fi
    cur=$(cat "$stamp" 2>/dev/null || echo "")
    if [ "$cur" != "$want" ]; then
        echo "drain:$label $cur -> $want"
    fi
}
check_service() {
    unit=$1
    if ! systemctl is-active --quiet "$unit" 2>/dev/null; then
        echo "start:$unit inactive"
    fi
}
"#;

pub(crate) fn control_probe_script(version: &str, files: &RenderedControl) -> String {
    let mut script = String::from(PROBE_HELPERS);
    script.push_str(&file_check_snippet(
        "/etc/virtax/control.toml",
        &files.control_toml,
        "0600",
        "control.toml",
    ));
    script.push_str(&file_check_snippet(
        "/etc/virtax/console.env",
        &files.console_env,
        "0644",
        "console.env",
    ));
    script.push_str(&format!(
        "check_stamp /var/lib/virtax/installed-server-version-control {} 'server release'\n",
        shell_quote(version)
    ));
    script.push_str(
        "[ -x /usr/local/bin/virtax-control ] && [ -x /usr/local/bin/virtax-console ] || echo 'drain:control binaries missing'\n",
    );
    script.push_str("check_service virtax-control.service\n");
    script.push_str("check_service virtax-console.service\n");
    script
}

pub(crate) fn worker_probe_script(version: &str, files: &RenderedWorker) -> String {
    let mut script = String::from(PROBE_HELPERS);
    script.push_str(&file_check_snippet(
        "/etc/virtax/worker.toml",
        &files.worker_toml,
        "0600",
        "worker.toml",
    ));
    script.push_str(&file_check_snippet(
        "/etc/virtax/storage.toml",
        &files.storage_toml,
        "0600",
        "storage.toml",
    ));
    script.push_str(&file_check_snippet(
        "/etc/virtax/worker.env",
        &files.worker_env,
        "0644",
        "worker.env",
    ));
    script.push_str(&format!(
        "check_stamp /var/lib/virtax/installed-server-version-worker {} 'server release'\n",
        shell_quote(version)
    ));
    script.push_str(
        "[ -x /usr/local/bin/virtax-worker ] && [ -x /usr/local/bin/virtax-vmm ] && [ -f \"/lib/modules/$(uname -r)/extra/virtax_host.ko\" ] || echo 'drain:worker binaries or kmod missing'\n",
    );
    script.push_str(&format!(
        "check_stamp /var/lib/virtax/installed-guest-version {} 'guest bundle'\n",
        shell_quote(version)
    ));
    script.push_str(
        "[ -f /usr/share/virtax/guest/manifest ] || echo 'drain:guest manifest missing'\n",
    );
    script.push_str(
        "grep -q '^virtax_host ' /proc/modules || echo 'drain:virtax_host module not loaded'\n",
    );
    script.push_str("mountpoint -q /sys/fs/bpf || echo 'start:/sys/fs/bpf not mounted'\n");
    script.push_str("check_service virtax-storage.service\n");
    script.push_str("check_service virtax-worker.service\n");
    script
}

pub(crate) fn ingress_probe_script(version: &str, files: &RenderedIngress) -> String {
    let mut script = String::from(PROBE_HELPERS);
    script.push_str(&file_check_snippet(
        "/etc/virtax/ingress.toml",
        &files.ingress_toml,
        "0600",
        "ingress.toml",
    ));
    script.push_str(&file_check_snippet(
        "/etc/virtax/ingress.env",
        &files.ingress_env,
        "0644",
        "ingress.env",
    ));
    script.push_str(&format!(
        "check_stamp /var/lib/virtax/installed-server-version-ingress {} 'server release'\n",
        shell_quote(version)
    ));
    script
        .push_str("[ -x /usr/local/bin/virtax-ingress ] || echo 'drain:ingress binary missing'\n");
    script.push_str("mountpoint -q /sys/fs/bpf || echo 'start:/sys/fs/bpf not mounted'\n");
    script.push_str("check_service virtax-ingress.service\n");
    script
}

pub(crate) fn parse_probe_output(stdout: &str) -> ProbeResult {
    let mut result = ProbeResult::default();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(reason) = trimmed.strip_prefix("drain:") {
            result.drain_reasons.push(reason.to_owned());
        } else if let Some(reason) = trimmed.strip_prefix("start:") {
            result.start_reasons.push(reason.to_owned());
        }
    }
    result
}

async fn probe_control(
    target: &str,
    version: &str,
    files: &RenderedControl,
) -> Result<ProbeResult> {
    let script = control_probe_script(version, files);
    let output = ssh::run_stdin(target, "sudo sh -s", script.as_bytes()).await?;
    Ok(parse_probe_output(&output.stdout))
}

async fn probe_worker(target: &str, version: &str, files: &RenderedWorker) -> Result<ProbeResult> {
    let script = worker_probe_script(version, files);
    let output = ssh::run_stdin(target, "sudo sh -s", script.as_bytes()).await?;
    Ok(parse_probe_output(&output.stdout))
}

async fn probe_ingress(
    target: &str,
    version: &str,
    files: &RenderedIngress,
) -> Result<ProbeResult> {
    let script = ingress_probe_script(version, files);
    let output = ssh::run_stdin(target, "sudo sh -s", script.as_bytes()).await?;
    Ok(parse_probe_output(&output.stdout))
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
