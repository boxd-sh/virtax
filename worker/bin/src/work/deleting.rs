//! The segments this worker gives back in a pool volume that lets go of
//! their bytes when ordered (a bucket, whose objects are paid for until
//! deleted) are deleted once no worker reads them any more: once the cluster
//! has agreed the give-back, and every worker following a disk of a machine
//! moving away from here has learned of it. A worker that follows reads the
//! places its view gives the layer, and those this worker told it; deleted
//! before it learns, a place it still reads would read as nothing. A segment
//! held again before it is deleted is someone's again, and never deleted.
//!
//! Every segment told given back, waiting, or ordered deleted and not yet
//! told deleted by the storage server, is held as in use: the room keeper
//! gives back no piece of the pool it lies in (`room::tend`), so no other
//! worker is handed it, and writes it, while a delete of it may still land.
//! An order never told ended is let go of after [`ORDERED_MOST`], said.
//! What this cannot see (a request cut by its deadline that lands later, a
//! worker that leaves) is made harmless by the store: each piece is deleted
//! only on the tag it had when the delete was ordered, so a delete that lands
//! after another worker wrote there is refused. A worker being drained
//! orders no delete and lets what waits go (its bytes stay, said once), so
//! every delete alive when it leaves took its tags before the drain began.
//!
//! A layer the cluster gives back when nothing has it any more (an image's
//! layer, a removed disk's layers, a removed point's memory and state) is
//! told by no storage server: the worker whose share of the pool its places
//! lie in sees them go from used to free in the agreed state, and deletes
//! them as it deletes the segments its storage server gives back, waiting
//! the same way. Those freed before this program started are not seen.
//!
//! Where a given-back segment's bytes are let go of never, and stay in the
//! bucket until the segment is written again (nothing lists the bucket to
//! find them): what waits here is lost when this program starts again; a
//! give-back the cluster has not agreed within [`AGREEING`] is no longer
//! looked for, said at info with its segments and bytes; and a delete the
//! store does not take within the volume's patience is said by the storage
//! server and not asked again.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{Cluster, Processes, Shared, lock};
use crate::link::Order;
use crate::names::*;
use crate::state::{AnyLayer, Places, ShareInUse};

/// The file this program keeps what it ordered deleted in, beside what the
/// worker holds: a run of this program that starts again holds those
/// places, granting none, until each is told deleted, as the storage
/// server may still be deleting them.
pub(super) fn path(held: &std::path::Path) -> std::path::PathBuf {
    held.with_file_name("deleting.json")
}

/// The places the file at `path` keeps as ordered deleted; none when there
/// is no file, or one that cannot be read, which is said.
pub(super) fn kept(path: &std::path::Path) -> Vec<(PoolVolumeName, u64)> {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Vec<(String, u64)>>(&bytes) {
            Ok(kept) => kept
                .into_iter()
                .map(|(on, at)| (PoolVolumeName::from(on.as_str()), at))
                .collect(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "the places ordered deleted were kept unreadable: none are held for a delete still running");
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

/// How long a segment told given back waits for the cluster to agree the
/// give-back before it is no longer looked for: kept as it is.
const AGREEING: Duration = Duration::from_secs(600);

/// How often, at most, what waits is looked at against the cluster's state.
const LOOKING_EVERY: Duration = Duration::from_secs(1);

/// How long segments ordered deleted are held, at most, when the storage
/// server never tells their deletes ended (it stopped before it could): far
/// past the patience it gives a delete, and its requests' deadline.
pub(super) const ORDERED_MOST: Duration = Duration::from_secs(600);

/// The segments given back waiting to be deleted, and how far each worker
/// following a disk from here has learned.
#[derive(Debug, Default)]
pub(super) struct Deleting {
    tellings: u64,
    rounds: u64,
    /// Each disk told to a worker that follows it, by its telling: what that
    /// worker last said it had learned, and in which round it was asked.
    followers: BTreeMap<(u64, VolumeName), Option<Learned>>,
    /// Told given back by the storage server, and since when: waiting for
    /// the cluster to agree.
    told: Vec<(PoolVolumeName, u64, Instant)>,
    /// Agreed given back: waiting for the workers following to learn.
    waiting: Vec<Waiting>,
    /// When what waits was last looked at.
    looked: Option<Instant>,
    /// Told given back and no longer looked for, never deleted: to be said.
    let_go: Vec<(PoolVolumeName, u64)>,
    /// Ordered deleted, and since when: held until the storage server tells
    /// their deletes ended.
    ordered: Vec<(PoolVolumeName, u64, Instant)>,
    /// The places of this worker's share the agreed state had in use, and
    /// at which position: one of them found free later was freed by the
    /// cluster. None until the first look after this program starts.
    share: Option<(u64, ShareInUse)>,
    /// The layer each place the cluster freed was freed of, until it is
    /// ordered deleted: named in the order.
    freed_of: BTreeMap<(PoolVolumeName, u64), AnyLayer>,
}

/// How far a worker following a disk has learned: the round it was asked
/// in, and the position in the cluster's log its view had reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Learned {
    round: u64,
    at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    on: PoolVolumeName,
    at: u64,
    /// A position in the cluster's log the give-back is agreed at or before.
    agreed_by: u64,
    /// The last round asked before the give-back was seen agreed: a worker
    /// asked in it may have been told the segment as the layer's.
    round: u64,
}

impl Deleting {
    /// Begins a telling of `volumes` to a worker that follows them: until it
    /// ends, nothing is deleted before that worker has learned of it.
    pub(super) fn begin_telling(&mut self, volumes: impl IntoIterator<Item = VolumeName>) -> u64 {
        self.tellings += 1;
        let telling = self.tellings;
        for volume in volumes {
            self.followers.insert((telling, volume), None);
        }
        telling
    }

    /// The telling is over: its worker follows none of its disks from here.
    pub(super) fn end_telling(&mut self, telling: u64) {
        self.followers.retain(|(of, _), _| *of != telling);
    }

    /// The round a worker following is about to be asked in, before what it
    /// is told is looked up.
    pub(super) fn round(&mut self) -> u64 {
        self.rounds += 1;
        self.rounds
    }

    /// The worker following `volume` for `telling`, asked in `round`, said
    /// its view had reached `at`.
    pub(super) fn learned(&mut self, telling: u64, volume: &VolumeName, round: u64, at: u64) {
        if let Some(learned) = self.followers.get_mut(&(telling, volume.clone()))
            && learned.is_none_or(|was| was.round < round)
        {
            *learned = Some(Learned { round, at });
        }
    }

    /// Whether every worker following has learned of `waiting`'s give-back:
    /// asked after it was agreed, its view had reached it.
    fn read_by_none(&self, waiting: &Waiting) -> bool {
        self.followers.values().all(|learned| {
            learned.is_some_and(|learned| {
                learned.round > waiting.round && learned.at >= waiting.agreed_by
            })
        })
    }

    /// Takes `told` as given back (once each, however often told), then:
    /// those whose give-back `released` says the cluster has agreed, and
    /// nothing here holds again, wait for the workers following; of those,
    /// the ones no one reads any more and `free` says are still free are
    /// answered, to be deleted. One held again is let go of, never deleted.
    fn look(
        &mut self,
        told: Vec<(PoolVolumeName, u64)>,
        now: Instant,
        released: &dyn Fn(&PoolVolumeName, u64) -> bool,
        position: u64,
        free: &dyn Fn(&PoolVolumeName, u64) -> bool,
        publish: &dyn Fn(Places),
    ) -> Vec<Waiting> {
        self.looked = Some(now);
        for (on, at) in told {
            let known = self
                .told
                .iter()
                .any(|(was, place, _)| *was == on && *place == at)
                || self
                    .waiting
                    .iter()
                    .any(|waiting| waiting.on == on && waiting.at == at)
                || self
                    .ordered
                    .iter()
                    .any(|(was, place, _)| *was == on && *place == at);
            if !known {
                self.told.push((on, at, now));
            }
        }
        // Held from here, before any is looked at as free: a grant made
        // between the look and the order cannot take a place about to be
        // ordered deleted.
        publish(self.held());
        let round = self.rounds;
        for (on, at, since) in std::mem::take(&mut self.told) {
            match (released(&on, at), now.duration_since(since) < AGREEING) {
                (true, _) => self.waiting.push(Waiting {
                    on,
                    at,
                    agreed_by: position,
                    round,
                }),
                (false, true) => self.told.push((on, at, since)),
                (false, false) => self.let_go.push((on, at)),
            }
        }
        let mut ready = Vec::new();
        for waiting in std::mem::take(&mut self.waiting) {
            if !free(&waiting.on, waiting.at) {
                continue;
            }
            match self.read_by_none(&waiting) {
                true => ready.push(waiting),
                false => self.waiting.push(waiting),
            }
        }
        // What is ready is held too, until it is ordered (then held as
        // ordered).
        let mut held = self.held();
        for waiting in &ready {
            held.insert(waiting.on.clone(), waiting.at);
        }
        publish(held);
        ready
    }

    /// The position the share in use was last seen at.
    fn share_seen_at(&self) -> Option<u64> {
        self.share.as_ref().map(|(position, _)| *position)
    }

    /// Takes `used`, the places of this worker's share the agreed state has
    /// in use at `position` and the layer each is of, and answers those it
    /// had in use before and no longer has: freed by the cluster, each kept
    /// with the layer it was freed of. None at the first look, nor at a
    /// position below the last one looked at.
    fn freed(&mut self, position: u64, used: ShareInUse) -> Vec<(PoolVolumeName, u64)> {
        if self
            .share
            .as_ref()
            .is_some_and(|(seen, _)| position < *seen)
        {
            return Vec::new();
        }
        let freed: Vec<((PoolVolumeName, u64), AnyLayer)> =
            self.share.as_ref().map_or_else(Vec::new, |(_, was)| {
                was.iter()
                    .filter(|(place, _)| !used.contains_key(*place))
                    .map(|(place, layer)| (place.clone(), layer.clone()))
                    .collect()
            });
        // One in use again before it was ordered deleted is someone's again:
        // the layer it was freed of is no longer named for it.
        self.freed_of.retain(|place, _| !used.contains_key(place));
        self.share = Some((position, used));
        let places = freed.iter().map(|(place, _)| place.clone()).collect();
        self.freed_of.extend(freed);
        places
    }

    /// `ready`, each with the layer the cluster freed it of, if it did:
    /// what an order to delete names.
    fn naming(
        &mut self,
        ready: Vec<(PoolVolumeName, u64)>,
    ) -> Vec<(PoolVolumeName, u64, Option<AnyLayer>)> {
        ready
            .into_iter()
            .map(|(on, at)| {
                let freed = self.freed_of.remove(&(on.clone(), at));
                (on, at, freed)
            })
            .collect()
    }

    fn idle(&self) -> bool {
        self.told.is_empty() && self.waiting.is_empty() && self.ordered.is_empty()
    }

    /// The worker is draining: what was `told` given back, and everything
    /// told or waiting, is let go of, never deleted, and answered once each;
    /// only what was ordered already stays held until told deleted. So every
    /// delete alive when the worker leaves took its pieces' tags before the
    /// drain began.
    fn drained(&mut self, told: Vec<(PoolVolumeName, u64)>) -> Vec<(PoolVolumeName, u64)> {
        let mut let_go: Vec<(PoolVolumeName, u64)> = std::mem::take(&mut self.told)
            .into_iter()
            .map(|(on, at, _)| (on, at))
            .chain(
                std::mem::take(&mut self.waiting)
                    .into_iter()
                    .map(|waiting| (waiting.on, waiting.at)),
            )
            .collect();
        for (on, at) in told {
            if !let_go.iter().any(|(was, place)| *was == on && *place == at) {
                let_go.push((on, at));
            }
        }
        let_go
    }

    /// What an earlier run of this program ordered deleted and kept:
    /// held as ordered from now.
    pub(super) fn resuming(kept: &[(PoolVolumeName, u64)]) -> Self {
        let mut deleting = Self::default();
        deleting.resumed(kept, Instant::now());
        deleting
    }

    /// What is ordered deleted and not told deleted: what the file keeps.
    fn ordered_places(&self) -> Vec<(String, u64)> {
        self.ordered
            .iter()
            .map(|(on, at, _)| (on.0.clone(), *at))
            .collect()
    }

    /// `segments` the storage server says it is still deleting: held as
    /// ordered from `now`, each that is not held already, until told
    /// deleted (or let go of after [`ORDERED_MOST`]).
    /// One held already is held anew from `now`: a delete the storage
    /// server says it still carries out is not let go of after
    /// [`ORDERED_MOST`] counted from its order, however long it runs.
    fn resumed(&mut self, segments: &[(PoolVolumeName, u64)], now: Instant) {
        for (on, at) in segments {
            match self
                .ordered
                .iter_mut()
                .find(|(was, place, _)| was == on && place == at)
            {
                Some((_, _, since)) => *since = now,
                None => self.ordered.push((on.clone(), *at, now)),
            }
        }
    }

    /// `segments` are ordered deleted at `now`: held until told deleted.
    fn ordered_at(&mut self, segments: &[(PoolVolumeName, u64)], now: Instant) {
        self.ordered
            .extend(segments.iter().map(|(on, at)| (on.clone(), *at, now)));
    }

    /// The storage server told the deletes of `segments` ended; and what was
    /// ordered longer than [`ORDERED_MOST`] ago is let go of all the same:
    /// answered, which is said.
    fn deleted(
        &mut self,
        segments: &[(PoolVolumeName, u64)],
        now: Instant,
    ) -> Vec<(PoolVolumeName, u64)> {
        self.ordered.retain(|(on, at, _)| {
            !segments
                .iter()
                .any(|(told, place)| told == on && place == at)
        });
        let mut untold = Vec::new();
        self.ordered.retain(|(on, at, since)| {
            let keep = now.duration_since(*since) < ORDERED_MOST;
            if !keep {
                untold.push((on.clone(), *at));
            }
            keep
        });
        untold
    }

    /// Every segment held as in use: told given back, waiting for the
    /// workers following, or ordered deleted and not told deleted.
    pub(super) fn held(&self) -> Places {
        let mut held = Places::default();
        let all = self
            .told
            .iter()
            .map(|(on, at, _)| (on, at))
            .chain(
                self.waiting
                    .iter()
                    .map(|waiting| (&waiting.on, &waiting.at)),
            )
            .chain(self.ordered.iter().map(|(on, at, _)| (on, at)));
        for (on, at) in all {
            held.insert(on.clone(), *at);
        }
        held
    }

    /// Whether what waits is to be looked at now.
    fn due(&self, now: Instant) -> bool {
        !self.idle()
            && self
                .looked
                .is_none_or(|looked| now.duration_since(looked) >= LOOKING_EVERY)
    }
}

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// The places of this worker's share the cluster freed since this was
    /// last asked, in pool volumes that let go of their bytes: looked for
    /// only when the agreed state moved.
    fn freed_by_the_cluster(&self) -> Vec<(PoolVolumeName, u64)> {
        let cluster = &self.parts.cluster;
        let position = cluster.position();
        if lock(&self.deleting).share_seen_at() == Some(position) {
            return Vec::new();
        }
        let used = cluster.agreed().used_in_share(&self.node());
        let freed = lock(&self.deleting).freed(position, used);
        if freed.is_empty() {
            return freed;
        }
        let deletes = self
            .parts
            .link
            .heard
            .read(|heard| heard.deletes_given_back.clone());
        let freed: Vec<(PoolVolumeName, u64)> = freed
            .into_iter()
            .filter(|(on, _)| deletes.contains(on))
            .collect();
        if !freed.is_empty() {
            tracing::info!(
                segments = ?freed,
                "places of this worker's share the cluster freed wait to be deleted, as segments given back do"
            );
        }
        freed
    }

    /// Publishes `held` as the places held for deletes, with what the
    /// storage server said it is still deleting and this worker's deletes
    /// have not taken yet: a tell heard between their take and this publish
    /// is not wiped.
    ///
    /// Locks: the held set, then the link's list of what is still being
    /// deleted, as the link takes them when it hears one: a tell either lands
    /// before this (and is peeked) or waits and lands after.
    fn publish_held(&self, mut held: Places) {
        let mut published = lock(&self.held_by_deletes);
        for (on, at) in self.parts.link.heard.deleting_untaken() {
            held.insert(on, at);
        }
        *published = held;
    }

    /// Keeps what is ordered deleted and not told deleted, synced, for a run
    /// of this program that starts again to hold.
    fn keep_deleting(&self, deleting: &Deleting) {
        let path = path(&self.parts.paths.held);
        match serde_json::to_vec(&deleting.ordered_places()) {
            Ok(bytes) => {
                if let Err(error) = super::durable::replace(
                    &*self.steps,
                    &path,
                    &bytes,
                    super::durable::Keeping::Synced,
                ) {
                    tracing::warn!(path = %path.display(), %error, "what is ordered deleted is not kept: a run of this program that starts again may grant a place still being deleted");
                }
            }
            Err(error) => tracing::error!("cannot keep what is ordered deleted: {error:#}"),
        }
    }

    /// Orders deleted the segments given back that no worker reads any more,
    /// in the pool volumes that let go of their bytes; see [`Deleting`].
    pub(super) fn delete_given_back(&self) {
        // What the storage server says it is still deleting (first, on every
        // conversation): held as ordered until each is told deleted.
        let resumed = self.parts.link.heard.take_deleting();
        if !resumed.is_empty() {
            let mut deleting = lock(&self.deleting);
            deleting.resumed(&resumed, Instant::now());
            self.publish_held(deleting.held());
            self.keep_deleting(&deleting);
        }
        let mut told = self.parts.link.heard.take_given_back();
        told.extend(self.freed_by_the_cluster());
        let ended = self.parts.link.heard.take_deleted();
        let now = Instant::now();
        let untold = {
            let mut deleting = lock(&self.deleting);
            let untold = deleting.deleted(&ended, now);
            if !ended.is_empty() || !untold.is_empty() {
                self.keep_deleting(&deleting);
            }
            untold
        };
        if !untold.is_empty() {
            tracing::warn!(segments = ?untold, "segments ordered deleted that the storage server never told deleted are no longer held as in use");
        }
        if told.is_empty()
            && ended.is_empty()
            && untold.is_empty()
            && !lock(&self.deleting).due(now)
        {
            return;
        }
        let cluster = &self.parts.cluster;
        if cluster.draining() {
            let let_go = {
                let mut deleting = lock(&self.deleting);
                let let_go = deleting.drained(told);
                self.publish_held(deleting.held());
                let_go
            };
            if !let_go.is_empty() {
                tracing::info!(
                    segments = ?let_go,
                    bytes = let_go.len() as u64 * cluster.state().segment,
                    "this worker is draining: segments it gave back are not deleted, and their bytes stay in the pool until written again"
                );
            }
            return;
        }
        // The agreed state first, then its position: each give-back it
        // shows was agreed at or before that position.
        let agreed = cluster.agreed();
        let position = cluster.position();
        let agreed_used = agreed.places_used();
        let state = cluster.state();
        let used = state.places_used();
        let granted = cluster.granted();
        let node = self.node();
        let pieces = state.pieces_of(&node);
        let deletes = self
            .parts
            .link
            .heard
            .read(|heard| heard.deletes_given_back.clone());
        // Free in the agreed state, in this worker's view with its own
        // reports, and among its grants on their way: no place told to a
        // worker following from then on holds it.
        let released = |on: &PoolVolumeName, at: u64| {
            !agreed_used.holds(on, at) && !used.holds(on, at) && !granted.holds(on, at)
        };
        let mut deleting = lock(&self.deleting);
        let publish = |held: Places| self.publish_held(held);
        let ready = deleting.look(
            told,
            now,
            &released,
            position,
            &|on, at| {
                released(on, at)
                    && pieces.iter().any(|stretch| {
                        stretch.on == *on && stretch.from <= at && at + state.segment <= stretch.to
                    })
            },
            &publish,
        );
        // A storage server that no longer says it deletes (a link of a build
        // before, or not told yet): they wait for one that does.
        let (ready, later): (Vec<_>, Vec<_>) = ready
            .into_iter()
            .partition(|waiting| deletes.contains(&waiting.on));
        deleting.waiting.extend(later);
        let let_go = std::mem::take(&mut deleting.let_go);
        drop(deleting);
        if !let_go.is_empty() {
            tracing::info!(
                segments = ?let_go,
                bytes = let_go.len() as u64 * state.segment,
                "segments given back whose give-back the cluster never agreed are not deleted: their bytes stay in the pool until written again"
            );
        }
        let ready: Vec<(PoolVolumeName, u64)> = ready
            .into_iter()
            .map(|waiting| (waiting.on, waiting.at))
            .collect();
        let ready = {
            let mut deleting = lock(&self.deleting);
            deleting.ordered_at(&ready, now);
            self.publish_held(deleting.held());
            // Kept before the order is sent: a run that starts again while
            // its deletes go on holds them.
            if !ready.is_empty() {
                self.keep_deleting(&deleting);
            }
            deleting.naming(ready)
        };
        if !ready.is_empty() {
            tracing::info!(
                segments = ready.len(),
                "segments given back that no worker reads any more are ordered deleted from their pools"
            );
            self.parts.link.order(Order::Delete(ready));
        }
    }
}

#[cfg(test)]
#[path = "deleting_tests.rs"]
mod tests;
