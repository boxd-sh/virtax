#[cfg(test)]
mod boxd_kernel_tests;
mod control_api;
#[cfg(test)]
mod kernels_tests;
mod render;
mod spec;
mod ssh;
mod state;
#[cfg(test)]
mod tests;
mod up;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

const EXAMPLE_CLUSTER: &str = include_str!("../cluster.example.toml");

const ROOT_AFTER_HELP: &str = "\
Quickstart:
  1. Generate a documented starter config:
       virtax-install init
  2. Edit cluster.toml with your hosts and NVMe-oF storage.
  3. Validate locally without touching any servers:
       virtax-install up cluster.toml --dry-run
  4. Provision or update the cluster (idempotent):
       virtax-install up cluster.toml

Requirements:
  - Target hosts: Ubuntu/Debian x86_64 with systemd
  - Access: non-interactive SSH (~/.ssh/config, ssh-agent, ProxyJump) and passwordless sudo
  - Workers: /dev/kvm, NVMe-oF storage, and an Ubuntu kernel the release carries virtax_host.ko for

State & Releases:
  - Generated cluster secrets (kek, node-key, default CA, operator api-key) are saved in
    .virtax-state/ next to cluster.toml (mode 0700/0600; keep out of git).
  - Prebuilt server and guest bundles default to https://storage.googleapis.com/virtax-releases.";

const UP_AFTER_HELP: &str = "\
Rollout sequence:
  1. Validate cluster.toml and every rendered Virtax node config locally.
  2. Preflight all hosts over SSH in parallel (OS, arch, sudo, KVM, worker kernel match).
  3. Install & start control nodes (virtax-control + virtax-console) and mint an operator API key.
  4. Tunnel to the Raft leader over SSH (works with private-network control planes).
  5. Install & start workers (virtax-storage + virtax-worker + virtax_host.ko) and ingress nodes,
     then join each learner to the cluster via Cluster/Join.

Re-running `up` is idempotent and can be used to apply config changes, add nodes, or roll out
a new release version.";

#[derive(Parser)]
#[command(
    name = "virtax-install",
    about = "Install and configure a Virtax cluster on Ubuntu/Debian servers over SSH",
    after_help = ROOT_AFTER_HELP
)]
struct Flags {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a documented starter cluster.toml template
    Init {
        /// Destination file path
        #[arg(default_value = "cluster.toml")]
        path: PathBuf,
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
    /// Install or converge a Virtax cluster from cluster.toml (idempotent)
    #[command(after_help = UP_AFTER_HELP)]
    Up {
        /// Path to the cluster specification TOML file
        cluster: PathBuf,
        /// Directory for generated cluster secrets and operator API key (defaults to .virtax-state/ beside cluster.toml)
        #[arg(long)]
        state: Option<PathBuf>,
        /// Validate cluster.toml, initialize state, and render node configs without touching remote hosts
        #[arg(long)]
        dry_run: bool,
    },
}

pub fn write_starter_config(path: &Path, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!(
            "{} already exists (pass --force to overwrite)",
            path.display()
        );
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    std::fs::write(path, EXAMPLE_CLUSTER)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    virtax_program::logs();
    let _ = rustls::crypto::ring::default_provider().install_default();

    let flags = Flags::parse();
    let result = match flags.command {
        Command::Init { path, force } => write_starter_config(&path, force).map(|()| {
            println!("Wrote starter cluster config to {}", path.display());
            println!(
                "Edit it with your hosts and NVMe-oF storage, then run:\n  virtax-install up {} --dry-run",
                path.display()
            );
        }),
        Command::Up {
            cluster,
            state,
            dry_run,
        } => up::run(&cluster, state.as_deref(), dry_run).await,
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
