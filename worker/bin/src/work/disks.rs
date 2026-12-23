//! The disks of a moving machine, which need no rounds: while the rounds run,
//! the worker it leaves tells the worker it moves to how far each disk's live
//! layer is in the pool, and that worker follows it there; at the switch the
//! disks are let go as they are, still live, the other worker reads the
//! little written since and opens each one from exactly where it was left.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use tokio_util::sync::CancellationToken;

use super::{Cluster, Processes, Shared, lock};
use crate::link::Order;
use crate::names::*;
use crate::proto as wire;
use crate::state::{Machine, Released};

/// The most a disk may have that the pool lacks, or that the worker a
/// machine moves to has not read yet, for the move to go to the switch: at
/// the switch that much is pushed and read while the machine is held still.
pub const DISK_TAIL: u64 = 4 << 20;

/// `bytes` as a person reads a size: in MiB, to one place.
fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / f64::from(1u32 << 20))
}

/// How far behind what it has read a test's worker whose held file is the
/// key says it reads a disk, while the rounds run: a receiver always more
/// than [`DISK_TAIL`] behind, whatever a writer on a loaded host manages.
#[cfg(test)]
pub(crate) static ANSWERS_PUSHED_BEHIND: std::sync::LazyLock<
    Mutex<BTreeMap<std::path::PathBuf, u64>>,
> = std::sync::LazyLock::new(Mutex::default);

/// How often the worker a machine leaves looks for how far its disks are in
/// the pool while the rounds run.
const TELLING_EVERY: Duration = Duration::from_millis(50);
/// How often, at most, the storage server is told how far the worker a disk
/// moves to has read its log, so that it keeps the log from there: an
/// earlier position only keeps more, and what is kept lapses ten seconds
/// after it was last told.
const KEEPING_EVERY: Duration = Duration::from_secs(1);

/// How soon the other worker is first asked again when it answered that it
/// has read a disk short of where it was told the disk is, and the longest
/// it waits between two such asks: its follow is on its way, and a guest that
/// writes nothing to the disk would else leave the answer standing.
const ASKING_AGAIN: Duration = Duration::from_millis(50);
const ASKING_AGAIN_MOST: Duration = Duration::from_millis(800);

/// The longest one telling of how far a disk is may take.
const TELLING: Duration = Duration::from_secs(5);

/// The longest the storage server may take to follow a disk on, to take a
/// released disk back, to give one up or to open one from where it was left.
const DISKS: Duration = Duration::from_secs(10);

/// The longest this worker waits for its view of the cluster to reach where
/// the worker telling it of a disk had come.
const VIEW: Duration = Duration::from_secs(2);

/// A disk of a machine moving to this worker, as the worker it leaves let it
/// go at the switch: what this worker opens it from when told to run it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub live: LayerName,
    pub end: u64,
    pub sequence: u64,
    pub newest: Option<(u32, u64)>,
}

/// A disk followed here for a machine moving here, and where the worker it
/// comes from let it go, once it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coming {
    pub machine: MachineId,
    pub left: Option<Left>,
}

/// How far one disk of a machine moving away stands, as this worker last
/// told the other worker and heard back.
#[derive(Debug, Clone, Default)]
struct Told {
    /// How far the disk's live layer is in the pool, and the end of its log
    /// here then.
    through: u64,
    end: u64,
    /// What the other worker answered last: where it has read the layer's
    /// log up to, and whether every frozen layer is open there.
    followed: Option<(u64, bool)>,
    failed: Option<String>,
}

/// The other worker answered that it has read a disk only short of where it
/// was told the disk is in the pool: its follow was still on its way there.
/// It is asked again on a timer of its own, which waits longer each time
/// the answer is still short, and never on the guest writing the disk.
#[derive(Debug, Clone, Copy)]
struct Behind {
    /// Where the disk was told to be in the pool when the answer fell short.
    through: u64,
    /// When to ask again, and how long to wait after that if still short.
    at: tokio::time::Instant,
    wait: Duration,
}

impl Behind {
    fn first(through: u64) -> Self {
        Self {
            through,
            at: tokio::time::Instant::now() + ASKING_AGAIN,
            wait: ASKING_AGAIN * 2,
        }
    }

    fn again(self, through: u64) -> Self {
        match through > self.through {
            true => Self::first(through),
            false => Self {
                through,
                at: tokio::time::Instant::now() + self.wait,
                wait: (self.wait * 2).min(ASKING_AGAIN_MOST),
            },
        }
    }

    fn due(&self, through: u64) -> bool {
        through > self.through || tokio::time::Instant::now() >= self.at
    }
}

/// The telling of a moving machine's disks to the worker it moves to, while
/// the rounds run. Dropping it stops the telling.
pub struct DisksTold {
    told: Arc<Mutex<BTreeMap<VolumeName, Told>>>,
    stop: CancellationToken,
    /// Its worker follows its disks until it is dropped: nothing given back
    /// here is deleted before that worker has learned of it.
    deleting: Arc<Mutex<super::deleting::Deleting>>,
    telling: u64,
}

impl Drop for DisksTold {
    fn drop(&mut self) {
        self.stop.cancel();
        lock(&self.deleting).end_telling(self.telling);
    }
}

impl DisksTold {
    /// Whether every disk is ready for the switch: what the pool lacks of it
    /// and what the other worker has not read yet are each at most
    /// [`DISK_TAIL`], and every frozen layer of it is open there; why not
    /// when it is not. How far a disk is in the pool, and the end of its log,
    /// are as `now` says they are at this moment where it says, not as they
    /// were when the other worker was last told: a follow that took long is
    /// answered with a position the disk has long gone past.
    pub fn ready(&self, now: &dyn Fn(&VolumeName) -> Option<(u64, u64)>) -> Result<(), String> {
        let told = lock(&self.told);
        for (volume, disk) in told.iter() {
            if let Some(why) = &disk.failed {
                return Err(format!("disk {volume} is not followed there: {why}"));
            }
            let (through, end) = now(volume).map_or((disk.through, disk.end), |(through, end)| {
                (through.max(disk.through), end.max(disk.end))
            });
            let unpushed = end.saturating_sub(through);
            if unpushed > DISK_TAIL {
                return Err(format!(
                    "disk {volume} has {} not yet in the pool",
                    mib(unpushed)
                ));
            }
            let Some((followed, ready)) = disk.followed else {
                return Err(format!("disk {volume} is not followed there yet"));
            };
            if !ready {
                return Err(format!(
                    "a frozen layer of disk {volume} is not open there yet"
                ));
            }
            let behind = through.saturating_sub(followed);
            if behind > DISK_TAIL {
                return Err(format!(
                    "disk {volume} is read there {} behind the pool",
                    mib(behind)
                ));
            }
        }
        Ok(())
    }
}

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// Begins telling `to` how far each disk of `wanted` is in the pool, as
    /// it gets there, until the returned telling is dropped: `to` follows
    /// each disk from the first telling on.
    pub(super) fn tell_disks(
        self: &Arc<Self>,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
    ) -> DisksTold {
        let told: Arc<Mutex<BTreeMap<VolumeName, Told>>> = Arc::new(Mutex::new(
            wanted
                .disks
                .iter()
                .map(|disk| (disk.volume.clone(), Told::default()))
                .collect(),
        ));
        let stop = CancellationToken::new();
        let deleting = Arc::clone(&self.deleting);
        let told_as = lock(&deleting).begin_telling(lock(&told).keys().cloned());
        let shared = Arc::clone(self);
        let (id, to, telling, stopped) = (id.clone(), to.clone(), Arc::clone(&told), stop.clone());
        tokio::spawn(async move {
            let Some(peer) = shared.parts.cluster.peer(&to) else {
                return;
            };
            let mut sent: BTreeMap<VolumeName, u64> = BTreeMap::new();
            let mut behind: BTreeMap<VolumeName, Behind> = BTreeMap::new();
            let mut kept: BTreeMap<VolumeName, tokio::time::Instant> = BTreeMap::new();
            loop {
                let volumes: Vec<VolumeName> = lock(&telling).keys().cloned().collect();
                for volume in volumes {
                    let state = shared.parts.cluster.state();
                    let Some(live) = state
                        .volumes
                        .get(&volume)
                        .and_then(|found| found.live.clone())
                    else {
                        continue;
                    };
                    let (through, end) = shared
                        .parts
                        .link
                        .heard
                        .read(|heard| heard.pushed.get(&live).copied())
                        .unwrap_or((0, 0));
                    let told_already = sent.get(&volume).is_some_and(|before| *before >= through);
                    if told_already
                        && behind
                            .get(&volume)
                            .is_none_or(|behind| !behind.due(through))
                    {
                        continue;
                    }
                    // The round first, then what it is told: a give-back
                    // seen agreed after this is not among the places told.
                    let round = lock(&shared.deleting).round();
                    let held = shared.places_held(&shared.parts.cluster.state(), &live);
                    let asked = tokio::time::timeout(
                        TELLING,
                        peer.clone().pushed(wire::PushedRequest {
                            machine: id.0.clone(),
                            volume: volume.0.clone(),
                            through,
                            at: shared.parts.cluster.position(),
                            left: None,
                            held,
                        }),
                    )
                    .await
                    .map_err(|_| format!("it did not answer within {} s", TELLING.as_secs()))
                    .and_then(|answer| answer.map_err(|status| status.message().to_owned()));
                    let followed = {
                        let mut told = lock(&telling);
                        let Some(disk) = told.get_mut(&volume) else {
                            continue;
                        };
                        disk.through = through;
                        disk.end = end.max(through);
                        match asked {
                            Ok(answer) => {
                                let answer = answer.into_inner();
                                if let Some(learned) = answer.learned {
                                    lock(&shared.deleting)
                                        .learned(told_as, &volume, round, learned);
                                }
                                disk.followed = Some((answer.followed, answer.ready));
                                disk.failed = None;
                                Some(answer.followed)
                            }
                            Err(why) => {
                                tracing::info!(%id, %to, %volume, through, "the other worker does not follow the disk yet: {why}");
                                disk.failed = Some(why);
                                None
                            }
                        }
                    };
                    let Some(followed) = followed else {
                        continue;
                    };
                    match followed >= through {
                        true => {
                            behind.remove(&volume);
                        }
                        false => {
                            let next = behind
                                .get(&volume)
                                .map_or_else(|| Behind::first(through), |was| was.again(through));
                            behind.insert(volume.clone(), next);
                        }
                    }
                    let keeps_logs = shared.parts.link.heard.read(|heard| heard.keeps_logs);
                    if keeps_logs
                        && kept
                            .get(&volume)
                            .is_none_or(|told| told.elapsed() >= KEEPING_EVERY)
                    {
                        kept.insert(volume.clone(), tokio::time::Instant::now());
                        shared.parts.link.order(Order::KeepLog {
                            volume: volume.clone(),
                            live: live.clone(),
                            from: followed,
                        });
                    }
                    sent.insert(volume, through);
                }
                tokio::select! {
                    () = stopped.cancelled() => return,
                    () = tokio::time::sleep(TELLING_EVERY) => {}
                }
            }
        });
        DisksTold {
            told,
            stop,
            deleting,
            telling: told_as,
        }
    }

    /// The places of the pool the live layer `live` of a volume this worker
    /// writes holds: those its view has this worker holding, and those it
    /// granted itself that the cluster has not agreed yet.
    fn places_held(&self, state: &crate::state::State, live: &LayerName) -> Vec<wire::HeldPlace> {
        let node = self.parts.cluster.node();
        let mut places: Vec<(String, u64)> = state
            .layers
            .get(live)
            .map(|layer| {
                layer
                    .segments
                    .iter()
                    .filter(|placed| placed.by == *node)
                    .map(|placed| (placed.on.0.clone(), placed.at))
                    .collect()
            })
            .unwrap_or_default();
        for placed in self
            .parts
            .cluster
            .granted_to(&crate::state::AnyLayer::Disk(live.clone()))
        {
            places.push((placed.on.0.clone(), placed.at));
        }
        places.sort();
        places.dedup();
        places
            .into_iter()
            .map(|(pool, at)| wire::HeldPlace { pool, at })
            .collect()
    }

    /// Tells `to` where each released disk of `id` was let go, and waits
    /// until `to` has read each one exactly up to there: it opens them from
    /// there when told to run the machine.
    pub(super) async fn hand_disks(
        &self,
        id: &MachineId,
        to: &NodeName,
        released: &[Released],
    ) -> anyhow::Result<()> {
        let Some(peer) = self.parts.cluster.peer(to) else {
            return Ok(());
        };
        let at = self.parts.cluster.position();
        let mut handing = tokio::task::JoinSet::new();
        for released in released.iter().cloned() {
            let mut peer = peer.clone();
            let (id, to) = (id.clone(), to.clone());
            handing.spawn(async move {
                let answer = peer
                    .pushed(wire::PushedRequest {
                        machine: id.0.clone(),
                        volume: released.volume.0.clone(),
                        through: released.end,
                        at,
                        left: Some(wire::DiskLeft {
                            live: released.live.0.clone(),
                            sequence: released.sequence,
                            newest_slot: released.newest.map(|(slot, _)| slot),
                            newest_at: released.newest.map(|(_, at)| at),
                            held: released
                                .held
                                .iter()
                                .map(|(pool, at)| wire::HeldPlace {
                                    pool: pool.0.clone(),
                                    at: *at,
                                })
                                .collect(),
                        }),
                        held: Vec::new(),
                    })
                    .await
                    .map_err(|status| {
                        anyhow!(
                            "{to} did not read disk {} up to where it was let go: {}",
                            released.volume,
                            status.message()
                        )
                    })?
                    .into_inner();
                if answer.followed < released.end || answer.sequence != released.sequence {
                    bail!(
                        "{to} read disk {} up to {} (batch {}), and it was let go at {} (batch {})",
                        released.volume,
                        answer.followed,
                        answer.sequence,
                        released.end,
                        released.sequence
                    );
                }
                anyhow::Ok(())
            });
        }
        while let Some(handed) = handing.join_next().await {
            handed.context("handing a disk over stopped")??;
        }
        Ok(())
    }

    /// Takes the released disks back, as the switch did not happen: each
    /// goes on here from where it was let go.
    pub(super) async fn resume_disks(&self, volumes: &[VolumeName]) -> anyhow::Result<()> {
        for volume in volumes {
            self.parts.link.order(Order::Resume(volume.clone()));
        }
        self.until_heard(
            DISKS,
            "its disks to be taken back",
            |order| matches!(order, Order::Resume(volume) if volumes.contains(volume)),
            |heard| volumes.iter().all(|volume| heard.resumed.contains(volume)),
        )
        .await
    }

    /// Lets the disks of machine `id` that were taken over here, and are held
    /// until it runs here, take its writes: called once its guest runs here.
    /// Until then what it writes waits in the storage server. One that cannot
    /// be resumed now is resumed at a later pass, while the machine runs here.
    pub(super) async fn resume_held(&self, id: &MachineId) {
        let volumes: Vec<VolumeName> = self
            .parts
            .cluster
            .state()
            .machines
            .get(id)
            .map(|machine| {
                machine
                    .disks
                    .iter()
                    .map(|disk| disk.volume.clone())
                    .collect()
            })
            .unwrap_or_default();
        let held: Vec<VolumeName> = self.parts.link.heard.read(|heard| {
            volumes
                .into_iter()
                .filter(|volume| heard.held.contains(volume))
                .collect()
        });
        if held.is_empty() {
            return;
        }
        let since = std::time::Instant::now();
        match self.resume_disks(&held).await {
            Ok(()) => {
                tracing::info!(%id, disks = held.len(), resumed_us = since.elapsed().as_micros(), "the disks taken over for the machine take its writes: it runs here");
            }
            Err(error) => {
                tracing::error!(%id, disks = held.len(), "the disks taken over for the machine do not take its writes yet; they wait, and are resumed at the next pass: {error:#}");
            }
        }
    }

    /// Gives up the released disks once the cluster agreed they are another
    /// worker's.
    pub(super) async fn give_up_disks(&self, volumes: &[VolumeName]) -> anyhow::Result<()> {
        for volume in volumes {
            self.parts.link.order(Order::GiveUp(volume.clone()));
        }
        self.until_heard(
            DISKS,
            "its disks to be given up",
            |order| matches!(order, Order::GiveUp(volume) if volumes.contains(volume)),
            |heard| volumes.iter().all(|volume| heard.dropped.contains(volume)),
        )
        .await
    }

    /// Begins following `volumes` for machine `id`, open on the worker it
    /// moves from, as far as the pool has them, without waiting.
    pub(super) fn follow_disks(&self, id: &MachineId, volumes: &[VolumeName]) {
        let mut coming = lock(&self.coming_disks);
        for volume in volumes {
            coming.insert(
                volume.clone(),
                Coming {
                    machine: id.clone(),
                    left: None,
                },
            );
            self.parts.link.order(Order::Follow {
                volume: volume.clone(),
                through: None,
                held: Vec::new(),
            });
        }
    }

    /// Stops following `volumes`, as the machine does not come.
    pub(super) fn unfollow_disks(&self, volumes: &[VolumeName]) {
        let mut coming = lock(&self.coming_disks);
        for volume in volumes {
            coming.remove(volume);
            self.parts.link.order(Order::Unfollow(volume.clone()));
        }
    }

    /// Stops following every disk of machine `id`, as it does not come:
    /// those this worker's view gives it, and those followed for it, which
    /// the view no longer names once the cluster has removed the machine or
    /// the disk.
    pub(super) fn unfollow_coming(&self, id: &MachineId) {
        let mut coming = lock(&self.coming_disks);
        let mut volumes: BTreeSet<VolumeName> = coming
            .iter()
            .filter(|(_, disk)| disk.machine == *id)
            .map(|(volume, _)| volume.clone())
            .collect();
        if let Some(machine) = self.parts.cluster.state().machines.get(id) {
            volumes.extend(machine.disks.iter().map(|disk| disk.volume.clone()));
        }
        for volume in volumes {
            coming.remove(&volume);
            self.parts.link.order(Order::Unfollow(volume));
        }
    }

    /// Stops following every volume the storage server follows that no
    /// machine coming here has: one whose machine stopped coming while an
    /// order to follow it was on its way, or whose disk the cluster removed.
    /// Nothing else ends such a follow, and a volume followed keeps its
    /// layers in use here for good.
    pub(super) fn unfollow_not_coming(&self) {
        let coming = lock(&self.coming_disks);
        let stray: Vec<VolumeName> = self.parts.link.heard.read(|heard| {
            heard
                .followed
                .keys()
                .filter(|volume| !coming.contains_key(*volume))
                .cloned()
                .collect()
        });
        for volume in stray {
            tracing::info!(%volume, "a volume followed here for no machine coming here is no longer followed");
            self.parts.link.order(Order::Unfollow(volume));
        }
    }

    /// How far a disk of a machine moving here is in the pool, as the worker
    /// it moves from tells: this worker follows it up to there, and answers
    /// how far it has read. Once the disk was let go, it answers only when it
    /// has read exactly up to where.
    pub(super) async fn disk_pushed(
        &self,
        request: wire::PushedRequest,
    ) -> anyhow::Result<wire::PushedAnswer> {
        let volume = VolumeName::from(request.volume.as_str());
        let since = tokio::time::Instant::now();
        while self.parts.cluster.position() < request.at {
            if since.elapsed() > VIEW {
                bail!(
                    "this worker's view of the cluster did not reach position {} within {} s",
                    request.at,
                    VIEW.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let view_waited = since.elapsed();
        let machine = MachineId::from(request.machine.as_str());
        let mut tries = 0;
        let mut learned;
        let followed = loop {
            tries += 1;
            {
                let coming = lock(&self.coming_disks);
                if coming
                    .get(&volume)
                    .is_none_or(|disk| disk.machine != machine)
                {
                    bail!(
                        "disk {volume} is not followed here: machine {machine} is not coming here"
                    );
                }
                learned = self.parts.cluster.position();
                self.parts.link.order(Order::Follow {
                    volume: volume.clone(),
                    through: (request.through > 0).then_some(request.through),
                    held: request
                        .left
                        .as_ref()
                        .map_or(&request.held, |left| &left.held)
                        .iter()
                        .map(|place| (PoolVolumeName::from(place.pool.as_str()), place.at))
                        .collect(),
                });
            }
            self.until_heard(
                DISKS,
                "the disk to be followed",
                |order| matches!(order, Order::Follow { volume: ordered, .. } if *ordered == volume),
                |heard| heard.followed.contains_key(&volume),
            )
            .await
            .with_context(|| format!("disk {volume} is not followed here"))?;
            let followed = self
                .parts
                .link
                .heard
                .read(|heard| heard.followed.get(&volume).copied())
                .ok_or_else(|| anyhow!("disk {volume} is not followed here"))?;
            let Some(left) = &request.left else {
                break followed;
            };
            if followed.at >= request.through && followed.sequence == left.sequence {
                break followed;
            }
            tracing::info!(
                %volume,
                tries,
                at = followed.at,
                sequence = followed.sequence,
                through = request.through,
                let_go_sequence = left.sequence,
                waited_ms = since.elapsed().as_millis(),
                "a disk let go for a switch is read here short of where it was let go"
            );
            if tries < 2 {
                continue;
            }
            bail!(
                "disk {volume} is read here up to {} (batch {}), and it was let go at {} (batch {})",
                followed.at,
                followed.sequence,
                request.through,
                left.sequence
            );
        };
        if request.left.is_some() {
            tracing::info!(
                %volume,
                tries,
                view_waited_ms = view_waited.as_millis(),
                followed_ms = since.elapsed().as_millis(),
                "a disk let go for a switch is read here up to where it was let go"
            );
        }
        if let Some(left) = &request.left {
            let mut coming = lock(&self.coming_disks);
            let Some(disk) = coming
                .get_mut(&volume)
                .filter(|disk| disk.machine == machine)
            else {
                bail!(
                    "disk {volume} is no longer followed here: machine {machine} is not coming here"
                );
            };
            disk.left = Some(Left {
                live: LayerName::from(left.live.as_str()),
                end: request.through,
                sequence: left.sequence,
                newest: left.newest_slot.zip(left.newest_at),
            });
        }
        // A test's receiver that reads a disk a set amount behind what it
        // has, as one does that is answered later than the disk is written.
        #[cfg(test)]
        let followed = crate::state::Followed {
            at: match request.left.is_none() {
                true => followed.at.saturating_sub(
                    lock(&ANSWERS_PUSHED_BEHIND)
                        .get(&self.parts.paths.held)
                        .copied()
                        .unwrap_or(0),
                ),
                false => followed.at,
            },
            ..followed
        };
        Ok(wire::PushedAnswer {
            volume: volume.0,
            followed: followed.at,
            ready: followed.ready,
            sequence: followed.sequence,
            learned: Some(learned),
        })
    }

    /// Whether worker `to` said it takes chunks of several runs.
    pub(super) fn takes_runs(&self, to: &NodeName) -> bool {
        self.takes(to).runs
    }

    /// Keeps the clients machine `id`'s rounds reach the other worker with,
    /// for its last to go over the same connections.
    pub(super) fn keep_move_peer(&self, id: &MachineId, peers: Vec<crate::peers::Client>) {
        lock(&self.move_peers).insert(id.clone(), peers);
        #[cfg(test)]
        lock(&super::tests::MOVE_PEERS_KEPT).insert(id.0.clone());
    }

    /// Lets go of that client, and its connection, once the move is over.
    pub(super) fn drop_move_peer(&self, id: &MachineId) {
        lock(&self.move_peers).remove(id);
        #[cfg(test)]
        lock(&super::tests::MOVE_PEERS_KEPT).remove(&id.0);
    }

    /// What worker `to` said it takes of a move.
    pub(super) fn takes(&self, to: &NodeName) -> super::straight::Takes {
        lock(&self.takes).get(to).copied().unwrap_or_default()
    }

    /// Every client machine `id`'s move reaches `to` with: those its rounds
    /// opened, else new ones as this worker's configuration says.
    pub(super) fn move_clients_of(
        &self,
        id: &MachineId,
        to: &NodeName,
    ) -> Vec<crate::peers::Client> {
        if let Some(peers) = lock(&self.move_peers)
            .get(id)
            .filter(|peers| !peers.is_empty())
        {
            return peers.clone();
        }
        match self.parts.cluster.peer(to) {
            Some(peer) => self.move_clients(peer, to),
            None => Vec::new(),
        }
    }

    /// The clients a move's calls go over: `first` alone, its calls sharing
    /// one connection, or with this worker's configuration saying "each",
    /// as many as a round has calls, each on a connection of its own.
    pub(super) fn move_clients(
        &self,
        first: crate::peers::Client,
        to: &NodeName,
    ) -> Vec<crate::peers::Client> {
        let mut clients = vec![first];
        if self.move_connections == virtax_cluster::configuration::MoveConnections::Each {
            while clients.len() < super::straight::STREAMS {
                match self.parts.cluster.peer(to) {
                    Some(peer) => clients.push(peer),
                    None => break,
                }
            }
        }
        clients
    }

    /// Whether the worker a machine moved from said where it let each of
    /// `volumes` go, so that each is taken over from there.
    pub(super) fn disks_left_here(&self, volumes: &[VolumeName]) -> bool {
        let coming = lock(&self.coming_disks);
        !volumes.is_empty()
            && volumes
                .iter()
                .all(|volume| coming.get(volume).is_some_and(|disk| disk.left.is_some()))
    }

    /// Opens each disk of a machine whose move here is agreed from where the
    /// worker it moved from let it go, its live layer still live.
    /// Each disk stops being followed for a coming machine as its TakeOver is
    /// ordered, holding the lock, so that the pass that ends stray follows
    /// never orders its Unfollow ahead of the TakeOver.
    pub(super) async fn take_over_disks(&self, volumes: &[VolumeName]) -> anyhow::Result<()> {
        {
            let mut coming = lock(&self.coming_disks);
            if let Some(volume) = volumes
                .iter()
                .find(|volume| coming.get(*volume).is_none_or(|disk| disk.left.is_none()))
            {
                bail!("the worker it moved from did not say where it let disk {volume} go");
            }
            for volume in volumes {
                let Some(left) = coming.remove(volume).and_then(|disk| disk.left) else {
                    continue;
                };
                self.parts.link.order(Order::TakeOver {
                    volume: volume.clone(),
                    live: left.live,
                    end: left.end,
                    sequence: left.sequence,
                    newest: left.newest,
                });
            }
        }
        self.until_heard(
            DISKS,
            "its disks to be opened from where they were let go",
            |order| matches!(order, Order::TakeOver { volume, .. } if volumes.contains(volume)),
            |heard| volumes.iter().all(|volume| heard.warm.contains(volume)),
        )
        .await
    }
}

#[cfg(test)]
mod ready_tests {
    use super::*;

    fn told(through: u64, followed: u64) -> DisksTold {
        DisksTold {
            told: Arc::new(Mutex::new(
                [(
                    VolumeName::from("v"),
                    Told {
                        through,
                        end: through,
                        followed: Some((followed, true)),
                        failed: None,
                    },
                )]
                .into(),
            )),
            stop: CancellationToken::new(),
            deleting: Arc::default(),
            telling: 0,
        }
    }

    /// A disk read there up to where it was when last told is not ready
    /// when the pool has gone on more than the tail since: the follow that
    /// answered took long, and the switch would read the rest held still.
    #[test]
    fn a_disk_is_ready_only_when_read_there_close_to_where_it_is_in_the_pool_now() {
        let disks = told(1_690_099_712, 1_690_099_712);
        assert_eq!(disks.ready(&|_| None), Ok(()), "as told, nothing behind");
        let gone_on = disks.ready(&|_| Some((1_792_364_544, 1_792_364_544)));
        assert!(
            gone_on.is_err_and(|why| why.contains("behind the pool")),
            "100 MB on since the answer"
        );
        assert_eq!(
            disks.ready(&|_| Some((1_690_099_712 + DISK_TAIL, 1_690_099_712 + DISK_TAIL))),
            Ok(()),
            "within the tail of where it is now"
        );
        assert_eq!(
            disks.ready(&|_| Some((1, 1))),
            Ok(()),
            "a position older than the one told counts for nothing"
        );
    }
}

#[cfg(test)]
mod said {
    #[test]
    fn a_size_behind_is_said_in_mib_to_one_place() {
        assert_eq!(super::mib(31_309_824), "29.9 MiB");
        assert_eq!(super::mib(4 << 20), "4.0 MiB");
    }
}
