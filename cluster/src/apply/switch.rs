use std::collections::BTreeSet;

use super::{
    Answer, Applied, Is, Phase, Refusal, blocks, disk_layer, given, machine_at, proto,
    settle_drains, worker_at,
};
use proto::segment::Use;

fn refused(machine: &str, why: &str) -> Refusal {
    proto::NotSwitched {
        machine: String::from(machine),
        why: String::from(why),
    }
    .into()
}

fn held_by<'a>(
    state: &'a proto::State,
    by: &'a str,
    layer: &'a proto::StoredLayerName,
) -> impl Iterator<Item = &'a proto::Segment> {
    state.segments.iter().filter(move |segment| {
        matches!(&segment.r#use, Some(Use::Held(held)) if held.by == by && held.layer.as_ref() == Some(layer))
    })
}

/// Whether the state is as the switch expects it; why not, when it is not.
fn expected(state: &proto::State, switch: &proto::Switch) -> Result<(), &'static str> {
    let machine =
        &state.machines[machine_at(state, &switch.machine).map_err(|_| "no such machine")?];
    if machine.on.as_deref() != Some(switch.from.as_str()) {
        return Err("the machine is not on the worker it leaves");
    }
    if machine.moving.as_deref() != Some(switch.to.as_str()) {
        return Err("the machine is not moving to that worker");
    }
    if !matches!(machine.phase(), Phase::Running | Phase::Paused) {
        return Err("the machine neither runs nor is paused");
    }
    let to = worker_at(state, &switch.to).map_err(|_| "the worker it moves to is not a member")?;
    if !super::place::takes_machines(&state.members[to]) {
        return Err("the worker it moves to takes no machines");
    }
    let told = (switch.incarnation, switch.sequence);
    let applied = state
        .reported
        .iter()
        .find(|known| known.node == switch.from)
        .map(|known| (known.incarnation, known.sequence));
    if told != (0, 0) && applied.is_none_or(|applied| applied < told) {
        return Err("a report the worker made before the switch is not applied yet");
    }
    let disks: BTreeSet<&str> = blocks(machine.shape.as_ref())
        .map(|block| block.disk.as_str())
        .collect();
    let named: BTreeSet<&str> = switch
        .volumes
        .iter()
        .map(|volume| volume.volume.as_str())
        .collect();
    if named != disks || named.len() != switch.volumes.len() {
        return Err("the switch does not name each of the machine's volumes once");
    }
    for told in &switch.volumes {
        let volume = state
            .volumes
            .iter()
            .find(|volume| volume.name == told.volume)
            .ok_or("a volume of the machine is not known")?;
        if volume.open.as_deref() != Some(switch.from.as_str()) {
            return Err("a volume of the machine is not open on the worker it leaves");
        }
        if !volume
            .chain
            .last()
            .is_some_and(|top| top.is() == Is::Live && top.layer == told.live)
        {
            return Err("a volume's live layer is not the one the switch names");
        }
        let layer = disk_layer(&told.live);
        let held: BTreeSet<(&str, u64)> = held_by(state, &switch.from, &layer)
            .map(|segment| (segment.on.as_str(), segment.at))
            .collect();
        let named: BTreeSet<(&str, u64)> = told
            .held
            .iter()
            .map(|segment| (segment.on.as_str(), segment.at))
            .collect();
        if held != named || named.len() != told.held.len() {
            return Err(
                "the places held for a volume's live layer are not the ones the switch names",
            );
        }
    }
    Ok(())
}

/// The machine is on the worker it moves to from this change on: its
/// volumes open there, each live layer carried on from where it was left,
/// and the places held for it held by that worker.
pub fn switch(state: &mut proto::State, switch: proto::Switch) -> Applied {
    given(&switch.machine, "the machine that is switched")?;
    given(&switch.from, "the worker the machine leaves")?;
    given(&switch.to, "the worker the machine moves to")?;
    machine_at(state, &switch.machine)?;
    expected(state, &switch).map_err(|why| refused(&switch.machine, why))?;
    let at = machine_at(state, &switch.machine)?;
    let machine = &mut state.machines[at];
    machine.on = Some(switch.to.clone());
    machine.moving = None;
    machine.called_off = None;
    let carried = machine.from.take();
    let answer = Answer::of(&*machine);
    for told in &switch.volumes {
        if let Some(volume) = state
            .volumes
            .iter_mut()
            .find(|volume| volume.name == told.volume)
        {
            volume.open = Some(switch.to.clone());
            volume.held = Some(switch.to.clone());
            volume.left = Some(proto::LiveLeft {
                layer: told.live.clone(),
                end: told.end,
                sequence: told.sequence,
            });
        }
        let layer = disk_layer(&told.live);
        for segment in &mut state.segments {
            if let Some(Use::Held(held)) = &mut segment.r#use
                && held.by == switch.from
                && held.layer.as_ref() == Some(&layer)
            {
                held.by.clone_from(&switch.to);
            }
        }
    }
    state.called_off.remove(&switch.machine);
    if let Some(point) = carried {
        state
            .taken
            .retain(|known| known.point != point || known.machine != switch.machine);
    }
    state
        .regions
        .retain(|region| region.machine != switch.machine);
    settle_drains(state);
    Ok(answer)
}
