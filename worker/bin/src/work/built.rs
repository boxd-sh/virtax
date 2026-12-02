//! How a moving machine is built where it runs now, as its vmm says, for the
//! worker it moves to: what that worker prepares a vmm as ahead of the switch.

use super::{Cluster, Hand, Processes};

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// How this worker's vmm has the machine built, or none when it does not
    /// say: the worker it moves to then takes and starts it at the carry-on.
    pub(super) async fn as_built(&mut self) -> Option<virtax_vmm::AsBuilt> {
        None
    }
}
