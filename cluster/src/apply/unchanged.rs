use std::collections::HashSet;

use super::{Answer, Outcome, Phase, blocks, member_name, memory_layer, proto};
use proto::reported::Reported;

/// What applying a report answers, when it is certain that applying it
/// changes nothing but the reporter's last told sequence; `None` whenever it
/// might change anything else.
pub(crate) fn by(state: &crate::state::State, reported: &proto::Reported) -> Option<Outcome> {
    if !reported.by.is_empty() {
        let told = (reported.incarnation, reported.sequence);
        if state
            .reported
            .iter()
            .any(|known| known.node == reported.by && (known.incarnation, known.sequence) >= told)
        {
            return Some(Outcome::Done(Answer::of(&proto::Noted {})));
        }
        if let Err(refusal) = super::order::its_worker(state, reported) {
            return Some(Outcome::Refused(refusal));
        }
    }
    let answer = match reported.reported.as_ref()? {
        Reported::Transition(transition) => self::transition(state, transition),
        Reported::Waiting(waiting) => self::waiting(state, waiting),
        Reported::DiskWaiting(waiting) => disk_waiting(state, waiting),
        Reported::Here(here) => self::here(state, here),
        Reported::Gone(gone) => self::gone(state, gone),
        Reported::Regions(regions) => self::regions(state, regions),
        _ => None,
    }?;
    Some(Outcome::Done(answer))
}

fn transition(state: &proto::State, transition: &proto::Transition) -> Option<Answer> {
    let to = transition.to();
    if !matches!(to, Phase::Running | Phase::Paused) || transition.to != to as i32 {
        return None;
    }
    let machine = state
        .machines
        .iter()
        .find(|machine| machine.id == transition.machine)?;
    if machine.phase != transition.to || machine.wanted != transition.to {
        return None;
    }
    if machine.arriving.is_some() {
        return None;
    }
    let on = machine.on.as_ref()?;
    if !transition.on.is_empty() && transition.on != *on {
        return None;
    }
    if machine.moving.as_ref() == Some(on) {
        return None;
    }
    if to == Phase::Running && machine.from.is_some() {
        return None;
    }
    let disks: HashSet<&str> = blocks(machine.shape.as_ref())
        .map(|block| block.disk.as_str())
        .collect();
    let opened = state.volumes.iter().all(|volume| {
        !disks.contains(volume.name.as_str())
            || (volume.open.as_ref() == Some(on) && volume.held.as_ref() == Some(on))
    });
    (opened && !drains_settle(state)).then(|| Answer::of(machine))
}

fn drains_settle(state: &proto::State) -> bool {
    let draining: Vec<&str> = state
        .members
        .iter()
        .filter(|member| member.membership() == proto::Membership::Draining)
        .filter_map(member_name)
        .collect();
    if draining.is_empty() {
        return false;
    }
    let busy: HashSet<&str> = state
        .machines
        .iter()
        .filter_map(|machine| machine.on.as_deref())
        .collect();
    draining.iter().any(|name| !busy.contains(name))
}

fn waiting(state: &proto::State, waiting: &proto::reported::Waiting) -> Option<Answer> {
    let machine = state
        .machines
        .iter()
        .find(|machine| machine.id == waiting.machine)?;
    let why = waiting.why.as_ref().filter(|why| !why.is_empty());
    (machine.waiting.as_ref() == why).then(|| Answer::of(machine))
}

fn disk_waiting(state: &proto::State, waiting: &proto::reported::DiskWaiting) -> Option<Answer> {
    let disk = state.disks.iter().find(|disk| disk.id == waiting.disk)?;
    let why = waiting
        .why
        .as_ref()
        .filter(|why| !why.is_empty() && !disk.ready);
    (disk.waiting.as_ref() == why).then(|| Answer::of(disk))
}

fn layer<'a>(state: &'a proto::State, name: &str) -> Option<&'a proto::StoredLayer> {
    let layer = memory_layer(name);
    state
        .layers
        .iter()
        .find(|known| known.layer.as_ref() == Some(&layer))
}

fn here(state: &proto::State, here: &proto::reported::Here) -> Option<Answer> {
    layer(state, &here.here)?
        .here
        .contains(&here.on)
        .then(|| Answer::of(&proto::Noted {}))
}

fn gone(state: &proto::State, gone: &proto::reported::Gone) -> Option<Answer> {
    layer(state, &gone.gone)
        .is_none_or(|known| !known.here.contains(&gone.on))
        .then(|| Answer::of(&proto::Noted {}))
}

fn regions(state: &crate::state::State, regions: &proto::Regions) -> Option<Answer> {
    if !state
        .machines
        .iter()
        .any(|machine| machine.id == regions.machine)
    {
        return None;
    }
    let table = state.table::<crate::state::Regions>();
    let told = regions.are.len();
    let mine = table.of_machine(&regions.machine).count();
    table.len().checked_sub(told)?;
    let last = table
        .in_order()
        .rev()
        .take(told)
        .zip(regions.are.iter().rev())
        .all(|(known, region)| {
            known.region
                == proto::MachineRegion {
                    machine: regions.machine.clone(),
                    at: region.at,
                    size: region.size,
                    layers: region.layers.clone(),
                }
        });
    (mine == told && last).then(|| Answer::of(&proto::Noted {}))
}
