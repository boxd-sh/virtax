//! Which frozen layers of a disk are merged, and when: the decider of issue
//! 3053 (rules 17), by places, which the cluster's record knows. A run is a
//! stretch of a disk's frozen layers that every volume naming any of them
//! names whole, in order; of a run, small layers are merged as soon as two lie
//! together, larger ones four of a like size, and a disk keeps at most
//! [`BOUND`] frozen layers beyond those named apart.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::names::{LayerName, NodeName, VolumeName};
use crate::state::State;

/// A layer of at most this many places of data (its places but its map) is
/// small.
pub(super) const SMALL: u64 = 1;
/// Small layers are merged as soon as this many lie together.
pub(super) const SMALL_RUN: usize = 2;
/// Larger layers are merged when this many of one size class lie together;
/// the classes double from one to the next.
pub(super) const TIER_RUN: usize = 4;
/// The most frozen layers a disk has beyond those named apart: past it, the
/// two lying together of fewest places are merged, whatever their sizes.
pub(super) const BOUND: usize = 4;

/// The most merges under way on a worker at once.
pub(super) const AT_ONCE: usize = 2;

/// The name of the layer `run` is merged into by worker `node`, whatever
/// volume names the run: derived from the run and the worker alone, so that
/// the same run is asked and claimed under the same name after any restart
/// of this worker or refusal, by a disk or any of its copies, never one of a
/// layer frozen out of a live one, and never the name another worker's merge
/// of the same run took (as before a move), whose places that worker still
/// holds until it gives them back. Its stem is the run's bottom layer's.
pub(super) fn into_of(node: &NodeName, run: &[LayerName]) -> LayerName {
    use sha2::Digest as _;
    let mut hashed = sha2::Sha256::new();
    hashed.update((node.0.len() as u64).to_le_bytes());
    hashed.update(node.0.as_bytes());
    for layer in run {
        hashed.update((layer.0.len() as u64).to_le_bytes());
        hashed.update(layer.0.as_bytes());
    }
    let digest = hashed.finalize();
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stem = run
        .first()
        .map(|bottom| {
            bottom
                .0
                .rsplit_once('.')
                .map_or(bottom.0.as_str(), |(stem, _)| stem)
        })
        .unwrap_or_default();
    LayerName::from(format!("{stem}.m{hex}").as_str())
}

/// Which rule chose a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    Small,
    Tier,
    Bound,
}

/// A merge the decider asks for: the run's layers, bottom to top, the places
/// `into` may take at most, and the places the run holds, given back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Merge {
    pub(super) run: Vec<LayerName>,
    pub(super) need: u64,
    pub(super) places: u64,
    pub(super) rule: Rule,
}

/// What the decider comes to for one disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    Merge(Merge),
    /// A merge is due and no place can be had for it, lent or free.
    WaitsForRoom {
        need: u64,
    },
    Nothing,
}

/// The pool's places as `into` may have them: those free, and of them those
/// kept for what is new, out of which a merge is lent what it gives back,
/// less one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Room {
    pub(super) free: u64,
    pub(super) kept: u64,
}

/// Every volume naming each frozen layer, with the layer's place in its
/// chain: read once a look, from the record as the look found it, and only
/// when a disk has more frozen layers than could ever be merged away.
#[derive(Default)]
pub(super) struct Namers {
    by_layer: BTreeMap<LayerName, Vec<(VolumeName, usize)>>,
}

impl Namers {
    pub(super) fn of(state: &State) -> Self {
        let mut by_layer: BTreeMap<LayerName, Vec<(VolumeName, usize)>> = BTreeMap::new();
        for (volume, found) in &state.volumes {
            for (at, layer) in found.frozen.iter().enumerate() {
                by_layer
                    .entry(layer.clone())
                    .or_default()
                    .push((volume.clone(), at));
            }
        }
        Self { by_layer }
    }

    /// The one volume whose worker merges a run whose bottom layer is
    /// `bottom`, as every worker finds it from the same record: of the
    /// volumes naming it, the least by name of those open or held by any
    /// worker, or the least of all when none is. A run shared by a disk and
    /// its copies is merged once in the cluster, not by every worker that
    /// has one open, each lent places out of what is kept. A volume stays
    /// held while its let-go waits for its merge, so its worker stays the
    /// one that merges until the merge is over.
    pub(super) fn decider(&self, state: &State, bottom: &LayerName) -> Option<VolumeName> {
        let naming = self.by_layer.get(bottom)?;
        // A disk open or held by a worker that can merge it: not one marked
        // lost (held by its worker until it is removed, never served), nor
        // one held by a worker that is no longer a member. Either would be
        // its run's decider for good, and the run merged by no one.
        let member = |node: &NodeName| {
            state
                .members
                .as_ref()
                .is_none_or(|members| members.contains(node))
        };
        let used = |volume: &VolumeName| {
            state.volumes.get(volume).is_some_and(|found| {
                found.lost.is_none()
                    && (found.open.as_ref().is_some_and(member)
                        || found.held.as_ref().is_some_and(member))
            })
        };
        naming
            .iter()
            .map(|(volume, _)| volume)
            .filter(|volume| used(volume))
            .min()
            .or_else(|| naming.iter().map(|(volume, _)| volume).min())
            .cloned()
    }

    /// Whether `upper` lies on `lower` in every volume naming either, and
    /// both are named by the same volumes.
    fn together(&self, lower: &LayerName, upper: &LayerName) -> bool {
        let (Some(below), Some(above)) = (self.by_layer.get(lower), self.by_layer.get(upper))
        else {
            return false;
        };
        below.len() == above.len()
            && below.iter().all(|(volume, at)| {
                above
                    .iter()
                    .any(|(other, there)| other == volume && *there == at + 1)
            })
    }
}

/// The layer's places of data: its places but its map.
fn data_places(state: &State, layer: &LayerName) -> u64 {
    state
        .layers
        .get(layer)
        .map_or(0, |found| (found.segments.len() as u64).saturating_sub(1))
}

fn places(state: &State, layer: &LayerName) -> u64 {
    state
        .layers
        .get(layer)
        .map_or(0, |found| found.segments.len() as u64)
}

/// The size class of a layer of `data` places: small, then doubling.
fn class(data: u64) -> u32 {
    match data <= SMALL {
        true => 0,
        false => data.ilog2(),
    }
}

/// The stretches of `volume`'s frozen layers that may be merged: each layer
/// whole and not pinned, each lying on the one below it in every volume that
/// names either.
fn runs(
    state: &State,
    namers: &Namers,
    volume: &VolumeName,
    pinned: &BTreeSet<LayerName>,
) -> Vec<Range<usize>> {
    let Some(found) = state.volumes.get(volume) else {
        return Vec::new();
    };
    let frozen = &found.frozen;
    let mergeable = |layer: &LayerName| {
        !pinned.contains(layer)
            && state
                .layers
                .get(layer)
                .is_some_and(|found| found.is_whole())
    };
    let mut runs = Vec::new();
    let mut from = 0;
    for at in 1..=frozen.len() {
        let ends = at == frozen.len()
            || !mergeable(&frozen[at])
            || !mergeable(&frozen[at - 1])
            || !namers.together(&frozen[at - 1], &frozen[at]);
        if ends {
            if at - from >= 2 && mergeable(&frozen[from]) {
                runs.push(from..at);
            }
            from = at;
        }
    }
    runs
}

/// The longest stretch inside `run` of layers that `alike` takes as of one
/// kind with the one before, at least `least` long.
fn longest(
    run: &Range<usize>,
    least: usize,
    alike: impl Fn(usize, usize) -> bool,
    of_kind: impl Fn(usize) -> bool,
) -> Option<Range<usize>> {
    let mut best: Option<Range<usize>> = None;
    let mut from = run.start;
    for at in run.start + 1..=run.end {
        if at == run.end || !of_kind(at) || !of_kind(at - 1) || !alike(at - 1, at) {
            if at - from >= least
                && of_kind(from)
                && best.as_ref().is_none_or(|best| at - from > best.len())
            {
                best = Some(from..at);
            }
            from = at;
        }
    }
    best
}

/// The merge `volume` is due, by the rules in order: small layers two
/// together; larger ones four of a class; past [`BOUND`], the two lying
/// together of fewest places. Of what is due, a merge `room` cannot place is
/// passed over for one it can; none placeable is a wait.
pub(super) fn chosen(
    state: &State,
    namers: &OnceCell<std::sync::Arc<Namers>>,
    volume: &VolumeName,
    pinned: &BTreeSet<LayerName>,
    room: Room,
) -> Choice {
    let Some(found) = state.volumes.get(volume) else {
        return Choice::Nothing;
    };
    // Nothing to merge in fewer than two frozen layers: the record is not
    // walked for them.
    if found.frozen.len() < 2 {
        return Choice::Nothing;
    }
    let namers = namers.get_or_init(|| std::sync::Arc::new(Namers::of(state)));
    let frozen = &found.frozen;
    // Only the run's one decider merges it: another namer's worker leaves it.
    let runs: Vec<Range<usize>> = runs(state, namers, volume, pinned)
        .into_iter()
        .filter(|run| namers.decider(state, &frozen[run.start]).as_ref() == Some(volume))
        .collect();
    let data = |at: usize| data_places(state, &frozen[at]);
    let mut due: Vec<(Range<usize>, Rule)> = Vec::new();
    for run in &runs {
        if let Some(small) = longest(run, SMALL_RUN, |_, _| true, |at| data(at) <= SMALL) {
            due.push((small, Rule::Small));
        }
        if let Some(tier) = longest(
            run,
            TIER_RUN,
            |below, above| class(data(below)) == class(data(above)),
            |at| data(at) > SMALL,
        ) {
            due.push((tier, Rule::Tier));
        }
    }
    let beyond: usize = runs.iter().map(|run| run.len() - 1).sum();
    if beyond > BOUND {
        let pair = runs
            .iter()
            .flat_map(|run| (run.start..run.end - 1).map(|at| at..at + 2))
            .min_by_key(|pair| {
                pair.clone()
                    .map(|at| places(state, &frozen[at]))
                    .sum::<u64>()
            });
        if let Some(pair) = pair {
            due.push((pair, Rule::Bound));
        }
    }
    let mut waits = None;
    for (stretch, rule) in due {
        let need = stretch.clone().map(data).sum::<u64>() + 1;
        let given = stretch
            .clone()
            .map(|at| places(state, &frozen[at]))
            .sum::<u64>();
        if fits(need, given, room) {
            return Choice::Merge(Merge {
                run: frozen[stretch].to_vec(),
                need,
                places: given,
                rule,
            });
        }
        waits.get_or_insert(need);
    }
    match waits {
        Some(need) => Choice::WaitsForRoom { need },
        None => Choice::Nothing,
    }
}

/// Whether `into`, of at most `need` places, can be placed: out of the places
/// free beyond what is kept for what is new, or lent out of what is kept up
/// to what the merge gives back less one.
fn fits(need: u64, given: u64, room: Room) -> bool {
    let beyond_kept = room.free.saturating_sub(room.kept);
    need <= beyond_kept || (need <= room.free && need < given)
}

#[cfg(test)]
#[path = "disk_merges_tests.rs"]
mod tests;
