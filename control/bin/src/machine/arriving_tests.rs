use virtax_cluster::proto::{self, Arriving, Placed};
use virtax_control_api::machine::{MoveRequest, ResizeRequest, UnplugRequest};
use virtax_machine::proto::Phase;

use super::{moved, resized, unplugged};
use crate::api::lagging::Lagging;
use crate::failure;

/// A machine running on w2 that moved there from w1 and that w2 has not run
/// yet, at the eighth rules, where applying a move does not refuse it.
fn arriving(arriving: bool) -> virtax_cluster::state::State {
    crate::machines_held::with(
        proto::State {
            rules: 8,
            ..Default::default()
        },
        vec![Placed {
            id: "mch_m".to_owned(),
            phase: Phase::Running as i32,
            wanted: Phase::Running as i32,
            on: Some("w2".to_owned()),
            arriving: arriving.then(|| Arriving {
                from: "w1".to_owned(),
            }),
            ..Default::default()
        }],
    )
}

fn request() -> MoveRequest {
    MoveRequest {
        machine: "mch_m".to_owned(),
        to: Some("w1".to_owned()),
        held_still_at_most: None,
    }
}

#[tokio::test]
async fn a_move_of_a_machine_still_arriving_is_refused_at_the_door_and_nothing_is_proposed() {
    let node = Lagging::level(arriving(true));
    let before = node.leader.lock().expect("leader").clone();
    let refused = moved(&node, request()).await.expect_err("refused");
    assert_eq!(
        failure::detail_name(&refused).as_deref(),
        Some("virtax.machine.WrongPhase")
    );
    assert_eq!(
        refused.message(),
        "the machine cannot do this in the phase it is in"
    );
    assert!(
        *node.leader.lock().expect("leader") == before,
        "nothing was proposed"
    );
}

#[tokio::test]
async fn a_move_of_a_machine_not_arriving_is_the_cluster_s_to_decide() {
    let node = Lagging::level(arriving(false));
    let answered = moved(&node, request()).await;
    assert!(
        answered
            .as_ref()
            .err()
            .and_then(failure::detail_name)
            .is_none_or(|name| name != "virtax.machine.WrongPhase"),
        "{answered:?}"
    );
}

fn resize() -> ResizeRequest {
    ResizeRequest {
        machine: "mch_m".to_owned(),
        cpus: Some(2),
        memory: None,
    }
}

fn unplug() -> UnplugRequest {
    UnplugRequest {
        machine: "mch_m".to_owned(),
        name: "eth0".to_owned(),
    }
}

#[tokio::test]
async fn a_resize_and_an_unplug_of_a_machine_still_arriving_are_refused_at_the_door() {
    for what in ["resize", "unplug"] {
        let node = Lagging::level(arriving(true));
        let before = node.leader.lock().expect("leader").clone();
        let refused = match what {
            "resize" => resized(&node, resize()).await,
            _ => unplugged(&node, unplug()).await,
        }
        .expect_err("refused");
        assert_eq!(
            failure::detail_name(&refused).as_deref(),
            Some("virtax.machine.WrongPhase"),
            "{what}"
        );
        assert_eq!(
            refused.message(),
            "the machine cannot do this in the phase it is in",
            "{what}"
        );
        assert!(
            *node.leader.lock().expect("leader") == before,
            "{what}: nothing was proposed"
        );
    }
}

#[tokio::test]
async fn a_resize_and_an_unplug_of_a_machine_not_arriving_are_the_cluster_s_to_decide() {
    for what in ["resize", "unplug"] {
        let node = Lagging::level(arriving(false));
        let answered = match what {
            "resize" => resized(&node, resize()).await,
            _ => unplugged(&node, unplug()).await,
        };
        assert!(
            answered
                .as_ref()
                .err()
                .and_then(failure::detail_name)
                .is_none_or(|name| name != "virtax.machine.WrongPhase"),
            "{what}: {answered:?}"
        );
    }
}
