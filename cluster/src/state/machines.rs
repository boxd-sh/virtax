//! The machines, by id: the one write that makes one puts it last, so blob
//! order is the order they were made in, and settle_unplaced places those
//! that wait for room in that order (`apply::create_machine`). Every other
//! write changes a row where it stands; removing one keeps the order of the
//! rest.

use virtax_machine::proto::device;

use super::kinds::Feeds;
use super::table::{Field, Kind};
use crate::proto;

pub struct Machines;

impl Field for Machines {
    const FIELD: &'static str = "machines";
    type Key = String;
    type Row = proto::Placed;
}

impl Kind for Machines {
    type Indexes = MachineIndexes;

    fn key(row: &proto::Placed) -> String {
        row.id.clone()
    }
}

/// A machine names no layer: its regions are a kind of their own.
impl Feeds for Machines {}

fn devices(machine: &proto::Placed) -> impl Iterator<Item = &device::Kind> {
    machine
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| device.kind.as_ref())
}

crate::index!(
    /// The machines by the worker they are on.
    pub MachineOn on Machines: String = |machine: &proto::Placed| machine.on.clone()
);
crate::index!(
    /// The machines by the worker they are moving to.
    pub MachineMoving on Machines: String = |machine: &proto::Placed| machine.moving.clone()
);
crate::index!(
    /// The machines by the point they carry on from.
    pub MachineFrom on Machines: String = |machine: &proto::Placed| machine.from.clone()
);
crate::index!(
    /// The machines by each disk they have as a block.
    pub MachineDisk on Machines: String = |machine: &proto::Placed| devices(machine).filter_map(|kind| match kind {
        device::Kind::Block(block) => Some(block.disk.clone()),
        device::Kind::Net(_) => None,
    })
);
crate::index!(
    /// The machines by each address their nets have, as it is written.
    pub MachineAddress on Machines: String = |machine: &proto::Placed| devices(machine).filter_map(|kind| match kind {
        device::Kind::Net(net) => net.address.clone(),
        device::Kind::Block(_) => None,
    })
);
crate::indexes!(pub MachineIndexes for Machines {
    MachineOn,
    MachineMoving,
    MachineFrom,
    MachineDisk,
    MachineAddress,
});
