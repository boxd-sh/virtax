//! From rules 5, every write of the pool's places as runs. Each write gives
//! a span of places side by side one use, or frees them: the runs it meets
//! are cut where the span begins and ends, the span is put as one run, and
//! a run of the same use touching it on either side is joined to it. So the
//! runs are always as few as the places' uses allow, whatever order the
//! writes came in, and every node holds the same runs.

use std::collections::{BTreeSet, HashSet};

use super::proto;
use crate::apply::SEGMENT;
use crate::state::places::LayerKey;
use crate::state::runs::{covering, end_of};
use crate::state::{PlaceRuns, RunByHolder, RunByLayer, State};
use proto::place_run::Use;
use proto::segment::Held;

/// Whether `state` holds the pool's places as runs: from rules 5.
pub(crate) fn by_runs(state: &proto::State) -> bool {
    crate::rules_of(state) >= 5
}

fn sealed(layer: &proto::StoredLayerName) -> Use {
    Use::Sealed(proto::segment::Sealed {
        layer: Some(layer.clone()),
    })
}

/// Places side by side on one pool volume, to be given one use.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    on: String,
    at: u64,
    places: u64,
}

/// `places` in spans: each place once, places side by side on one pool
/// volume in one span, in the order of the volumes and the places.
fn spans<'a>(places: impl IntoIterator<Item = (&'a str, u64)>) -> Vec<Span> {
    let sorted: BTreeSet<(&str, u64)> = places.into_iter().collect();
    let mut spans: Vec<Span> = Vec::new();
    for (on, at) in sorted {
        match spans.last_mut() {
            Some(last)
                if last.on == on
                    && last.at.checked_add(last.places.saturating_mul(SEGMENT)) == Some(at) =>
            {
                last.places += 1;
            }
            _ => spans.push(Span {
                on: String::from(on),
                at,
                places: 1,
            }),
        }
    }
    spans
}

impl State {
    /// Gives the `places` places from `at` of `on` the use `made`, or frees
    /// them with none: the runs it meets are cut at both ends of the span,
    /// the span is put as one run, and joined to a run of the same use that
    /// touches it.
    pub(crate) fn place_run(&mut self, on: &str, at: u64, places: u64, made: Option<Use>) {
        if places == 0 {
            return;
        }
        let end = at.saturating_add(places.saturating_mul(SEGMENT));
        let runs = self.table::<PlaceRuns>();
        let mut met: Vec<proto::PlaceRun> = covering(runs, on, at)
            .filter(|run| run.start < at)
            .cloned()
            .into_iter()
            .collect();
        met.extend(
            runs.scan((String::from(on), at)..(String::from(on), end))
                .filter(|run| (run.start - at).is_multiple_of(SEGMENT))
                .cloned(),
        );
        for run in met {
            let run_end = end_of(&run);
            self.delete::<PlaceRuns>(&(run.on.clone(), run.start));
            if run.start < at {
                self.put_run(proto::PlaceRun {
                    places: (at - run.start) / SEGMENT,
                    ..run.clone()
                });
            }
            if run_end > end {
                self.put_run(proto::PlaceRun {
                    start: end,
                    places: (run_end - end) / SEGMENT,
                    ..run
                });
            }
        }
        if let Some(made) = made {
            self.put_run(proto::PlaceRun {
                on: String::from(on),
                start: at,
                places,
                r#use: Some(made),
            });
            self.join_at(on, end);
            self.join_at(on, at);
        }
    }

    fn put_run(&mut self, run: proto::PlaceRun) {
        let Ok(_) = self.put::<PlaceRuns>(run);
    }

    /// Joins the run that ends at `boundary` of `on` to the one that starts
    /// there, when both have the same use.
    fn join_at(&mut self, on: &str, boundary: u64) {
        let runs = self.table::<PlaceRuns>();
        let Some(right) = runs.get(&(String::from(on), boundary)).cloned() else {
            return;
        };
        let Some(left) = boundary
            .checked_sub(SEGMENT)
            .and_then(|last| covering(runs, on, last))
            .filter(|left| end_of(left) == boundary && left.r#use == right.r#use)
            .cloned()
        else {
            return;
        };
        self.delete::<PlaceRuns>(&(right.on.clone(), right.start));
        self.delete::<PlaceRuns>(&(left.on.clone(), left.start));
        self.put_run(proto::PlaceRun {
            places: left.places + right.places,
            ..left
        });
    }

    /// Gives each span its use: `None` frees it.
    fn place_spans(&mut self, spans: Vec<(Span, Option<Use>)>) {
        for (span, made) in spans {
            self.place_run(&span.on, span.at, span.places, made);
        }
    }

    /// The runs held or sealed for `layer`, as they stand.
    fn runs_on_layer(&self, layer: &proto::StoredLayerName) -> Vec<proto::PlaceRun> {
        self.table::<PlaceRuns>()
            .on::<RunByLayer>(&LayerKey::of(layer))
            .cloned()
            .collect()
    }

    /// [`State::hold`] by runs.
    pub(crate) fn hold_by_runs(&mut self, on: &str, at: u64, held: &proto::segment::Use) {
        self.place_run(on, at, 1, crate::state::runs::run_use(held));
    }

    /// The places from `at` of `on`, `places` of them, held as `held` says:
    /// a grant of a run of places in one report.
    pub(crate) fn hold_run(&mut self, on: &str, at: u64, places: u64, held: &Held) {
        self.place_run(on, at, places, Some(Use::Held(held.clone())));
    }

    /// [`State::seal_layer`] by runs.
    pub(crate) fn seal_layer_by_runs(&mut self, layer: &proto::StoredLayerName) {
        for run in self.runs_on_layer(layer) {
            if matches!(run.r#use, Some(Use::Held(_))) {
                self.place_run(&run.on, run.start, run.places, Some(sealed(layer)));
            }
        }
    }

    /// [`State::seal_at`] by runs.
    pub(crate) fn seal_at_by_runs(&mut self, on: &str, at: u64, layer: &proto::StoredLayerName) {
        self.place_run(on, at, 1, Some(sealed(layer)));
    }

    /// [`State::seal_named`] by runs: each place judged alone, the places
    /// judged alike side by side written as one span.
    pub(crate) fn seal_named_by_runs(
        &mut self,
        layer: &proto::StoredLayerName,
        named: &BTreeSet<(String, u64)>,
        by: &str,
    ) {
        let mut sealing = Vec::new();
        let mut freeing = Vec::new();
        for run in self.runs_on_layer(layer) {
            let Some(Use::Held(held)) = &run.r#use else {
                continue;
            };
            if held.layer.as_ref() != Some(layer) {
                continue;
            }
            for place in 0..run.places {
                let at = run.start + place * SEGMENT;
                if named.contains(&(run.on.clone(), at)) {
                    sealing.push((run.on.clone(), at));
                } else if held.by == by {
                    freeing.push((run.on.clone(), at));
                }
            }
        }
        let mut written: Vec<(Span, Option<Use>)> = Vec::new();
        written.extend(
            spans(sealing.iter().map(|(on, at)| (on.as_str(), *at)))
                .into_iter()
                .map(|span| (span, Some(sealed(layer)))),
        );
        written.extend(
            spans(freeing.iter().map(|(on, at)| (on.as_str(), *at)))
                .into_iter()
                .map(|span| (span, None)),
        );
        self.place_spans(written);
    }

    /// [`State::free_layer`] by runs.
    pub(crate) fn free_layer_by_runs(&mut self, layer: &proto::StoredLayerName, held_too: bool) {
        for run in self.runs_on_layer(layer) {
            let freed = match &run.r#use {
                Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(layer),
                Some(Use::Held(held)) => held_too && held.layer.as_ref() == Some(layer),
                None => false,
            };
            if freed {
                self.place_run(&run.on, run.start, run.places, None);
            }
        }
    }

    /// [`State::give_back`] by runs: each place named that `by` holds for
    /// `layer` freed, the places side by side freed as one span.
    pub(crate) fn give_back_by_runs(
        &mut self,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
        places: &[proto::SegmentAt],
    ) {
        let runs = self.table::<PlaceRuns>();
        let freed: Vec<(&str, u64)> = places
            .iter()
            .filter(|named| {
                covering(runs, &named.on, named.at).is_some_and(|run| {
                    matches!(
                        &run.r#use,
                        Some(Use::Held(held)) if held.by == by && held.layer.as_ref() == layer
                    )
                })
            })
            .map(|named| (named.on.as_str(), named.at))
            .collect();
        let freed: Vec<(Span, Option<Use>)> =
            spans(freed).into_iter().map(|span| (span, None)).collect();
        self.place_spans(freed);
    }

    /// [`State::hand_over`] by runs.
    pub(crate) fn hand_over_by_runs(
        &mut self,
        from: &str,
        to: &str,
        layers: &HashSet<proto::StoredLayerName>,
    ) {
        let runs = self.table::<PlaceRuns>();
        let handed: Vec<proto::PlaceRun> = layers
            .iter()
            .flat_map(|layer| {
                runs.on::<RunByHolder>(&(String::from(from), Some(LayerKey::of(layer))))
                    .collect::<Vec<_>>()
            })
            .filter(|run| {
                matches!(
                    &run.r#use,
                    Some(Use::Held(held)) if held.by == from
                        && held.layer.as_ref().is_some_and(|layer| layers.contains(layer))
                )
            })
            .cloned()
            .collect();
        for run in handed {
            let Some(Use::Held(held)) = run.r#use else {
                continue;
            };
            let to = Held {
                by: String::from(to),
                ..held
            };
            self.place_run(&run.on, run.start, run.places, Some(Use::Held(to)));
        }
    }

    /// The places of `run` freed, each judged alone by `freed`, the places
    /// freed side by side freed as one span: for the collection and a
    /// worker's report of what it keeps.
    pub(crate) fn free_where(
        &mut self,
        runs: Vec<proto::PlaceRun>,
        freed: impl Fn(&proto::PlaceRun) -> bool,
    ) {
        for run in runs {
            if freed(&run) {
                self.place_run(&run.on, run.start, run.places, None);
            }
        }
    }
}

/// At the raise to rules 5: the places listed become runs, and the list is
/// left empty. A place listed twice counts where it is first listed, as
/// every read of the list took it; a free place is in no run; places side
/// by side on one pool volume with one use become one run.
pub fn places_as_runs(state: &mut State) {
    let listed = state.unlist_places();
    let mut taken: std::collections::BTreeMap<(String, u64), Option<Use>> =
        std::collections::BTreeMap::new();
    for place in listed.rows() {
        taken
            .entry((place.on.clone(), place.at))
            .or_insert_with(|| place.r#use.as_ref().and_then(crate::state::runs::run_use));
    }
    let mut run: Option<proto::PlaceRun> = None;
    for ((on, at), made) in taken {
        let Some(made) = made else {
            continue;
        };
        match &mut run {
            Some(going)
                if going.on == on && end_of(going) == at && going.r#use.as_ref() == Some(&made) =>
            {
                going.places += 1;
            }
            _ => {
                if let Some(done) = run.take() {
                    state.put_run(done);
                }
                run = Some(proto::PlaceRun {
                    on,
                    start: at,
                    places: 1,
                    r#use: Some(made),
                });
            }
        }
    }
    if let Some(done) = run {
        state.put_run(done);
    }
}

/// The places a report names by `span`, each as (pool volume, at); refused
/// for a span of no places or one that runs past the end of a volume's
/// numbers.
pub(crate) fn places_of_span(
    span: &proto::PlaceSpan,
) -> Result<impl Iterator<Item = (String, u64)> + '_, &'static str> {
    if span.places == 0 {
        return Err("a run of places with at least one place");
    }
    span.places
        .checked_mul(SEGMENT)
        .and_then(|bytes| span.at.checked_add(bytes))
        .ok_or("a run of places that ends within a pool volume")?;
    Ok((0..span.places).map(|place| (span.on.clone(), span.at + place * SEGMENT)))
}

/// Places named one by one, with each place that lies right after the one
/// before it on the same pool volume folded into one run: the places that
/// stand alone, and the runs, each of two places or more, in the order they
/// were named.
fn folded(places: Vec<(String, u64)>) -> (Vec<(String, u64)>, Vec<proto::PlaceSpan>) {
    let mut spans: Vec<proto::PlaceSpan> = Vec::new();
    for (on, at) in places {
        match spans.last_mut() {
            Some(last)
                if last.on == on
                    && last.at.checked_add(last.places.saturating_mul(SEGMENT)) == Some(at) =>
            {
                last.places += 1;
            }
            _ => spans.push(proto::PlaceSpan { on, at, places: 1 }),
        }
    }
    let (alone, runs): (Vec<proto::PlaceSpan>, Vec<proto::PlaceSpan>) =
        spans.into_iter().partition(|span| span.places == 1);
    (
        alone.into_iter().map(|span| (span.on, span.at)).collect(),
        runs,
    )
}

/// A set of grants named by runs, for a cluster at rules 5: the places of
/// `also` that lie side by side go as runs, the first place stays where it
/// is. Below rules 5 a report is never given runs, as the cluster would drop
/// them.
pub fn granted_by_runs(granted: &mut proto::reported::Granted) {
    let also: Vec<(String, u64)> = std::mem::take(&mut granted.also)
        .into_iter()
        .map(|place| (place.on, place.at))
        .collect();
    let (alone, runs) = folded(also);
    granted.also = alone
        .into_iter()
        .map(|(on, at)| proto::Segment {
            on,
            at,
            r#use: granted
                .granted
                .as_ref()
                .and_then(|first| first.r#use.clone()),
        })
        .collect();
    granted.runs.extend(runs);
}

/// A give-back named by runs, for a cluster at rules 5.
pub fn given_back_by_runs(given: &mut proto::reported::GivenBack) {
    let named: Vec<(String, u64)> = std::mem::take(&mut given.segments)
        .into_iter()
        .map(|place| (place.on, place.at))
        .collect();
    let (alone, runs) = folded(named);
    given.segments = alone
        .into_iter()
        .map(|(on, at)| proto::SegmentAt { on, at })
        .collect();
    given.runs.extend(runs);
}

/// Every place a set of grants names, the places of its runs among them; a
/// run that names no place, or runs past the end, names none.
pub fn granted_places(granted: &proto::reported::Granted) -> Vec<(String, u64)> {
    let mut places: Vec<(String, u64)> = granted
        .granted
        .iter()
        .chain(&granted.also)
        .map(|place| (place.on.clone(), place.at))
        .collect();
    for span in &granted.runs {
        if let Ok(named) = places_of_span(span) {
            places.extend(named);
        }
    }
    places
}

/// Every place a give-back names, the places of its runs among them.
pub fn given_back_places(given: &proto::reported::GivenBack) -> Vec<(String, u64)> {
    let mut places: Vec<(String, u64)> = given
        .segments
        .iter()
        .map(|place| (place.on.clone(), place.at))
        .collect();
    for span in &given.runs {
        if let Ok(named) = places_of_span(span) {
            places.extend(named);
        }
    }
    places
}

impl State {
    /// Each of `places` held as `held` says, the places side by side held
    /// as one run.
    pub(crate) fn hold_spans<'a>(
        &mut self,
        places: impl IntoIterator<Item = (&'a str, u64)>,
        held: &Held,
    ) {
        for span in spans(places) {
            self.hold_run(&span.on, span.at, span.places, held);
        }
    }
}

#[cfg(test)]
mod tests;
