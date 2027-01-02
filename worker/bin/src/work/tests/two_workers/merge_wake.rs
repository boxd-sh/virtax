//! From rules 17, a wake on the other worker while a merge of the disk is
//! truly in flight on the worker that hibernated it: the merge held in the
//! storage engine. The let-go its worker holds for the merge is said the
//! moment the record has the wake waiting on the other worker; the wake
//! starts there as fast as one with no merge; and the merge, let go on or
//! failed, is taken by the record whole or not at all.

use std::time::Instant;

use virtax_storage::engine::merge_held;

use super::*;

impl Bench {
    async fn hibernate(&self, machine: &str) {
        self.propose(cluster::change::Change::HibernateMachine(
            cluster::HibernateMachine {
                machine: machine.into(),
            },
        ))
        .await;
    }

    async fn wake_on(&self, machine: &str, on: &str) {
        self.propose(cluster::change::Change::WakeMachine(cluster::WakeMachine {
            machine: machine.into(),
            on: on.into(),
        }))
        .await;
    }

    async fn until_hibernated(&self, machine: &str) {
        let hibernated = tokio::time::timeout(PATIENCE, async {
            while self
                .placed(machine)
                .is_none_or(|placed| placed.phase() != model::Phase::Hibernated)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        if hibernated.is_err() {
            self.fail(&format!(
                "{machine} is not hibernated: {:?}",
                self.placed(machine)
            ));
        }
    }

    /// Hibernates `machine` and wakes it on `on`: how long the wake took,
    /// from its ask to the machine running there.
    async fn hibernated_and_woken_on(
        &self,
        writing: &Writing,
        machine: &str,
        on: &str,
    ) -> Duration {
        writing.moving(true);
        self.hibernate(machine).await;
        self.until_hibernated(machine).await;
        let asked = Instant::now();
        self.wake_on(machine, on).await;
        self.until_on(machine, on, model::Phase::Running).await;
        let took = asked.elapsed();
        writing.moving(false);
        took
    }

    /// The merged layers of `disk`'s chain, and whether every place the
    /// record has for each of them is sealed: a layer the record took whole.
    fn merged_of(&self, disk: &str) -> Vec<(String, bool)> {
        let agreed = self.agreed();
        let chain = self.layers_of(disk);
        chain
            .into_iter()
            .filter(|layer| layer.contains(".m"))
            .map(|layer| {
                let stored = cluster::StoredLayerName {
                    name: Some(cluster::stored_layer_name::Name::Disk(layer.clone())),
                };
                let held = agreed.segments().held_for(&stored).count();
                (layer, held == 0)
            })
            .collect()
    }
}

impl Bench {
    /// Waits until worker-0 holds the word that the disk is let go, for the
    /// merge held: the restart is then inside the hold, never after its
    /// bound said the word.
    async fn until_worker_0_holds_the_let_go(&self, disk: &str) {
        let holds = tokio::time::timeout(PATIENCE, async {
            loop {
                let shared = self.sides[0].shared.lock().unwrap().clone();
                if shared.is_some_and(|shared| {
                    shared
                        .parts
                        .link
                        .heard
                        .holds_let_go(&VolumeName::from(disk))
                }) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(
            holds.is_ok(),
            "worker-0 holds the let-go of {disk} for the merge held"
        );
    }

    /// Until worker-0 holds the let-go of `disk` for the merge held, or has
    /// said it already (the record no longer has the disk held by
    /// worker-0): which of the two, first.
    async fn until_worker_0_holds_or_says_the_let_go(&self, disk: &str) -> LetGo {
        let volume = VolumeName::from(disk);
        let answered = tokio::time::timeout(PATIENCE, async {
            loop {
                let shared = self.sides[0].shared.lock().unwrap().clone();
                if shared.is_some_and(|shared| shared.parts.link.heard.holds_let_go(&volume)) {
                    return LetGo::Held;
                }
                let held_by = self
                    .agreed()
                    .table::<virtax_cluster::state::Volumes>()
                    .get(&String::from(disk))
                    .and_then(|found| found.held.clone());
                if held_by.as_deref() != Some("worker-0") {
                    return LetGo::Said;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let drops = self.sides[0].shared.lock().unwrap().clone().map(|shared| {
            shared.parts.link.heard.unanswered(&|order| {
                    matches!(order, crate::link::Order::Drop { volume: of, .. } if *of == volume)
                })
        });
        answered.unwrap_or_else(|_| {
            panic!("worker-0 neither holds nor says the let-go of {disk}; its Drops unanswered: {drops:?}")
        })
    }

    /// Just before worker-0 starts again inside its held let-go: the record
    /// still has the disk held by worker-0 (no Dropped said) and the merge is
    /// still at its hold, unanswered. A let-go said by its bound before the
    /// restart would pass the test without the restart's path.
    async fn still_holding(&self, held: &Arc<merge_held::Hold>, disk: &str) {
        let held_by = self
            .agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from(disk))
            .and_then(|volume| volume.held.clone());
        assert_eq!(
            held_by.as_deref(),
            Some("worker-0"),
            "the disk is still held by worker-0 as it starts again: no Dropped said"
        );
        let held = Arc::clone(held);
        assert!(
            !blocking(move || held.done(Duration::ZERO)).await,
            "the merge is still unanswered as worker-0 starts again"
        );
    }
}

/// What became of worker-0's let-go of a disk whose merge is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LetGo {
    /// Held for the merge.
    Held,
    /// Said already.
    Said,
}

/// How the held merge is ended.
#[derive(Clone, Copy, Debug)]
enum End {
    Go,
    Fail,
}

/// Waits off the runtime for what `look` says of the hold.
async fn blocking(look: impl FnOnce() -> bool + Send + 'static) -> bool {
    tokio::task::spawn_blocking(look).await.unwrap_or(false)
}

async fn a_wake_elsewhere_while_a_merge_is_held(place: u8, end: End) {
    let bench = Bench::up(place, None).await;
    let (machine, disk) = (format!("mch-mw-{place}"), format!("dsk-mch-mw-{place}"));
    assert!(
        virtax_cluster::rules::seventeenth_number(virtax_cluster::rules_of(&bench.agreed())),
        "the bench's cluster is at rules 17"
    );
    bench.machine(machine.as_str(), "worker-0").await;
    let serves = bench.serves();
    let writing = Writing::start(machine.as_str(), disk.as_str(), &serves);
    bench.ok("the first writes", writing.until_written(LEG / 4).await);
    // The wake on the other worker with no merge under way, and back.
    let without = bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-1")
        .await;
    bench.ok(
        "the writes on worker-1",
        writing.until_written(LEG / 4).await,
    );
    bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
        .await;
    // The next merge of the disk is held once its layer is whole, and the
    // disk frozen again until worker-0 orders one.
    let held = Arc::new(merge_held::hold(disk.as_str()));
    let mut rounds = 0;
    loop {
        bench.ok(
            "the writes on worker-0",
            writing.until_written(LEG / 4).await,
        );
        let reached = {
            let held = Arc::clone(&held);
            blocking(move || held.reached(Duration::from_secs(2))).await
        };
        if reached {
            break;
        }
        rounds += 1;
        assert!(
            rounds < 20,
            "a merge of {disk} is ordered and held: {:?}",
            bench.layers_of(disk.as_str())
        );
        bench
            .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
            .await;
    }
    let before = bench.layers_of(disk.as_str());
    // Hibernated with the merge in flight, its let-go held for it; then the
    // wake on the other worker.
    let with = bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-1")
        .await;
    eprintln!(
        "a wake on worker-1 took {without:?} with no merge, {with:?} with a merge held on worker-0"
    );
    // The rule, whatever the host's speed: the wake waits for no merge. It
    // ended with the merge still at its hold, which only this test releases,
    // below; and worker-0's held let-go was said for the wake waiting
    // elsewhere, never by its bound.
    let still_held = {
        let held = Arc::clone(&held);
        blocking(move || !held.done(Duration::ZERO)).await
    };
    assert!(still_held, "the wake ended while the merge is still held");
    let said = bench.sides[0]
        .shared
        .lock()
        .unwrap()
        .clone()
        .map(|shared| {
            shared
                .parts
                .link
                .heard
                .said_by_bound(&VolumeName::from(disk.as_str()))
        })
        .unwrap_or_default();
    assert!(
        !said.is_empty() && !said.contains(&true),
        "worker-0's held let-go of {disk} was said for the wake, not by its bound of {:?}: {said:?}",
        crate::link::MERGE_HOLDS_LET_GO
    );
    match end {
        End::Go => held.go(),
        End::Fail => held.fail(),
    }
    let done = {
        let held = Arc::clone(&held);
        blocking(move || held.done(PATIENCE)).await
    };
    assert!(done, "the held merge ends: {end:?}");
    // Taken whole or not at all: a merged layer the chain names has every
    // place sealed; one it does not name is left no place.
    let settled = tokio::time::timeout(PATIENCE, async {
        loop {
            let merged = bench.merged_of(disk.as_str());
            let half = merged.iter().any(|(_, sealed)| !sealed);
            let new: Vec<&String> = merged
                .iter()
                .map(|(layer, _)| layer)
                .filter(|layer| !before.contains(layer))
                .collect();
            let left: usize = bench
                .agreed()
                .segments()
                .iter()
                .filter(|segment| {
                    matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                        if matches!(held.layer.as_ref().and_then(|name| name.name.as_ref()),
                            Some(cluster::stored_layer_name::Name::Disk(name))
                                if name.contains(".m") && !before.contains(name) && !new.contains(&name)))
                })
                .count();
            let taken = new.len();
            if !half && left == 0 {
                return (merged, taken);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    let Ok((merged, taken)) = settled else {
        bench.fail(&format!(
            "after the held merge ends ({end:?}), the record has it half: merged layers {:?}, the chain {:?}",
            bench.merged_of(disk.as_str()),
            bench.layers_of(disk.as_str())
        ));
    };
    eprintln!(
        "the held merge ended ({end:?}): the record took {taken} merged layer(s) new to the chain; merged layers now {merged:?}"
    );
    bench.ok(
        "the writes on worker-1 after",
        writing.until_written(LEG / 4).await,
    );
    bench.ok("the read back after", writing.read_back().await);
    let _ = writing.end();
    bench.down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_elsewhere_while_a_merge_is_held_is_no_slower_and_the_merge_let_go_on_is_taken_whole_or_not_at_all()
 {
    a_wake_elsewhere_while_a_merge_is_held(18, End::Go).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_elsewhere_while_a_merge_is_held_is_no_slower_and_the_merge_failed_leaves_no_place()
{
    a_wake_elsewhere_while_a_merge_is_held(19, End::Fail).await;
}

/// A worker whose let-go of a disk waits for a merge held in its storage
/// server, started again inside that wait: the word it held in memory is
/// gone, and the record still has the disk held by it. A wake asked on the
/// other worker still starts there: the worker started again lets go of the
/// disk it holds and no machine of its own has.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_started_again_while_its_let_go_waits_for_a_merge_lets_a_wake_elsewhere_start() {
    let mut bench = Bench::up(21, None).await;
    let (machine, disk) = (String::from("mch-mw-21"), String::from("dsk-mch-mw-21"));
    bench.machine(machine.as_str(), "worker-0").await;
    let serves = bench.serves();
    let writing = Writing::start(machine.as_str(), disk.as_str(), &serves);
    bench.ok("the first writes", writing.until_written(LEG / 4).await);
    bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
        .await;
    let held = Arc::new(merge_held::hold(disk.as_str()));
    let mut rounds = 0;
    loop {
        bench.ok(
            "the writes on worker-0",
            writing.until_written(LEG / 4).await,
        );
        let reached = {
            let held = Arc::clone(&held);
            blocking(move || held.reached(Duration::from_secs(2))).await
        };
        if reached {
            break;
        }
        rounds += 1;
        assert!(
            rounds < 20,
            "a merge of {disk} is ordered and held: {:?}",
            bench.layers_of(disk.as_str())
        );
        bench
            .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
            .await;
    }
    writing.moving(true);
    bench.hibernate(machine.as_str()).await;
    bench.until_worker_0_holds_the_let_go(&disk).await;
    // Inside the let-go's hold (the merge is held): worker-0's program
    // starts again, its held word gone with it.
    bench.still_holding(&held, &disk).await;
    bench.restart_worker(0).await;
    bench.until_hibernated(machine.as_str()).await;
    let asked = Instant::now();
    bench.wake_on(machine.as_str(), "worker-1").await;
    bench
        .until_on(machine.as_str(), "worker-1", model::Phase::Running)
        .await;
    eprintln!(
        "a wake on worker-1 after worker-0 started again inside its held let-go took {:?}",
        asked.elapsed()
    );
    writing.moving(false);
    held.go();
    bench.ok(
        "the writes on worker-1",
        writing.until_written(LEG / 4).await,
    );
    bench.ok("the read back", writing.read_back().await);
    let _ = writing.end();
    bench.down().await;
}

/// As [`a_worker_started_again_while_its_let_go_waits_for_a_merge_lets_a_wake_elsewhere_start`],
/// the disk not written since its last freeze: its hibernation freezes
/// nothing (from the tenth rules), so its live layer is the one the freeze
/// before made and a wake opened here, written by no one. The worker started
/// again still lets it go, and the wake elsewhere starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_started_again_while_its_let_go_waits_lets_go_of_a_disk_unwritten_since_its_freeze()
 {
    let mut bench = Bench::up(22, None).await;
    let (machine, disk) = (String::from("mch-mw-22"), String::from("dsk-mch-mw-22"));
    bench.machine(machine.as_str(), "worker-0").await;
    let serves = bench.serves();
    let writing = Writing::start(machine.as_str(), disk.as_str(), &serves);
    bench.ok("the first writes", writing.until_written(LEG / 4).await);
    bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
        .await;
    let held = Arc::new(merge_held::hold(disk.as_str()));
    let mut rounds = 0;
    loop {
        writing.pause(false);
        bench.ok(
            "the writes on worker-0",
            writing.until_written(LEG / 4).await,
        );
        // Nothing written from here: the next hibernation freezes nothing.
        writing.pause(true);
        bench
            .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
            .await;
        let reached = {
            let held = Arc::clone(&held);
            blocking(move || held.reached(Duration::from_secs(2))).await
        };
        if reached {
            break;
        }
        rounds += 1;
        assert!(
            rounds < 20,
            "a merge of {disk} is ordered and held: {:?}",
            bench.layers_of(disk.as_str())
        );
    }
    let chain = bench.layers_of(disk.as_str());
    writing.moving(true);
    bench.hibernate(machine.as_str()).await;
    bench.until_worker_0_holds_the_let_go(&disk).await;
    assert_eq!(
        bench.layers_of(disk.as_str()),
        chain,
        "a disk not written is not frozen by its hibernation"
    );
    bench.still_holding(&held, &disk).await;
    bench.restart_worker(0).await;
    bench.until_hibernated(machine.as_str()).await;
    let asked = Instant::now();
    bench.wake_on(machine.as_str(), "worker-1").await;
    bench
        .until_on(machine.as_str(), "worker-1", model::Phase::Running)
        .await;
    eprintln!(
        "a wake on worker-1 of a disk unwritten since its freeze, after worker-0 started again inside its held let-go, took {:?}",
        asked.elapsed()
    );
    writing.moving(false);
    writing.pause(false);
    held.go();
    bench.ok(
        "the writes on worker-1",
        writing.until_written(LEG / 4).await,
    );
    bench.ok("the read back", writing.read_back().await);
    let _ = writing.end();
    bench.down().await;
}

/// A worker started again inside a let-go held for a merge, with no wake
/// asked anywhere: the disk of its machine hibernated here is let go of all
/// the same, at its first pass, so that nothing later waits on a word the
/// worker that held it no longer has.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_started_again_inside_a_held_let_go_lets_its_hibernated_disk_go_unasked() {
    let mut bench = Bench::up(24, None).await;
    let (machine, disk) = (String::from("mch-mw-24"), String::from("dsk-mch-mw-24"));
    bench.machine(machine.as_str(), "worker-0").await;
    let serves = bench.serves();
    let writing = Writing::start(machine.as_str(), disk.as_str(), &serves);
    bench.ok("the first writes", writing.until_written(LEG / 4).await);
    bench
        .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
        .await;
    let held = Arc::new(merge_held::hold(disk.as_str()));
    let mut rounds = 0;
    loop {
        bench.ok(
            "the writes on worker-0",
            writing.until_written(LEG / 4).await,
        );
        let reached = {
            let held = Arc::clone(&held);
            blocking(move || held.reached(Duration::from_secs(2))).await
        };
        if reached {
            break;
        }
        rounds += 1;
        assert!(
            rounds < 20,
            "a merge of {disk} is ordered and held: {:?}",
            bench.layers_of(disk.as_str())
        );
        bench
            .hibernated_and_woken_on(&writing, machine.as_str(), "worker-0")
            .await;
    }
    writing.moving(true);
    bench.hibernate(machine.as_str()).await;
    bench.until_worker_0_holds_the_let_go(&disk).await;
    bench.still_holding(&held, &disk).await;
    bench.restart_worker(0).await;
    let held_by = || {
        bench
            .agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from(disk.as_str()))
            .and_then(|volume| volume.held.clone())
    };
    let let_go = tokio::time::timeout(PATIENCE, async {
        while held_by().is_some() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        let_go.is_ok(),
        "the hibernated machine's disk is still held by {:?}",
        held_by()
    );
    held.go();
    let _ = writing.end();
    bench.down().await;
}

/// As the two restart tests above, for a stop: the machine stopped while a merge of its
/// disk is held, its disk written since its last freeze (a stop freezes
/// nothing, so its live layer holds what was written in this worker's
/// store), and worker-0's program started again inside the held let-go. A
/// start asked on worker-1 still starts there.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_started_again_while_a_stops_let_go_waits_for_a_merge_lets_a_start_elsewhere_start()
 {
    let mut bench = Bench::up(23, None).await;
    let (machine, disk) = (String::from("mch-mw-23"), String::from("dsk-mch-mw-23"));
    bench.machine(&machine, "worker-0").await;
    let serves = bench.serves();
    let writing = Writing::start(&machine, &disk, &serves);
    bench.ok("the first writes", writing.until_written(LEG / 4).await);
    bench
        .hibernated_and_woken_on(&writing, &machine, "worker-0")
        .await;
    let held = Arc::new(merge_held::hold(&disk));
    let mut rounds = 0;
    loop {
        bench.ok(
            "the writes on worker-0",
            writing.until_written(LEG / 4).await,
        );
        let reached = {
            let held = Arc::clone(&held);
            blocking(move || held.reached(Duration::from_secs(2))).await
        };
        if reached {
            break;
        }
        rounds += 1;
        assert!(
            rounds < 20,
            "a merge of {disk} is ordered and held: {:?}",
            bench.layers_of(&disk)
        );
        bench
            .hibernated_and_woken_on(&writing, &machine, "worker-0")
            .await;
    }
    bench.ok(
        "written since the last freeze",
        writing.until_written(LEG / 4).await,
    );
    writing.moving(true);
    // Ended by force, grace 0: its vmm is ended before the disk is let go,
    // so the guest's session is cut as that vmm's is, nothing drained.
    writing.ends_by_force();
    bench
        .propose(cluster::change::Change::StopMachine(cluster::StopMachine {
            machine: machine.as_str().into(),
            force: true,
            grace: 0,
        }))
        .await;
    let stopped = tokio::time::timeout(PATIENCE, async {
        while bench
            .placed(&machine)
            .is_none_or(|placed| placed.phase() != model::Phase::Stopped)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        stopped.is_ok(),
        "{machine} stops: {:?}",
        bench.placed(&machine)
    );
    let let_go = bench.until_worker_0_holds_or_says_the_let_go(&disk).await;
    eprintln!("the stop's let-go of {disk}, as worker-0 starts again: {let_go:?}");
    if let_go == LetGo::Held {
        bench.still_holding(&held, &disk).await;
    }
    bench.restart_worker(0).await;
    let asked = Instant::now();
    bench
        .propose(cluster::change::Change::StartMachine(
            cluster::StartMachine {
                machine: machine.as_str().into(),
                on: "worker-1".into(),
            },
        ))
        .await;
    bench
        .until_on(&machine, "worker-1", model::Phase::Running)
        .await;
    eprintln!(
        "a start on worker-1 after worker-0 started again inside a stop's held let-go took {:?}",
        asked.elapsed()
    );
    writing.moving(false);
    held.go();
    bench.ok(
        "the writes on worker-1",
        writing.until_written(LEG / 4).await,
    );
    let _ = writing.end();
    bench.down().await;
}
