//! A worker held up, whose build cannot follow the cluster: its view stays
//! where it was, and it decides nothing from it.

use super::handover::hand_over_ending;
use super::overtaken::holders;
use super::*;

fn built() -> vmm::AsBuilt {
    vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        reporting: true,
        blocks: vec![vmm::BlockQueues {
            name: "root".into(),
            queues: 1,
        }],
        ..Default::default()
    }
}

/// A source held up as its switch is proposed, which control agrees: the
/// machine runs on the worker it moved to and is given up here, and the
/// source, whose view still has it here wanted running with no vmm, never
/// starts it again; it says that it waits for its worker.
#[tokio::test]
async fn a_held_source_after_an_agreed_switch_never_starts_the_machine_again() {
    crate::probe_log();
    let name = "prepared-held-at-switch";
    let handed = hand_over_ending(name, Some(built()), "worker-1").await;
    assert_eq!(
        handed.state.machines[&MachineId::from(name)].on,
        Some("worker-1".into()),
        "the switch is agreed"
    );
    assert!(
        handed.phases.is_empty(),
        "nothing of it runs or waits on the held source: {:?}",
        handed.phases
    );
    assert!(
        crate::waiting::reason(&MachineId::from(name), crate::waiting::Source::Worker)
            .is_some_and(|reason| reason.contains("waits for its worker")),
        "it says that it waits for its worker"
    );
}

/// A source held up as its switch is proposed, which control refuses: the
/// call-off is agreed, control's answer says the machine is still here, and
/// the machine held still runs again here, though the held view never shows
/// the call-off.
#[tokio::test]
async fn a_machine_held_still_when_its_worker_is_held_runs_again_once_its_call_off_is_agreed() {
    crate::probe_log();
    let name = "prepared-held-refused-at-switch";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    assert_eq!(
        handed.phases,
        vec![i32::from(machine::Phase::Running)],
        "the machine held still runs again here"
    );
}

/// A worker held up whose view wants a machine running here that it does not
/// have starts nothing for it, and starts it once it follows the cluster
/// again.
#[tokio::test]
async fn a_held_worker_whose_view_wants_a_machine_it_does_not_have_starts_nothing() {
    crate::probe_log();
    let bench = Bench::new().await;
    bench
        .local
        .hold(Some("its build cannot apply what the cluster agreed"));
    bench.create("held-wants", "10.64.0.3").await;
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            holders(&bench.processes, "held-wants"),
            0,
            "nothing is started for it"
        );
    }
    assert!(
        crate::waiting::reason(
            &MachineId::from("held-wants"),
            crate::waiting::Source::Worker
        )
        .is_some_and(|reason| reason.contains("waits for its worker")),
        "it says that it waits for its worker"
    );
    bench.local.hold(None);
    want(&bench.local, phase_of("held-wants", Phase::Running)).await;
    assert_eq!(
        holders(&bench.processes, "held-wants"),
        1,
        "it runs once its worker follows again"
    );
    bench.end().await;
}
