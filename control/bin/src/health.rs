use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use virtax_cluster::proto::{Found, FoundHealth, Health, Member, change::Change, learner};
use virtax_cluster::state::Members;

use crate::api::Api;

const EVERY: Duration = Duration::from_secs(1);

fn name(member: &Member) -> Option<&str> {
    match member.node.as_ref()?.kind.as_ref()? {
        learner::Kind::Ingress(ingress) => Some(&ingress.name),
        learner::Kind::Worker(worker) => Some(&worker.name),
    }
}

/// What the leader finds of a node at `now`: dead once it has heard nothing
/// from it for longer than `allowed`, counting from when it began to lead at
/// the earliest (`since`), so that a change of leader alone finds no node dead.
fn found(last: Option<Instant>, since: Instant, allowed: Duration, now: Instant) -> Found {
    let last = last.unwrap_or(since).max(since);
    if now.saturating_duration_since(last) > allowed {
        Found::Dead
    } else {
        Found::Alive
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
        for member in api.state().table::<Members>().in_order() {
            let Some(node) = name(member) else { continue };
            let found = found(seen.get(node).copied(), since, allowed, Instant::now());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_leader_finds_no_node_dead_before_it_has_led_for_the_time_allowed() {
        let allowed = Duration::from_secs(30);
        let since = Instant::now();
        let before = since.checked_sub(Duration::from_secs(600)).unwrap();
        let soon = since + allowed - Duration::from_secs(1);
        let late = since + allowed + Duration::from_secs(1);
        assert_eq!(found(None, since, allowed, soon), Found::Alive);
        assert_eq!(
            found(Some(before), since, allowed, soon),
            Found::Alive,
            "what it heard before it led counts from when it began to lead"
        );
        assert_eq!(found(None, since, allowed, late), Found::Dead);
        assert_eq!(found(Some(before), since, allowed, late), Found::Dead);
        assert_eq!(
            found(Some(since + Duration::from_secs(20)), since, allowed, late),
            Found::Alive
        );
    }
}
