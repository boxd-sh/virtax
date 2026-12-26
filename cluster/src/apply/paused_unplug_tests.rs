//! From the eleventh rules a block is not taken from a paused machine: its
//! guest cannot let the disk go, nor write what it still holds for it,
//! until it runs. A net is. Below them, as before.

use super::*;

fn paused(rules: u32) -> State {
    held::with(
        proto::State {
            rules,
            ..Default::default()
        },
        vec![proto::Placed {
            id: String::from("mch_p"),
            phase: model::Phase::Paused as i32,
            wanted: model::Phase::Paused as i32,
            on: Some(String::from("w1")),
            shape: Some(model::Shape {
                cpus: 1,
                memory: 1 << 30,
                devices: vec![
                    model::Device {
                        kind: Some(model::device::Kind::Block(model::BlockDevice {
                            name: String::from(BOOT_BLOCK),
                            disk: String::from("dsk_root"),
                            mount_at: None,
                        })),
                    },
                    model::Device {
                        kind: Some(model::device::Kind::Block(model::BlockDevice {
                            name: String::from("data"),
                            disk: String::from("dsk_data"),
                            mount_at: Some(String::from("/data")),
                        })),
                    },
                    model::Device {
                        kind: Some(model::device::Kind::Net(model::NetDevice {
                            name: String::from("eth1"),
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

fn unplugged(state: &mut State, name: &str) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(Change::UnplugDevice(proto::UnplugDevice {
                machine: String::from("mch_p"),
                name: String::from(name),
            })),
        },
    )
}

fn devices(state: &State) -> Vec<String> {
    held::machine(state, 0)
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| device.kind.as_ref().map(device_name).map(String::from))
        .collect()
}

#[test]
fn from_the_eleventh_rules_a_block_is_not_taken_from_a_paused_machine_and_a_net_is() {
    let mut state = paused(crate::rules::ELEVENTH);
    let before = devices(&state);
    match unplugged(&mut state, "data") {
        Outcome::Refused(refusal) => assert_eq!(
            refusal,
            Refusal::from(model::WrongPhase {
                phase: model::Phase::Paused as i32,
                toward: Some(model::Phase::Paused as i32),
            })
        ),
        Outcome::Done(_) => panic!("the block is taken from a paused machine"),
    }
    assert_eq!(devices(&state), before, "nothing changed");
    assert!(matches!(unplugged(&mut state, "eth1"), Outcome::Done(_)));
    assert_eq!(devices(&state), [BOOT_BLOCK, "data"]);
}

#[test]
fn below_the_eleventh_rules_a_block_is_taken_from_a_paused_machine_as_before() {
    let mut state = paused(10);
    assert!(matches!(unplugged(&mut state, "data"), Outcome::Done(_)));
    assert_eq!(devices(&state), [BOOT_BLOCK, "eth1"]);
}
