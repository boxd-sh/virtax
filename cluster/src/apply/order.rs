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
    if matches!(reported.reported, Some(Reported::Granted(_))) {
        if let Err(refusal) =
            its_volume(state, &reported).and_then(|()| its_place(state, &reported))
        {
            tracing::error!(
                refused = refusal.detail_type,
                "a grant that would be refused is recorded: its worker has written there already"
            );
        }
    } else {
        its_volume(state, &reported)?;
    }
    super::reported(state, reported)
}

fn volume_written(state: &proto::State, reported: &proto::Reported) -> Option<String> {
    match &reported.reported {
        Some(Reported::Frozen(frozen)) => Some(frozen.frozen.clone()),
        Some(Reported::Granted(granted)) => match granted.to.as_ref()?.name.as_ref()? {
            proto::stored_layer_name::Name::Disk(layer) => state
                .volumes
                .iter()
                .find(|volume| volume.chain.iter().any(|known| known.layer == *layer))
                .map(|volume| volume.name.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn its_volume(state: &proto::State, reported: &proto::Reported) -> Result<(), Refusal> {
    let Some(name) = volume_written(state, reported) else {
        return Ok(());
    };
    let Some(volume) = state.volumes.iter().find(|volume| volume.name == name) else {
        return Ok(());
    };
    let Some(holder) = volume.held.as_deref().or(volume.open.as_deref()) else {
        return Ok(());
    };
    let by = reported.by.as_str();
    let moving_here = state.machines.iter().any(|machine| {
        machine.moving.as_deref() == Some(by)
            && super::blocks(machine.shape.as_ref()).any(|block| block.disk == name)
    });
    if holder == by || moving_here {
        return Ok(());
    }
    tracing::warn!(
        volume = name,
        by,
        holder,
        report = ?reported.reported,
        "a report that writes a volume from a worker that does not have it is refused"
    );
    Err(proto::NotItsVolume {
        volume: name,
        node: reported.by.clone(),
    }
    .into())
}

fn its_place(state: &proto::State, reported: &proto::Reported) -> Result<(), Refusal> {
    let Some(Reported::Granted(granted)) = &reported.reported else {
        return Ok(());
    };
    let Some(segment) = granted.granted.as_ref() else {
        return Ok(());
    };
    let Some(pool) = state
        .pools
        .get(&granted.by)
        .filter(|pool| !pool.stretches.is_empty())
    else {
        return Ok(());
    };
    let inside = pool.stretches.iter().any(|stretch| {
        stretch.pool == segment.on && (stretch.from..stretch.to).contains(&segment.at)
    });
    if inside {
        return Ok(());
    }
    tracing::warn!(
        node = granted.by,
        on = segment.on,
        at = segment.at,
        "a segment outside the pieces its worker was handed is refused"
    );
    Err(proto::NotItsPlace {
        node: granted.by.clone(),
        on: segment.on.clone(),
        at: segment.at,
    }
    .into())
}

fn its_worker(state: &proto::State, reported: &proto::Reported) -> Result<(), Refusal> {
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
