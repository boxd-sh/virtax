//! From the seventeenth rules, a run of frozen disk layers that everything
//! naming any of them names all, in order and with nothing between, is
//! merged into one. Every namer is a volume: a disk's, a point's disk's or a
//! copy's, found by its chain. The merged layer takes the run's place in
//! every chain in one change, sealed in the places the worker that made it
//! holds for it; a row keeps the run's places until every worker that may
//! still read them has said it reads them no more.

use super::{
    Answer, Applied, Refusal, disk_layer, given, malformed, noted, proto, settle_points, volume,
    whole_layer,
};
use crate::state::{
    ByDisk, Disks, Images, MachineDisk, Machines, MergingBy, Mergings, Points, ReplacedTop,
    Replacements, State, VolumeByLayer, Volumes,
};
use proto::chain_layer::Is;
use proto::segment::Use;
use std::collections::BTreeSet;

/// Why a merge is refused, said in the refusal.
fn refused(why: &str) -> Refusal {
    malformed(why)
}

/// The volumes whose chain names `layer`, by name.
fn namers(state: &State, layer: &str) -> BTreeSet<String> {
    let key = String::from(layer);
    state
        .table::<Volumes>()
        .by::<VolumeByLayer>(key.clone()..=key)
        .map(|volume| volume.name.clone())
        .collect()
}

/// Where `run` lies in `chain`: the position of its bottom, when the chain
/// holds it frozen, in order and with nothing between.
fn lies_at(chain: &[proto::ChainLayer], run: &[String]) -> Option<usize> {
    let at = chain.iter().position(|known| known.layer == run[0])?;
    let lies = chain.get(at..at + run.len()).is_some_and(|stretch| {
        stretch
            .iter()
            .zip(run)
            .all(|(known, layer)| known.is() == Is::Frozen && known.layer == *layer)
    });
    lies.then_some(at)
}

/// Whether a merge of `run`, lying from `bottom` in `volume`'s chain, leaves
/// every capture the volume waits for able to name its point's chain: the
/// run ends at or below the top frozen layer the disk had at each ask, so
/// that the worker's top, never below it, is the run's top or above it and
/// never a layer the merge takes apart; and it names no layer that left the
/// chain while a capture waited, which the capture reads through. A
/// capture asked when the disk had no frozen layer has every frozen layer
/// above its ask.
fn under_its_captures(volume: &proto::Volume, bottom: usize, run: &[String]) -> bool {
    let top = bottom + run.len() - 1;
    volume.captures.iter().all(|capture| {
        let asked = volume
            .chain
            .iter()
            .position(|known| known.is() == Is::Frozen && known.layer == capture.asked);
        let left = capture
            .left
            .iter()
            .any(|left| run.contains(&left.layer) || run.contains(&left.under));
        asked.is_some_and(|asked| top <= asked) && !left
    })
}

/// Whether what `volume` names is pinned: its own disk, or a point whose
/// disk it is.
fn pinned(state: &State, volume: &str) -> bool {
    let key = String::from(volume);
    state
        .table::<Disks>()
        .get(&key)
        .is_some_and(|disk| disk.pinned.is_some())
        || state
            .table::<Points>()
            .on::<ByDisk>(&key)
            .any(|point| point.pinned.is_some())
}

/// Whether a machine that has `volume` as a disk is on its way to another
/// worker: a follower there reads its frozen layers and has it neither open
/// nor held.
fn on_its_way(state: &State, volume: &str) -> bool {
    let key = String::from(volume);
    state
        .table::<Machines>()
        .by_in_order::<MachineDisk>(key.clone()..=key)
        .any(|machine| machine.moving.is_some() || machine.arriving.is_some())
}

/// Whether `into` is a name the record knows already from before the merge:
/// a layer a row still keeps in its run, a stored layer made whole, or a
/// place of the pool sealed for it or held for it by a worker other than
/// `by`, whose places for it are the merge's own (its grants made the
/// stored layer, not whole yet). Sealed under such a name, the merged
/// layer's places would be taken for an old layer's.
fn known_before(state: &State, into: &str, by: &str) -> bool {
    let name = disk_layer(into);
    state
        .table::<Replacements>()
        .in_order()
        .any(|row| row.run.iter().any(|layer| layer == into))
        || super::stored_layer(state, &name).is_some_and(|stored| stored.whole)
        || state
            .segments()
            .on_layer(&name)
            .any(|(_, segment)| match &segment.r#use {
                Some(Use::Held(held)) => held.by != by,
                Some(_) => true,
                None => false,
            })
}

/// How many places of the pool are sealed for the layers of `run`: what the
/// merge gives back once every reader has let them go. The merged layer is
/// taken only in fewer, so that a merge always gives back at least one
/// place, whatever room was lent to make it.
fn sealed_places(state: &State, run: &[String]) -> usize {
    let segments = state.segments();
    run.iter()
        .map(|layer| {
            let name = disk_layer(layer);
            segments
                .on_layer(&name)
                .filter(|(_, segment)| {
                    matches!(&segment.r#use, Some(Use::Sealed(sealed))
                        if sealed.layer.as_ref() == Some(&name))
                })
                .count()
        })
        .sum()
}

/// Where a merge of `run` lies: each namer with the position of the run's
/// bottom in its chain; and the workers that may still read the run, the
/// reporter among them.
struct Judged {
    at: Vec<(String, usize)>,
    readers: BTreeSet<String>,
}

/// Whether `by` may merge `run` into `into`, whatever places it is made in:
/// every volume that names a layer of the run names the whole run, frozen,
/// in order and with nothing between; each layer of it is whole and no
/// image's, and none is the merged layer of a row still kept; `into` is a
/// name the record has never known; no namer's waiting capture would find
/// a layer it names taken apart, no namer is pinned and none is on its way
/// to another worker; and `by` has a namer open or still holds one,
/// whatever its machine's phase, so that a merge made while a hibernation
/// is wanted is taken.
fn judged(
    state: &State,
    run: &[String],
    into: &str,
    by: &str,
    refused: &dyn Fn(&str) -> Refusal,
) -> Result<Judged, Refusal> {
    given(by, "the worker that merged")?;
    given(into, "the merged layer")?;
    if run.len() < 2 {
        return Err(refused("a run of at least two layers"));
    }
    let distinct: BTreeSet<&String> = run.iter().collect();
    if distinct.len() != run.len() || distinct.contains(&String::from(into)) {
        return Err(refused(
            "a run of distinct layers, the merged layer not among them",
        ));
    }
    if !namers(state, into).is_empty()
        || state
            .table::<Replacements>()
            .get(&String::from(into))
            .is_some()
        || state.table::<Images>().names(into)
        || known_before(state, into, by)
    {
        return Err(refused("a merged layer that nothing names yet"));
    }
    if run
        .iter()
        .any(|layer| state.table::<Replacements>().get(layer).is_some())
    {
        return Err(refused(
            "a run of no merged layer whose replaced run is still kept",
        ));
    }
    let images = state.table::<Images>();
    for layer in run {
        if images.names(layer) {
            return Err(refused("a run of no image's layer"));
        }
        if !whole_layer(state, &disk_layer(layer)) {
            return Err(refused("a run of layers the record has whole"));
        }
    }
    let namers_of_all = namers(state, &run[0]);
    if namers_of_all.is_empty() {
        return Err(refused("a run that some chain names"));
    }
    if run[1..]
        .iter()
        .any(|layer| namers(state, layer) != namers_of_all)
    {
        return Err(refused(
            "a run that everything naming any of its layers names all",
        ));
    }
    let mut at: Vec<(String, usize)> = Vec::new();
    let mut readers: BTreeSet<String> = BTreeSet::from([String::from(by)]);
    let mut proposer_has_it = false;
    for name in &namers_of_all {
        let Some(known) = volume(state, name) else {
            return Err(refused("a run that some chain names"));
        };
        let Some(bottom) = lies_at(&known.chain, run) else {
            return Err(refused(
                "a run every chain that names it holds frozen, in order and with nothing between",
            ));
        };
        if !under_its_captures(known, bottom, run) {
            return Err(refused(
                "a run that lies no higher than the top each waiting capture's disk had at the ask, and that names no layer one left",
            ));
        }
        if pinned(state, name) {
            return Err(refused("a run no pinned disk or point names"));
        }
        if on_its_way(state, name) {
            return Err(refused("a run no disk on its way to another worker names"));
        }
        proposer_has_it |= known.open.as_deref() == Some(by) || known.held.as_deref() == Some(by);
        readers.extend(known.open.iter().chain(&known.held).cloned());
        at.push((name.clone(), bottom));
    }
    if !proposer_has_it {
        return Err(refused(
            "a run a disk the reporter has open or still holds names",
        ));
    }
    Ok(Judged { at, readers })
}

/// The merge of `run` into `into` as the record took it already, if it did:
/// the row it keeps for `into`, naming that very run; or, once every reader
/// has let that row go, `into` named by the chains, its stored layer whole,
/// and no chain naming any layer of the run any more, as the row then reads.
/// A claim or a word of that merge said again (a worker whose view lags the
/// record, as after a restart) is answered with it, done and changing
/// nothing: its worker reads the answer's kind as the merge taken, and
/// lends, orders and gives up nothing for it.
fn taken_already(state: &State, run: &[String], into: &str) -> Option<proto::Replaced> {
    if let Some(row) = state.table::<Replacements>().get(&String::from(into)) {
        return (row.run == run).then(|| row.clone());
    }
    let whole = super::stored_layer(state, &disk_layer(into)).is_some_and(|stored| stored.whole);
    (whole
        && !run.is_empty()
        && !namers(state, into).is_empty()
        && run.iter().all(|layer| namers(state, layer).is_empty()))
    .then(|| proto::Replaced {
        into: String::from(into),
        run: run.to_vec(),
        readers: Vec::new(),
    })
}

/// A worker's claim of a merge of `run` into `into`, said before it lends
/// the merged layer any place: taken as [`judged`] takes a merge, and only
/// while no other claim names a layer of the run or `into`, and the run
/// gives back at least two places (a merged layer is taken only in fewer).
/// Taken, it is kept until the worker says it merged, gives the claim up
/// with a let-go of `into`, or leaves; asked again by the same worker for
/// the same run, as after a restart, it is noted.
pub fn claimed(state: &mut State, merging: proto::Merging, by: &str) -> Applied {
    let proto::Merging { run, into } = merging;
    given(by, "the worker that merges")?;
    given(&into, "the merged layer")?;
    if let Some(taken) = taken_already(state, &run, &into) {
        return Ok(Answer::of(&taken));
    }
    if let Some(kept) = state.table::<Mergings>().get(&into) {
        return match kept.by == by && kept.run == run {
            true => noted(),
            false => Err(refused("a merged layer no other claim names")),
        };
    }
    if state.table::<Mergings>().in_order().any(|kept| {
        run.contains(&kept.into)
            || kept
                .run
                .iter()
                .any(|layer| run.contains(layer) || *layer == into)
    }) {
        return Err(refused(
            "a run no layer of which another claimed merge names",
        ));
    }
    judged(state, &run, &into, by, &refused)?;
    if sealed_places(state, &run) < 2 {
        return Err(refused("a run that gives back at least two places"));
    }
    let Ok(_) = state.put::<Mergings>(proto::Claimed {
        into,
        run,
        by: String::from(by),
    });
    noted()
}

/// A worker's word that its storage server merged `run` into `into`, whole
/// in `places`. Refused, changing nothing, unless the worker claimed that
/// very merge and the claim is kept; [`judged`] takes it; every place named
/// is held by the reporter for `into`; and they are fewer than the run's own
/// sealed places. Taken, the claim ends. A capture whose top at the ask was
/// the run's top names `into` from then on.
pub fn said(state: &mut State, merged: proto::Merged, by: &str) -> Applied {
    let proto::Merged { run, into, places } = merged;
    given(by, "the worker that merged")?;
    given(&into, "the merged layer")?;
    if let Some(taken) = taken_already(state, &run, &into) {
        return Ok(Answer::of(&taken));
    }
    if !state
        .table::<Mergings>()
        .get(&into)
        .is_some_and(|claim| claim.by == by && claim.run == run)
    {
        return Err(refused(
            "a merge the reporter claimed first, of the same run",
        ));
    }
    // Refused under a kept claim, the words say the claim is kept: its
    // worker gives it up.
    let refused = |why: &str| {
        refused(&format!(
            "{why}; the merge's claim is kept until its worker gives it up"
        ))
    };
    let Judged { at, readers } = judged(state, &run, &into, by, &refused)?;
    let name = disk_layer(&into);
    let places = places.unwrap_or_default();
    if places.places.is_empty() {
        return Err(refused("the places the merged layer is whole in"));
    }
    let segments = state.segments();
    let mut named = BTreeSet::new();
    for place in &places.places {
        let held = segments
            .at(&place.on, place.at)
            .and_then(|(_, segment)| segment.r#use.as_ref())
            .is_some_and(|used| {
                matches!(used, Use::Held(held)
                    if held.by == by && held.layer.as_ref() == Some(&name))
            });
        if !held {
            return Err(refused("places the reporter holds for the merged layer"));
        }
        named.insert((place.on.clone(), place.at));
    }
    let gives_back = sealed_places(state, &run);
    if named.len() >= gives_back {
        return Err(refused(
            "a merged layer in fewer places than the run it replaces gives back",
        ));
    }
    let top = run.last().cloned().unwrap_or_default();
    for (volume_name, bottom) in &at {
        state.update::<Volumes, _>(volume_name, |volume| {
            for capture in &mut volume.captures {
                if capture.asked == top {
                    capture.asked.clone_from(&into);
                }
            }
            volume.chain.splice(
                *bottom..*bottom + run.len(),
                [proto::ChainLayer {
                    layer: into.clone(),
                    is: Is::Frozen as i32,
                }],
            );
        });
    }
    super::stored_whole(state, name.clone());
    super::whole::seal(
        state,
        &name,
        by,
        super::whole::Sealing::Named {
            named,
            by: String::from(by),
        },
    );
    state.delete::<Mergings>(&into);
    let Ok(_) = state.put::<Replacements>(proto::Replaced {
        into,
        run,
        readers: readers.into_iter().collect(),
    });
    settle_points(state);
    noted()
}

/// A worker's word that it reads no more the layers the merge into `into`
/// replaced: it leaves the row's readers, and the last one's word takes the
/// row out, so that the run's places are given back. For no row, of a merge
/// the worker claimed, it gives the claim up. Noted, changing nothing, from
/// a worker the row does not wait for, or for no row and no claim of its.
pub fn let_go(state: &mut State, into: &str, by: &str) -> Applied {
    given(into, "the merged layer")?;
    given(by, "the worker that lets the replaced layers go")?;
    let key = String::from(into);
    if state.table::<Replacements>().get(&key).is_none()
        && state
            .table::<Mergings>()
            .get(&key)
            .is_some_and(|claim| claim.by == by)
    {
        state.delete::<Mergings>(&key);
    }
    left(state, &BTreeSet::from([key]), by);
    noted()
}

/// The claims no one can ever merge, taken out at the change that made them
/// so: one whose run no chain names any more (the disk and every copy of it
/// removed while the merge was under way), and one whose worker has no
/// volume naming its run open or held any more (its machine moved or its
/// disk closed), whose word that it merged is refused from then on while its
/// claim would refuse every other worker's. None may rest on a worker that
/// can be down for good while still a member, or that forgot its merge.
pub fn forget_claims_none_can_merge(state: &mut State) {
    if state.table::<Mergings>().is_empty() {
        return;
    }
    let ended: Vec<String> = state
        .table::<Mergings>()
        .in_order()
        .filter(|claim| {
            let namers: BTreeSet<String> = claim
                .run
                .iter()
                .flat_map(|layer| namers(state, layer))
                .collect();
            !namers.iter().any(|name| {
                volume(state, name).is_some_and(|known| {
                    known.open.as_deref() == Some(claim.by.as_str())
                        || known.held.as_deref() == Some(claim.by.as_str())
                })
            })
        })
        .map(|claim| claim.into.clone())
        .collect();
    for into in ended {
        state.delete::<Mergings>(&into);
    }
}

/// A worker found dead: from the seventeenth rules its claims are given up
/// at that change. A worker down stays a member, holding its disks, until its
/// machines are moved or it is drained and leaves; its claims would refuse
/// every other worker's merge of those runs meanwhile, and the runs it
/// claims are the ones shared with copies on other workers, whose frozen
/// layers would pile up. It is found dead only past the control's
/// `dead_after`. A worker only cut off, still merging, has its word that it
/// merged refused for want of a claim and gives the merge up at its next
/// pass: a run can then be lent for twice for that while, and nothing is
/// lost by it, as the refused merge changes nothing and its places go back.
pub fn worker_found_dead(state: &mut State, worker: &str) {
    if !crate::rules::seventeenth(state) {
        return;
    }
    let claims: Vec<String> = state
        .table::<Mergings>()
        .on::<MergingBy>(&String::from(worker))
        .map(|claim| claim.into.clone())
        .collect();
    for into in claims {
        state.delete::<Mergings>(&into);
    }
}

/// A worker has left the cluster: no row waits for it any more, and its
/// claims are given up.
pub fn worker_left(state: &mut State, worker: &str) {
    if !crate::rules::seventeenth(state) {
        return;
    }
    let rows: BTreeSet<String> = state
        .table::<Replacements>()
        .in_order()
        .filter(|row| row.readers.iter().any(|reader| reader == worker))
        .map(|row| row.into.clone())
        .collect();
    left(state, &rows, worker);
    let claims: Vec<String> = state
        .table::<Mergings>()
        .on::<MergingBy>(&String::from(worker))
        .map(|claim| claim.into.clone())
        .collect();
    for into in claims {
        state.delete::<Mergings>(&into);
    }
}

/// `worker` leaves the readers of each row of `rows`; a row no reader is
/// left in is taken out.
fn left(state: &mut State, rows: &BTreeSet<String>, worker: &str) {
    for into in rows {
        let Some(row) = state.table::<Replacements>().get(into) else {
            continue;
        };
        if !row.readers.iter().any(|reader| reader == worker) {
            continue;
        }
        let mut row = row.clone();
        row.readers.retain(|reader| reader != worker);
        if row.readers.is_empty() {
            state.delete::<Replacements>(into);
        } else {
            let Ok(_) = state.put::<Replacements>(row);
        }
    }
}

/// `layer` as a disk's top from a worker's word: the merged layer when it is
/// the top of a run a row still keeps, which a worker that had not gone over
/// to the merged layer yet names; `layer` itself otherwise.
pub fn read_as_merged<'s>(state: &'s State, layer: &'s str) -> &'s str {
    if layer.is_empty() || !crate::rules::seventeenth(state) {
        return layer;
    }
    let key = String::from(layer);
    state
        .table::<Replacements>()
        .on::<ReplacedTop>(&key)
        .next()
        .map_or(layer, |row| row.into.as_str())
}

#[cfg(test)]
#[path = "merged_tests.rs"]
mod tests;
