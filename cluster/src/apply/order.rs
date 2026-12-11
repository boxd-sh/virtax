use super::{Answer, Applied, Refusal, machine_of, machines, proto};
use crate::state::State;
use proto::reported::Reported;

pub fn reported(state: &mut State, reported: proto::Reported) -> Applied {
    if reported.by.is_empty() {
        return super::reported(state, reported);
    }
    let told = (reported.incarnation, reported.sequence);
    match state
        .reported
        .iter_mut()
        .find(|known| known.node == reported.by)
    {
        Some(known) if (known.incarnation, known.sequence) >= told => {
            return Ok(Answer::of(&proto::Noted {}));
        }
        Some(known) => (known.incarnation, known.sequence) = told,
        None => state.reported.push(proto::ReportsUpTo {
            node: reported.by.clone(),
            incarnation: reported.incarnation,
            sequence: reported.sequence,
        }),
    }
    its_worker(state, &reported)?;
    its_volume(state, &reported)?;
    super::reported(state, reported)
}

/// A freeze is taken only from the worker that has the volume: the one that
/// holds it, or opens it, or the one its machine is moving to. A volume no
/// worker has takes a freeze from any.
fn its_volume(state: &State, reported: &proto::Reported) -> Result<(), Refusal> {
    let Some(Reported::Frozen(frozen)) = &reported.reported else {
        return Ok(());
    };
    let Some(volume) = state
        .volumes
        .iter()
        .find(|volume| volume.name == frozen.frozen)
    else {
        return Ok(());
    };
    let Some(holder) = volume.held.as_deref().or(volume.open.as_deref()) else {
        return Ok(());
    };
    let by = reported.by.as_str();
    let moving_here = state
        .table::<crate::state::Machines>()
        .on::<crate::state::MachineMoving>(&String::from(by))
        .any(|machine| super::blocks(machine.shape.as_ref()).any(|block| block.disk == volume.name));
    if holder == by || volume.open.as_deref() == Some(by) || moving_here {
        return Ok(());
    }
    tracing::warn!(
        volume = volume.name,
        by,
        holder,
        live = frozen.live,
        "a freeze from a worker that does not have the volume is refused"
    );
    Err(proto::NotItsVolume {
        volume: volume.name.clone(),
        node: reported.by.clone(),
    }
    .into())
}

pub(super) fn its_worker(state: &State, reported: &proto::Reported) -> Result<(), Refusal> {
    let machine = match &reported.reported {
        Some(Reported::Transition(transition)) => &transition.machine,
        Some(Reported::Regions(regions)) => &regions.machine,
        Some(Reported::Ended(ended)) => &ended.machine,
        Some(Reported::Moved(moved)) => &moved.machine,
        Some(Reported::Stayed(stayed)) => &stayed.machine,
        Some(Reported::Waiting(waiting)) => &waiting.machine,
        _ => return Ok(()),
    };
    let Some(placed) = machine_of(state, machine) else {
        return Ok(());
    };
    let by = Some(reported.by.as_str());
    if placed.on.is_none() || placed.on.as_deref() == by || placed.moving.as_deref() == by {
        return Ok(());
    }
    Err(proto::NotItsWorker {
        machine: machine.clone(),
        node: reported.by.clone(),
    }
    .into())
}
