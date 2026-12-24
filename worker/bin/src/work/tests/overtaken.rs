use std::mem::DropGuard;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Holding,
    /// The vmm taking a coming machine's taps.
    Hold,
    Take,
    Start,
    Prepare,
    /// The vmm built ahead taking a moved machine's state and running it.
    Restore,
}

/// Holds the first call of a stand-in vmm at `at`, as a vmm busy with it
/// would, until the test lets it go; says when a call reached it, and when
/// the worker gave up the call before it was let go.
#[derive(Default)]
pub(super) struct Gate {
    pub(super) at: Mutex<Option<Step>>,
    pub(super) reached: CancellationToken,
    pub(super) left: CancellationToken,
    pub(super) released: CancellationToken,
}

impl Gate {
    pub(super) async fn pass(&self, step: Step) {
        if self.at.lock().unwrap().take_if(|at| *at == step).is_none() {
            return;
        }
        self.reached.cancel();
        let left = DropGuard::new(self.left.clone(), |left| left.cancel());
        self.released.cancelled().await;
        DropGuard::dismiss(left);
    }
}

pub(super) fn holders(processes: &FakeProcesses, machine: &str) -> usize {
    processes
        .running
        .lock()
        .unwrap()
        .values()
        .filter(|(_, vmm)| {
            vmm.0
                .lock()
                .unwrap()
                .holding
                .as_ref()
                .is_some_and(|(holding, _)| holding.id == machine)
        })
        .count()
}

/// Has the bench's memory say a region is in use while any vmm holds
/// `machine`, as the host module does while a vmm maps it.
pub(super) fn in_use_while_held(bench: &Bench, machine: &'static str) {
    let processes = Arc::clone(&bench.processes);
    bench.memory.0.lock().unwrap().in_use =
        Some(Arc::new(move || holders(&processes, machine) > 0));
}

pub(super) async fn eventually(what: &str, done: impl Fn() -> bool) {
    eventually_within(Duration::from_secs(40), what, done).await;
}

async fn eventually_within(patience: Duration, what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(patience, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

async fn within(what: &str, token: &CancellationToken) {
    tokio::time::timeout(Duration::from_secs(20), token.cancelled())
        .await
        .unwrap_or_else(|_| panic!("{what}"));
}

async fn nothing_is_left_of(bench: &Bench, machine: &str) {
    let sooner = super::LETTING_GO / 2;
    eventually_within(
        sooner,
        "no vmm holds the stopped machine and its memory is given up",
        || holders(&bench.processes, machine) == 0 && bench.regions() == 0,
    )
    .await;
    eventually_within(sooner, "only the spare vmm is left", || {
        bench.processes.count() == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        bench.processes.count(),
        1,
        "no vmm is left but the spare one"
    );
    assert_eq!(holders(&bench.processes, machine), 0);
    assert_eq!(bench.regions(), 0, "the machine's region is removed");
}

async fn a_start_overtaken_by_a_stop_at(step: Step) {
    let bench = Bench::new().await;
    eventually("a spare vmm is stocked", || bench.processes.count() == 1).await;
    in_use_while_held(&bench, "m");
    let gate = &bench.processes.starts.gate;
    *gate.at.lock().unwrap() = Some(step);
    bench.create("m", "10.64.0.3").await;
    within("the start reaches the vmm", &gate.reached).await;
    assert_eq!(bench.regions(), 1, "the machine's region is made");
    want(
        &bench.local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Stopped,
        },
    )
    .await;
    within("the start is left where it stood", &gate.left).await;
    gate.released.cancel();
    nothing_is_left_of(&bench, "m").await;
    assert_eq!(bench.phase("m"), Phase::Stopped);
    bench.end().await;
}

#[tokio::test]
async fn a_start_overtaken_by_a_stop_while_it_gets_a_spare_vmm_leaves_no_vmm() {
    a_start_overtaken_by_a_stop_at(Step::Holding).await;
}

#[tokio::test]
async fn a_start_overtaken_by_a_stop_while_the_vmm_takes_the_machine_leaves_no_vmm() {
    a_start_overtaken_by_a_stop_at(Step::Take).await;
}

#[tokio::test]
async fn a_start_overtaken_by_a_stop_while_the_vmm_starts_the_machine_leaves_no_vmm() {
    a_start_overtaken_by_a_stop_at(Step::Start).await;
}

#[tokio::test]
async fn a_stop_after_the_start_finds_the_vmm_the_start_handed_on_and_leaves_none() {
    let bench = Bench::new().await;
    eventually("a spare vmm is stocked", || bench.processes.count() == 1).await;
    in_use_while_held(&bench, "m");
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        holders(&bench.processes, "m"),
        1,
        "the vmm the start handed on is not ended"
    );
    want(
        &bench.local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Stopped,
        },
    )
    .await;
    nothing_is_left_of(&bench, "m").await;
    assert_eq!(bench.phase("m"), Phase::Stopped);
    bench.end().await;
}
