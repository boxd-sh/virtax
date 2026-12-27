//! NoRoom's why when no worker is alive and taking machines: what asking
//! again in a few seconds may get past, where a full cluster does not.

use tonic::Status;
use virtax_cluster::state::{MemberTakingMachines, Members, State};
use virtax_machine::proto as model;

use crate::failure;

/// NoRoom's why when no worker is alive and taking machines.
pub const NONE_TAKES: &str = "no worker can take machines now: none is alive and taking them";

/// Whether `state` has no worker alive and taking machines.
fn none_takes(state: &State) -> bool {
    state
        .table::<Members>()
        .count::<MemberTakingMachines>(&true)
        == 0
}

fn none_takes_now() -> Status {
    failure::refused(&model::NoRoom {
        why: Some(NONE_TAKES.to_owned()),
        lacks: Vec::new(),
    })
}

/// Before a machine that names no worker is proposed: NoRoom, saying so,
/// when no worker is alive and taking machines.
pub fn before(state: &State) -> Result<(), Status> {
    match none_takes(state) {
        true => Err(none_takes_now()),
        false => Ok(()),
    }
}

/// The record's NoRoom when it says nothing of why, said with why when no
/// worker is alive and taking machines; any other answer as it is.
pub fn said(state: &State, status: Status) -> Status {
    match failure::detail_of::<model::NoRoom>(&status) {
        Some(model::NoRoom { why: None, lacks }) if lacks.is_empty() && none_takes(state) => {
            none_takes_now()
        }
        _ => status,
    }
}

#[cfg(test)]
mod tests;
