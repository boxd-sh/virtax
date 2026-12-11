use super::handover::{Handed, hand_over_ending, hand_over_named};
use super::*;
use crate::work::redirect::flips;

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

/// Where, among what was told of `machine`, `line` first stands.
fn at(told: &[String], line: &str) -> usize {
    told.iter()
        .position(|said| said == line)
        .unwrap_or_else(|| panic!("{line:?} was not told: {told:?}"))
}

/// Checks that worker-1 was asked once to take the machine's packets, with
/// the machine held still and its state not yet saved.
fn redirected_while_held_still(handed: &Handed) {
    let [(request, phase, saves)] = handed.redirects.as_slice() else {
        panic!(
            "worker-1 is asked once to take the machine's packets: {:?}",
            handed.redirects
        );
    };
    assert_eq!(request.from, "worker-0");
    assert_eq!(
        *phase,
        Some(machine::Phase::Paused as i32),
        "the machine is held still when its packets go to worker-1"
    );
    assert_eq!(
        *saves, 0,
        "its packets go to worker-1 before its state is saved"
    );
}

/// A move with a vmm built ahead sends the machine's packets to the worker it
/// moves to the moment it is held still, before its state is saved: that
/// worker takes them first, then this one sends them there, once.
#[tokio::test]
async fn a_switching_machines_packets_go_to_the_other_worker_the_moment_it_is_held_still() {
    crate::probe_log();
    let handed = hand_over_named("prepared-net-switching", Some(built())).await;
    redirected_while_held_still(&handed);
    let told = flips::of("prepared-net-switching");
    assert!(
        at(&told, "worker-1: prepared-net-switching took its packets")
            < at(
                &told,
                "worker-0: prepared-net-switching 10.64.0.3 to worker-1"
            ),
        "worker-1 takes the packets before worker-0 sends them there: {told:?}"
    );
    assert_eq!(
        told.iter()
            .filter(|said| said.ends_with("to worker-1"))
            .count(),
        1,
        "the hand-over does not point the net again: {told:?}"
    );
    assert!(
        handed.comings.is_empty(),
        "a switch has nothing for the pool part to bring, so nothing is handed over again: {:?}",
        handed.comings
    );
    assert_eq!(
        handed.state.machines[&MachineId::from("prepared-net-switching")].on,
        Some("worker-1".into())
    );
}

/// The same through a point: the hand-over still brings the pool part, but
/// neither carries the connections again nor points the net again.
#[tokio::test]
async fn a_machine_moving_through_a_point_has_its_packets_go_to_the_other_worker_when_it_is_held_still()
 {
    crate::probe_log();
    let handed = hand_over_named("net-through-point", None).await;
    redirected_while_held_still(&handed);
    let told = flips::of("net-through-point");
    assert!(
        at(&told, "worker-1: net-through-point took its packets")
            < at(&told, "worker-0: net-through-point 10.64.0.3 to worker-1"),
        "{told:?}"
    );
    assert_eq!(
        told.iter()
            .filter(|said| said.ends_with("to worker-1"))
            .count(),
        1,
        "{told:?}"
    );
    let [handed_over] = handed.comings.as_slice() else {
        panic!("the pool part is handed over once: {:?}", handed.comings);
    };
    assert!(handed_over.handed_over && !handed_over.point.is_empty());
    assert!(
        handed_over.connections.is_none(),
        "the connections went with the packets, when the machine was held still"
    );
}

/// Checks that worker-0 took the machine's packets back before it told
/// worker-1 to forget the machine, and that the machine runs on here.
fn called_off_in_order(handed: &Handed, machine: &str) {
    let told = flips::of(machine);
    let back = at(&told, &format!("worker-0: {machine} 10.64.0.3 here"));
    let forgotten = at(&told, &format!("worker-1: {machine} forgotten"));
    assert!(
        back < forgotten,
        "worker-0 takes the packets back before worker-1 forgets the machine: {told:?}"
    );
    assert_eq!(
        handed.state.machines[&MachineId::from(machine)].on,
        Some("worker-0".into())
    );
    assert_eq!(handed.phases, vec![machine::Phase::Running as i32]);
}

/// Called off before either worker pointed the net: worker-1 refuses to take
/// the packets, so worker-0 never sends them there.
#[tokio::test]
async fn a_move_whose_packets_the_other_worker_does_not_take_is_called_off_with_its_net_here() {
    crate::probe_log();
    let handed = hand_over_ending("net-redirect-refused", None, "worker-0").await;
    let told = flips::of("net-redirect-refused");
    assert!(
        !told.iter().any(|said| said.ends_with("to worker-1")),
        "{told:?}"
    );
    called_off_in_order(&handed, "net-redirect-refused");
}

/// Called off between the two: worker-1 took the packets but its answer was
/// lost, so worker-0 never points the net away, takes it back, and has
/// worker-1 forget the machine.
#[tokio::test]
async fn a_move_called_off_after_the_other_worker_took_the_packets_but_before_this_one_sent_them() {
    crate::probe_log();
    let handed = hand_over_ending("net-redirect-dropped", None, "worker-0").await;
    let told = flips::of("net-redirect-dropped");
    assert!(
        !told.iter().any(|said| said.ends_with("to worker-1")),
        "{told:?}"
    );
    called_off_in_order(&handed, "net-redirect-dropped");
}

/// Called off after both pointed the net and before any change: the hand-over
/// of the pool part fails.
#[tokio::test]
async fn a_move_called_off_after_both_workers_pointed_the_net_takes_it_back_first() {
    crate::probe_log();
    let handed = hand_over_ending("net-bring-refused", None, "worker-0").await;
    let told = flips::of("net-bring-refused");
    assert!(
        at(&told, "worker-0: net-bring-refused 10.64.0.3 to worker-1")
            < at(&told, "worker-0: net-bring-refused 10.64.0.3 here"),
        "{told:?}"
    );
    called_off_in_order(&handed, "net-bring-refused");
}

/// A switch the cluster refuses after both workers pointed the net.
#[tokio::test]
async fn a_switch_the_cluster_refuses_takes_the_net_back_before_the_other_worker_forgets() {
    crate::probe_log();
    let handed = hand_over_ending("prepared-refused-net", Some(built()), "worker-0").await;
    let told = flips::of("prepared-refused-net");
    assert!(
        at(
            &told,
            "worker-0: prepared-refused-net 10.64.0.3 to worker-1"
        ) < at(&told, "worker-0: prepared-refused-net 10.64.0.3 here"),
        "{told:?}"
    );
    called_off_in_order(&handed, "prepared-refused-net");
}

/// A worker that is slow to take the packets holds the machine still no
/// longer than its move allows: the call is bounded by what the stillness
/// has left, and the move is called off when that runs out.
#[tokio::test]
async fn a_move_whose_other_worker_is_slow_to_take_its_packets_is_called_off_within_its_stillness()
{
    crate::probe_log();
    let handed = hand_over_ending("net-redirect-slow", None, "worker-0").await;
    let told = flips::of("net-redirect-slow");
    assert!(
        !told.iter().any(|said| said.ends_with("to worker-1")),
        "{told:?}"
    );
    assert!(
        handed
            .stayed
            .iter()
            .any(|why| why.contains("did not take the machine's packets within")),
        "the move is called off for the packets not taken in time: {:?}",
        handed.stayed
    );
    assert!(
        handed.took < Duration::from_secs(2),
        "the machine was held still past what its move allows: the move took {:?}",
        handed.took
    );
    called_off_in_order(&handed, "net-redirect-slow");
}
