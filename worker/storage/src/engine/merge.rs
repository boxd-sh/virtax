//! From rules 17: a run of a volume's frozen layers that lie one on the
//! other merged into one frozen layer, made from what the pool holds of
//! them, and that layer put in their place in the volume's chain here once
//! the record has it so.
//!
//! The merged layer holds, for each sector, what the highest layer of the
//! run that wrote it holds: its data, or zeros where that layer zeroed it,
//! so that what the run masks below it stays masked. It is written as an
//! import writes a layer, a fresh one pushed until whole, behind the
//! machine: nothing of it touches the volume's live layer or waits on what
//! the machine writes. It is told merged, with every place it is made of,
//! never whole on its own.
//!
//! The swap is the record's: once the worker hears the record put the
//! merged layer in the run's place, the chain here is replaced, a read under
//! way ending on the layers it began on, and once no read holds them any
//! more it is told replaced: the worker says it reads them no more, and the
//! record frees their places once every reader has.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::SECTOR;
use super::cluster::{LayerName, PoolName, Told, VolumeName};
use super::disk::{Chain, Disk};
use super::engine::Engine;
use super::layer::{Layer, Phase, Write, push};
use super::{EngineError, cluster::Asking};

/// The most a merge reads of its run at once.
const STEP: u64 = 4 << 20;

/// How often a swap looks whether a read still holds the layers it
/// replaced, and how often it says that one still does.
const LOOK: Duration = Duration::from_millis(20);
const SAY_AFTER: Duration = Duration::from_secs(60);

/// What the run holds at a stretch of sectors: data, read through the run,
/// or zeros its highest layer there wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Data,
    Zero,
}

/// The stretches of sectors the layers of a run hold, bottom to top, each
/// with what the highest of them that wrote it holds: start to (end, holds),
/// never overlapping.
pub(super) fn overlay(
    layers: impl IntoIterator<Item = Vec<super::format::Extent>>,
) -> BTreeMap<u64, (u64, bool)> {
    let mut held: BTreeMap<u64, (u64, Holds)> = BTreeMap::new();
    for extents in layers {
        for extent in extents {
            let (from, to) = (extent.sector, extent.sector + extent.sectors);
            if from == to {
                continue;
            }
            // What lies under the new stretch is cut away: the pieces of it
            // before `from` and after `to` stay.
            let under: Vec<(u64, (u64, Holds))> = held
                .range(from..to)
                .map(|(start, value)| (*start, *value))
                .collect();
            let reaches_back = held
                .range(..from)
                .next_back()
                .filter(|(_, (end, _))| *end > from)
                .map(|(start, value)| (*start, *value));
            for (start, (end, holds)) in under {
                held.remove(&start);
                if end > to {
                    held.insert(to, (end, holds));
                }
            }
            if let Some((start, (end, holds))) = reaches_back {
                held.insert(start, (from, holds));
                if end > to {
                    held.insert(to, (end, holds));
                }
            }
            let holds = match extent.place {
                Some(_) => Holds::Data,
                None => Holds::Zero,
            };
            held.insert(from, (to, holds));
        }
    }
    held.into_iter()
        .map(|(start, (end, holds))| (start, (end, holds == Holds::Zero)))
        .collect()
}

impl Engine {
    /// Merges `run`, frozen layers of `volume` that lie one on the other in
    /// its chain here, bottom to top, into the new frozen layer `into`, made
    /// from what the pool holds of them and whole in the pool, then tells it
    /// merged with every place it is made of. Refused, nothing made, when
    /// the volume is not open here, the run is fewer than two layers, does
    /// not lie in its chain as given, or one of it is not whole; `into` one
    /// already open here and merged is told again, so that an order given
    /// again is answered the same. Answers the places of `into`.
    pub fn merge(
        &self,
        volume: &VolumeName,
        run: &[LayerName],
        into: &LayerName,
    ) -> Result<Vec<(PoolName, u64)>, EngineError> {
        let started = Instant::now();
        if let Some(made) = self.known(into) {
            let places = made
                .whole_places()
                .filter(|_| made.is_merged() && made.phase() == Phase::Whole)
                .ok_or_else(|| {
                    EngineError::Invalid(format!(
                        "layer {into} is already a layer on this worker and is no merge made whole here"
                    ))
                })?;
            self.shared.tell(Told::Merged {
                volume: volume.clone(),
                run: run.to_vec(),
                into: into.clone(),
                places: places.clone(),
            });
            return Ok(places);
        }
        let disk = self
            .disk(volume)
            .ok_or_else(|| EngineError::NotWarm(volume.clone()))?;
        let layers = run_in(&disk.chain(), volume, run)?;
        let _under_way = self.merge_under_way(volume, run, into, &layers)?;
        if let Some(places) = self.left_by_a_cut_merge(into)? {
            tracing::info!(%volume, ?run, %into, places = places.len(), "a merge made whole before this storage server started again is told again, nothing made anew");
            self.shared.tell(Told::Merged {
                volume: volume.clone(),
                run: run.to_vec(),
                into: into.clone(),
                places: places.clone(),
            });
            return Ok(places);
        }
        if layers.iter().any(|layer| layer.phase() != Phase::Whole) {
            return Err(EngineError::Invalid(format!(
                "a layer of the run {run:?} of volume {volume} is not whole here: it is not merged"
            )));
        }
        let mut maps = Vec::new();
        for layer in &layers {
            maps.push(layer.map.read().map(|map| map.extents()).map_err(|_| {
                EngineError::Invalid(format!(
                    "layer {}'s map was left half changed by a thread that panicked: the run is not merged",
                    layer.name
                ))
            })?);
        }
        let stretches = overlay(maps);
        // What the merged layer takes on this worker's disk: its data, the
        // stretches that are not zeros. It begins only once the disk holds it
        // above the reserve the guests' writes keep, less what other merges
        // under way still write, and is then promised to it; each step is
        // written only while the disk still holds what the merges promised
        // are still to write, so that no machine's write waits for a merge.
        let bytes: u64 = stretches
            .iter()
            .filter(|(_, (_, zero))| !*zero)
            .map(|(start, (end, _))| (end - start) * SECTOR)
            .sum();
        self.room_for_merge(volume, into, MergeStep::Begin(bytes))?;
        #[cfg(feature = "testing")]
        if let Some(held) = merge_held::begun(&self.shared.layers_root, volume.as_str())
            && !held.went_on()
        {
            return Err(EngineError::Invalid(format!(
                "the merge into {into} was made to fail, for a test, as it began"
            )));
        }
        let source = Disk::new(
            volume.clone(),
            disk.size(),
            Chain::new(None, layers.clone()),
        );
        let fresh = self.fresh_layer(into)?;
        fresh.made_by_merge();
        // Before anything is granted to it: a merge cut from here on is
        // found again by its mark after a restart, to be told unfinished.
        mark_in(fresh.store.dir(), volume, run, into).map_err(|source| EngineError::Io {
            what: format!("marking the layer {into} on this worker's disk as a merge's"),
            source,
        })?;
        let mut buffer = Vec::new();
        let mut data = 0u64;
        for (start, (end, zero)) in stretches {
            if zero {
                fresh
                    .append(&[Write::Zero {
                        sector: start,
                        sectors: end - start,
                    }])
                    .map_err(|error| EngineError::Invalid(error.to_string()))?;
                continue;
            }
            let mut at = start * SECTOR;
            let to = end * SECTOR;
            while at < to {
                let len = (to - at).min(STEP);
                self.room_for_merge(volume, into, MergeStep::Write(len))?;
                buffer.resize(len as usize, 0);
                source.read(at, &mut buffer).map_err(|error| {
                    EngineError::Invalid(format!(
                        "the run {run:?} of volume {volume} did not read back at {at}: {error}"
                    ))
                })?;
                fresh
                    .append(&[Write::Data {
                        sector: at / SECTOR,
                        data: &buffer,
                    }])
                    .map_err(|error| EngineError::Invalid(error.to_string()))?;
                data += len;
                at += len;
            }
        }
        let end = fresh.seal();
        let attempt = super::layer::freeze_begun(&fresh);
        if let Err(error) = super::layer::frozen_at(&fresh, end, attempt) {
            tracing::warn!(layer = %into, %error, "where a merged layer ends was not recorded on this worker's disk");
        }
        fresh.sealed();
        fresh.push_began();
        push(&self.shared, &fresh);
        if fresh.phase() != Phase::Whole {
            return Err(fresh
                .failure()
                .map_or(EngineError::Stopped, EngineError::Invalid));
        }
        let places = fresh.whole_places().ok_or_else(|| {
            EngineError::Invalid(format!(
                "the merged layer {into} is whole but its places are not known here"
            ))
        })?;
        self.keep(&fresh);
        #[cfg(feature = "testing")]
        if let Some(held) = merge_held::reached(&self.shared.layers_root, volume.as_str())
            && !held.went_on()
        {
            return Err(EngineError::Invalid(format!(
                "the merge into {into} was made to fail, for a test, before it was told merged"
            )));
        }
        tracing::info!(%volume, ?run, %into, data, places = places.len(), took = ?started.elapsed(), "frozen layers of a volume are merged into one, whole in the pool");
        self.shared.tell(Told::Merged {
            volume: volume.clone(),
            run: run.to_vec(),
            into: into.clone(),
            places: places.clone(),
        });
        Ok(places)
    }

    /// What a merge into `into` that this storage server did not finish
    /// before it started again left, `into` not open here: made whole in the
    /// pool (its map written), it is opened, and its places are answered to
    /// be told again; else every place the record holds for it by this
    /// worker is given back and its copy on this worker's disk removed, so
    /// that the merge is made anew from nothing.
    fn left_by_a_cut_merge(
        &self,
        into: &LayerName,
    ) -> Result<Option<Vec<(PoolName, u64)>>, EngineError> {
        let any = super::cluster::AnyLayer::Disk(into.clone());
        let segments = match self.shared.cluster.disk_layer(into) {
            Ok(segments) => segments,
            Err(Asking::No(_)) => Vec::new(),
            Err(Asking::Unanswered(why)) => {
                return Err(EngineError::Invalid(format!(
                    "the places of {into} are not answered, so what a merge into it left is not known: {why}"
                )));
            }
        };
        let here = &self.shared.pools.node;
        let mine: Vec<(PoolName, u64)> = segments
            .iter()
            .filter(|segment| match &segment.usage {
                super::cluster::Use::Held { by, layer } => by == here && *layer == any,
                super::cluster::Use::Sealed { layer } => *layer == any,
                super::cluster::Use::Free => false,
            })
            .map(|segment| (segment.on.clone(), segment.at))
            .collect();
        if !mine.is_empty() {
            let found = self.shared.pools.find_all(&any, &segments)?;
            if !found.map.is_empty()
                && let Ok(layer) = self.open_frozen(into, &segments)
                && layer.phase() == Phase::Whole
            {
                layer.made_by_merge();
                let strays: std::collections::BTreeSet<(PoolName, u64)> =
                    found.strays.iter().cloned().collect();
                return Ok(Some(
                    mine.into_iter()
                        .filter(|place| !strays.contains(place))
                        .collect(),
                ));
            }
        }
        self.give_back_held(into, &segments);
        self.remove_merge_dir(into)?;
        Ok(None)
    }

    /// Waits until this worker's disk holds what the merges under way here
    /// still write above the reserve its guests' writes keep, with a margin
    /// of a sixty-fourth of the disk. A merge begins only with room for all
    /// it writes, promised to it then (`MergeStep::Begin`); each step is
    /// taken off its promise as it is written (`MergeStep::Write`). The disk
    /// is as last looked at, less what the merges wrote since that look and
    /// plus what the room keeper freed for them. The keeper is asked only
    /// when what it could free would be enough, and the wait is said once. A
    /// disk not looked at (no watcher of it here) is not waited for; a look
    /// older than the keeper acts on is waited on as one not yet taken. A
    /// merge whose volume is not open here any more ends.
    fn room_for_merge(
        &self,
        volume: &VolumeName,
        into: &LayerName,
        step: MergeStep,
    ) -> Result<(), EngineError> {
        let mut said = false;
        loop {
            if self.shared.is_stopped() {
                return Err(EngineError::Stopped);
            }
            // A volume let go of here meanwhile merges no more: the merge
            // ends, unfinished, to be given up.
            if self.disk(volume).is_none() {
                return Err(EngineError::NotWarm(volume.clone()));
            }
            let Some(seen) = self.local_room() else {
                return Ok(());
            };
            let (free, want) = {
                let mut merges = self.merges.lock().map_err(|_| EngineError::Stopped)?;
                let free = merges.room.free_now(&seen);
                let promised: u64 = merges.promised.values().sum();
                let want = seen
                    .reserve
                    .saturating_add(seen.total / 64)
                    .saturating_add(promised)
                    .saturating_add(match step {
                        MergeStep::Begin(bytes) => bytes,
                        MergeStep::Write(_) => 0,
                    });
                if seen.fresh && free >= want {
                    match step {
                        MergeStep::Begin(bytes) => {
                            merges.promised.insert(into.clone(), bytes);
                        }
                        MergeStep::Write(len) => {
                            if let Some(left) = merges.promised.get_mut(into) {
                                *left = left.saturating_sub(len);
                            }
                            merges.room.wrote(len);
                        }
                    }
                    drop(merges);
                    if said {
                        tracing::info!(layer = %into, free, want, "a merge goes on: the worker's disk holds what the merges write above its reserve");
                    }
                    return Ok(());
                }
                (free, want)
            };
            if seen.fresh {
                let lacking = want - free;
                if self.could_free() >= lacking {
                    if let Ok(mut merges) = self.merges.lock() {
                        merges.asks += 1;
                    }
                    let freed = self.make_room(lacking);
                    if let Ok(mut merges) = self.merges.lock() {
                        merges.room.freed(&seen, freed);
                    }
                    if free.saturating_add(freed) >= want {
                        continue;
                    }
                }
            }
            if !std::mem::replace(&mut said, true) {
                tracing::warn!(layer = %into, free, want, reserve = seen.reserve, fresh = seen.fresh, "a merge waits: the worker's disk does not hold what the merges write above the reserve its machines' writes keep, and the room keeper could not let go of enough");
            }
            // Until the watcher looks again, or at most MERGE_ROOM_LOOKS: a
            // new look is acted on while it is fresh.
            let waited = Instant::now();
            while waited.elapsed() < MERGE_ROOM_LOOKS
                && self.local_room().is_some_and(|now| now.look == seen.look)
                && !self.shared.is_stopped()
            {
                std::thread::sleep(MERGE_ROOM_NEW_LOOK);
            }
        }
    }

    /// Holds `into` as a merge under way here until the guard is dropped,
    /// and as unfinished until it is swapped in or given up. A merge into
    /// it already under way refuses this one.
    fn merge_under_way(
        &self,
        volume: &VolumeName,
        run: &[LayerName],
        into: &LayerName,
        layers: &[Arc<Layer>],
    ) -> Result<UnderWay<'_>, EngineError> {
        let mut merges = self.merges.lock().map_err(|_| EngineError::Stopped)?;
        // An `into` is named for its run (a hash of it): one left unfinished
        // here with another run is another merge's, never this one's.
        if let Some((of, was)) = merges.unfinished.get(into)
            && (of != volume || was.as_slice() != run)
        {
            return Err(EngineError::Invalid(format!(
                "layer {into} is a merge of volume {of}'s {was:?} left unfinished here, not of {volume}'s {run:?}"
            )));
        }
        if !merges.under_way.insert(into.clone()) {
            return Err(EngineError::Invalid(format!(
                "a merge into {into} is under way here already"
            )));
        }
        merges
            .unfinished
            .insert(into.clone(), (volume.clone(), run.to_vec()));
        Ok(UnderWay {
            engine: self,
            into: into.clone(),
            run: layers.to_vec(),
        })
    }

    /// `into` is swapped in here, or was before: no longer a merge this
    /// server holds unfinished. Its mark is taken away; one left by a
    /// failure is found again at the next start and told, and its give-up
    /// is refused as the record took it.
    fn merge_settled(&self, into: &LayerName) {
        let known = self
            .merges
            .lock()
            .map(|mut merges| merges.unfinished.remove(into).is_some())
            .unwrap_or(false);
        let dir = super::store::LayerStore::dir_of(&self.shared.layers_root, into.as_str());
        match std::fs::remove_file(dir.join(MERGE_MARK)) {
            Ok(()) => {
                if let Err(error) = super::store::sync_dir(&dir) {
                    tracing::warn!(layer = %into, %error, "the removal of a merged layer's mark was not made safe: it is told unfinished after a restart, and its give-up refused");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(layer = %into, %error, known, "a merged layer's mark was not removed: it is told unfinished after a restart, and its give-up refused");
            }
        }
    }

    /// The merges this server holds unfinished, as every Sizes says them.
    pub fn unfinished_merges(&self) -> Vec<crate::UnfinishedMerge> {
        self.merges
            .lock()
            .map(|merges| {
                merges
                    .unfinished
                    .iter()
                    .map(|(into, (volume, run))| crate::UnfinishedMerge {
                        volume: volume.to_string(),
                        run: run.iter().map(ToString::to_string).collect(),
                        into: into.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// For a test: how many times a merge asked the room keeper for room.
    #[cfg(feature = "testing")]
    pub fn merge_room_asks(&self) -> u64 {
        self.merges.lock().map_or(0, |merges| merges.asks)
    }

    /// The layers of the runs of the merges being made here now: used, as a
    /// volume's chain is, so that nothing gives them up under a merge.
    pub(super) fn runs_under_way(&self) -> Vec<LayerName> {
        self.merges
            .lock()
            .map(|merges| {
                merges
                    .under_way
                    .iter()
                    .filter_map(|into| merges.unfinished.get(into))
                    .flat_map(|(_, run)| run.iter().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether a merge into `into` is being made here now: its layer is
    /// written by this engine until the merge ends, whole or failed.
    pub(super) fn merges_into(&self, into: &LayerName) -> bool {
        self.merges
            .lock()
            .is_ok_and(|merges| merges.under_way.contains(into))
    }

    /// Whether `into` is a merge this server holds unfinished: an
    /// OrderForget of it gives it up.
    pub(super) fn is_unfinished_merge(&self, into: &LayerName) -> bool {
        self.merges
            .lock()
            .is_ok_and(|merges| merges.unfinished.contains_key(into))
    }

    /// Gives up the unfinished merge into `into`, as an OrderForget of it
    /// orders: every place the record holds for it by this worker is told
    /// given back; the caller then removes its copy on this worker's disk,
    /// whose mark a restart between the two finds again. Refused, with nothing
    /// touched, while a merge into it is under way, or once the record has
    /// taken it (a place of it sealed): the record's chain may name it.
    pub(super) fn give_up_merge(
        &self,
        into: &LayerName,
    ) -> Result<Option<super::engine::InUse>, EngineError> {
        if self
            .merges
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .under_way
            .contains(into)
        {
            return Ok(Some(super::engine::InUse::Merging));
        }
        let segments = match self.shared.cluster.disk_layer(into) {
            Ok(segments) => segments,
            Err(Asking::No(_)) => Vec::new(),
            Err(Asking::Unanswered(why)) => {
                return Err(EngineError::Invalid(format!(
                    "the places of {into} are not answered, so its merge is not given up: {why}"
                )));
            }
        };
        let any = super::cluster::AnyLayer::Disk(into.clone());
        if segments.iter().any(|segment| {
            matches!(&segment.usage, super::cluster::Use::Sealed { layer } if *layer == any)
        }) {
            tracing::info!(layer = %into, "a merge the record took is not given up");
            return Ok(Some(super::engine::InUse::Taken));
        }
        self.give_back_held(into, &segments);
        if let Ok(mut merges) = self.merges.lock() {
            merges.unfinished.remove(into);
        }
        tracing::info!(layer = %into, "an unfinished merge is given up: its places given back and its layer removed from this worker's disk");
        Ok(None)
    }

    /// Tells given back every place the record holds for `into` by this
    /// worker.
    fn give_back_held(&self, into: &LayerName, segments: &[super::cluster::Segment]) {
        let any = super::cluster::AnyLayer::Disk(into.clone());
        let here = &self.shared.pools.node;
        let held: Vec<(PoolName, u64)> = segments
            .iter()
            .filter(|segment| matches!(&segment.usage, super::cluster::Use::Held { by, layer } if by == here && *layer == any))
            .map(|segment| (segment.on.clone(), segment.at))
            .collect();
        if !held.is_empty() {
            tracing::info!(layer = %into, places = held.len(), "the places a merge's layer left unfinished holds are given back");
            self.shared.tell(Told::GivenBack {
                layer: any,
                segments: held,
            });
        }
    }

    /// Removes `into`'s dir on this worker's disk, the layer not open here.
    fn remove_merge_dir(&self, into: &LayerName) -> Result<(), EngineError> {
        let dir = super::store::LayerStore::dir_of(&self.shared.layers_root, into.as_str());
        if !dir.exists() {
            return Ok(());
        }
        if let Err(error) = super::store::remove_link(&dir) {
            tracing::warn!(layer = %into, %error, "the link of a merge's layer left unfinished was not removed");
        }
        crate::durable::dir_removed(&dir);
        std::fs::remove_dir_all(&dir).map_err(|source| EngineError::Io {
            what: format!("removing the unfinished merge {into} from this worker's disk"),
            source,
        })
    }

    /// Puts `into` in the place of `run` in `volume`'s chain here, as the
    /// record has it, and tells it replaced once no read here holds the run:
    /// a read under way ends on the layers it began on, and the layers of the
    /// run that nothing here uses any more are then given up. `into` is the
    /// merge made here, or opened from the places the record has for it.
    ///
    /// A volume not open here is told replaced at once, unless it is
    /// followed here naming the run: the follow is let go of, to be made
    /// again from the record, and told replaced once no read of it is under
    /// way. A chain that has `into` already is told replaced at once, so
    /// that an order given again, as after a restart, is answered the same;
    /// while a swap of it still waits for a read, the order given again is
    /// answered by that swap, once. Refused, nothing changed, when the chain
    /// has the run neither as given nor replaced.
    pub fn replace(
        self: &Arc<Self>,
        volume: &VolumeName,
        run: &[LayerName],
        into: &LayerName,
    ) -> Result<(), EngineError> {
        if self.swaps().contains(&(volume.clone(), into.clone())) {
            return Ok(());
        }
        let Some(disk) = self.disk(volume) else {
            self.merge_settled(into);
            match self.unfollow_chain(volume, run) {
                Some(follow) => {
                    tracing::info!(%volume, ?run, "a follow naming layers a merge replaced is let go of, to be made again from the record");
                    return self.replaced_once_unread(volume, into, None, Some(follow), Vec::new());
                }
                None => {
                    self.tell_replaced(volume, into);
                    return Ok(());
                }
            }
        };
        let chain = disk.chain();
        if chain.frozen.iter().any(|layer| layer.name == *into) {
            self.merge_settled(into);
            self.tell_replaced(volume, into);
            return Ok(());
        }
        let layers = run_in(&chain, volume, run)?;
        let merged = match self.known(into) {
            Some(merged) => merged,
            None => {
                let segments = match self.shared.cluster.disk_layer(into) {
                    Ok(segments) => segments,
                    Err(Asking::No(no)) => return Err(EngineError::Invalid(no.to_string())),
                    Err(Asking::Unanswered(why)) => {
                        return Err(EngineError::Invalid(format!(
                            "the places of the merged layer {into} are not answered: {why}"
                        )));
                    }
                };
                self.open_frozen(into, &segments)?
            }
        };
        if merged.phase() != Phase::Whole {
            return Err(EngineError::Invalid(format!(
                "the merged layer {into} is not whole here: volume {volume}'s chain is left as it is"
            )));
        }
        let first = chain
            .frozen
            .iter()
            .position(|layer| layer.name == run[0])
            .unwrap_or_default();
        let mut frozen: Vec<Arc<Layer>> = chain.frozen[..first].to_vec();
        frozen.push(Arc::clone(&merged));
        frozen.extend(chain.frozen[first + run.len()..].iter().cloned());
        // From the same chain as it was read: a swap is a job of the volume's,
        // after any freeze ordered before it and before any after.
        let live = chain.live.clone();
        let old = Arc::downgrade(&chain);
        drop(chain);
        disk.replace(Chain::new(live, frozen));
        self.merge_settled(into);
        tracing::info!(%volume, ?run, %into, "a merged layer takes the place of the layers it was made of in a volume's chain, as the record has");
        let follow = self.unfollow_chain(volume, run);
        if follow.is_some() {
            tracing::info!(%volume, ?run, "a follow naming layers a merge replaced is let go of, to be made again from the record");
        }
        self.replaced_once_unread(volume, into, Some(old), follow, layers)
    }

    fn swaps(&self) -> std::sync::MutexGuard<'_, BTreeSet<(VolumeName, LayerName)>> {
        self.swapping
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn tell_replaced(&self, volume: &VolumeName, into: &LayerName) {
        self.shared.tell(Told::Replaced {
            volume: volume.clone(),
            into: into.clone(),
        });
    }

    /// Tells `volume` replaced by `into` once no read holds `old`, the chain
    /// a swap replaced, nor `follow`, the follow it let go of: the layers of
    /// the run and of the follow that nothing here uses any more are given
    /// up first. A storage server that stops meanwhile tells nothing: the
    /// order is given again once it is started again, and finds the chain
    /// as the record has it.
    fn replaced_once_unread(
        self: &Arc<Self>,
        volume: &VolumeName,
        into: &LayerName,
        old: Option<Weak<Chain>>,
        follow: Option<super::engine::Unfollowed>,
        mut layers: Vec<Arc<Layer>>,
    ) -> Result<(), EngineError> {
        let key = (volume.clone(), into.clone());
        self.swaps().insert(key.clone());
        if let Some(follow) = &follow {
            layers.extend(follow.layers.iter().cloned());
        }
        let engine = Arc::downgrade(self);
        let shared = Arc::clone(&self.shared);
        let spawned = self
            .shared
            .spawn(format!("virtax-replaced-{into}"), move || {
                let unread = until_unread(
                    &|| {
                        old.as_ref().is_some_and(|old| old.strong_count() > 0)
                            || follow.as_ref().is_some_and(|follow| follow.read())
                    },
                    &|| shared.is_stopped(),
                    &key.0,
                    &key.1,
                );
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                if unread {
                    if let Err(error) = engine.give_up_unused(&layers) {
                        tracing::warn!(volume = %key.0, into = %key.1, %error, "the layers a merge replaced were not given up here");
                    }
                    engine.tell_replaced(&key.0, &key.1);
                }
                engine.swaps().remove(&key);
            });
        if !spawned {
            self.swaps().remove(&(volume.clone(), into.clone()));
            return Err(EngineError::Stopped);
        }
        Ok(())
    }
}

impl Engine {
    /// `volume`'s chain here, its live layer and its frozen ones bottom to
    /// top, by name: for a test.
    #[cfg(feature = "testing")]
    pub fn chain_names(&self, volume: &VolumeName) -> Option<(Option<LayerName>, Vec<LayerName>)> {
        let chain = self.disk(volume)?.chain();
        Some((
            chain.live.as_ref().map(|live| live.name.clone()),
            chain
                .frozen
                .iter()
                .map(|layer| layer.name.clone())
                .collect(),
        ))
    }
}

/// The layers of `run` in `chain`, as they lie in it: one on the other,
/// bottom to top, frozen.
fn run_in(
    chain: &Chain,
    volume: &VolumeName,
    run: &[LayerName],
) -> Result<Vec<Arc<Layer>>, EngineError> {
    let lies = |why: &str| {
        EngineError::Invalid(format!(
            "the run {run:?} of volume {volume} {why}: it is not merged"
        ))
    };
    if run.len() < 2 {
        return Err(lies("is fewer than two layers"));
    }
    let first = chain
        .frozen
        .iter()
        .position(|layer| layer.name == run[0])
        .ok_or_else(|| lies("is not in the volume's frozen layers here"))?;
    let layers: Vec<Arc<Layer>> = chain
        .frozen
        .iter()
        .skip(first)
        .take(run.len())
        .cloned()
        .collect();
    if layers.len() != run.len()
        || layers
            .iter()
            .zip(run)
            .any(|(layer, name)| layer.name != *name)
    {
        return Err(lies(
            "does not lie one on the other in the volume's chain here",
        ));
    }
    Ok(layers)
}

/// Waits until `held` says no read holds what a swap replaced: true, or
/// false once `stopped` says the storage server stops.
fn until_unread(
    held: &dyn Fn() -> bool,
    stopped: &dyn Fn() -> bool,
    volume: &VolumeName,
    into: &LayerName,
) -> bool {
    let mut said = Instant::now();
    while held() {
        if stopped() {
            return false;
        }
        if said.elapsed() >= SAY_AFTER {
            tracing::warn!(%volume, %into, "a read here still holds the layers a merge replaced: they are not let go of until it ends");
            said = Instant::now();
        }
        std::thread::sleep(LOOK);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::format::Extent;
    use super::*;

    fn data(sector: u64, sectors: u64) -> Extent {
        Extent {
            sector,
            sectors,
            place: Some(0),
        }
    }

    fn zero(sector: u64, sectors: u64) -> Extent {
        Extent {
            sector,
            sectors,
            place: None,
        }
    }

    #[test]
    fn a_swap_waits_until_no_read_holds_the_chain_it_replaced() {
        let old = Arc::new(Chain::new(None, Vec::new()));
        let weak = Arc::downgrade(&old);
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(old);
        });
        let since = Instant::now();
        assert!(until_unread(
            &|| weak.strong_count() > 0,
            &|| false,
            &VolumeName::from("v"),
            &LayerName::from("m")
        ));
        assert!(since.elapsed() >= Duration::from_millis(190));
        held.join().expect("the reader");
    }

    #[test]
    fn the_highest_layer_that_wrote_a_sector_holds_it_and_what_it_zeroed_stays_zeroed() {
        let merged = overlay([
            vec![data(0, 100)],
            vec![zero(10, 10), data(50, 100)],
            vec![data(15, 2)],
        ]);
        assert_eq!(
            merged.into_iter().collect::<Vec<_>>(),
            [
                (0, (10, false)),
                (10, (15, true)),
                (15, (17, false)),
                (17, (20, true)),
                (20, (50, false)),
                (50, (150, false)),
            ]
        );
    }

    #[test]
    fn a_stretch_written_over_whole_and_one_reaching_over_several_leave_nothing_under() {
        let merged = overlay([
            vec![data(0, 10), zero(20, 10), data(40, 10)],
            vec![zero(5, 40)],
        ]);
        assert_eq!(
            merged.into_iter().collect::<Vec<_>>(),
            [(0, (5, false)), (5, (45, true)), (45, (50, false))]
        );
    }
}

/// The file in a merged layer's dir on this worker's disk that says whose
/// merge it is: an [`crate::UnfinishedMerge`], until it is swapped in here.
const MERGE_MARK: &str = "merge";

/// What this engine holds of its merges.
#[derive(Debug, Default)]
pub(super) struct Merges {
    /// The layers a merge is being made into now.
    under_way: BTreeSet<LayerName>,
    /// Each merge begun here and not swapped in nor given up: its volume
    /// and its run.
    unfinished: BTreeMap<LayerName, (VolumeName, Vec<LayerName>)>,
    /// What each merge under way promised to write on this worker's disk
    /// as it began, less what it wrote since.
    promised: BTreeMap<LayerName, u64>,
    /// What the merges wrote and the keeper freed for them since the
    /// watcher's last look.
    room: MergeRoom,
    /// How many times a merge asked the room keeper for room.
    asks: u64,
}

impl Merges {
    /// The merges the marks under `layers_root` say: those a restart cut,
    /// or that ended and were not swapped in here.
    pub(super) fn found(layers_root: &Path) -> Self {
        let mut unfinished = BTreeMap::new();
        let Ok(dirs) = std::fs::read_dir(layers_root) else {
            return Self::default();
        };
        for dir in dirs.flatten() {
            let path = dir.path().join(MERGE_MARK);
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            match <crate::UnfinishedMerge as prost::Message>::decode(bytes.as_slice()) {
                Ok(mark) => {
                    tracing::info!(volume = %mark.volume, into = %mark.into, "a merge this server did not finish is found on its disk: told unfinished");
                    unfinished.insert(
                        LayerName::from(mark.into.as_str()),
                        (
                            VolumeName::from(mark.volume.as_str()),
                            mark.run
                                .iter()
                                .map(|name| LayerName::from(name.as_str()))
                                .collect(),
                        ),
                    );
                }
                Err(error) => {
                    tracing::warn!(mark = %path.display(), %error, "a merge's mark does not read: it is not told");
                }
            }
        }
        Self {
            unfinished,
            ..Self::default()
        }
    }
}

/// Clears a merge under way as it ends, whichever way.
pub(super) struct UnderWay<'a> {
    engine: &'a Engine,
    into: LayerName,
    run: Vec<Arc<Layer>>,
}

impl Drop for UnderWay<'_> {
    /// What it promised goes with it; and each layer of its run still open
    /// here that a give-up passed over while the merge read it, and that no
    /// volume here uses now, is given up, the merges let go of first.
    fn drop(&mut self) {
        if let Ok(mut merges) = self.engine.merges.lock() {
            merges.under_way.remove(&self.into);
            merges.promised.remove(&self.into);
        }
        let used = self.engine.layers_in_use();
        let left: Vec<Arc<Layer>> = self
            .run
            .iter()
            .filter(|layer| !used.contains(&layer.name))
            .filter(|layer| {
                self.engine
                    .known(&layer.name)
                    .is_some_and(|open| Arc::ptr_eq(&open, layer))
            })
            .cloned()
            .collect();
        if !left.is_empty()
            && let Err(error) = self.engine.give_up_unused(&left)
        {
            tracing::warn!(into = %self.into, %error, "a merge's run layers no volume uses were not given up as it ended");
        }
    }
}

/// Writes `into`'s mark in its dir, made safe.
fn mark_in(
    dir: &Path,
    volume: &VolumeName,
    run: &[LayerName],
    into: &LayerName,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let mark = crate::UnfinishedMerge {
        volume: volume.to_string(),
        run: run.iter().map(ToString::to_string).collect(),
        into: into.to_string(),
    };
    let path = dir.join(MERGE_MARK);
    let temporary = dir.join(format!("{MERGE_MARK}.new"));
    std::fs::File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(&prost::Message::encode_to_vec(&mark))?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, &path))
        .and_then(|()| super::store::sync_dir(dir))
}

/// For a test: the next merge of a volume named here, once its layer is
/// whole in the pool and before it is told merged, waits until the test lets
/// it go on (told merged) or makes it fail (not told: the merge is left
/// unfinished, as one cut there is).
#[cfg(feature = "testing")]
pub mod merge_held {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Marks {
        reached: bool,
        /// Some(true) to go on, Some(false) to fail.
        let_go: Option<bool>,
        done: bool,
    }

    /// The hold of one merge.
    #[derive(Default)]
    pub struct Held {
        marks: Mutex<Marks>,
        changed: Condvar,
    }

    impl Held {
        fn until(&self, within: Duration, mark: impl Fn(&Marks) -> bool) -> bool {
            let until = Instant::now() + within;
            let mut marks = self.marks.lock().unwrap_or_else(PoisonError::into_inner);
            while !mark(&marks) {
                let now = Instant::now();
                if now >= until {
                    return false;
                }
                marks = self
                    .changed
                    .wait_timeout(marks, until - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            true
        }

        fn set(&self, mark: impl FnOnce(&mut Marks)) {
            mark(&mut self.marks.lock().unwrap_or_else(PoisonError::into_inner));
            self.changed.notify_all();
        }

        /// Whether the merge has made its layer and waits before it is told
        /// merged, within `within`.
        pub fn reached(&self, within: Duration) -> bool {
            self.until(within, |marks| marks.reached)
        }

        /// Lets the merge go on: it is told merged.
        pub fn go(&self) {
            self.set(|marks| marks.let_go = Some(true));
        }

        /// Makes the merge fail before it is told merged.
        pub fn fail(&self) {
            self.set(|marks| marks.let_go = Some(false));
        }

        /// Whether the merge has gone past its hold (told merged or failed),
        /// within `within`.
        pub fn done(&self, within: Duration) -> bool {
            self.until(within, |marks| marks.done)
        }

        /// Waits for the test's word: whether to go on. Bounded only so that
        /// a test that says nothing does not hold the merge for good; a hold
        /// dropped by its test lets the merge go on.
        pub(super) fn went_on(&self) -> bool {
            self.set(|marks| marks.reached = true);
            let said = self.until(Duration::from_secs(3600), |marks| marks.let_go.is_some());
            let go = !said
                || self
                    .marks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .let_go
                    .unwrap_or(true);
            self.set(|marks| marks.done = true);
            go
        }
    }

    /// Hands the merge on when the test lets go of the hold without a word:
    /// a test that fails half way does not hold the merge for the hour.
    pub struct Hold(Arc<Held>);

    impl std::ops::Deref for Hold {
        type Target = Held;
        fn deref(&self) -> &Held {
            &self.0
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let mut marks = self.0.marks.lock().unwrap_or_else(PoisonError::into_inner);
            if marks.let_go.is_none() {
                marks.let_go = Some(true);
            }
            drop(marks);
            self.0.changed.notify_all();
            for holds in [&HELD, &BEGUN] {
                holds
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|(_, _, held)| !Arc::ptr_eq(held, &self.0));
            }
        }
    }

    /// Each hold: under which root (none: any engine's), of which volume.
    type Holds = Vec<(Option<PathBuf>, String, Arc<Held>)>;

    static HELD: Mutex<Holds> = Mutex::new(Vec::new());
    /// The holds of merges as they begin: room promised, nothing written.
    static BEGUN: Mutex<Holds> = Mutex::new(Vec::new());

    /// The next merge of `volume`, by any engine, waits before it is told
    /// merged, until the hold answered here says go on or fail, or is
    /// dropped: for a test whose volume's name is its own.
    pub fn hold(volume: &str) -> Hold {
        held(&HELD, None, volume)
    }

    /// As [`hold`], for a merge by an engine whose dir is under `root` alone:
    /// tests that run beside each other with volumes of the same name hold
    /// only their own.
    pub fn hold_under(root: &Path, volume: &str) -> Hold {
        held(&HELD, Some(root.to_path_buf()), volume)
    }

    /// As [`hold_under`], the merge held as it begins: the room for all it
    /// writes promised to it, nothing of it written yet.
    pub fn hold_begun_under(root: &Path, volume: &str) -> Hold {
        held(&BEGUN, Some(root.to_path_buf()), volume)
    }

    fn held(holds: &Mutex<Holds>, root: Option<PathBuf>, volume: &str) -> Hold {
        let held = Arc::new(Held::default());
        holds.lock().unwrap_or_else(PoisonError::into_inner).push((
            root,
            volume.to_owned(),
            Arc::clone(&held),
        ));
        Hold(held)
    }

    /// The hold of `volume`'s merge by the engine whose layers are under
    /// `layers`, taken off the list: each holds one.
    pub(super) fn reached(layers: &Path, volume: &str) -> Option<Arc<Held>> {
        taken(&HELD, layers, volume)
    }

    /// As [`reached`], for a hold as the merge begins.
    pub(super) fn begun(layers: &Path, volume: &str) -> Option<Arc<Held>> {
        taken(&BEGUN, layers, volume)
    }

    fn taken(holds: &Mutex<Holds>, layers: &Path, volume: &str) -> Option<Arc<Held>> {
        let mut held = holds.lock().unwrap_or_else(PoisonError::into_inner);
        let at = held.iter().position(|(root, of, _)| {
            of == volume && root.as_ref().is_none_or(|root| layers.starts_with(root))
        })?;
        Some(held.remove(at).2)
    }
}

/// How often a merge that waits for room on this worker's disk looks again.
const MERGE_ROOM_LOOKS: Duration = Duration::from_secs(1);
/// How often a merge that waits looks for a new look at the disk.
const MERGE_ROOM_NEW_LOOK: Duration = Duration::from_millis(50);

/// What the merges wrote on this worker's disk since the watcher's last
/// look at it, and what the room keeper freed for them since: the disk's
/// free room as the merges count it between looks.
#[derive(Debug, Default)]
pub(super) struct MergeRoom {
    look: u64,
    written: u64,
    freed: u64,
}

impl MergeRoom {
    fn since(&mut self, seen: &super::room::LocalRoom) {
        if seen.look != self.look {
            *self = Self {
                look: seen.look,
                ..Self::default()
            };
        }
    }

    fn free_now(&mut self, seen: &super::room::LocalRoom) -> u64 {
        self.since(seen);
        seen.free
            .saturating_add(self.freed)
            .saturating_sub(self.written)
    }

    fn wrote(&mut self, bytes: u64) {
        self.written = self.written.saturating_add(bytes);
    }

    fn freed(&mut self, seen: &super::room::LocalRoom, bytes: u64) {
        self.since(seen);
        self.freed = self.freed.saturating_add(bytes);
    }
}

/// What a merge asks room for: to begin, with all it writes, or to write a
/// step of what it was promised.
#[derive(Debug, Clone, Copy)]
enum MergeStep {
    Begin(u64),
    Write(u64),
}
