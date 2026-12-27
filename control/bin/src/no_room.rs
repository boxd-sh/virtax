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

/// What a refused machine asked of placement: its processors, the memory
/// it adds to a worker's, the worker it named if it named one, and the
/// worker it is kept off (a move's own).
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    pub cpus: u32,
    pub more: u64,
    pub named: Option<&'a str>,
    pub not: Option<&'a str>,
}

impl<'a> Asked<'a> {
    /// A machine the record has, placed anew on no worker named: started or
    /// woken, all of its memory added.
    pub fn of_machine(state: &State, machine: &str) -> Self {
        let shape = state
            .table::<virtax_cluster::state::Machines>()
            .get(&machine.to_owned())
            .and_then(|machine| machine.shape.clone())
            .unwrap_or_default();
        Self {
            cpus: shape.cpus,
            more: shape.memory,
            named: None,
            not: None,
        }
    }

    /// A new machine started as `start` says: its size, or its point's.
    pub fn of_start(state: &State, start: Option<&model::Start>, named: Option<&'a str>) -> Self {
        use model::start::From;
        let size =
            |size: Option<&model::Size>| size.map_or((0, 0), |size| (size.cpus, size.memory));
        let (cpus, more) = match start.and_then(|start| start.from.as_ref()) {
            Some(From::Oci(oci)) => size(oci.size.as_ref()),
            Some(From::Efi(efi)) => size(efi.size.as_ref()),
            Some(From::Point(from)) => state
                .table::<virtax_cluster::state::Points>()
                .get(&from.point)
                .and_then(|point| point.shape.as_ref())
                .map_or((0, 0), |shape| (shape.cpus, shape.memory)),
            None => (0, 0),
        };
        Self {
            cpus,
            more,
            named,
            not: None,
        }
    }
}

/// The record's NoRoom when it says nothing of why, said with why: that no
/// worker is alive and taking machines, or else what each worker it could
/// have gone to is short of, when every one of them is short of something;
/// any other answer as it is.
pub fn said_of(state: &State, status: Status, asked: Asked<'_>) -> Status {
    let status = said(state, status);
    match failure::detail_of::<model::NoRoom>(&status) {
        Some(model::NoRoom { why: None, lacks }) if lacks.is_empty() => {
            match room_why(state, asked) {
                Some(why) => failure::refused(&model::NoRoom {
                    why: Some(why),
                    lacks: Vec::new(),
                }),
                None => status,
            }
        }
        _ => status,
    }
}

/// As [`said_of`], for a worker named outright: only what that worker is
/// short of, never that no worker is alive (the named worker is the
/// record's to speak of).
pub fn said_of_named(state: &State, status: Status, asked: Asked<'_>) -> Status {
    match failure::detail_of::<model::NoRoom>(&status) {
        Some(model::NoRoom { why: None, lacks }) if lacks.is_empty() => {
            match room_why(state, asked) {
                Some(why) => failure::refused(&model::NoRoom {
                    why: Some(why),
                    lacks: Vec::new(),
                }),
                None => status,
            }
        }
        _ => status,
    }
}

/// What every worker `asked` could have gone to is short of, in words; none
/// when one of them is short of nothing placement weighs here (something
/// else keeps the machine off), or there is none.
fn room_why(state: &State, asked: Asked<'_>) -> Option<String> {
    use virtax_cluster::apply::{Short, short_of};
    use virtax_cluster::state::member_name;
    let members = state.table::<Members>();
    let workers: Vec<(&str, &virtax_cluster::proto::Member)> = match asked.named {
        Some(named) => members
            .in_order()
            .filter(|member| member_name(member) == Some(named))
            .filter_map(|member| Some((member_name(member)?, member)))
            .collect(),
        None => members
            .on::<MemberTakingMachines>(&true)
            .filter_map(|member| Some((member_name(member)?, member)))
            .filter(|(name, _)| Some(*name) != asked.not)
            .collect(),
    };
    if workers.is_empty() {
        return None;
    }
    let mut shorts = Vec::with_capacity(workers.len());
    for (name, member) in workers {
        shorts.push((name, short_of(state, name, member, asked.cpus, asked.more)?));
    }
    let kind = |short: &Short| match short {
        Short::Processors { .. } => "processors",
        Short::Memory { .. } => "free memory",
        Short::MayGive { .. } => "memory it may still give",
    };
    let mut kinds: Vec<&str> = shorts.iter().map(|(_, short)| kind(short)).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let clauses: Vec<String> = shorts
        .iter()
        .map(|(name, short)| clause(name, short))
        .collect();
    let who = match asked.named {
        Some(named) => named.to_owned(),
        None => String::from("every worker"),
    };
    Some(format!(
        "{who} lacks {}: {}",
        kinds.join(" or "),
        clauses.join("; ")
    ))
}

/// One worker's short, with its figures.
fn clause(name: &str, short: &virtax_cluster::apply::Short) -> String {
    use virtax_cluster::apply::Short;
    match *short {
        Short::Processors { has, needs } => {
            format!("{name} has {has} processors and the machine needs {needs}")
        }
        Short::Memory { free, total, needs } => format!(
            "{name} has {} free of {} and the machine needs {}",
            gib(free),
            gib(total),
            gib(needs)
        ),
        Short::MayGive {
            given,
            total,
            times,
            needs,
        } => {
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "bytes of memory are far below 2^53, and the most is never negative"
            )]
            let most = (total as f64 * times) as u64;
            format!(
                "{name} has given {} of the {} it may give ({} times {times}) and the machine needs {}",
                gib(given),
                gib(most),
                gib(total),
                gib(needs)
            )
        }
    }
}

/// Bytes as GiB with one decimal.
fn gib(bytes: u64) -> String {
    #[expect(
        clippy::cast_precision_loss,
        reason = "bytes of memory are far below 2^53"
    )]
    let gib = bytes as f64 / f64::from(1u32 << 30);
    format!("{gib:.1} GiB")
}

#[cfg(test)]
mod tests;
