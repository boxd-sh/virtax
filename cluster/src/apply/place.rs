use super::{Answer, Applied, Phase, Refusal, State, given, member_name, model, proto, worker_at};
use crate::state::Members;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Need {
    pub cpus: u32,
    pub memory: u64,
}

impl Need {
    pub fn of(shape: Option<&model::Shape>) -> Self {
        shape.map_or_else(Self::default, |shape| Self {
            cpus: shape.cpus,
            memory: shape.memory,
        })
    }
}

pub fn takes_machines(member: &proto::Member) -> bool {
    member.membership() == proto::Membership::Serving
        && member.health() == proto::Health::Alive
        && member.held.is_none()
        && member
            .placement
            .is_none_or(|placement| placement == proto::Placement::Included as i32)
}

pub fn given_to(state: &proto::State, worker: &str) -> u64 {
    state
        .machines
        .iter()
        .filter(|machine| {
            let here = machine.on.as_deref() == Some(worker)
                && matches!(machine.wanted(), Phase::Running | Phase::Paused);
            here || machine.moving.as_deref() == Some(worker)
        })
        .filter_map(|machine| machine.shape.as_ref())
        .map(|shape| shape.memory)
        .fold(0, u64::saturating_add)
}

fn ratio(member: &proto::Member) -> Option<f64> {
    use proto::overcommit::Most;
    match member
        .overcommit
        .as_ref()
        .and_then(|overcommit| overcommit.most)
    {
        Some(Most::Times(times)) => Some(times),
        Some(Most::Disabled(_)) => None,
        None => Some(2.0),
    }
}

#[derive(Debug, Clone, Copy)]
enum Room {
    Unknown,
    Given { given: u64, total: u64 },
}

fn takes(state: &proto::State, worker: &str, member: &proto::Member, cpus: u32, more: u64) -> bool {
    if member.cpus.is_some_and(|most| cpus > most) {
        return false;
    }
    let Some(total) = member.memory_total else {
        return true;
    };
    let in_use = member.memory_in_use.unwrap_or(0);
    let free = total.checked_sub(in_use).is_some_and(|free| free >= more);
    let given = given_to(state, worker).saturating_add(more);
    #[expect(
        clippy::cast_precision_loss,
        reason = "bytes of memory are far below 2^53"
    )]
    let under = ratio(member).is_none_or(|times| given as f64 <= total as f64 * times);
    free && under
}

fn room(state: &proto::State, member: &proto::Member, need: Need) -> Option<Room> {
    let name = member_name(member)?;
    if !takes_machines(member) || !takes(state, name, member, need.cpus, need.memory) {
        return None;
    }
    Some(match member.memory_total {
        Some(total) => Room::Given {
            given: given_to(state, name),
            total,
        },
        None => Room::Unknown,
    })
}

fn before(one: Room, other: Room) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (one, other) {
        (Room::Given { given: a, total: x }, Room::Given { given: b, total: y }) => {
            (u128::from(a) * u128::from(y)).cmp(&(u128::from(b) * u128::from(x)))
        }
        (Room::Given { .. }, Room::Unknown) => Ordering::Less,
        (Room::Unknown, Room::Given { .. }) => Ordering::Greater,
        (Room::Unknown, Room::Unknown) => Ordering::Equal,
    }
}

pub fn grows(state: &State, worker: &str, cpus: u32, more: u64) -> Result<(), Refusal> {
    let member = worker_at(state, worker)?;
    match takes(state, worker, member, cpus, more) {
        true => Ok(()),
        false => Err(model::NoRoom {}.into()),
    }
}

pub fn pick(state: &State, need: Need, not: Option<&str>) -> Result<String, Refusal> {
    state
        .table::<Members>()
        .in_order()
        .enumerate()
        .filter(|(_, member)| super::is_worker(member) && member_name(member) != not)
        .filter_map(|(at, member)| Some((at, member, room(state, member, need)?)))
        .min_by(|(a, _, one), (b, _, other)| before(*one, *other).then(a.cmp(b)))
        .and_then(|(_, member, _)| member_name(member).map(String::from))
        .ok_or_else(|| model::NoRoom {}.into())
}

pub fn check(state: &State, worker: &str, need: Need) -> Result<(), Refusal> {
    let member = worker_at(state, worker)?;
    match room(state, member, need) {
        Some(_) => Ok(()),
        None => Err(model::NoRoom {}.into()),
    }
}

/// The volumes of `disks`, a machine's disks in the order it has its
/// blocks, its boot disk first: from the fifth rules in that order, each
/// found by its disk; below them in the order the state lists the volumes.
fn volumes_of<'s>(state: &'s proto::State, disks: &[&str]) -> Vec<&'s proto::Volume> {
    match crate::rules::fifth(state) {
        true => disks
            .iter()
            .filter_map(|disk| state.volumes.iter().find(|volume| volume.name == *disk))
            .collect(),
        false => state
            .volumes
            .iter()
            .filter(|volume| disks.contains(&volume.name.as_str()))
            .collect(),
    }
}

pub fn where_open<'a>(
    state: &proto::State,
    disks: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let disks: Vec<&str> = disks.into_iter().collect();
    volumes_of(state, &disks)
        .into_iter()
        .find_map(|volume| volume.open.clone())
}

pub fn where_held<'a>(
    state: &proto::State,
    disks: impl IntoIterator<Item = &'a str>,
) -> Option<(String, String)> {
    let disks: Vec<&str> = disks.into_iter().collect();
    volumes_of(state, &disks)
        .into_iter()
        .find_map(|volume| Some((volume.name.clone(), volume.held.clone()?)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placing {
    On(String),
    Waits(String),
}

pub fn to_start(
    state: &State,
    given: &str,
    need: Need,
    disks: &[String],
) -> Result<Placing, Refusal> {
    let disks = || disks.iter().map(String::as_str);
    if !given.is_empty() {
        worker_at(state, given)?;
    }
    if let Some((volume, holder)) = where_held(state, disks()) {
        if (given.is_empty() || given == holder) && check(state, &holder, need).is_ok() {
            return Ok(Placing::On(holder));
        }
        return Ok(Placing::Waits(format!(
            "it waits for its disk {volume} to be let go by {holder}"
        )));
    }
    near(state, given, need, where_open(state, disks())).map(Placing::On)
}

pub fn near(
    state: &State,
    given: &str,
    need: Need,
    open: Option<String>,
) -> Result<String, Refusal> {
    match open {
        Some(open) if given.is_empty() && check(state, &open, need).is_ok() => Ok(open),
        _ => on(state, given, need, None),
    }
}

pub fn on(state: &State, given: &str, need: Need, not: Option<&str>) -> Result<String, Refusal> {
    if given.is_empty() {
        return pick(state, need, not);
    }
    check(state, given, need)?;
    Ok(String::from(given))
}

pub fn capacity(state: &mut State, change: proto::Capacity) -> Applied {
    given(&change.node, "the worker whose room is told")?;
    worker_at(state, &change.node)?;
    let _ = state.update::<Members, ()>(&change.node, |member| {
        member.cpus = (change.cpus != 0).then_some(change.cpus);
        member.memory_total = (change.memory_total != 0).then_some(change.memory_total);
        if change.memory_in_use.is_some() {
            member.memory_in_use = change.memory_in_use;
        }
        if change.overcommit.is_some() {
            member.overcommit = change.overcommit;
        }
        if change.memory_reclaimable.is_some() {
            member.memory_reclaimable = change.memory_reclaimable;
        }
        if change.put_away_told
            || change.memory_put_away.is_some()
            || change.put_away_room.is_some()
        {
            member.memory_put_away = change.memory_put_away;
            member.put_away_room = change.put_away_room;
        }
        if change.disk_told || change.disk.is_some() {
            member.disk = change.disk;
            member.disk_used = change.disk_used;
            member.disk_unpushed = change.disk_unpushed;
            member.disk_cached = change.disk_cached;
        }
    });
    let answer = Answer::of(worker_at(state, &change.node)?);
    super::room::seen(state, &change.volumes);
    if change.segment != 0
        && let Some(pool) = state.pools.get_mut(&change.node)
        && pool.segment == 0
    {
        pool.segment = change.segment;
    }
    if !change.pool.is_empty() && !state.pools.contains_key(&change.node) {
        let stretches = super::room::unheld(state, &change.node, change.pool);
        state.pools.insert(
            change.node,
            proto::WorkerPool {
                stretches,
                segment: change.segment,
            },
        );
    }
    Ok(answer)
}
