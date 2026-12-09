use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use openraft::ServerState;
use openraft::async_runtime::watch::WatchReceiver;
use opentelemetry::metrics::{Counter, ObservableGauge};
use opentelemetry::{KeyValue, global};
use virtax_machine::proto::Phase;
use virtax_program::telemetry::metrics::{cluster as cluster_names, raft as metric_names};

use super::{Raft, id};
use crate::apply::{Block, memory_given, pool_of};
use crate::proto::{Health, Membership, Placement, RangeUse, certificate, learner};
use crate::{Control, Repository};

static PROPOSALS: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("virtax-cluster")
        .u64_counter(metric_names::PROPOSALS)
        .with_unit("{proposal}")
        .build()
});

pub fn proposed(outcome: &'static str) {
    PROPOSALS.add(1, &[KeyValue::new("virtax.outcome", outcome)]);
}

static COPY_DIFFERED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("virtax-cluster")
        .u64_counter(metric_names::COPY_DIFFERED)
        .with_unit("{copy}")
        .build()
});

/// A copy of the state brought up to date by applying a batch again differed
/// from the state that batch made the first time.
pub fn copy_differed() {
    COPY_DIFFERED.add(1, &[]);
}

static PLACES_DIFFERED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("virtax-cluster")
        .u64_counter(metric_names::PLACES_DIFFERED)
        .with_unit("{check}")
        .build()
});

/// What is worked out beside the pool's places differed from what they give
/// when it is worked out again, or the collection would have freed a place
/// it did not look at.
pub fn places_differed() {
    PLACES_DIFFERED.add(1, &[]);
}

static COPY_BROUGHT_UP: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("virtax-cluster")
        .u64_counter(metric_names::COPY_BROUGHT_UP)
        .with_unit("{copy}")
        .build()
});

/// A copy of the state was brought up to date by applying the batches it
/// lacked again.
pub fn copy_brought_up() {
    COPY_BROUGHT_UP.add(1, &[]);
}

static COPY_COPIED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("virtax-cluster")
        .u64_counter(metric_names::COPY_COPIED)
        .with_unit("{copy}")
        .build()
});

/// The state was copied whole, as no copy could be brought up to date.
pub fn copy_copied() {
    COPY_COPIED.add(1, &[]);
}

pub struct MetricsGuard {
    _term: ObservableGauge<u64>,
    _is_leader: ObservableGauge<u64>,
    _log_index: ObservableGauge<u64>,
    _applied_index: ObservableGauge<u64>,
    _replication_lag: ObservableGauge<u64>,
    _member_status: ObservableGauge<u64>,
    _member_memory_given: ObservableGauge<u64>,
    _member_pool_total: ObservableGauge<u64>,
    _member_pool_free: ObservableGauge<u64>,
    _machines: ObservableGauge<u64>,
    _machines_transitioning_oldest: ObservableGauge<f64>,
    _disks: ObservableGauge<u64>,
    _points: ObservableGauge<u64>,
    _pool_volume: ObservableGauge<u64>,
    _certificates: ObservableGauge<u64>,
    _certificate_min_expiry: ObservableGauge<f64>,
    _range_addresses: ObservableGauge<u64>,
}

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Stopped => "stopped",
        Phase::Running => "running",
        Phase::Paused => "paused",
        Phase::Hibernated => "hibernated",
    }
}

fn membership_name(membership: Membership) -> &'static str {
    match membership {
        Membership::Serving => "serving",
        Membership::Draining => "draining",
        Membership::Drained => "drained",
    }
}

fn placement_name(placement: Placement) -> &'static str {
    match placement {
        Placement::Included => "included",
        Placement::Excluded => "excluded",
    }
}

fn range_use_name(r#use: RangeUse) -> &'static str {
    match r#use {
        RangeUse::Ports => "ports",
        RangeUse::Hosts => "hosts",
    }
}

pub fn observe(raft: &Raft, controls: &[Control], repository: Arc<Repository>) -> MetricsGuard {
    let meter = global::meter("virtax-cluster");
    let control_names: Arc<HashMap<u64, String>> = Arc::new(
        controls
            .iter()
            .map(|c| (id(&c.name), c.name.as_str().to_owned()))
            .collect(),
    );

    let term = {
        let rx = raft.metrics();
        meter
            .u64_observable_gauge(metric_names::TERM)
            .with_unit("{term}")
            .with_callback(move |observer| {
                let m = rx.borrow_watched();
                observer.observe(m.current_term, &[]);
            })
            .build()
    };

    let is_leader = {
        let rx = raft.metrics();
        meter
            .u64_observable_gauge(metric_names::IS_LEADER)
            .with_callback(move |observer| {
                let m = rx.borrow_watched();
                let value = u64::from(m.state == ServerState::Leader);
                observer.observe(value, &[]);
            })
            .build()
    };

    let log_index = {
        let rx = raft.metrics();
        meter
            .u64_observable_gauge(metric_names::LOG_INDEX)
            .with_unit("{entry}")
            .with_callback(move |observer| {
                let m = rx.borrow_watched();
                observer.observe(m.last_log_index.unwrap_or(0), &[]);
            })
            .build()
    };

    let applied_index = {
        let rx = raft.metrics();
        meter
            .u64_observable_gauge(metric_names::APPLIED_INDEX)
            .with_unit("{entry}")
            .with_callback(move |observer| {
                let m = rx.borrow_watched();
                observer.observe(m.last_applied.map_or(0, |applied| applied.index), &[]);
            })
            .build()
    };

    let replication_lag = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(metric_names::REPLICATION_LAG)
            .with_unit("{entry}")
            .with_callback(move |observer| {
                let (me, head, replication) = {
                    let m = rx.borrow_watched();
                    if m.state != ServerState::Leader {
                        return;
                    }
                    let Some(replication) = m.replication.clone() else {
                        return;
                    };
                    (m.id, m.last_log_index.unwrap_or(0), replication)
                };
                let (_, state) = repository.agreed();
                for (&peer_id, matched) in &replication {
                    if peer_id == me {
                        continue;
                    }
                    let peer_name = control_names.get(&peer_id).cloned().or_else(|| {
                        state.members.iter().find_map(|member| {
                            let name = match member.node.as_ref().and_then(|l| l.kind.as_ref()) {
                                Some(learner::Kind::Worker(w)) => &w.name,
                                Some(learner::Kind::Ingress(i)) => &i.name,
                                None => return None,
                            };
                            let node_name = crate::NodeName::from(name.clone());
                            (id(&node_name) == peer_id).then(|| name.clone())
                        })
                    });
                    let Some(peer_name) = peer_name else {
                        continue;
                    };
                    let lag = head.saturating_sub(matched.map_or(0, |log_id| log_id.index));
                    observer.observe(lag, &[KeyValue::new("virtax.peer.name", peer_name)]);
                }
            })
            .build()
    };

    let member_status = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::MEMBER_STATUS)
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                for member in &state.members {
                    let Some((role, name)) = member
                        .node
                        .as_ref()
                        .and_then(|l| l.kind.as_ref())
                        .map(|kind| match kind {
                            learner::Kind::Worker(w) => ("worker", w.name.as_str()),
                            learner::Kind::Ingress(i) => ("ingress", i.name.as_str()),
                        })
                    else {
                        continue;
                    };
                    let alive = u64::from(member.health() == Health::Alive);
                    let held = if member.held.is_some() {
                        "true"
                    } else {
                        "false"
                    };
                    observer.observe(
                        alive,
                        &[
                            KeyValue::new("virtax.member.name", name.to_owned()),
                            KeyValue::new("virtax.member.role", role),
                            KeyValue::new(
                                "virtax.member.membership",
                                membership_name(member.membership()),
                            ),
                            KeyValue::new(
                                "virtax.member.placement",
                                placement_name(member.placement()),
                            ),
                            KeyValue::new("virtax.member.held", held),
                        ],
                    );
                }
            })
            .build()
    };

    let member_memory_given = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::MEMBER_MEMORY_GIVEN)
            .with_unit("By")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                for member in &state.members {
                    let Some(learner::Kind::Worker(worker)) =
                        member.node.as_ref().and_then(|l| l.kind.as_ref())
                    else {
                        continue;
                    };
                    let given = memory_given(&state, &worker.name);
                    observer.observe(
                        given,
                        &[KeyValue::new("virtax.member.name", worker.name.clone())],
                    );
                }
            })
            .build()
    };

    let member_pool_total = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::MEMBER_POOL_TOTAL)
            .with_unit("By")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                for member in &state.members {
                    let Some(learner::Kind::Worker(worker)) =
                        member.node.as_ref().and_then(|l| l.kind.as_ref())
                    else {
                        continue;
                    };
                    if let Some((total, _)) = pool_of(&state, &worker.name) {
                        observer.observe(
                            total,
                            &[KeyValue::new("virtax.member.name", worker.name.clone())],
                        );
                    }
                }
            })
            .build()
    };

    let member_pool_free = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::MEMBER_POOL_FREE)
            .with_unit("By")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                for member in &state.members {
                    let Some(learner::Kind::Worker(worker)) =
                        member.node.as_ref().and_then(|l| l.kind.as_ref())
                    else {
                        continue;
                    };
                    if let Some((_, free)) = pool_of(&state, &worker.name) {
                        observer.observe(
                            free,
                            &[KeyValue::new("virtax.member.name", worker.name.clone())],
                        );
                    }
                }
            })
            .build()
    };

    let machines = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::MACHINES)
            .with_unit("{machine}")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                let mut counts = [[0u64; 2]; 4];
                let phases = [
                    Phase::Running,
                    Phase::Paused,
                    Phase::Hibernated,
                    Phase::Stopped,
                ];
                for machine in &state.machines {
                    let idx = match machine.phase() {
                        Phase::Running => 0,
                        Phase::Paused => 1,
                        Phase::Hibernated => 2,
                        Phase::Stopped => 3,
                    };
                    let transitioning =
                        usize::from(machine.phase != machine.wanted || machine.moving.is_some());
                    counts[idx][transitioning] += 1;
                }
                for (idx, phase) in phases.into_iter().enumerate() {
                    for (t_idx, t_label) in [(0, "false"), (1, "true")] {
                        observer.observe(
                            counts[idx][t_idx],
                            &[
                                KeyValue::new("virtax.machine.phase", phase_name(phase)),
                                KeyValue::new("virtax.machine.transitioning", t_label),
                            ],
                        );
                    }
                }
            })
            .build()
    };

    let machines_transitioning_oldest = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        let since: Mutex<HashMap<String, Instant>> = Mutex::new(HashMap::new());
        meter
            .f64_observable_gauge(cluster_names::MACHINES_TRANSITIONING_OLDEST)
            .with_unit("s")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    if let Ok(mut seen) = since.lock() {
                        seen.clear();
                    }
                    return;
                }
                let (_, state) = repository.agreed();
                let now = Instant::now();
                let mut active = HashSet::new();
                let mut oldest = 0.0f64;
                if let Ok(mut seen) = since.lock() {
                    for machine in &state.machines {
                        if machine.phase != machine.wanted || machine.moving.is_some() {
                            active.insert(machine.id.clone());
                            let started = *seen.entry(machine.id.clone()).or_insert(now);
                            oldest =
                                oldest.max(now.saturating_duration_since(started).as_secs_f64());
                        }
                    }
                    seen.retain(|id, _| active.contains(id));
                }
                observer.observe(oldest, &[]);
            })
            .build()
    };

    let disks = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::DISKS)
            .with_unit("{disk}")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                let (mut making, mut ready, mut failed, mut frozen) = (0u64, 0u64, 0u64, 0u64);
                for disk in &state.disks {
                    if disk.failed.is_some() {
                        failed += 1;
                    } else if disk.frozen {
                        frozen += 1;
                    } else if disk.ready {
                        ready += 1;
                    } else {
                        making += 1;
                    }
                }
                for (label, count) in [
                    ("making", making),
                    ("ready", ready),
                    ("failed", failed),
                    ("frozen", frozen),
                ] {
                    observer.observe(count, &[KeyValue::new("virtax.disk.state", label)]);
                }
            })
            .build()
    };

    let points = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::POINTS)
            .with_unit("{point}")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                observer.observe(state.points.len() as u64, &[]);
            })
            .build()
    };

    let pool_volume = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::POOL_VOLUME)
            .with_unit("By")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                let segment_size = state
                    .pools
                    .values()
                    .map(|p| p.segment)
                    .find(|&s| s > 0)
                    .unwrap_or(0);
                // Track (total, held, sealed) per volume name.
                let mut volumes: BTreeMap<&str, (u64, u64, u64)> = state
                    .pool_sizes
                    .iter()
                    .map(|(name, &size)| (name.as_str(), (size, 0, 0)))
                    .collect();
                for pool in state.pools.values() {
                    for stretch in &pool.stretches {
                        let entry = volumes.entry(stretch.pool.as_str()).or_insert((0, 0, 0));
                        entry.0 = entry.0.max(stretch.to);
                    }
                }
                for (on, counted) in state.segments().counts() {
                    let entry = volumes.entry(on).or_insert((0, 0, 0));
                    entry.1 = entry
                        .1
                        .saturating_add(counted.held.saturating_mul(segment_size));
                    entry.2 = entry
                        .2
                        .saturating_add(counted.sealed.saturating_mul(segment_size));
                }
                for (name, (total, held, sealed)) in volumes {
                    let free = total.saturating_sub(held.saturating_add(sealed));
                    for (seg_state, bytes) in [("held", held), ("sealed", sealed), ("free", free)] {
                        observer.observe(
                            bytes,
                            &[
                                KeyValue::new("virtax.pool.volume", name.to_owned()),
                                KeyValue::new("virtax.pool.segment.state", seg_state),
                            ],
                        );
                    }
                }
            })
            .build()
    };

    let certificates = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::CERTIFICATES)
            .with_unit("{certificate}")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                let (mut pending, mut issued, mut failed, mut expired) = (0u64, 0u64, 0u64, 0u64);
                for kept in &state.certificates {
                    let Some(cert) = &kept.certificate else {
                        continue;
                    };
                    match cert.state() {
                        certificate::State::Pending => pending += 1,
                        certificate::State::Issued => issued += 1,
                        certificate::State::Failed => failed += 1,
                        certificate::State::Expired => expired += 1,
                    }
                }
                for (label, count) in [
                    ("pending", pending),
                    ("issued", issued),
                    ("failed", failed),
                    ("expired", expired),
                ] {
                    observer.observe(count, &[KeyValue::new("virtax.certificate.state", label)]);
                }
            })
            .build()
    };

    let certificate_min_expiry = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .f64_observable_gauge(cluster_names::CERTIFICATE_MIN_EXPIRY)
            .with_unit("s")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64());
                let min_remaining = state
                    .certificates
                    .iter()
                    .filter_map(|kept| kept.certificate.as_ref())
                    .filter(|cert| cert.state() == certificate::State::Issued)
                    .filter_map(|cert| cert.expires.as_ref())
                    .map(|ts| ((ts.seconds as f64 + f64::from(ts.nanos) * 1e-9) - now).max(0.0))
                    .reduce(f64::min);
                if let Some(remaining) = min_remaining {
                    observer.observe(remaining, &[]);
                }
            })
            .build()
    };

    let range_addresses = {
        let rx = raft.metrics();
        let repository = Arc::clone(&repository);
        meter
            .u64_observable_gauge(cluster_names::RANGE_ADDRESSES)
            .with_unit("{address}")
            .with_callback(move |observer| {
                if rx.borrow_watched().state != ServerState::Leader {
                    return;
                }
                let (_, state) = repository.agreed();
                for range in &state.ranges {
                    let total: u64 = range
                        .blocks
                        .iter()
                        .filter_map(|b| Block::parse(b))
                        .map(|b| b.count())
                        .fold(0, u64::saturating_add);
                    let held = range.held.len() as u64;
                    let use_label = range_use_name(range.r#use());
                    for (addr_state, count) in [("held", held), ("total", total)] {
                        observer.observe(
                            count,
                            &[
                                KeyValue::new("virtax.range.name", range.name.clone()),
                                KeyValue::new("virtax.range.use", use_label),
                                KeyValue::new("virtax.range.state", addr_state),
                            ],
                        );
                    }
                }
            })
            .build()
    };

    MetricsGuard {
        _term: term,
        _is_leader: is_leader,
        _log_index: log_index,
        _applied_index: applied_index,
        _replication_lag: replication_lag,
        _member_status: member_status,
        _member_memory_given: member_memory_given,
        _member_pool_total: member_pool_total,
        _member_pool_free: member_pool_free,
        _machines: machines,
        _machines_transitioning_oldest: machines_transitioning_oldest,
        _disks: disks,
        _points: points,
        _pool_volume: pool_volume,
        _certificates: certificates,
        _certificate_min_expiry: certificate_min_expiry,
        _range_addresses: range_addresses,
    }
}
