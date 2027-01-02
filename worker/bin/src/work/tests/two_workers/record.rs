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
    /// The stretches of the log the journal may have missed, and why.
    Arc<Mutex<Vec<Gap>>>,
    /// Held by the follow that reads now: a newer one waits for it.
    Arc<tokio::sync::Mutex<()>>,
    /// Moved on at each follow: the one before reads what it was told
    /// already, and ends.
    Arc<tokio::sync::watch::Sender<u64>>,
    /// Set at a follow after another, until its first change is taken.
    Arc<std::sync::atomic::AtomicBool>,
);

/// Log indices the journal may have missed, from and through, and why: a
/// change agreed there is in the record and not in the journal.
pub(super) type Gap = (u64, u64, &'static str);

/// Why the journal may have missed what came before its next change.
const STARTED_AGAIN: &str = "the control node started again, and skipped more than its new leader's blank entry before the journal heard it";
const FELL_BEHIND: &str =
    "the journal fell behind the control node's changes, which let the oldest go";

/// How long a follow of a control node started again waits for the follow
/// before to read what it was told: past it, it reads on its own.
const HANDED_OVER: Duration = Duration::from_secs(5);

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
    /// from now on, after what its run before applied. The follow before
    /// reads what it was told and ends first. A node started again is
    /// followed before it is served (`start_control`), so what it applies
    /// unseen before that is its own (a new leader's blank entry, the log it
    /// had applied already), never a worker's change: it is no gap. A follow
    /// that lags is one, said with the indices it spans.
    pub(super) fn follow(&self, control: &Nodes, pool: &Path, stop: &CancellationToken) {
        let (pool, nodes) = (pool.to_owned(), control.repository().clone());
        let mut agreed = control
            .repository()
            .subscribe()
            .expect("the control node keeps the agreed state");
        if !self.0.lock().unwrap().is_empty() {
            self.5.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.4.send_modify(|follows| *follows += 1);
        let mut newer = self.4.subscribe();
        newer.mark_unchanged();
        let (kept, stop) = (self.clone(), stop.clone());
        tokio::spawn(async move {
            let _reading = tokio::time::timeout(HANDED_OVER, Arc::clone(&kept.3).lock_owned())
                .await
                .ok();
            let mut behind = None;
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    _ = newer.changed() => {
                        // A newer follow waits: what this one was told
                        // already is read, and it ends.
                        loop {
                            match agreed.try_recv() {
                                Ok(applied) => kept.take(&pool, &nodes, &applied, &mut behind),
                                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                                    behind = Some(FELL_BEHIND);
                                }
                                Err(_) => return,
                            }
                        }
                    }
                    next = agreed.recv() => match next {
                        Ok(applied) => kept.take(&pool, &nodes, &applied, &mut behind),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            behind = Some(FELL_BEHIND);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    },
                }
            }
        });
    }

    /// Keeps `applied`, unless it is kept already (a control node started
    /// again may apply again what it applied before it stopped); a gap
    /// `behind` left before it is said with the indices it spans.
    fn take(
        &self,
        pool: &Path,
        nodes: &virtax_cluster::Repository,
        applied: &virtax_cluster::Agreed,
        behind: &mut Option<&'static str>,
    ) {
        let last = self.0.lock().unwrap().last().map(|(at, _, _)| *at);
        if last.is_some_and(|last| last >= applied.at.0) {
            return;
        }
        self.after_a_restart(applied.at.0);
        if let Some(why) = behind.take()
            && let Some(last) = last
            && applied.at.0 > last + 1
        {
            self.2
                .lock()
                .unwrap()
                .push((last + 1, applied.at.0 - 1, why));
        }
        let shown = format!("{:?}", applied.change.change);
        let places = places_named(&applied.change, &shown);
        self.0.lock().unwrap().push((applied.at.0, shown, places));
        if let Some((layer, by, given)) = given_back(&applied.change) {
            let found = freed_while_written(pool, &nodes.agreed().1, &layer, &given);
            for (at, what) in found {
                self.1.lock().unwrap().push((
                    format!(
                        "#{}: {by} gave back p0 at {at} of {layer}: {what}",
                        applied.at.0
                    ),
                    at,
                    Some(layer.clone()),
                ));
            }
        }
    }

    /// At the first change taken after the control node started again, at
    /// index `first`: the new leader's blank entry takes the first index of
    /// its term and is told to no one, so one index skipped is that and no
    /// gap. Any more may be an entry the old node agreed and did not tell
    /// before it stopped, which the new one applied as it started, before it
    /// was followed: a gap, from after the last change kept to before
    /// `first`.
    fn after_a_restart(&self, first: u64) {
        if !self.5.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let Some(last) = self.0.lock().unwrap().last().map(|(at, _, _)| *at) else {
            return;
        };
        eprintln!(
            "the journal follows the control node started again from #{first}, after #{last}"
        );
        if first > last + 2 {
            self.2
                .lock()
                .unwrap()
                .push((last + 1, first - 1, STARTED_AGAIN));
        }
    }

    /// The stretches of the log the journal may have missed.
    pub(super) fn gaps(&self) -> Vec<Gap> {
        self.2.lock().unwrap().clone()
    }

    /// Of place `at`: the log index of the last grant of it to `to` the
    /// journal saw, and of the last give-back of it by layer `layer` before
    /// that grant; and the journal's gaps between the two, where the place
    /// may have been taken and given again unseen.
    fn given_and_granted(
        &self,
        at: u64,
        layer: &str,
        to: &str,
    ) -> (Option<u64>, Option<u64>, Vec<Gap>) {
        let granted = {
            let applied = self.0.lock().unwrap();
            let naming = |what: &str, of: &str, before: u64| {
                applied
                    .iter()
                    .rev()
                    .find(|(index, shown, places)| {
                        *index < before
                            && places.contains(&at)
                            && shown.contains(what)
                            && shown.contains(of)
                    })
                    .map(|(index, _, _)| *index)
            };
            let granted = naming("Granted", to, u64::MAX);
            (
                granted.and_then(|granted| naming("GivenBack", layer, granted)),
                granted,
            )
        };
        let (given, granted) = granted;
        let between = match (given, granted) {
            (Some(given), Some(granted)) => self
                .gaps()
                .into_iter()
                .filter(|(from, through, _)| *from < granted && *through > given)
                .collect(),
            _ => self.gaps(),
        };
        (given, granted, between)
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
        let (wrong, stale) = self.wrongs(&[]);
        // A panic in the bench's runtimes is said first: whatever failed
        // after it may only follow from it (a poisoned lock, a wait).
        let panicked = self
            .panics
            .first()
            .map(|panic| format!("the first panic in the bench: {panic}\n"))
            .unwrap_or_default();
        let mut said = format!(
            "{panicked}{what}\nthe record and the pool now disagree on {} things:\n",
            wrong.len()
        );
        said.push_str(&self.shown_wrongs(&wrong));
        for found in &stale {
            said.push_str(&format!("- {}\n", self.shown_stale(found, None)));
        }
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
    /// naming each volume moved between workers, and reads back each of
    /// `disks`: panics with what a reader needs on the first thing wrong.
    ///
    /// A place held for a layer whose header is another layer's fails the
    /// test as a loss once a read-back fails, and otherwise unless it is
    /// explained as a grant not written yet over what an older segment left
    /// (see [`Stale::explained`]): the journal saw that older layer let it go,
    /// with no gap before the grant, and its holder wrote its header before
    /// its log passed its next segment. Each such grant is counted and said.
    pub(super) async fn check(&self, step: &str, moved_away: &[&str], disks: &[(&str, &Writing)]) {
        // The pool is written while it is read, after the record: a place
        // granted and written between the two reads looks free with the
        // header of its new segment. What is wrong stays wrong: only what
        // three reads apart all find is said.
        let (mut wrong, stale) = self.wrongs(moved_away);
        for _ in 0..2 {
            if wrong.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let (again, _) = self.wrongs(moved_away);
            wrong.retain(|(_, at, layer)| {
                again
                    .iter()
                    .any(|(_, at_again, layer_again)| at == at_again && layer == layer_again)
            });
        }
        if !wrong.is_empty() {
            let said = format!(
                "after {step}, the record and the pool disagree ({} things):\n{}",
                wrong.len(),
                self.shown_wrongs(&wrong)
            );
            panic!("{said}");
        }
        let written = self.until_written_over(&stale).await;
        let seen: Vec<Seen> = stale
            .iter()
            .map(|found| {
                let (given, granted, between) =
                    self.journal
                        .given_and_granted(found.at, &found.header.layer, &found.held_for);
                Seen {
                    given,
                    granted,
                    between,
                }
            })
            .collect();
        let mut lost = Vec::new();
        for (disk, writing) in disks {
            if let Err(why) = writing.read_back().await {
                lost.push(format!("the read-back of {disk} fails: {why}"));
            }
        }
        let shown: Vec<String> = stale
            .iter()
            .zip(&written)
            .map(|(found, written)| self.shown_stale(found, Some(*written)))
            .collect();
        if !lost.is_empty() {
            panic!(
                "after {step}, a loss: {}\nthe places held for a layer whose header is another layer's:\n{}",
                lost.join("; "),
                shown.join("\n")
            );
        }
        let unexplained: Vec<&String> = stale
            .iter()
            .zip(&written)
            .zip(&shown)
            .zip(&seen)
            .filter(|(((found, written), _), seen)| !found.explained(**written, seen))
            .map(|(found, _)| found)
            .map(|(_, shown)| shown)
            .collect();
        if !unexplained.is_empty() {
            panic!(
                "after {step}, the read-backs pass, but places held for a layer carry another layer's header unexplained:\n{}",
                unexplained
                    .iter()
                    .map(|shown| shown.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        for ((_, written), shown) in stale.iter().zip(&written).zip(&shown) {
            let seen = STALE_SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let (took, how) = match written {
                Written::Within(took) => (took, "until its holder's header was written"),
                Written::LetGo(took) => (took, "until the record let it go unwritten"),
                Written::Passed(_) | Written::Not => continue,
            };
            eprintln!(
                "after {step}: a granted place not yet written carried an older layer's header for {} ms, {how} ({seen} this run): {shown}",
                took.as_millis()
            );
            tracing::info!(
                step,
                seen,
                took_ms = took.as_millis(),
                how,
                "a granted place not yet written carried an older layer's header"
            );
        }
    }

    /// The newest log segment of live layer `layer` its open worker holds,
    /// by the record and the pool's headers now.
    fn newest_log(&self, layer: &str) -> Option<u32> {
        let agreed = self.agreed();
        let pool = std::fs::File::open(&self.pool).ok()?;
        let listed: BTreeMap<u64, virtax_cluster::proto::Segment> = agreed
            .segments()
            .iter()
            .filter(|segment| segment.on == "p0")
            .map(|segment| (segment.at, segment.clone()))
            .collect();
        let headers: BTreeMap<u64, SegmentHeader> = listed
            .keys()
            .filter_map(|at| header(&pool, *at).map(|found| (*at, found)))
            .collect();
        newest_of(&other_of(&agreed, &listed, &headers, layer))
    }

    /// Watches each of `stale` until its header is its holder's, the record
    /// no longer holds it for its holder, its holder's log passes its next
    /// segment, or [`STALE_BACKSTOP`] passes.
    async fn until_written_over(&self, stale: &[Stale]) -> Vec<Written> {
        let since = std::time::Instant::now();
        let mut written: Vec<Option<Written>> = vec![None; stale.len()];
        while written.iter().any(Option::is_none) {
            let agreed = self.agreed();
            let pool = std::fs::File::open(&self.pool).expect("the pool file");
            for (found, written) in stale.iter().zip(written.iter_mut()) {
                if written.is_some() {
                    continue;
                }
                let held = agreed
                    .segments()
                    .at("p0", found.at)
                    .is_some_and(|(_, segment)| {
                        matches!(&segment.r#use, Some(Use::Held(held))
                        if disk_name(held.layer.as_ref()) == Some(found.held_for.as_str()))
                    });
                if !held {
                    *written = Some(Written::LetGo(since.elapsed()));
                } else if header(&pool, found.at).is_some_and(|now| now.layer == found.held_for) {
                    *written = Some(Written::Within(since.elapsed()));
                } else if let (Some(then), Some(now)) =
                    (found.holder_newest, self.newest_log(&found.held_for))
                    && now > then + 1
                {
                    *written = Some(Written::Passed(since.elapsed()));
                }
            }
            if since.elapsed() >= STALE_BACKSTOP {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        written
            .into_iter()
            .map(|written| written.unwrap_or(Written::Not))
            .collect()
    }

    /// What `found` is, with all the judge knows of it.
    fn shown_stale(&self, found: &Stale, written: Option<Written>) -> String {
        let other = &found.header.layer;
        let (given, granted, between) =
            self.journal
                .given_and_granted(found.at, other, &found.held_for);
        let gaps = self.journal.gaps();
        let of = match &found.other {
            Other::Live {
                volume,
                open,
                newest,
            } => format!(
                "{other} is the live layer of {volume}, open on {open:?}, whose newest log segment held there is {newest:?}: segment {} is {}",
                found.header.ordinal,
                match newest {
                    Some(newest) if found.header.ordinal < *newest => "below it",
                    Some(_) => "NOT below it",
                    None => "of a layer whose newest is not known",
                }
            ),
            Other::Frozen { volume } => format!("{other} is frozen in {volume}'s chain"),
            Other::Gone => format!("{other} is named by no chain"),
        };
        let journal = match (given, granted) {
            (Some(given), Some(granted)) if between.is_empty() => format!(
                "the journal saw its give-back by {other} at #{given} and its grant to {} at #{granted}, with no gap between",
                found.held_for
            ),
            (Some(given), Some(granted)) => format!(
                "the journal saw its give-back by {other} at #{given} and its grant to {} at #{granted}, but these gaps of it lie between: {between:?}",
                found.held_for
            ),
            (None, granted) => format!(
                "the journal did not see a give-back of it by {other} (grant to {} at {granted:?}); its gaps: {gaps:?}",
                found.held_for
            ),
            (Some(given), None) => format!(
                "the journal saw its give-back by {other} at #{given}, and no grant of it to {}; its gaps: {gaps:?}",
                found.held_for
            ),
        };
        let held = match written {
            Some(Written::Within(took)) => format!(
                "its header became {}'s after {} ms",
                found.held_for,
                took.as_millis()
            ),
            Some(Written::LetGo(took)) => format!(
                "the record let it go after {} ms, its header not written",
                took.as_millis()
            ),
            Some(Written::Passed(took)) => format!(
                "its holder's log passed its next segment after {} ms, the place still not {}'s",
                took.as_millis(),
                found.held_for
            ),
            Some(Written::Not) => format!(
                "its header was still not {}'s after the backstop of {STALE_BACKSTOP:?}",
                found.held_for
            ),
            None => String::from("not watched"),
        };
        format!(
            "p0 at {} is held by {} for {}, and its header says {}; {of}; {journal}; {held}; the record's changes naming it:\n{}",
            found.at,
            found.by,
            found.held_for,
            shown(Some(&found.header)),
            self.journal.naming(found.at, None).join("\n")
        )
    }

    /// Everything the record and the pool disagree on: what, the place, and
    /// the layer; and apart, each place held for a layer whose header is
    /// another layer's, which [`Self::check`] judges with the read-backs.
    fn wrongs(&self, moved_away: &[&str]) -> (Vec<Wrong>, Vec<Stale>) {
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
        let mut stale = Vec::new();
        // Every place held or sealed for a disk layer holds that layer's
        // header, or none yet: a grant whose header is not written. One held
        // with another layer's header may be a grant not written yet over
        // what that layer left there, or a place taken from it while it was
        // still needed: said apart, with what tells the two apart.
        for (at, segment) in &listed {
            let (layer, sealed) = match &segment.r#use {
                Some(Use::Held(held)) => (disk_name(held.layer.as_ref()), false),
                Some(Use::Sealed(sealed)) => (disk_name(sealed.layer.as_ref()), true),
                Some(Use::Free(_)) | None => continue,
            };
            let Some(layer) = layer else { continue };
            match headers.get(at) {
                Some(found) if found.layer == layer => {}
                Some(found) if !sealed => {
                    let by = match &segment.r#use {
                        Some(Use::Held(held)) => held.by.clone(),
                        _ => String::new(),
                    };
                    stale.push(Stale {
                        at: *at,
                        held_for: layer.to_owned(),
                        by,
                        header: found.clone(),
                        other: other_of(&agreed, &listed, &headers, &found.layer),
                        holder_newest: newest_of(&other_of(&agreed, &listed, &headers, layer)),
                    });
                }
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
        (wrong, stale)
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

/// How long a place held for a layer with another layer's header is watched
/// at most, whatever its holder's log does: only a backstop. The watch ends
/// when the place's holder's header is written, the record lets it go, or
/// the holder's log passes its next segment (an unsure grant is given at the
/// layer's next ask, when its log reaches its next segment: past that, the
/// layer wrote on without it). So a slow disk is waited for as long as it
/// takes to write a segment, up to this.
const STALE_BACKSTOP: Duration = Duration::from_secs(120);

/// How many granted places not yet written over another layer's header the
/// judge has seen in this run.
static STALE_SEEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A place the record holds for `held_for` whose header is another layer's.
pub(super) struct Stale {
    at: u64,
    held_for: String,
    by: String,
    header: SegmentHeader,
    other: Other,
    /// The newest log segment its holder's open worker held when it was
    /// found: the watch ends once the holder's log has passed the next.
    holder_newest: Option<u32>,
}

/// What the journal saw of a stale place: the give-back of it by the layer
/// its header names, the grant of it to its holder after, and the gaps
/// between them.
pub(super) struct Seen {
    given: Option<u64>,
    granted: Option<u64>,
    between: Vec<Gap>,
}

impl Stale {
    /// Whether it is a grant not written yet over what an older segment
    /// left: written over (or let go unwritten) before its holder's log
    /// passed its next segment; over a segment below its layer's newest held
    /// one, or of a layer no chain names; and, unless that layer is gone,
    /// let go by that layer in a give-back the journal saw, and judged,
    /// before the grant to its holder, with no gap of the journal between.
    fn explained(&self, written: Written, seen: &Seen) -> bool {
        let older = match &self.other {
            Other::Live { newest, .. } => newest.is_some_and(|newest| self.header.ordinal < newest),
            Other::Gone => true,
            Other::Frozen { .. } => false,
        };
        let let_go_seen = matches!(self.other, Other::Gone)
            || matches!((seen.given, seen.granted), (Some(given), Some(granted)) if given < granted)
                && seen.between.is_empty();
        older && let_go_seen && matches!(written, Written::Within(_) | Written::LetGo(_))
    }
}

/// The newest log segment held by its open worker of a live layer.
fn newest_of(layer: &Other) -> Option<u32> {
    match layer {
        Other::Live { newest, .. } => *newest,
        Other::Frozen { .. } | Other::Gone => None,
    }
}

/// What the layer a stale header names is in the record at the time.
enum Other {
    /// The live layer of `volume`, open on `open`, the newest of whose log
    /// segments held there by its open worker is `newest`.
    Live {
        volume: String,
        open: Option<String>,
        newest: Option<u32>,
    },
    /// A frozen layer of `volume`'s chain: its places are sealed.
    Frozen { volume: String },
    /// A layer no chain names.
    Gone,
}

/// What became of a place held with another layer's header, watched.
#[derive(Clone, Copy)]
enum Written {
    /// Its holder's header was written after this long.
    Within(Duration),
    /// The record let it go after this long, its header not written.
    LetGo(Duration),
    /// Its holder's log passed its next segment after this long, the place
    /// still not written: the layer wrote on without it.
    Passed(Duration),
    /// None of them before the backstop, [`STALE_BACKSTOP`].
    Not,
}

/// What `layer` is in `agreed`: live, with its newest log segment held by
/// its open worker; frozen; or named by no chain.
fn other_of(
    agreed: &virtax_cluster::state::State,
    listed: &BTreeMap<u64, virtax_cluster::proto::Segment>,
    headers: &BTreeMap<u64, SegmentHeader>,
    layer: &str,
) -> Other {
    for volume in agreed.table::<virtax_cluster::state::Volumes>().in_order() {
        let Some(found) = volume.chain.iter().find(|known| known.layer == layer) else {
            continue;
        };
        if found.is() != Is::Live {
            return Other::Frozen {
                volume: volume.name.clone(),
            };
        }
        let newest = listed
            .iter()
            .filter(|(_, segment)| {
                matches!(&segment.r#use, Some(Use::Held(held))
                    if disk_name(held.layer.as_ref()) == Some(layer)
                        && volume.open.as_deref() == Some(held.by.as_str()))
            })
            .filter_map(|(at, _)| {
                headers
                    .get(at)
                    .filter(|header| header.kind == SegmentKind::Log && header.layer == layer)
                    .map(|header| header.ordinal)
            })
            .max();
        return Other::Live {
            volume: volume.name.clone(),
            open: volume.open.clone(),
            newest,
        };
    }
    Other::Gone
}

/// At a restart the journal takes one index skipped for the new leader's
/// blank entry, and records any more as a gap naming both its ends.
#[test]
fn a_restart_that_skips_more_than_the_blank_entry_is_a_gap() {
    let journal = Journal::default();
    journal
        .0
        .lock()
        .unwrap()
        .push((10, String::from("kept"), BTreeSet::new()));
    journal.5.store(true, std::sync::atomic::Ordering::Relaxed);
    journal.after_a_restart(12);
    assert_eq!(
        journal.gaps(),
        Vec::new(),
        "one index skipped: the blank entry"
    );
    journal.5.store(true, std::sync::atomic::Ordering::Relaxed);
    journal.after_a_restart(13);
    assert_eq!(
        journal.gaps(),
        vec![(11, 12, STARTED_AGAIN)],
        "two skipped: a gap from after the last kept to before the first heard"
    );
    journal.5.store(true, std::sync::atomic::Ordering::Relaxed);
    journal.after_a_restart(11);
    assert_eq!(journal.gaps().len(), 1, "none skipped: no more gaps");
}
