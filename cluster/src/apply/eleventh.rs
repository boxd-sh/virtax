//! The eleventh rules' raise: what it puts right of what a cluster at the
//! tenth already holds. Each piece of the eleventh rules hooks in in three
//! places, and nowhere else:
//!
//! 1. **At the change:** where the piece's change is applied, it asks
//!    `crate::rules::eleventh(state)` and keeps the tenth rules' way below
//!    them, byte for byte (`applied`).
//! 2. **At the raise:** if the piece puts something right of a cluster that
//!    rested at the tenth, it adds one function here and one line to
//!    [`at_the_raise`], said of the thing itself (never stopping, starting
//!    or changing a machine that runs), and a test of it in its own
//!    `*_tests.rs`.
//! 3. **Its golden:** it teaches `cluster/tests/same_state/generator.rs` the
//!    situation it changes (a change kind or a field it sets), behind the
//!    generator's own switch for the eleventh rules; the replay of the raise
//!    (`cluster/tests/eleventh_replay.rs`, with goldens at the tenth from a
//!    0.1.22 build) is written last over the whole branch, so a piece adds
//!    no golden of its own.

use crate::state::{State, Volumes};

/// Puts right, once, at the change that raises the cluster to the eleventh
/// rules, what each piece says of what a cluster at the tenth holds: one
/// line a piece, in the order the pieces came.
pub(crate) fn at_the_raise(state: &mut State, raise: &crate::proto::RaiseRules) {
    held_where_open(state);
    super::public::aliases_beside_the_clusters_go(state);
    stopped_with_an_unkept_from(state);
    // A certificate made elsewhere is shown with the pair its secrets hold
    // now, when the proposing node found it whole and covering its hosts;
    // otherwise its why says what they hold, and what was shown goes on.
    super::public::take_judged(state, &raise.judged);
}

/// A disk in use on the worker that has it open, and that the record has
/// held by none, is held by that worker again: a build before the eleventh
/// rules let a worker's word that it let a disk go clear the hold of one it
/// had open again for another machine. In use: a block of a machine the
/// record has on that worker, running or paused and wanted so, neither
/// moving nor arriving. A disk let go for a hibernation, a stop or a move is
/// left as it is: the machine's next transition settles it.
/// Whether `disk` is in use on `worker`: a machine there has it, running
/// or paused and wanted so, neither moving nor arriving. Nothing asked of
/// such a machine lets the disk go, so neither the raise nor a worker's
/// word that it let the disk go leaves it held by none.
pub(crate) fn in_use_on(state: &State, disk: &str, worker: &str) -> bool {
    use super::{MachineDisk, Machines, Phase};
    let disk = String::from(disk);
    state
        .table::<Machines>()
        .by_in_order::<MachineDisk>(disk.clone()..=disk)
        .any(|machine| {
            machine.on.as_deref() == Some(worker)
                && matches!(machine.phase(), Phase::Running | Phase::Paused)
                && matches!(machine.wanted(), Phase::Running | Phase::Paused)
                && machine.moving.is_none()
                && machine.arriving.is_none()
        })
}

fn held_where_open(state: &mut State) {
    let unheld: Vec<(String, String)> = state
        .table::<Volumes>()
        .in_order()
        .filter(|volume| volume.held.is_none())
        .filter_map(|volume| Some((volume.name.clone(), volume.open.clone()?)))
        .filter(|(name, open)| in_use_on(state, name, open))
        .collect();
    for (name, open) in unheld {
        state.update::<Volumes, _>(&name, |volume| volume.held = Some(open));
    }
}

/// A machine that is stopped and whose `from` names no point of the record
/// and no kept hibernation was stopped while its own hibernation was under
/// way, by a build before the eleventh rules: it keeps no point to carry on
/// from, so that its next start starts it afresh and is not called off
/// first. A machine made from a point, or from one that carries a kept
/// hibernation, keeps it. A machine that runs, is paused or is hibernated
/// is not looked at.
fn stopped_with_an_unkept_from(state: &mut State) {
    use super::{Machines, Phase};
    let unkept: Vec<String> = state
        .table::<Machines>()
        .in_order()
        .filter(|machine| machine.phase() == Phase::Stopped && machine.wanted() == Phase::Stopped)
        .filter(|machine| {
            machine
                .from
                .as_ref()
                .is_some_and(|from| super::unkept_from(state, from))
        })
        .map(|machine| machine.id.clone())
        .collect();
    for id in unkept {
        let _ = state.update::<Machines, _>(&id, |machine| machine.from = None);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stopped_from_tests;
