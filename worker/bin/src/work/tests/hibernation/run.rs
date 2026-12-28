//! A capture is of the run it was asked of: a worker that finds a running
//! machine's process gone starts it again as before, and never takes of the
//! new run a capture asked of the one that ended. Below the rules that let
//! it say so, such a point is left untaken, saying why, and never becomes
//! ready, across the worker's restarts.

use super::*;

/// Ends the vmm that holds `machine`, as a kill of its process does: it is
/// gone, and its socket with it.
pub(super) async fn kill_vmm(staged: &Staged, machine: &str) {
    let socket = {
        let mut running = staged.processes.running.lock().unwrap();
        let socket = running
            .iter()
            .find(|(_, (_, vmm))| {
                vmm.0
                    .lock()
                    .unwrap()
                    .holding
                    .as_ref()
                    .is_some_and(|(held, _)| held.id == machine)
            })
            .map(|(socket, _)| socket.clone())
            .expect("the machine's vmm runs");
        let (stop, _) = running.remove(&socket).expect("it is there");
        stop.cancel();
        socket
    };
    tokio::time::timeout(PATIENCE, async {
        while socket.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the vmm's socket is gone");
}

pub(super) fn point_of(staged: &Staged, point: &str) -> Option<model::Point> {
    staged
        .control
        .repository()
        .agreed()
        .1
        .table::<Points>()
        .get(&String::from(point))
        .cloned()
}

/// Waits until the worker's own node holds what `holds` looks for in its
/// view: what the cluster agreed while the worker was down. A worker whose
/// node applies such a change only after it has started the machine again
/// cannot tell it from one of the run that follows: that late case holds the
/// machine's captures until the worker has seen it (hibernation/seen.rs),
/// and these tests are of the case it sees at once.
async fn until_its_node_holds(
    staged: &Staged,
    what: &str,
    holds: impl Fn(&crate::state::State) -> bool,
) {
    let held = tokio::time::timeout(PATIENCE, async {
        while !holds(&crate::cluster::Cluster::state(&*staged.real)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(held.is_ok(), "the worker's node holds {what}");
}

/// The point `point` in the view of the worker's own node.
fn holds_point(point: &'static str) -> impl Fn(&crate::state::State) -> bool {
    move |state| state.points.contains_key(&PointId::from(point))
}

/// What the worker says of `machine`'s captures, as it tells the cluster.
fn waiting_of(_: &Staged, machine: &str) -> Option<String> {
    crate::waiting::reason(&MachineId::from(machine), crate::waiting::Source::Capture)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_asked_of_a_run_that_ended_unseen_is_never_taken_of_the_next() {
    let mut staged = Staged::up_applying(60, cluster::Applies { from: 5, to: 12 }).await;
    staged.machine("mch-run", SMALL).await;
    staged.stop_worker().await;
    kill_vmm(&staged, "mch-run").await;
    staged
        .propose(cluster::change::Change::CaptureMachine(
            cluster::CaptureMachine {
                machine: "mch-run".into(),
                point: "pnt-run".into(),
                made: None,
                described: None,
                disks: vec![cluster::CapturedDisk {
                    name: "boot".into(),
                    disk: "dsk-pnt-run".into(),
                    live: "lyr-pnt-run".into(),
                }],
            },
        ))
        .await;
    until_its_node_holds(&staged, "the capture", holds_point("pnt-run")).await;
    staged.start_worker();
    staged.until_phase("mch-run", model::Phase::Running).await;
    let said = tokio::time::timeout(PATIENCE, async {
        while !waiting_of(&staged, "mch-run")
            .is_some_and(|why| why.contains("the machine's run ended before it"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        said.is_ok(),
        "the machine says why: {:?}",
        waiting_of(&staged, "mch-run")
    );
    for _ in 0..2 {
        // Judged once the worker has seen its marker and let the machine's
        // captures go: from then on a capture agreed before it is never taken.
        until_captures_let_go(&staged, "mch-run").await;
        let point = point_of(&staged, "pnt-run").expect("the point is there");
        assert!(
            !point.ready,
            "never taken of the run that follows: {point:?}"
        );
        assert_eq!(
            point.failed, None,
            "below the rules that fail it, it is left: {point:?}"
        );
        staged.restart_worker().await;
        staged.until_phase("mch-run", model::Phase::Running).await;
    }
    staged.capture("mch-run", "pnt-run-again").await;
    assert!(!point_of(&staged, "pnt-run").expect("there").ready);
    staged.down().await;
}

/// A hibernation asked of a machine whose process is gone, as after this
/// worker started again: its memory is lost, and that is said; the machine
/// is stopped, never shown hibernated, so no wake can carry on another run's
/// memory as if it were the one hibernated.
#[tokio::test(flavor = "multi_thread")]
async fn a_hibernation_asked_of_a_run_that_ended_unseen_stops_the_machine_saying_its_memory_is_lost()
 {
    let mut staged = Staged::up(61).await;
    staged.machine("mch-run-h", SMALL).await;
    staged.stop_worker().await;
    kill_vmm(&staged, "mch-run-h").await;
    staged.hibernate("mch-run-h").await;
    until_its_node_holds(&staged, "the hibernation", |state| {
        state
            .machines
            .get(&MachineId::from("mch-run-h"))
            .is_some_and(|machine| machine.wanted == crate::state::Phase::Hibernated)
    })
    .await;
    staged.start_worker();
    staged.until_phase("mch-run-h", model::Phase::Stopped).await;
    let placed = staged.placed("mch-run-h").expect("the machine is there");
    assert_eq!(placed.wanted(), model::Phase::Stopped, "{placed:?}");
    assert!(
        staged.states.last("mch-run-h").is_none(),
        "no hibernation's state was saved for it"
    );
    staged.down().await;
}

/// From the thirteenth rules the worker says the run ended before it starts
/// the machine again, and the cluster fails the point in those words; the
/// machine runs on.
#[tokio::test(flavor = "multi_thread")]
async fn from_the_thirteenth_rules_a_capture_asked_of_a_run_that_ended_unseen_fails() {
    let mut staged = Staged::up(62).await;
    staged.machine("mch-run-13", SMALL).await;
    staged.stop_worker().await;
    kill_vmm(&staged, "mch-run-13").await;
    staged
        .propose(cluster::change::Change::CaptureMachine(
            cluster::CaptureMachine {
                machine: "mch-run-13".into(),
                point: "pnt-run-13".into(),
                made: None,
                described: None,
                disks: vec![cluster::CapturedDisk {
                    name: "boot".into(),
                    disk: "dsk-pnt-run-13".into(),
                    live: "lyr-pnt-run-13".into(),
                }],
            },
        ))
        .await;
    staged.start_worker();
    let failed = tokio::time::timeout(PATIENCE, async {
        loop {
            if let Some(why) = point_of(&staged, "pnt-run-13").and_then(|point| point.failed) {
                return why;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the point fails");
    assert_eq!(failed, "its machine's run ended before the point was taken");
    assert!(!point_of(&staged, "pnt-run-13").expect("there").ready);
    staged
        .until_phase("mch-run-13", model::Phase::Running)
        .await;
    assert_eq!(
        staged.placed("mch-run-13").map(|placed| placed.wanted()),
        Some(model::Phase::Running)
    );
    // A capture agreed before the worker's marker may be of the run that
    // ended, and is never taken: the late case (hibernation/seen.rs). This
    // one is asked once the worker has seen its marker and let the
    // machine's captures go, so it is of the new run.
    until_captures_let_go(&staged, "mch-run-13").await;
    staged.capture("mch-run-13", "pnt-run-13-again").await;
    staged.down().await;
}

/// Until the worker has seen its marker and lets `machine`'s captures be
/// taken again: its kept file of held captures no longer names the machine.
pub(super) async fn until_captures_let_go(staged: &Staged, machine: &str) {
    let kept = staged.directory.path().join("captures_held.json");
    let let_go = tokio::time::timeout(PATIENCE, async {
        loop {
            let held = std::fs::read(&kept)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_none_or(|kept| kept["held"].get(machine).is_some());
            if !held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        let_go.is_ok(),
        "the worker lets {machine}'s captures go once it has seen its marker"
    );
}

/// Only what was open when the run's end was found is never taken: a
/// capture asked while the machine's start is tried again is of the run to
/// come, and is taken once that run has begun.
#[tokio::test(flavor = "multi_thread")]
async fn a_capture_asked_while_the_start_is_tried_again_is_of_the_run_to_come() {
    let mut staged = Staged::up(63).await;
    staged.machine("mch-run-retry", SMALL).await;
    staged.stop_worker().await;
    kill_vmm(&staged, "mch-run-retry").await;
    let capture = |point: &str| cluster::CaptureMachine {
        machine: "mch-run-retry".into(),
        point: point.into(),
        made: None,
        described: None,
        disks: vec![cluster::CapturedDisk {
            name: "boot".into(),
            disk: format!("dsk-{point}"),
            live: format!("lyr-{point}"),
        }],
    };
    staged
        .propose(cluster::change::Change::CaptureMachine(capture(
            "pnt-before",
        )))
        .await;
    until_its_node_holds(&staged, "the capture", holds_point("pnt-before")).await;
    staged
        .processes
        .starts
        .refusing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let asked = staged
        .processes
        .starts
        .asked
        .load(std::sync::atomic::Ordering::SeqCst);
    staged.start_worker();
    tokio::time::timeout(PATIENCE, async {
        while staged
            .processes
            .starts
            .asked
            .load(std::sync::atomic::Ordering::SeqCst)
            < asked + 2
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the start is tried again");
    staged
        .propose(cluster::change::Change::CaptureMachine(capture(
            "pnt-during",
        )))
        .await;
    staged
        .processes
        .starts
        .refusing
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let ready = tokio::time::timeout(PATIENCE, async {
        while !point_of(&staged, "pnt-during").is_some_and(|point| point.ready) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "the capture asked while the start was tried again is taken: {:?}",
        point_of(&staged, "pnt-during")
    );
    let before = point_of(&staged, "pnt-before").expect("there");
    assert!(
        !before.ready,
        "the one asked of the run that ended is not: {before:?}"
    );
    staged.down().await;
}
