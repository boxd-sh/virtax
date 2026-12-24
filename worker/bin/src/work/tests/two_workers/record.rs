//! What the bench checks of the record against the pool: the cluster's agreed
//! state, read on the control node, and the headers of every segment of the
//! file pool both storage servers share. A failure says the place, what the
//! record has of it, what its header says, and every change of the record's
//! journal that names it, with its log index.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::FileExt as _;

use virtax_cluster::proto::chain_layer::Is;
use virtax_cluster::proto::segment::Use;
use virtax_cluster::proto::stored_layer_name::Name;
use virtax_storage::engine::{BLOCK, SEGMENT, SegmentHeader, SegmentKind};

use super::*;

/// Every change the control node applied, with its log index and the
/// places of the pool it names, in order.
#[derive(Clone, Default)]
pub(super) struct Journal(
    Arc<Mutex<Vec<Applied>>>,
    /// Places given back while their layer may still write them, found as
    /// each give-back is applied: what, the place, the layer.
    Arc<Mutex<Vec<Wrong>>>,
);

/// A change applied: its log index, how it shows, the places it names.
type Applied = (u64, String, BTreeSet<u64>);

/// Something the record and the pool disagree on: what, the place, and the
/// layer.
pub(super) type Wrong = (String, u64, Option<String>);

/// The disk layer and the places of the pool a give-back names, if `change`
/// is one.
fn given_back(change: &virtax_cluster::proto::Change) -> Option<(String, String, Vec<u64>)> {
    use virtax_cluster::proto::change::Change as C;
    use virtax_cluster::proto::reported::Reported as R;
    let Some(C::Reported(reported)) = &change.change else {
        return None;
    };
    let Some(R::GivenBack(given)) = &reported.reported else {
        return None;
    };
    let layer = disk_name(given.layer.as_ref())?.to_owned();
    let mut places: Vec<u64> = given.segments.iter().map(|segment| segment.at).collect();
    places.extend(virtax_cluster::state::runs::places_of(&given.runs).map(|(_, at)| at));
    Some((layer, given.node.clone(), places))
}

/// The places of the pool `change` names: those of a grant and of a
/// give-back, runs included, and any other a change shows.
fn places_named(change: &virtax_cluster::proto::Change, shown: &str) -> BTreeSet<u64> {
    use virtax_cluster::proto::change::Change as C;
    use virtax_cluster::proto::reported::Reported as R;
    let mut places = BTreeSet::new();
    if let Some(C::Reported(reported)) = &change.change {
        match &reported.reported {
            Some(R::Granted(granted)) => {
                places.extend(granted.granted.iter().map(|segment| segment.at));
                places.extend(granted.also.iter().map(|segment| segment.at));
                places.extend(
                    virtax_cluster::state::runs::places_of(&granted.runs).map(|(_, at)| at),
                );
            }
            Some(R::GivenBack(given)) => {
                places.extend(given.segments.iter().map(|segment| segment.at));
                places
                    .extend(virtax_cluster::state::runs::places_of(&given.runs).map(|(_, at)| at));
            }
            _ => {}
        }
    }
    let mut rest = shown;
    while let Some(found) = rest.find("at: ") {
        rest = &rest[found + 4..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(at) = digits.parse() {
            places.insert(at);
        }
    }
    places
}

impl Journal {
    /// Keeps every change `control` applies from now on.
    pub(super) fn keep(control: &Nodes, pool: &Path, stop: &CancellationToken) -> Self {
        let journal = Self::default();
        journal.follow(control, pool, stop);
        journal
    }

    /// Keeps every change `control`, the control node started again, applies
    /// from now on, after what its run before applied.
    pub(super) fn follow(&self, control: &Nodes, pool: &Path, stop: &CancellationToken) {
        let journal = self;
        let (pool, nodes) = (pool.to_owned(), control.repository().clone());
        let mut agreed = control
            .repository()
            .subscribe()
            .expect("the control node keeps the agreed state");
        let (kept, stop) = (journal.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    next = agreed.recv() => match next {
                        Ok(applied) => {
                            // A control node started again may apply again
                            // what it applied before it stopped.
                            if kept.0.lock().unwrap().last().is_some_and(|(at, _, _)| *at >= applied.at.0) {
                                continue;
                            }
                            let shown = format!("{:?}", applied.change.change);
                            let places = places_named(&applied.change, &shown);
                            kept.0.lock().unwrap().push((applied.at.0, shown, places));
                            if let Some((layer, by, given)) = given_back(&applied.change) {
                                let found = freed_while_written(&pool, &nodes.agreed().1, &layer, &given);
                                for (at, what) in found {
                                    kept.1.lock().unwrap().push((
                                        format!("#{}: {by} gave back p0 at {at} of {layer}: {what}", applied.at.0),
                                        at,
                                        Some(layer.clone()),
                                    ));
                                }
                            }
                        }
                        Err(_) => return,
                    },
                }
            }
        });
    }

    /// Every change applied so far, as it shows.
    pub(super) fn shown(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, shown, _)| shown.clone())
            .collect()
    }

    /// The places given back while their layer could still write them.
    pub(super) fn freed_while_written(&self) -> Vec<Wrong> {
        self.1.lock().unwrap().clone()
    }

    /// The changes that name place `at` of the pool, or layer `layer`.
    fn naming(&self, at: u64, layer: Option<&str>) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, change, places)| {
                places.contains(&at)
                    || (layer.is_some_and(|layer| change.contains(layer))
                        && (change.contains("Switch")
                            || change.contains("GivenBack")
                            || change.contains("Back")))
            })
            .map(|(index, change, _)| format!("  #{index}: {}", shorten(change)))
            .collect()
    }

    /// How many switches the record agreed that moved `volume`.
    pub(super) fn switches_of(&self, volume: &str) -> usize {
        let named = format!("volume: \"{volume}\"");
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, change, _)| change.starts_with("Some(Switch(") && change.contains(&named))
            .count()
    }
}

fn shorten(change: &str) -> String {
    if change.len() <= 600 {
        return change.to_owned();
    }
    format!("{}…", &change[..600])
}

/// Of the places `given` back for disk layer `layer`, as the record stands
/// just after: each that holds a segment of the layer's log past every one
/// the worker it is open on still holds, while the layer is a volume's live
/// one: the segment its writer writes. An older segment is freed once
/// nothing reads it, in whatever order its blocks die; that none was freed
/// while it was still read, the read-backs through each worker the volume
/// moves to, which reads it from the pool, show.
fn freed_while_written(
    pool: &Path,
    agreed: &virtax_cluster::state::State,
    layer: &str,
    given: &[u64],
) -> Vec<(u64, String)> {
    let Some(open) = agreed
        .table::<virtax_cluster::state::Volumes>()
        .in_order()
        .find(|volume| {
            volume
                .chain
                .last()
                .is_some_and(|top| top.is() == Is::Live && top.layer == layer)
        })
        .map(|volume| volume.open.clone())
    else {
        return Vec::new();
    };
    let Ok(pool) = std::fs::File::open(pool) else {
        return Vec::new();
    };
    let held: Vec<(u64, SegmentHeader)> = agreed
        .segments()
        .iter()
        .filter(|segment| {
            segment.on == "p0"
                && matches!(&segment.r#use, Some(Use::Held(held))
                    if disk_name(held.layer.as_ref()) == Some(layer)
                        && open.as_deref() == Some(held.by.as_str()))
        })
        .filter_map(|segment| Some((segment.at, header(&pool, segment.at)?)))
        .filter(|(_, found)| found.kind == SegmentKind::Log && found.layer == layer)
        .collect();
    let newest = held.iter().map(|(_, found)| found.ordinal).max();
    let shown: Vec<String> = held
        .iter()
        .map(|(at, found)| format!("log {} at {at} by {}", found.ordinal, found.node))
        .collect();
    given
        .iter()
        .filter_map(|at| {
            let found = header(&pool, *at)?;
            (found.kind == SegmentKind::Log
                && found.layer == layer
                && newest.is_none_or(|newest| found.ordinal > newest))
            .then(|| {
                (
                    *at,
                    format!(
                        "it holds log segment {} of the live layer (written by {}), past every one the worker it is open on still holds ({newest:?}), the one it writes; held then: {}",
                        found.ordinal,
                        found.node,
                        shown.join(", ")
                    ),
                )
            })
        })
        .collect()
}

/// What one place of the pool holds by its header, if it holds one.
fn header(pool: &std::fs::File, at: u64) -> Option<SegmentHeader> {
    let mut block = vec![0u8; BLOCK];
    pool.read_exact_at(&mut block, at).ok()?;
    SegmentHeader::decode(&block).ok()
}

fn disk_name(layer: Option<&virtax_cluster::proto::StoredLayerName>) -> Option<&str> {
    match layer?.name.as_ref()? {
        Name::Disk(name) => Some(name),
        Name::Memory(_) | Name::State(_) => None,
    }
}

fn said(segment: &virtax_cluster::proto::Segment) -> String {
    match &segment.r#use {
        Some(Use::Held(held)) => format!(
            "held by {} for {:?} (granted {}/{})",
            held.by,
            held.layer.as_ref().and_then(|layer| layer.name.as_ref()),
            held.incarnation,
            held.sequence
        ),
        Some(Use::Sealed(sealed)) => format!(
            "sealed for {:?}",
            sealed.layer.as_ref().and_then(|layer| layer.name.as_ref())
        ),
        Some(Use::Free(_)) | None => String::from("free"),
    }
}

fn shown(header: Option<&SegmentHeader>) -> String {
    header.map_or_else(
        || String::from("no header"),
        |header| {
            format!(
                "{:?} {} of {} by {}",
                header.kind, header.ordinal, header.layer, header.node
            )
        },
    )
}

impl Bench {
    /// Says `what` went wrong, with what the record and the pool disagree
    /// on now, and every change of the record naming each place: all a
    /// reader needs, from this one run.
    pub(super) fn fail(&self, what: &str) -> ! {
        let wrong = self.wrongs(&[]);
        let mut said = format!(
            "{what}\nthe record and the pool now disagree on {} things:\n",
            wrong.len()
        );
        said.push_str(&self.shown_wrongs(&wrong));
        panic!("{said}");
    }

    /// Unwraps what a step did, failing with the record and the pool if it
    /// went wrong.
    pub(super) fn ok(&self, step: &str, done: Result<(), String>) {
        if let Err(why) = done {
            self.fail(&format!("{step}: {why}"));
        }
    }

    fn shown_wrongs(&self, wrong: &[(String, u64, Option<String>)]) -> String {
        let mut said = String::new();
        for (what, at, layer) in wrong.iter().take(6) {
            said.push_str(&format!("- {what}\n"));
            if let Some(layer) = layer {
                said.push_str(&format!(
                    "  the places of the pool whose header or record names {layer}:\n"
                ));
                for line in self.places_of(layer) {
                    said.push_str(&format!("    {line}\n"));
                }
            }
            said.push_str("  the record's changes naming it:\n");
            for line in self.journal.naming(*at, layer.as_deref()) {
                said.push_str(&line);
                said.push('\n');
            }
        }
        said
    }

    /// Checks the record against the pool after `step`, `moved_away`
    /// naming each volume moved between workers: panics with what a reader
    /// needs on the first thing wrong.
    pub(super) fn check(&self, step: &str, moved_away: &[&str]) {
        // The pool is written while it is read, after the record: a place
        // granted and written between the two reads looks free with the
        // header of its new segment. What is wrong stays wrong: only what
        // three reads apart all find is said.
        let mut wrong = self.wrongs(moved_away);
        for _ in 0..2 {
            if wrong.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
            let again = self.wrongs(moved_away);
            wrong.retain(|(_, at, layer)| {
                again
                    .iter()
                    .any(|(_, at_again, layer_again)| at == at_again && layer == layer_again)
            });
        }
        if wrong.is_empty() {
            return;
        }
        let said = format!(
            "after {step}, the record and the pool disagree ({} things):\n{}",
            wrong.len(),
            self.shown_wrongs(&wrong)
        );
        panic!("{said}");
    }

    /// Everything the record and the pool disagree on: what, the place, and
    /// the layer.
    fn wrongs(&self, moved_away: &[&str]) -> Vec<Wrong> {
        let agreed = self.agreed();
        let pool = std::fs::File::open(&self.pool).expect("the pool file");
        let headers: BTreeMap<u64, SegmentHeader> = (0..POOL / SEGMENT)
            .filter_map(|index| {
                header(&pool, index * SEGMENT).map(|found| (index * SEGMENT, found))
            })
            .collect();
        let listed: BTreeMap<u64, virtax_cluster::proto::Segment> = agreed
            .segments()
            .iter()
            .filter(|segment| segment.on == "p0")
            .map(|segment| (segment.at, segment.clone()))
            .collect();
        let mut wrong = self.journal.freed_while_written();
        // Every place held or sealed for a disk layer holds that layer's
        // header, or none yet: a grant whose header is not written.
        for (at, segment) in &listed {
            let (layer, sealed) = match &segment.r#use {
                Some(Use::Held(held)) => (disk_name(held.layer.as_ref()), false),
                Some(Use::Sealed(sealed)) => (disk_name(sealed.layer.as_ref()), true),
                Some(Use::Free(_)) | None => continue,
            };
            let Some(layer) = layer else { continue };
            match headers.get(at) {
                Some(found) if found.layer == layer => {}
                Some(found) => wrong.push((
                    format!(
                        "p0 at {at} is {}, and its header says {}",
                        said(segment),
                        shown(Some(found))
                    ),
                    *at,
                    Some(layer.to_owned()),
                )),
                None if sealed => wrong.push((
                    format!("p0 at {at} is {}, and holds no header", said(segment)),
                    *at,
                    Some(layer.to_owned()),
                )),
                None => {}
            }
        }
        for volume in agreed.table::<virtax_cluster::state::Volumes>().in_order() {
            let Some(live) = volume
                .chain
                .last()
                .filter(|top| top.is() == Is::Live)
                .map(|top| top.layer.clone())
            else {
                continue;
            };
            // The live layer's log, by the places the record holds for it by
            // the worker it is open on. Its older segments are freed as
            // nothing reads them any more, in whatever order, but the one its
            // writer writes, the newest, stays held: no free place holds a
            // segment of the log past the newest held.
            let newest = listed
                .iter()
                .filter(|(_, segment)| {
                    matches!(&segment.r#use, Some(Use::Held(held))
                    if disk_name(held.layer.as_ref()) == Some(live.as_str())
                        && volume.open.as_deref() == Some(held.by.as_str()))
                })
                .filter_map(|(at, _)| {
                    headers
                        .get(at)
                        .filter(|found| found.kind == SegmentKind::Log && found.layer == live)
                        .map(|found| found.ordinal)
                })
                .max();
            if let Some(newest) = newest {
                for (at, found) in &headers {
                    let free = listed
                        .get(at)
                        .is_none_or(|segment| matches!(segment.r#use, Some(Use::Free(_)) | None));
                    if free
                        && found.layer == live
                        && found.kind == SegmentKind::Log
                        && found.ordinal > newest
                    {
                        wrong.push((
                            format!(
                                "p0 at {at} is free in the record, and holds log segment {} of live layer {live} of {}, past the newest {:?} holds ({newest})",
                                found.ordinal, volume.name, volume.open
                            ),
                            *at,
                            Some(live.clone()),
                        ));
                    }
                }
            }
            // A worker the volume moved away from holds at most one place of
            // its live layer for each switch that moved it.
            if moved_away.contains(&volume.name.as_str()) {
                let switches = self.journal.switches_of(&volume.name);
                let mut by: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
                for (at, segment) in &listed {
                    if let Some(Use::Held(held)) = &segment.r#use
                        && disk_name(held.layer.as_ref()) == Some(live.as_str())
                        && volume.open.as_deref() != Some(held.by.as_str())
                    {
                        by.entry(held.by.clone()).or_default().insert(*at);
                    }
                }
                for (worker, places) in by {
                    if places.len() > switches {
                        let at = places.iter().next().copied().unwrap_or(0);
                        wrong.push((
                            format!(
                                "{worker} holds {} places of live layer {live} of {}, open on {:?}, after {switches} switches: {places:?}",
                                places.len(),
                                volume.name,
                                volume.open
                            ),
                            at,
                            Some(live.clone()),
                        ));
                    }
                }
            }
        }
        wrong
    }

    /// Every place of the pool whose header or whose record names `layer`:
    /// what each holds and what the record has of it.
    fn places_of(&self, layer: &str) -> Vec<String> {
        let agreed = self.agreed();
        let pool = std::fs::File::open(&self.pool).expect("the pool file");
        (0..POOL / SEGMENT)
            .map(|index| index * SEGMENT)
            .filter_map(|at| {
                let found = header(&pool, at);
                let listed = agreed
                    .segments()
                    .at("p0", at)
                    .map(|(_, segment)| segment.clone());
                let named = found.as_ref().is_some_and(|found| found.layer == layer)
                    || listed
                        .as_ref()
                        .is_some_and(|segment| said(segment).contains(layer));
                named.then(|| {
                    format!(
                        "p0 at {at}: {}; header {}",
                        listed.as_ref().map_or_else(|| String::from("free"), said),
                        shown(found.as_ref())
                    )
                })
            })
            .collect()
    }

    /// The places held in the record, by any worker, for `layers`.
    pub(super) fn held_for(&self, layers: &[String]) -> Vec<String> {
        self.agreed()
            .segments()
            .iter()
            .filter_map(|segment| match &segment.r#use {
                Some(Use::Held(held))
                    if disk_name(held.layer.as_ref())
                        .is_some_and(|layer| layers.iter().any(|of| of == layer)) =>
                {
                    Some(format!(
                        "{} at {}: {}",
                        segment.on,
                        segment.at,
                        said(segment)
                    ))
                }
                _ => None,
            })
            .collect()
    }

    /// The disk layers of `volume`'s chain now.
    pub(super) fn layers_of(&self, volume: &str) -> Vec<String> {
        self.agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from(volume))
            .map(|found| {
                found
                    .chain
                    .iter()
                    .map(|layer| layer.layer.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}
