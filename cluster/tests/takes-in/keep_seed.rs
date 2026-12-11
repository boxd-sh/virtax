//! Written into the tree of the build before by cluster/tests/takes-in/make
//! as an example of its own: that build's node keeps the run of a
//! same_state seed, through its own `Log` and `Machine`. The seed's start is
//! installed as a snapshot at index 1 with a membership of three voters, the
//! log purged to it, as raft does after a snapshot, the first APPLIED changes are applied
//! and the state kept there (as a node keeps before a snapshot of it), and
//! every change is in the log and committed, so a start after it replays the
//! rest. MODE then: `plain`, nothing more; `aside`, a snapshot at rules 5,
//! which no build applies, is sent to the node at the kept index, and the
//! node sets it aside; `worker`, the keep of a worker, a learner: the leader
//! (a node of its own, beside it) applies a membership of three voters with
//! worker-0 a learner and the first half of the APPLIED changes, and sends
//! its snapshot; worker-0 installs it, its log begins after it with a second
//! membership, and it applies and keeps up to APPLIED.
//!
//!   keep_seed SEED RULES APPLIED MODE OUT

#![allow(deprecated, reason = "the harness's modules build agreed states whole")]
#![allow(dead_code, reason = "the harness's modules, of which this uses a part")]

#[path = "../tests/same_state/adapter.rs"]
mod adapter;
#[path = "../tests/same_state/canonical.rs"]
mod canonical;
#[path = "../tests/same_state/generator.rs"]
mod generator;

use openraft::entry::RaftEntry;
use openraft::storage::{IOFlushed, RaftLogStorage, RaftStateMachine};
use openraft::type_config::alias::{CommittedLeaderIdOf, EntryOf, LogIdOf, SnapshotMetaOf};
use openraft::vote::RaftLeaderId;
use prost::Message;
use virtax_cluster::proto;
use virtax_cluster::raft::{self, Log, Machine, Proposal, Types};
use virtax_machine::proto as model;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (seed, rules, applied): (u64, u32, usize) = (
        args[0].parse().expect("SEED"),
        args[1].parse().expect("RULES"),
        args[2].parse().expect("APPLIED"),
    );
    let mode = args[3].as_str();
    let out = std::path::PathBuf::from(&args[4]);
    std::fs::create_dir_all(&out)?;
    let changes = generator::generated(seed, 1_500);
    let entries = || {
        changes.iter().enumerate().map(|(at, change)| {
            EntryOf::<Types>::new_normal(
                id(at as u64 + 2),
                Proposal {
                    from: String::from("ctl-0"),
                    change: change.encode_to_vec(),
                    trace: None,
                },
            )
        })
    };
    if mode == "worker" {
        worker(seed, rules, applied, &changes, &out).await?;
        ended(&out).await?;
        println!(
            "kept seed {seed} rules {rules} mode {mode}: {} changes in the log, {applied} applied",
            changes.len()
        );
        return Ok(());
    }
    let mut log = Log::open(&out.join("log"))?;
    let mut machine = Machine::open(&out.join("state.sqlite"), &mut log).await?;
    let meta = SnapshotMetaOf::<Types> {
        last_log_id: Some(id(1)),
        last_membership: openraft::StoredMembership::new(Some(id(1)), membership(&[])),
    };
    machine
        .install_snapshot(&meta, generator::start(rules, seed))
        .await?;
    log.purge(id(1)).await?;
    let all: Vec<_> = entries().collect();
    let last = all.last().map(|entry| entry.log_id).expect("entries");
    log.append(all, IOFlushed::noop()).await?;
    log.save_committed(Some(last)).await?;
    for chunk in entries().take(applied).collect::<Vec<_>>().chunks(100) {
        machine
            .apply(tokio_stream::iter(
                chunk.iter().cloned().map(|entry| Ok((entry, None))),
            ))
            .await?;
    }
    machine.get_current_snapshot().await?;
    match mode {
        "plain" => {}
        "aside" => {
            let meta = SnapshotMetaOf::<Types> {
                last_log_id: Some(id(applied as u64 + 1)),
                last_membership: openraft::StoredMembership::new(Some(id(1)), membership(&[])),
            };
            machine
                .install_snapshot(&meta, generator::start(5, seed))
                .await?;
            log.purge(id(applied as u64 + 1)).await?;
        }
        other => panic!("no mode {other}"),
    }
    drop(machine);
    drop(log);
    if mode == "plain" {
        ended(&out).await?;
    }
    println!(
        "kept seed {seed} rules {rules} mode {mode}: {} changes in the log, {applied} applied",
        changes.len()
    );
    let _ = (
        std::any::type_name::<proto::State>(),
        std::any::type_name::<model::Size>(),
        adapter::apply,
    );
    Ok(())
}

fn membership(learners: &[&str]) -> openraft::type_config::alias::MembershipOf<Types> {
    let named = |name: &str| raft::id(&virtax_cluster::node::NodeName::from(name.to_owned()));
    let voters: std::collections::BTreeSet<u64> =
        ["ctl-0", "ctl-1", "ctl-2"].into_iter().map(named).collect();
    let nodes: std::collections::BTreeMap<u64, openraft::BasicNode> = ["ctl-0", "ctl-1", "ctl-2"]
        .iter()
        .chain(learners)
        .map(|name| {
            (
                named(name),
                openraft::BasicNode::new(format!("{name}:7000")),
            )
        })
        .collect();
    openraft::Membership::new(vec![voters], nodes).expect("a membership")
}

async fn worker(
    seed: u64,
    rules: u32,
    applied: usize,
    changes: &[proto::Change],
    out: &std::path::Path,
) -> std::io::Result<()> {
    let half = applied / 2;
    let normal = |index: u64, change: &proto::Change| {
        EntryOf::<Types>::new_normal(
            id(index),
            Proposal {
                from: String::from("ctl-0"),
                change: change.encode_to_vec(),
                trace: None,
            },
        )
    };
    let mut all = vec![EntryOf::<Types>::new_membership(
        id(2),
        membership(&["worker-0"]),
    )];
    all.extend(
        changes[..half]
            .iter()
            .enumerate()
            .map(|(at, change)| normal(at as u64 + 3, change)),
    );
    let sent = half as u64 + 2;
    all.push(EntryOf::<Types>::new_membership(
        id(sent + 1),
        membership(&["worker-0", "worker-1"]),
    ));
    all.extend(
        changes[half..]
            .iter()
            .enumerate()
            .map(|(at, change)| normal(sent + 2 + at as u64, change)),
    );
    let leader = out.with_extension("leader");
    let snapshot = {
        let mut log = Log::open(&leader.join("log"))?;
        let mut machine = Machine::open(&leader.join("state.sqlite"), &mut log).await?;
        let meta = SnapshotMetaOf::<Types> {
            last_log_id: Some(id(1)),
            last_membership: Default::default(),
        };
        machine
            .install_snapshot(&meta, generator::start(rules, seed))
            .await?;
        let given = all[..half + 1].to_vec();
        let last = given.last().map(|entry| entry.log_id);
        log.append(given, IOFlushed::noop()).await?;
        log.save_committed(last).await?;
        for chunk in all[..half + 1].chunks(100) {
            machine
                .apply(tokio_stream::iter(
                    chunk.iter().cloned().map(|entry| Ok((entry, None))),
                ))
                .await?;
        }
        machine
            .get_current_snapshot()
            .await?
            .expect("the leader's snapshot")
    };
    std::fs::remove_dir_all(&leader)?;
    assert_eq!(snapshot.meta.last_log_id, Some(id(sent)));
    let mut log = Log::open(&out.join("log"))?;
    let mut machine = Machine::open(&out.join("state.sqlite"), &mut log).await?;
    machine
        .install_snapshot(&snapshot.meta, snapshot.snapshot)
        .await?;
    log.purge(id(sent)).await?;
    let after: Vec<_> = all[half + 1..].to_vec();
    let last = after.last().map(|entry| entry.log_id).expect("entries");
    log.append(after.clone(), IOFlushed::noop()).await?;
    log.save_committed(Some(last)).await?;
    for chunk in after[..applied - half + 1].chunks(100) {
        machine
            .apply(tokio_stream::iter(
                chunk.iter().cloned().map(|entry| Ok((entry, None))),
            ))
            .await?;
    }
    machine.get_current_snapshot().await?;
    Ok(())
}

fn copied(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        let target = to.join(path.file_name().expect("a name"));
        if path.is_dir() {
            copied(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Beside the keep, `end.state`: the state this build's node comes to when
/// it starts on the keep and replays its whole log, as the snapshot it sends.
async fn ended(out: &std::path::Path) -> std::io::Result<()> {
    let end = out.with_extension("end");
    copied(out, &end)?;
    let state = {
        let mut log = Log::open(&end.join("log"))?;
        let mut machine = Machine::open(&end.join("state.sqlite"), &mut log).await?;
        machine
            .get_current_snapshot()
            .await?
            .expect("a state")
            .snapshot
    };
    std::fs::remove_dir_all(&end)?;
    std::fs::write(
        out.parent().expect("a parent").join("end.state"),
        state,
    )
}
