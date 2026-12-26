//! From the eleventh rules, what the record has as a machine's memory is the
//! memory the machine really has: when its guest could not give up all that
//! a resize asked, or could not take all of it, the worker it runs on says how
//! much it has now, and the record takes that. What the worker is counted as
//! giving, and what a point of the machine records, follow the record.

use super::{Answer, Applied, change_machine, machine_at, noted};
use crate::proto;
use crate::state::State;
use model::Phase;
use virtax_machine::proto as model;

/// The memory `reached.machine` has after the resize to `reached.asked`, as
/// its worker said: taken only from the worker it runs on, while it runs or
/// is paused there and does not move, and only while the record still has
/// what was asked; a later resize, or a move, makes the report one of
/// nothing.
pub(super) fn said(state: &mut State, reached: proto::reported::Reached, by: &str) -> Applied {
    let machine = machine_at(state, &reached.machine)?;
    if machine.on.as_deref() != Some(by) {
        return Err(proto::NotItsWorker {
            machine: reached.machine,
            node: String::from(by),
        }
        .into());
    }
    let shape = machine.shape.clone().unwrap_or_default();
    let most = shape.most.map_or(shape.memory, |most| most.memory);
    if reached.memory == 0 || reached.memory > most {
        return Err(model::OverMost {
            most: Some(shape.most.unwrap_or(model::Most {
                cpus: shape.cpus,
                memory: shape.memory,
            })),
        }
        .into());
    }
    let stands = matches!(machine.phase(), Phase::Running | Phase::Paused)
        && matches!(machine.wanted(), Phase::Running | Phase::Paused)
        && machine.moving.is_none()
        && machine.arriving.is_none()
        && shape.memory == reached.asked
        && shape.memory != reached.memory;
    if !stands {
        tracing::info!(
            machine = reached.machine,
            asked = reached.asked,
            memory = reached.memory,
            "the memory a machine reached is of a resize the record no longer has: nothing changes"
        );
        return noted();
    }
    tracing::info!(
        machine = reached.machine,
        asked = reached.asked,
        memory = reached.memory,
        "the machine's guest could not give up all the memory asked: the record has what it reached"
    );
    change_machine(state, &reached.machine, |machine| {
        machine.shape.get_or_insert_with(Default::default).memory = reached.memory;
        Answer::of(&*machine)
    })
}
