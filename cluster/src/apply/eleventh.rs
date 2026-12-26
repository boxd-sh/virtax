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
    // A certificate made elsewhere is shown with the pair its secrets hold
    // now, when the proposing node found it whole and covering its hosts;
    // otherwise its why says what they hold, and what was shown goes on.
    super::public::take_judged(state, &raise.judged);
}

/// A disk open on a worker that the record has held by none is held by that
/// worker again: a build before the eleventh rules let a worker's word that
/// it let a disk go clear the hold of one it had open again for another
/// machine.
fn held_where_open(state: &mut State) {
    let unheld: Vec<(String, String)> = state
        .table::<Volumes>()
        .in_order()
        .filter(|volume| volume.held.is_none())
        .filter_map(|volume| Some((volume.name.clone(), volume.open.clone()?)))
        .collect();
    for (name, open) in unheld {
        state.update::<Volumes, _>(&name, |volume| volume.held = Some(open));
    }
}

#[cfg(test)]
mod tests;
