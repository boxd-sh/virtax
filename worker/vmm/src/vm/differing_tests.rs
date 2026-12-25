use virtax_machine::{
    Block, BlockName, Blocks, Boot, By, Bytes, Machine, MachineId, Most, Net, VolumeName,
};

use super::Differing;
use crate::proto::saved;

fn machine(blocks: &[&str], nets: &[&str]) -> Machine {
    Machine {
        id: MachineId::from("m"),
        cpus: 1,
        memory: Bytes(1 << 28),
        most: Most {
            cpus: 1,
            memory: Bytes(1 << 28),
        },
        blocks: Blocks {
            first: Block {
                name: BlockName::from("boot"),
                volume: VolumeName::from("m.boot"),
            },
            rest: blocks
                .iter()
                .map(|name| Block {
                    name: BlockName::from(*name),
                    volume: VolumeName::from(format!("m.{name}").as_str()),
                })
                .collect(),
        },
        boot: Boot {
            by: By::Kernel,
            block: BlockName::from("boot"),
        },
        nets: nets
            .iter()
            .map(|name| Net {
                name: (*name).into(),
                address: "10.0.0.2".into(),
            })
            .collect(),
    }
}

/// A state of devices in slots from 1 on, as a build that keeps slots saves.
fn state(devices: &[(saved::Kind, &str)]) -> saved::State {
    saved::State {
        devices: (1u32..)
            .zip(devices)
            .map(|(slot, (kind, name))| saved::Device {
                kind: (*kind).into(),
                name: (*name).to_owned(),
                slot,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn names(machine: &Machine) -> (Vec<String>, Vec<String>) {
    (
        machine
            .blocks
            .rest
            .iter()
            .map(|block| format!("{}:{}", block.name, block.volume))
            .collect(),
        machine
            .nets
            .iter()
            .map(|net| format!("{}:{}", net.name, net.address))
            .collect(),
    )
}

#[test]
fn a_state_with_the_machine_s_devices_differs_in_nothing() {
    let machine = machine(&["data"], &["eth0"]);
    let state = state(&[
        (saved::Kind::Block, "boot"),
        (saved::Kind::Block, "data"),
        (saved::Kind::Net, "eth0"),
        (saved::Kind::Vsock, "vsock"),
    ]);
    let differing = Differing::of(&machine, &state);
    assert_eq!(names(&differing.kept(&machine)), names(&machine));
    assert_eq!(names(&differing.carried(&machine)), names(&machine));
}

#[test]
fn a_device_only_the_state_has_is_stood_in_for_with_no_volume_or_address() {
    let machine = machine(&[], &["eth0"]);
    let state = state(&[
        (saved::Kind::Block, "boot"),
        (saved::Kind::Block, "data"),
        (saved::Kind::Net, "eth0"),
        (saved::Kind::Net, "eth1"),
    ]);
    let differing = Differing::of(&machine, &state);
    assert_eq!(names(&differing.kept(&machine)), names(&machine));
    assert_eq!(
        names(&differing.carried(&machine)),
        (
            vec![String::from("data:")],
            vec![String::from("eth0:10.0.0.2"), String::from("eth1:")]
        )
    );
}

#[test]
fn a_device_the_state_lacks_is_left_out_of_the_machine_built_and_carried() {
    let machine = machine(&["data"], &["eth0", "eth1"]);
    let state = state(&[(saved::Kind::Block, "boot"), (saved::Kind::Net, "eth0")]);
    let differing = Differing::of(&machine, &state);
    let without = (Vec::<String>::new(), vec![String::from("eth0:10.0.0.2")]);
    assert_eq!(names(&differing.kept(&machine)), without);
    assert_eq!(names(&differing.carried(&machine)), without);
}

#[test]
fn a_state_that_kept_no_slots_is_taken_as_it_is() {
    let machine = machine(&["data"], &[]);
    let mut state = state(&[(saved::Kind::Block, "boot")]);
    for device in &mut state.devices {
        device.slot = 0;
    }
    let differing = Differing::of(&machine, &state);
    assert_eq!(names(&differing.kept(&machine)), names(&machine));
}
