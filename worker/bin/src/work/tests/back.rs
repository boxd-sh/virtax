//! A machine on its way to another worker that does not run it, asked back by
//! the worker it moved from, in the order the spec gives against sending it
//! again.

use super::handover::{BROUGHT_BACK, RUNS_ASKED, hand_over_ending};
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

fn asked_back(name: &str) -> usize {
    BROUGHT_BACK
        .lock()
        .unwrap()
        .iter()
        .filter(|asked| *asked == name)
        .count()
}

/// The worker a machine moved to does not run it and says it does not: the
/// worker it moved from asks the cluster to have it back once a few seconds
/// have passed, takes its disks and packets back and lets it run on here.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_the_other_worker_does_not_run_is_asked_back_and_runs_on_here() {
    crate::probe_log();
    let name = "prepared-never-runs-back";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    assert_eq!(
        asked_back(name),
        1,
        "asked back once, under the second rules"
    );
    assert_eq!(
        handed.phases,
        vec![i32::from(machine::Phase::Running)],
        "it runs on here"
    );
    let volume = format!("{name}.root");
    assert!(
        !handed
            .here
            .lock()
            .unwrap()
            .disks
            .iter()
            .any(|(what, of)| *what == "give up" && *of == volume),
        "its disks are never given up here: they are this worker's again"
    );
}

/// A machine wanted hibernated by the time it is brought back is hibernated
/// from the copy this worker holds, not let run.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_wanted_hibernated_when_brought_back_is_hibernated_here_from_its_copy() {
    crate::probe_log();
    let name = "prepared-never-runs-back-sleeps";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    assert_eq!(asked_back(name), 1);
    let machine = &handed.state.machines[&MachineId::from(name)];
    assert_eq!(machine.wanted, Phase::Hibernated);
    let hibernating =
        crate::waiting::reason(&MachineId::from(name), crate::waiting::Source::Worker)
            .is_some_and(|why| why.contains("saved in the pool"));
    assert!(
        machine.phase == Phase::Hibernated || hibernating,
        "hibernated here from its copy, or being hibernated: {:?}",
        machine.phase
    );
    assert_eq!(
        crate::waiting::reason(&MachineId::from(name), crate::waiting::Source::Moved),
        None,
        "it no longer says it waits for the worker it moved to"
    );
    assert!(
        handed
            .phases
            .iter()
            .all(|phase| *phase != i32::from(machine::Phase::Running)),
        "never let run here: {:?}",
        handed.phases
    );
}

/// The worker it moved to says it does not run the machine, but runs it by
/// the time the cluster decides: the cluster refuses to bring it back, and
/// this worker gives up its copy once the other runs it. Until then it keeps
/// the disks it let go, as they were let go, and writes nothing to them; it
/// gives them up with its copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_the_cluster_does_not_bring_back_because_the_other_runs_it_is_given_up_here() {
    crate::probe_log();
    let name = "prepared-never-runs-said-not-but-runs";
    let handed = hand_over_ending(name, Some(built()), "worker-1").await;
    assert!(asked_back(name) >= 1, "asked back, and refused");
    let kept = handed.kept.expect("what worker-0 kept of it");
    assert!(
        kept.ended,
        "its copy here is given up once worker-1 runs it"
    );
    let volume = format!("{name}.root");
    let here = handed.here.lock().unwrap();
    assert!(
        !here
            .disks
            .iter()
            .any(|(what, of)| (*what == "give up" || *what == "resume") && *of == volume),
        "its disks are neither given up nor taken back while worker-1 has not said it runs it: {:?}",
        here.disks
    );
    assert!(
        here.dropped.contains(&volume),
        "its disks are given up here with its copy once worker-1 runs it: {:?}",
        here.dropped
    );
}

/// A machine brought back while it is being sent again is sent no more: the
/// sending in flight ends, nothing is sent after it, and the machine runs on
/// here.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_brought_back_while_it_is_sent_again_is_sent_no_more_and_runs_on_here() {
    crate::probe_log();
    let name = "prepared-again-lost-each-time-back-mid";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    let sent = LASTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(machine, part, _)| machine == name && *part == 0)
        .count();
    assert_eq!(
        sent, 2,
        "its first last and the one sent again when it was brought back, no more"
    );
    assert_eq!(
        asked_back(name),
        0,
        "brought back by the cluster, not asked by this worker"
    );
    assert_eq!(handed.phases, vec![i32::from(machine::Phase::Running)]);
}

/// Under the first rules, which know no bringing back, a machine the other
/// worker does not run is not asked back, nor is that worker asked whether
/// it runs it (which it would keep to): it is held still here, as by the
/// build before, until the other worker runs it.
#[tokio::test(flavor = "multi_thread")]
async fn under_the_first_rules_a_machine_is_never_asked_back_and_is_held_until_it_runs_there() {
    crate::probe_log();
    let name = "prepared-never-runs-back-rules-one";
    let handed = hand_over_ending(name, Some(built()), "worker-1").await;
    assert_eq!(asked_back(name), 0, "not asked back");
    assert!(
        !RUNS_ASKED.lock().unwrap().iter().any(|asked| asked == name),
        "the other worker is not asked whether it runs it, so it promises nothing"
    );
    let kept = handed.kept.expect("what worker-0 kept of it");
    assert_eq!(
        kept.held,
        vec![i32::from(machine::Phase::Paused)],
        "held still here"
    );
    assert!(kept.ended, "and given up once worker-1 runs it");
}

/// The worker it moved to first cannot say whether it runs the machine, then
/// says it does not: the machine is asked back again after a while, and
/// brought back. Its disks are never given up meanwhile, though the switch
/// was told to run there longer than a moving machine waits: they are taken
/// back as they were let go, never opened again from the pool.
#[tokio::test(flavor = "multi_thread")]
async fn a_back_that_could_not_be_settled_is_tried_again_and_brings_the_machine_back() {
    crate::probe_log();
    let name = "prepared-never-runs-back-tells-late";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    let asked = RUNS_ASKED
        .lock()
        .unwrap()
        .iter()
        .filter(|asked| *asked == name)
        .count();
    assert!(asked >= 2, "the other worker is asked again: {asked}");
    assert_eq!(asked_back(name), 1, "brought back on its second answer");
    assert_eq!(handed.phases, vec![i32::from(machine::Phase::Running)]);
    let volume = format!("{name}.root");
    let disks = handed.here.lock().unwrap().disks.clone();
    assert!(
        !disks
            .iter()
            .any(|(what, of)| *what == "give up" && *of == volume),
        "its disks are never given up while it can still be brought back: {disks:?}"
    );
    assert!(
        disks
            .iter()
            .any(|(what, of)| *what == "resume" && *of == volume),
        "its disks are taken back as they were let go: {disks:?}"
    );
}

/// Under the first rules, a machine the other worker refuses to run for a
/// while and then loses is still sent again: asking it back was not possible,
/// so nothing was asked, and sending again stays as the build before had it.
#[tokio::test(flavor = "multi_thread")]
async fn under_the_first_rules_a_refusal_then_a_loss_is_still_sent_again() {
    crate::probe_log();
    let name = "prepared-xr-refused-then-lost-rules-one";
    let _handed = hand_over_ending(name, Some(built()), "worker-1").await;
    let sent = LASTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(machine, part, _)| machine == name && *part == 0)
        .count();
    assert_eq!(sent, 2, "its last, and once more when it was lost");
    assert_eq!(asked_back(name), 0);
}

/// A machine held still under the first rules is asked back once the second
/// rules are agreed, as the asking is tried again with the rules looked at
/// each time.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_held_under_the_first_rules_is_asked_back_once_the_second_are_agreed() {
    crate::probe_log();
    let name = "prepared-never-runs-back-rules-one-raise";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    assert_eq!(asked_back(name), 1, "asked back after the raise");
    assert_eq!(handed.phases, vec![i32::from(machine::Phase::Running)]);
}

/// A worker held up asks nothing back from its frozen view: the other worker
/// is not asked whether it runs the machine, and nothing is proposed.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_source_does_not_ask_a_machine_back() {
    crate::probe_log();
    let name = "prepared-held-at-switch-never-runs-back";
    let _handed = hand_over_ending(name, Some(built()), "worker-1").await;
    assert_eq!(asked_back(name), 0, "nothing is proposed");
    assert!(
        !RUNS_ASKED.lock().unwrap().iter().any(|asked| asked == name),
        "the other worker is not asked"
    );
}

/// The worker a machine moved to lost what was sent of it, and every sending
/// again fails there (as against a worker of the build before, which cannot
/// make the machine's regions after its switch): the machine is asked back,
/// brought back, and runs on here from its own copy, never lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_whose_sending_again_fails_each_time_is_brought_back_and_runs_on_here() {
    crate::probe_log();
    let name = "prepared-never-runs-forgot-always-back";
    let handed = hand_over_ending(name, Some(built()), "worker-0").await;
    assert_eq!(asked_back(name), 1, "asked back once");
    assert_eq!(
        handed.phases,
        vec![i32::from(machine::Phase::Running)],
        "it runs on here"
    );
}
