use virtax_cluster::proto::{
    self, NewDevice, PlugDevice, UnplugDevice, change::Change, new_device,
};
use virtax_cluster::{Agreed, Position};
use virtax_machine::proto::{self as model, BlockDevice, Device, device};

use super::left_of;

fn block(name: &str, disk: &str) -> Device {
    Device {
        kind: Some(device::Kind::Block(BlockDevice {
            name: name.to_owned(),
            disk: disk.to_owned(),
            mount_at: None,
        })),
    }
}

fn disk(id: &str) -> model::Disk {
    model::Disk {
        id: id.to_owned(),
        ready: true,
        ..Default::default()
    }
}

fn before() -> virtax_cluster::state::State {
    proto::State {
        machines: vec![proto::Placed {
            id: "mch_1".to_owned(),
            shape: Some(model::Shape {
                devices: vec![block("data", "dsk_data"), block("boot", "dsk_boot")],
                ..Default::default()
            }),
            ..Default::default()
        }],
        disks: vec![disk("dsk_boot"), disk("dsk_data"), disk("dsk_new")],
        ..Default::default()
    }
    .into()
}

fn agreed(at: u64, change: Change) -> Agreed {
    Agreed {
        change: proto::Change {
            change: Some(change),
        },
        at: Position(at),
        trace: None,
    }
}

fn unplug(name: &str) -> Change {
    Change::UnplugDevice(UnplugDevice {
        machine: "mch_1".to_owned(),
        name: name.to_owned(),
    })
}

fn plug(machine: &str, name: &str, disk: &str) -> Change {
    Change::PlugDevice(PlugDevice {
        machine: machine.to_owned(),
        device: Some(NewDevice {
            kind: Some(new_device::Kind::Block(BlockDevice {
                name: name.to_owned(),
                disk: disk.to_owned(),
                mount_at: None,
            })),
        }),
    })
}

#[test]
fn with_nothing_agreed_between_the_disks_are_those_read_the_boot_disk_first() {
    assert_eq!(left_of(&before(), &[], "mch_1"), ["dsk_boot", "dsk_data"]);
}

#[test]
fn a_disk_unplugged_while_the_removal_was_agreed_is_not_named() {
    let between = [agreed(11, unplug("data"))];
    assert_eq!(left_of(&before(), &between, "mch_1"), ["dsk_boot"]);
}

#[test]
fn a_disk_plugged_while_the_removal_was_agreed_is_named() {
    let between = [agreed(11, plug("mch_1", "more", "dsk_new"))];
    assert_eq!(
        left_of(&before(), &between, "mch_1"),
        ["dsk_boot", "dsk_data", "dsk_new"]
    );
}

#[test]
fn a_plug_and_an_unplug_in_either_order_are_applied_as_they_were_agreed() {
    let plugged_first = [
        agreed(11, plug("mch_1", "more", "dsk_new")),
        agreed(12, unplug("data")),
    ];
    assert_eq!(
        left_of(&before(), &plugged_first, "mch_1"),
        ["dsk_boot", "dsk_new"]
    );
    let unplugged_first = [
        agreed(11, unplug("data")),
        agreed(12, plug("mch_1", "again", "dsk_data")),
    ];
    assert_eq!(
        left_of(&before(), &unplugged_first, "mch_1"),
        ["dsk_boot", "dsk_data"]
    );
}

#[test]
fn a_refused_plug_and_another_machine_s_plug_change_nothing() {
    let between = [
        agreed(11, plug("mch_1", "boot", "dsk_new")),
        agreed(12, plug("mch_2", "more", "dsk_new")),
    ];
    assert_eq!(
        left_of(&before(), &between, "mch_1"),
        ["dsk_boot", "dsk_data"]
    );
}
