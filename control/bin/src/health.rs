use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use virtax_cluster::proto::{Found, FoundHealth, Health, Member, change::Change, learner};

use crate::api::Api;

const EVERY: Duration = Duration::from_secs(1);

fn name(member: &Member) -> Option<&str> {
    match member.node.as_ref()?.kind.as_ref()? {
        learner::Kind::Ingress(ingress) => Some(&ingress.name),
        learner::Kind::Worker(worker) => Some(&worker.name),
    }
}

pub async fn check(api: Api, stop: CancellationToken) {
    let allowed = Duration::from_secs(api.cluster.common().dead_after.0);
    let mut leading_since: Option<Instant> = None;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(EVERY) => {}
        }
        if !api.cluster.is_leader() {
            leading_since = None;
            continue;
        }
        let since = *leading_since.get_or_insert_with(Instant::now);
        let seen = api
            .cluster
            .seen()
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        for member in api.state().members.iter() {
            let Some(node) = name(member) else { continue };
            let last = seen.get(node).copied().unwrap_or(since).max(since);
            let found = if last.elapsed() > allowed {
                Found::Dead
            } else {
                Found::Alive
            };
            let now = match member.health() {
                Health::Alive => Found::Alive,
                Health::Dead => Found::Dead,
            };
            if found == now {
                continue;
            }
            let change = Change::Health(FoundHealth {
                node: node.to_owned(),
                found: found as i32,
            });
            if let Err(status) = api.propose::<Member>(change).await {
                tracing::warn!(%status, node, "the health check could not record what it found");
            }
        }
    }
}
