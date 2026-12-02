use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tonic::metadata::MetadataValue;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request};
use virtax_cluster::proto::{
    Health, Ingress, Learner, Member, Membership, Placement, Worker, learner,
};
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::cluster::{
    DrainRequest, JoinRequest, LeaveRequest, NodesAnswer, NodesRequest, UndrainRequest,
};
use virtax_control_api::machine::ListRequest;
use virtax_control_api::machine::machine_client::MachineClient;

use crate::spec::ControlNode;
use crate::ssh::Tunnel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    Worker,
    Ingress,
}

pub fn member_name_and_kind(member: &Member) -> Option<(&str, MemberKind)> {
    match member.node.as_ref()?.kind.as_ref()? {
        learner::Kind::Worker(worker) => Some((worker.name.as_str(), MemberKind::Worker)),
        learner::Kind::Ingress(ingress) => Some((ingress.name.as_str(), MemberKind::Ingress)),
    }
}

/// Mirrors `virtax_cluster::apply::place::takes_machines` for workers.
pub fn is_worker_available_for_placement(member: &Member) -> bool {
    matches!(member_name_and_kind(member), Some((_, MemberKind::Worker)))
        && member.membership() == Membership::Serving
        && member.health() == Health::Alive
        && member
            .placement
            .is_none_or(|placement| placement == Placement::Included as i32)
}

/// Verifies that draining `name` can make progress before initiating `Cluster/Drain`.
pub fn check_can_drain_worker(
    name: &str,
    members: &[Member],
    machines_on_worker: &[String],
) -> Result<()> {
    if machines_on_worker.is_empty() {
        return Ok(());
    }
    let listed = format_machine_list(machines_on_worker);
    if let Some(target) = members
        .iter()
        .find(|member| member_name_and_kind(member) == Some((name, MemberKind::Worker)))
        && target.health() == Health::Dead
    {
        bail!(
            "cannot drain dead worker '{name}': {} machine(s) ({listed}) are still placed on it; bring the worker back online or stop/remove those machines first",
            machines_on_worker.len()
        );
    }

    let other_available = members.iter().any(|member| {
        member_name_and_kind(member).is_some_and(|(other, kind)| {
            kind == MemberKind::Worker && other != name && is_worker_available_for_placement(member)
        })
    });
    if !other_available {
        bail!(
            "cannot drain worker '{name}': {} machine(s) ({listed}) are on it and no other serving, included, alive worker is available to receive them",
            machines_on_worker.len()
        );
    }
    Ok(())
}

fn format_machine_list(ids: &[String]) -> String {
    const LIMIT: usize = 5;
    if ids.len() <= LIMIT {
        ids.join(", ")
    } else {
        format!("{}, +{} more", ids[..LIMIT].join(", "), ids.len() - LIMIT)
    }
}

pub struct ControlSession {
    leader_name: String,
    tunnel: Tunnel,
    api_key: String,
}

impl ControlSession {
    pub async fn connect_leader(controls: &[ControlNode], api_key: &str) -> Result<Self> {
        let first = controls
            .first()
            .context("cluster has no control nodes to connect to")?;
        let tunnel = Tunnel::open(&first.ssh, &first.at, virtax_control_api::PORT).await?;

        let leader_name = wait_for_leader(tunnel.local_port(), api_key).await?;
        if leader_name == first.name {
            return Ok(Self {
                leader_name,
                tunnel,
                api_key: api_key.to_owned(),
            });
        }

        tunnel.close().await;
        let leader = controls
            .iter()
            .find(|node| node.name == leader_name)
            .with_context(|| {
                format!("cluster reported leader '{leader_name}', which is not in cluster.toml")
            })?;
        let leader_tunnel = Tunnel::open(&leader.ssh, &leader.at, virtax_control_api::PORT).await?;
        Ok(Self {
            leader_name,
            tunnel: leader_tunnel,
            api_key: api_key.to_owned(),
        })
    }

    pub fn leader_name(&self) -> &str {
        &self.leader_name
    }

    pub async fn nodes(&self) -> Result<NodesAnswer> {
        nodes_on_port(self.tunnel.local_port(), &self.api_key).await
    }

    pub async fn join_worker(&self, name: &str, at: &str) -> Result<bool> {
        self.join(
            name,
            Learner {
                kind: Some(learner::Kind::Worker(Worker {
                    name: name.to_owned(),
                    at: at.to_owned(),
                })),
            },
        )
        .await
    }

    pub async fn join_ingress(&self, name: &str, at: &str) -> Result<bool> {
        self.join(
            name,
            Learner {
                kind: Some(learner::Kind::Ingress(Ingress {
                    name: name.to_owned(),
                    at: at.to_owned(),
                })),
            },
        )
        .await
    }

    async fn join(&self, name: &str, learner: Learner) -> Result<bool> {
        let current = self.nodes().await?;
        let already_joined = current.members.iter().any(|member| {
            member_name_and_kind(member).is_some_and(|(existing, _)| existing == name)
        });
        if already_joined {
            return Ok(false);
        }

        let mut client = cluster_client_on_port(self.tunnel.local_port()).await?;
        let request = authorized_request(
            JoinRequest {
                node: Some(learner),
            },
            &self.api_key,
        )?;
        match client.join(request).await {
            Ok(_) => Ok(true),
            Err(status) if status.code() == Code::AlreadyExists => Ok(false),
            Err(status) => bail!("Cluster/Join failed for '{name}': {status}"),
        }
    }

    pub async fn drain_worker(&self, name: &str) -> Result<Member> {
        let mut client = cluster_client_on_port(self.tunnel.local_port()).await?;
        let request = authorized_request(
            DrainRequest {
                node: name.to_owned(),
            },
            &self.api_key,
        )?;
        let response = client
            .drain(request)
            .await
            .with_context(|| format!("Cluster/Drain failed for worker '{name}'"))?;
        Ok(response.into_inner())
    }

    pub async fn undrain_worker(&self, name: &str) -> Result<Member> {
        let mut client = cluster_client_on_port(self.tunnel.local_port()).await?;
        let request = authorized_request(
            UndrainRequest {
                node: name.to_owned(),
            },
            &self.api_key,
        )?;
        let response = client
            .undrain(request)
            .await
            .with_context(|| format!("Cluster/Undrain failed for worker '{name}'"))?;
        Ok(response.into_inner())
    }

    pub async fn leave(&self, name: &str) -> Result<bool> {
        let mut client = cluster_client_on_port(self.tunnel.local_port()).await?;
        let request = authorized_request(
            LeaveRequest {
                node: name.to_owned(),
            },
            &self.api_key,
        )?;
        match client.leave(request).await {
            Ok(_) => Ok(true),
            Err(status) if status.code() == Code::NotFound => Ok(false),
            Err(status) => bail!("Cluster/Leave failed for '{name}': {status}"),
        }
    }

    pub async fn machines_on(&self, worker: &str) -> Result<Vec<String>> {
        let mut client = machine_client_on_port(self.tunnel.local_port()).await?;
        let request = authorized_request(
            ListRequest {
                on: Some(worker.to_owned()),
                ..Default::default()
            },
            &self.api_key,
        )?;
        let answer = client
            .list(request)
            .await
            .with_context(|| format!("Machine/List failed for worker '{worker}'"))?
            .into_inner();
        let mut ids: Vec<String> = answer
            .machines
            .into_iter()
            .map(|placed| placed.id)
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Initiates drain (if not already draining/drained) and waits until `Membership::Drained`.
    pub async fn drain_and_wait(&self, name: &str, timeout: Duration) -> Result<()> {
        let nodes = self.nodes().await?;
        let member = nodes
            .members
            .iter()
            .find(|m| member_name_and_kind(m) == Some((name, MemberKind::Worker)))
            .with_context(|| format!("worker '{name}' is not a cluster member"))?;

        if member.membership() == Membership::Drained {
            return Ok(());
        }

        let machines = self.machines_on(name).await?;
        check_can_drain_worker(name, &nodes.members, &machines)?;

        if member.membership() != Membership::Draining {
            if machines.is_empty() {
                println!("  draining worker '{name}'...");
            } else {
                println!(
                    "  draining worker '{name}' ({} machine(s): {})...",
                    machines.len(),
                    format_machine_list(&machines)
                );
            }
            let updated = self.drain_worker(name).await?;
            if updated.membership() == Membership::Drained {
                println!("  worker '{name}' is drained");
                return Ok(());
            }
        } else {
            println!("  waiting for worker '{name}' to finish draining...");
        }

        let deadline = Instant::now() + timeout;
        let mut last_reported: Option<usize> = Some(machines.len());
        let mut last_log = Instant::now();

        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;

            let current = self.nodes().await?;
            let Some(member) = current
                .members
                .iter()
                .find(|m| member_name_and_kind(m) == Some((name, MemberKind::Worker)))
            else {
                bail!("worker '{name}' disappeared from cluster while draining");
            };

            if member.membership() == Membership::Drained {
                println!("  worker '{name}' is drained");
                return Ok(());
            }

            let remaining = self.machines_on(name).await?;
            if member.health() == Health::Dead && !remaining.is_empty() {
                bail!(
                    "worker '{name}' became dead while draining with {} machine(s) remaining ({})",
                    remaining.len(),
                    format_machine_list(&remaining)
                );
            }

            if last_reported != Some(remaining.len())
                || last_log.elapsed() >= Duration::from_secs(30)
            {
                if remaining.is_empty() {
                    println!("  waiting for worker '{name}' drain state to settle...");
                } else {
                    println!(
                        "  draining worker '{name}': {} machine(s) remaining ({})",
                        remaining.len(),
                        format_machine_list(&remaining)
                    );
                }
                last_reported = Some(remaining.len());
                last_log = Instant::now();
            }

            if Instant::now() >= deadline {
                bail!(
                    "timed out after {}s waiting for worker '{name}' to drain ({} machine(s) remaining: {}); worker remains in draining state (run 'vx node undrain {name}' to restore placement)",
                    timeout.as_secs(),
                    remaining.len(),
                    format_machine_list(&remaining)
                );
            }
        }
    }

    /// Waits until `name` is registered, `Health::Alive`, and has reported capacity (`cpus`).
    pub async fn wait_for_worker_ready(&self, name: &str, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let current = self.nodes().await?;
            if let Some(member) = current
                .members
                .iter()
                .find(|m| member_name_and_kind(m) == Some((name, MemberKind::Worker)))
                && member.health() == Health::Alive
                && member.cpus.is_some()
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!(
                    "timed out waiting for worker '{name}' to report healthy capacity to cluster"
                );
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    pub async fn close(self) {
        self.tunnel.close().await;
    }
}

async fn wait_for_leader(local_port: u16, api_key: &str) -> Result<String> {
    for _ in 0..60 {
        if let Ok(answer) = nodes_on_port(local_port, api_key).await
            && let Some(leader) = answer.leader
            && !leader.is_empty()
        {
            return Ok(leader);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    bail!("timed out waiting for control plane leader election")
}

async fn nodes_on_port(local_port: u16, api_key: &str) -> Result<NodesAnswer> {
    let mut client = cluster_client_on_port(local_port).await?;
    let request = authorized_request(NodesRequest {}, api_key)?;
    let response = client
        .nodes(request)
        .await
        .context("Cluster/Nodes RPC failed")?;
    Ok(response.into_inner())
}

async fn channel_on_port(local_port: u16) -> Result<Channel> {
    let uri = format!("http://127.0.0.1:{local_port}");
    Endpoint::from_shared(uri)?
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .connect()
        .await
        .with_context(|| {
            format!("failed to connect to tunneled control API on 127.0.0.1:{local_port}")
        })
}

async fn cluster_client_on_port(local_port: u16) -> Result<ClusterClient<Channel>> {
    Ok(ClusterClient::new(channel_on_port(local_port).await?))
}

async fn machine_client_on_port(local_port: u16) -> Result<MachineClient<Channel>> {
    Ok(MachineClient::new(channel_on_port(local_port).await?))
}

fn authorized_request<T>(message: T, api_key: &str) -> Result<Request<T>> {
    let mut request = Request::new(message);
    let value: MetadataValue<_> = format!("Bearer {api_key}")
        .parse()
        .context("invalid authorization header value for API key")?;
    request.metadata_mut().insert("authorization", value);
    Ok(request)
}
