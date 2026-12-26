//! A block is not taken from a paused machine: its guest cannot let the
//! disk go, nor write what it still holds for it, until it runs. A net is.

use virtax_cluster::proto::{self, Placed};
use virtax_control_api::machine::UnplugRequest;
use virtax_machine::proto::{BlockDevice, Device, NetDevice, Phase, Shape, device};

use super::unplugged;
use crate::api::lagging::Lagging;
use crate::failure;

fn machine(phase: Phase) -> virtax_cluster::state::State {
    crate::machines_held::with(
        proto::State {
            rules: 10,
            ..Default::default()
        },
        vec![Placed {
            id: "mch_p".to_owned(),
            phase: phase as i32,
            wanted: phase as i32,
            on: Some("w1".to_owned()),
            shape: Some(Shape {
                cpus: 1,
                memory: 1 << 30,
                devices: vec![
                    Device {
                        kind: Some(device::Kind::Block(BlockDevice {
                            name: "root".to_owned(),
                            disk: "dsk_root".to_owned(),
                            mount_at: None,
                        })),
                    },
                    Device {
                        kind: Some(device::Kind::Block(BlockDevice {
                            name: "data".to_owned(),
                            disk: "dsk_data".to_owned(),
                            mount_at: Some("/data".to_owned()),
                        })),
                    },
                    Device {
                        kind: Some(device::Kind::Net(NetDevice {
                            name: "eth1".to_owned(),
                            ..Default::default()
                        })),
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        }],
    )
}

fn unplug(name: &str) -> UnplugRequest {
    UnplugRequest {
        machine: "mch_p".to_owned(),
        name: name.to_owned(),
    }
}

fn names(placed: &Placed) -> Vec<String> {
    placed
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Block(block)) => Some(block.name.clone()),
            Some(device::Kind::Net(net)) => Some(net.name.clone()),
            None => None,
        })
        .collect()
}

#[tokio::test]
async fn an_unplug_of_a_block_from_a_paused_machine_is_refused_and_nothing_is_proposed() {
    let node = Lagging::level(machine(Phase::Paused));
    let before = node.leader.lock().expect("leader").clone();
    let refused = unplugged(&node, unplug("data")).await.expect_err("refused");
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
async fn a_net_is_taken_from_a_paused_machine() {
    let node = Lagging::level(machine(Phase::Paused));
    let answered = unplugged(&node, unplug("eth1"))
        .await
        .expect("a net is taken from a paused machine");
    assert_eq!(names(&answered), ["root", "data"]);
}

#[tokio::test]
async fn an_unplug_of_a_block_from_a_running_machine_is_the_cluster_s_to_decide() {
    let node = Lagging::level(machine(Phase::Running));
    let answered = unplugged(&node, unplug("data")).await;
    assert!(
        answered
            .as_ref()
            .err()
            .and_then(failure::detail_name)
            .is_none_or(|name| name != "virtax.machine.WrongPhase"),
        "{answered:?}"
    );
}
