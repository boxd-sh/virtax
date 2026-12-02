use super::{Answer, Applied, Refusal, proto};
use proto::reported::Reported;

pub fn reported(state: &mut proto::State, reported: proto::Reported) -> Applied {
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
    super::reported(state, reported)
}

pub(super) fn its_worker(state: &proto::State, reported: &proto::Reported) -> Result<(), Refusal> {
    let machine = match &reported.reported {
        Some(Reported::Transition(transition)) => &transition.machine,
        Some(Reported::Regions(regions)) => &regions.machine,
        Some(Reported::Ended(ended)) => &ended.machine,
        Some(Reported::Moved(moved)) => &moved.machine,
        Some(Reported::Stayed(stayed)) => &stayed.machine,
        Some(Reported::Waiting(waiting)) => &waiting.machine,
        _ => return Ok(()),
    };
    let Some(placed) = state.machines.iter().find(|placed| placed.id == *machine) else {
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
