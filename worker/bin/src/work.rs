use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use virtax_machine::proto as machine;
use virtax_vmm as vmm;

use crate::cluster::Cluster;
use crate::config::Paths;
use crate::link::{Heard, Link, LocalLayer, Order, SeenFile};
use crate::maker::{ClusterHooks, Maker, Readability};
use crate::memory::{Memory, Outcome, Received};
use crate::names::*;
use crate::state::{
    Before, Boot, Change, Disk, Image, Kept, Machine, Phase, Point, Region, Saved, Source, State,
    Step, Taken,
};
use crate::vmm::{Orders, Processes};
use crate::waiting;

const TICK: Duration = Duration::from_secs(5);
const ASKING: Duration = Duration::from_secs(2);
const FREEZING: Duration = Duration::from_secs(30);
const SAVING: Duration = Duration::from_secs(600);
const BRINGING: Duration = Duration::from_secs(600);
const LETTING_GO: Duration = Duration::from_secs(10);
const WARMING: Duration = Duration::from_secs(120);
const DROPPING: Duration = Duration::from_secs(60);
/// How long a moved machine's run waits for it to run here.
const RUNNING_HERE: Duration = Duration::from_secs(10);
/// How long a worker a machine's pages come to waits for the layers the
/// pool has of its memory to be brought before it makes its regions.
/// How long a moved machine's carry-on is kept for its run's answer to tell.
const ARRIVALS: Duration = Duration::from_secs(60);
/// How long a carry-on waits for the vmm kept for a moved machine to be
/// built ahead, before it takes and starts the machine instead.
const PREPARING: Duration = Duration::from_secs(10);
const RECEIVING: Duration = Duration::from_secs(60);
/// How long a worker a machine is handed over to waits for its view to have
/// the machine's point kept, to bring its state ahead of the agreed move.
const FETCHING_AHEAD: Duration = Duration::from_secs(10);
const FETCHING: Duration = Duration::from_secs(120);
const KNOWING: Duration = Duration::from_secs(30);
/// How long work waits for this worker's view of the cluster to show what
/// another worker, or this one a moment ago, put in the pool: a point's state
/// kept, a layer of memory whole. Below that it is a wait, said in the
/// machine's reason, not a failure.
const HANDED: Duration = Duration::from_secs(60);
#[cfg(not(test))]
const STATE_AGAIN: Duration = Duration::from_secs(30);
#[cfg(test)]
const STATE_AGAIN: Duration = Duration::from_secs(3);
const LOCAL_EVERY: Duration = Duration::from_secs(60);
const STILL_AFTER: Duration = Duration::from_secs(10);
/// The longest a stop waits for the work that holds a machine still, whatever
/// span a move asked for: below the 60 s a worker's installed unit gives its
/// program to stop.
const STOP_WAITS_AT_MOST: Duration = Duration::from_secs(40);
/// How long a move asks again a worker it moves to that cannot be reached,
/// as one that is starting up, before the move is called off.
const REACHING: Duration = Duration::from_secs(5);
/// The longest the worker a machine moves to may take to say it expects it,
/// the layers it brings from the pool for it included.
#[cfg(not(test))]
const EXPECTING: Duration = Duration::from_secs(120);
#[cfg(test)]
const EXPECTING: Duration = Duration::from_secs(5);
/// The longest the worker a machine moved to may take to answer that it runs
/// it; past it, it runs it once its view shows the move.
const TELLING_RUN: Duration = Duration::from_secs(10);
const MOVING_ON: Duration = Duration::from_secs(120);
const ASK_WAITED: Duration = Duration::from_millis(250);
const LEFT_BEHIND: Duration = Duration::from_secs(3600);
/// How long a machine whose work failed waits before it is tried again,
/// after its first, second and later failures in a row. A machine with no
/// vmm here, which failed to start or wake, is left as it is after
/// [`TRIES`] failures, until what is wanted of it changes.
#[cfg(not(test))]
const AGAIN_AFTER: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
#[cfg(test)]
const AGAIN_AFTER: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
];
const TRIES: u32 = 4;
/// How long the storage server may say nothing at all while work waits on
/// its orders, before they are taken as lost and ordered again; a save of
/// memory says nothing until its layer is whole, so it is given longer.
/// After [`SILENCES`] of them in a row the work fails.
#[cfg(not(test))]
const SILENCE: Duration = Duration::from_secs(60);
#[cfg(not(test))]
const SILENCE_SAVING: Duration = Duration::from_secs(300);
#[cfg(test)]
const SILENCE: Duration = Duration::from_millis(300);
#[cfg(test)]
const SILENCE_SAVING: Duration = Duration::from_millis(300);
const SILENCES: u32 = 3;

/// How many layers a region of a machine's memory may have before it is
/// made shorter, when the worker's configuration does not say.
const LONGEST: usize = 8;

/// How long a machine whose layers could not be merged is left before the
/// merge is tried again.
const MERGE_AGAIN: Duration = Duration::from_secs(60);

/// The layers under a region of `id` that a merge takes: from the lowest
/// that only this machine has and that is whole in the pool, up while the
/// next one is so too; nothing when no two such lie one on the other.
fn mergeable(state: &State, id: &MachineId, under: &[MemoryLayerName]) -> Vec<MemoryLayerName> {
    let elsewhere: BTreeSet<&MemoryLayerName> = state
        .points
        .values()
        .filter_map(|point| point.taken.as_ref())
        .flat_map(|taken| taken.memory.iter().flat_map(|region| &region.layers))
        .chain(
            state
                .machines
                .iter()
                .filter(|(other, _)| *other != id)
                .flat_map(|(_, machine)| machine.regions.iter().flat_map(|region| &region.layers)),
        )
        .collect();
    let alone = |layer: &MemoryLayerName| {
        !elsewhere.contains(layer) && state.memory.get(layer).is_some_and(|found| found.whole)
    };
    under
        .split(|layer| !alone(layer))
        .find(|run| run.len() >= 2)
        .map(<[MemoryLayerName]>::to_vec)
        .unwrap_or_default()
}

/// How long a wait goes on before the machine's waiting reason says how far
/// it has got.
#[cfg(not(test))]
const SAYING_AFTER: Duration = Duration::from_secs(5);
#[cfg(test)]
const SAYING_AFTER: Duration = Duration::from_millis(200);

/// What `work` comes to. Once it has taken longer than [`SAYING_AFTER`], the
/// machine's waiting reason is what `say` gives, refreshed every second, and
/// it is cleared once the work is done.
async fn saying<T>(id: &MachineId, work: impl Future<Output = T>, say: impl Fn() -> String) -> T {
    tokio::pin!(work);
    let mut said = false;
    let mut next = tokio::time::Instant::now() + SAYING_AFTER;
    loop {
        tokio::select! {
            done = &mut work => {
                if said {
                    waiting::over(id, waiting::Source::Worker);
                }
                return done;
            }
            () = tokio::time::sleep_until(next) => {
                waiting::says(id, waiting::Source::Worker, say());
                said = true;
                next += Duration::from_secs(1);
            }
        }
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / f64::from(1u32 << 30))
}

/// How far a save of `layers` into the pool has got, and of how much: as
/// far as the storage server says each save has come, all of a layer once it
/// is whole, and nothing yet of one it has said nothing of.
fn saved(
    state: &State,
    memory: &dyn Memory,
    saving: &BTreeMap<MemoryLayerName, crate::link::Saving>,
    layers: &[MemoryLayerName],
) -> (u64, u64) {
    layers.iter().fold((0, 0), |(done, all), layer| {
        let held = memory.held(layer).unwrap_or(0);
        match (state.memory.get(layer), saving.get(layer)) {
            (Some(found), _) if found.whole => (done + held, all + held),
            (_, Some(said)) => (done + said.saved.min(said.of), all + said.of),
            _ => (done, all + held),
        }
    })
}

/// How far a bring of `layers` from the pool to `node` has got, and of how
/// much: what the host module holds of each so far, and all of it once the
/// layer is here.
fn brought(
    state: &State,
    memory: &dyn Memory,
    layers: &[MemoryLayerName],
    node: &NodeName,
) -> (u64, u64) {
    layers.iter().fold((0, 0), |(done, all), layer| {
        let size = state.memory.get(layer).map_or(0, |found| found.size);
        let so_far = match state.memory.get(layer) {
            Some(found) if found.here.contains(node) => size,
            _ => memory.held(layer).unwrap_or(0).min(size),
        };
        (done + so_far, all + size)
    })
}

/// How many layers the host module lets a region of memory have under it.
const MOST_LAYERS: usize = 64;

/// A freeze of a machine's memory in words: the host module refuses one
/// more layer under a region that has as many as it may have with no room
/// (ENOSPC), and that is said as what it is, never as an OS error.
fn freeze_failed(error: anyhow::Error) -> anyhow::Error {
    let too_deep = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
            == Some(libc::ENOSPC)
    });
    match too_deep {
        true => anyhow!(
            "its memory on this worker has {MOST_LAYERS} layers, as many as a region may have, and cannot be frozen once more"
        ),
        false => error.context("its memory on this worker cannot be frozen"),
    }
}

/// The storage server refused an order that work waited on.
#[derive(Debug, thiserror::Error)]
#[error("the storage server refused it while waiting for {what}: {why}")]
struct Refused {
    what: String,
    why: String,
}

/// How long the storage server may say nothing at all while work waits on
/// its orders: for a save or a bring of memory, which say nothing until the
/// layer is whole in the pool or here, and for anything else.
#[derive(Debug, Clone, Copy)]
pub struct Silences {
    pub any: Duration,
    pub saving: Duration,
}

impl Default for Silences {
    fn default() -> Self {
        Self {
            any: SILENCE,
            saving: SILENCE_SAVING,
        }
    }
}

pub type Sockets = Arc<RwLock<BTreeMap<MachineId, PathBuf>>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRegion {
    pub name: RegionName,
    pub at: u64,
    pub size: u64,
    pub under: Vec<MemoryLayerName>,
    pub own: MemoryLayerName,
}

impl HeldRegion {
    fn region(&self) -> Region {
        Region {
            at: self.at,
            size: self.size,
            layers: self
                .under
                .iter()
                .chain(std::iter::once(&self.own))
                .cloned()
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldMachine {
    pub regions: Vec<HeldRegion>,
    pub taps: Vec<String>,
    #[serde(default)]
    pub volumes: Vec<VolumeName>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Held(BTreeMap<MachineId, HeldMachine>);

impl Held {
    fn load(path: &Path) -> anyhow::Result<Self> {
        match path.exists() {
            true => Ok(serde_json::from_slice(&std::fs::read(path)?)?),
            false => Ok(Self::default()),
        }
    }

    fn store(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = PathBuf::from(format!("{}.new", path.display()));
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    }
}

struct Running {
    socket: PathBuf,
    orders: Orders,
    phase: Phase,
    has: alter::Has,
    altered: alter::Altered,
    telling: Option<Telling>,
    begun: Arc<AtomicBool>,
    beginning: Arc<crate::metered::Beginning>,
    given: Given,
    after: After,
    library_checked: Arc<AtomicBool>,
    boots: u64,
}

type Given = Arc<Mutex<BTreeSet<String>>>;
type After = Arc<Mutex<Option<virtax_init_proto::init::Hook>>>;

impl Running {
    fn reached(&self, wanted: &Machine) -> bool {
        wanted.begin.is_none() || self.begun.load(Ordering::Acquire)
    }
}

/// The regions a machine on its way here is given while its pages come
/// straight from the worker it moves from: made over the layers the pool
/// brought, mapped into the machine's memory, their own layers holding the
/// pages the rounds sent.
struct Receiving {
    regions: Vec<HeldRegion>,
    /// Whether the vmm kept for the machine is built ahead for it, once it
    /// is known.
    prepared: tokio::sync::watch::Receiver<Option<Prepared>>,
    /// The machine's state, once its last came: it is then carried on from
    /// these regions as they are, with this state.
    state: Option<Saved>,
    /// The frozen layers of the worker it moves from whose pages round 0
    /// sent: what the regions' own layers here stand for at the carry-on.
    over: BTreeSet<MemoryLayerName>,
}

/// A moved machine's carry-on here: when this worker's view showed it moved
/// here, and when it ran, restored into the vmm built ahead or taken.
struct Arrival {
    seen: Instant,
    ran: Instant,
    restored: bool,
}

/// Microseconds from `from` to `to`, below zero when `to` came first.
fn signed_us(from: Instant, to: Instant) -> i64 {
    let us = |duration: Duration| i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
    match to.checked_duration_since(from) {
        Some(after) => us(after),
        None => -us(from.duration_since(to)),
    }
}

/// Whether the vmm kept for a coming machine was built ahead for it, so that
/// its carry-on only restores its state into it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Prepared {
    Ready,
    /// The machine is taken and started at its carry-on instead, as before.
    Not(String),
    /// Building it ahead failed part of the way: the machine is taken and
    /// started at its carry-on by another vmm.
    Failed(String),
}

struct Expected {
    from: NodeName,
    /// How the machine is built where it runs now, as its vmm there says.
    built: Option<vmm::AsBuilt>,
    nets: Vec<(String, std::net::Ipv4Addr)>,
    vmm: Option<PathBuf>,
    /// The layers of its memory brought here ahead of it, kept for it.
    layers: BTreeSet<MemoryLayerName>,
}

struct Handed {
    frozen: Duration,
    saved: Duration,
    dropped: Duration,
    agreed: Duration,
    held: Duration,
}

struct Telling {
    told: virtax_init_proto::init::BeginRequest,
    answered: Arc<AtomicBool>,
    since: Instant,
    task: tokio::task::AbortHandle,
}

impl Drop for Telling {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Parts<C, P> {
    pub cluster: Arc<C>,
    pub link: Link,
    pub memory: Arc<dyn Memory>,
    pub processes: Arc<P>,
    pub paths: Paths,
    pub spare: usize,
    pub sockets: Sockets,
    pub maker: Option<Arc<dyn Maker>>,
    pub network: Option<Arc<Mutex<virtax_network::Network>>>,
    pub nets: crate::inside::Nets,
}

/// What this worker shares between the work for each of its machines.
struct Shared<C, P> {
    parts: Parts<C, P>,
    held: Mutex<Held>,
    spares: Mutex<Vec<PathBuf>>,
    stocking: AtomicBool,
    saving: Mutex<BTreeSet<MemoryLayerName>>,
    lives: Mutex<BTreeMap<VolumeName, LayerName>>,
    expecting: Mutex<BTreeMap<MachineId, Expected>>,
    using: Mutex<BTreeMap<MemoryLayerName, usize>>,
    routed: Mutex<Option<virtax_network::Routes>>,
    untapped: Mutex<Option<virtax_network::TapName>>,
    called_off: Mutex<BTreeMap<MachineId, PointId>>,
    bringing: Mutex<BTreeMap<MemoryLayerName, Instant>>,
    merge_failed: Mutex<BTreeMap<MachineId, Instant>>,
    receiving: tokio::sync::Mutex<BTreeMap<MachineId, Receiving>>,
    /// When this worker's view showed each machine whose last came straight
    /// as moved here, and when it then ran here, and how: until its run is
    /// answered.
    arrivals: Mutex<BTreeMap<MachineId, Arrival>>,
    longest: usize,
    move_way: virtax_cluster::configuration::MoveWay,
    silences: Silences,
    sent: Mutex<BTreeMap<PointId, Saved>>,
    guests: crate::services::Guests,
    library: Option<crate::services::library::Library>,
    vmm_telemetry: Option<virtax_program::telemetry::VmmForwarder>,
    telemetry_attached: Arc<Mutex<BTreeSet<PathBuf>>>,
    wake: tokio::sync::mpsc::UnboundedSender<()>,
    /// Closed when this worker's stop begins: from then on it ends no vmm and
    /// holds no machine still anew.
    gate: Arc<stopping::Gate>,
}

pub struct Worker<C, P> {
    shared: Arc<Shared<C, P>>,
    slots: BTreeMap<MachineId, Slot>,
    asks: BTreeMap<MachineId, VecDeque<crate::peers::Asking>>,
    making: Arc<Mutex<BTreeSet<VolumeName>>>,
    unmade: Started,
    captured: BTreeSet<PointId>,
    asked: Option<tokio::sync::mpsc::Receiver<crate::peers::Asking>>,
    asked_local: Instant,
    absent: Option<Absent>,
    woken: tokio::sync::mpsc::UnboundedReceiver<()>,
    /// The vmms found here that did not say what they hold: looked at again
    /// at every pass, and until then no machine without a vmm known here is
    /// started.
    unanswered: BTreeSet<PathBuf>,
    /// The still copies of machines that moved away, and what their workers
    /// were asked: see `still_copies`.
    copies: BTreeMap<MachineId, Copy>,
}

/// The still copy of a machine that moved to `on`.
struct Copy {
    on: NodeName,
    asking: Option<tokio::task::JoinHandle<()>>,
    runs_there: Arc<AtomicBool>,
}

/// One machine of this worker: its vmm while nothing works on it, what was
/// last seen of it, and the task that works on it, which has its vmm until it
/// ends. One thing at a time is done for a machine.
#[derive(Default)]
struct Slot {
    running: Option<Running>,
    seen: Option<Seen>,
    busy: Option<tokio::task::JoinHandle<Back>>,
    quiet: Option<u64>,
    trying: Option<Box<Asked>>,
    failing: Option<Failing>,
    stopping: CancellationToken,
}

/// The work for a machine failed, `tries` times in a row, for what was
/// `asked` of it; it is not tried again before `next`.
struct Failing {
    asked: Box<Asked>,
    tries: u32,
    next: Instant,
}

impl Failing {
    fn holds(&self, wanted: &Machine, now: Instant, has_vmm: bool) -> bool {
        asked(wanted) == *self.asked && (now < self.next || (!has_vmm && self.tries >= TRIES))
    }
}

/// What is asked of a machine, without what its work reports of it.
/// What is asked of a machine, without what its work reports of it, and
/// with what init is to begin with read rather than as bytes: the bytes of
/// the same begin differ from one reading of the state to the next, as its
/// maps are encoded in no set order.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    machine: Machine,
    begin: Option<virtax_init_proto::init::BeginRequest>,
}

fn asked(wanted: &Machine) -> Asked {
    Asked {
        machine: Machine {
            on: None,
            phase: Phase::Stopped,
            regions: Vec::new(),
            begin: None,
            ..wanted.clone()
        },
        begin: wanted.begin.as_deref().and_then(|begin| {
            <virtax_init_proto::init::BeginRequest as prost::Message>::decode(begin).ok()
        }),
    }
}

struct Seen {
    phase: Phase,
    has: alter::Has,
}

/// What a machine's task hands back when it ends.
struct Back {
    running: Option<Running>,
    captured: Vec<PointId>,
    quiet: Option<u64>,
    failed: bool,
}

enum Job {
    Ask(crate::peers::Asking),
    Leave,
    Reconcile {
        wanted: Box<Machine>,
        captures: Vec<(PointId, Point)>,
    },
}

/// The work for one machine, in a task of its own: what nothing else waits for.
struct Hand<C, P> {
    shared: Arc<Shared<C, P>>,
    running: Option<Running>,
    using: Vec<MemoryLayerName>,
    stopping: CancellationToken,
    at: u64,
    triggered: Option<crate::triggers::Triggered>,
    /// Held from the moment this work holds the machine still to its end.
    still: Option<stopping::Still>,
}

fn raft_position(triggered: Option<&crate::triggers::Triggered>, at: u64) -> i64 {
    i64::try_from(triggered.map_or(at, |triggered| triggered.at)).unwrap_or(i64::MAX)
}

fn raft_linked(
    span: tracing::Span,
    triggered: Option<&crate::triggers::Triggered>,
) -> tracing::Span {
    if let Some(trace) = triggered.and_then(|triggered| triggered.trace.as_ref()) {
        virtax_program::telemetry::propagate::link_span(&span, Some(trace));
    }
    span
}

impl<C, P> Deref for Hand<C, P> {
    type Target = Shared<C, P>;

    fn deref(&self) -> &Shared<C, P> {
        &self.shared
    }
}

impl<C, P> Drop for Hand<C, P> {
    fn drop(&mut self) {
        let mut using = lock(&self.shared.using);
        for layer in self.using.drain(..) {
            if let Some(count) = using.get_mut(&layer) {
                *count -= 1;
                if *count == 0 {
                    using.remove(&layer);
                }
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A machine found running in `socket`'s vmm, which is not starting now.
fn found_running(
    socket: PathBuf,
    orders: Orders,
    phase: Phase,
    has: alter::Has,
    boots: u64,
) -> Running {
    Running {
        socket,
        orders,
        phase,
        has,
        boots,
        altered: alter::Altered::default(),
        telling: None,
        begun: Arc::new(AtomicBool::new(true)),
        beginning: Arc::default(),
        given: Given::default(),
        after: After::default(),
        library_checked: Arc::default(),
    }
}

/// The vmm of `id` again, through the socket this worker knows it by, after
/// the work for the machine ended without handing it back.
async fn found_again<C: Cluster, P: Processes>(
    shared: &Shared<C, P>,
    id: &MachineId,
) -> Option<Running> {
    let socket = shared
        .parts
        .sockets
        .read()
        .expect("the sockets are not poisoned")
        .get(id)
        .cloned()?;
    let mut orders = crate::vmm::orders(&socket);
    match holding(&mut orders).await {
        Ok(Holding::Machine(held, phase, has, boots, _)) if held == *id => {
            Some(found_running(socket, orders, phase, has, boots))
        }
        Ok(_) | Err(_) => None,
    }
}

fn asked_about(asked: &crate::peers::Asked) -> MachineId {
    use crate::peers::Asked;
    match asked {
        Asked::Expect { machine, .. } | Asked::Forget { machine, .. } => machine.clone(),
        Asked::Bring(coming) => MachineId::from(coming.machine.as_str()),
        Asked::Pages(pages) => MachineId::from(pages.first.machine.as_str()),
        Asked::Last(last) => MachineId::from(last.first.machine.as_str()),
        Asked::Run { machine, .. } => machine.clone(),
    }
}

struct Absent {
    seen: Instant,
    position: u64,
    layers: BTreeSet<LocalLayer>,
}

fn fresh(of: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{of}.{nanos:x}")
}

pub fn memory_name(id: &MachineId) -> String {
    format!("virtax-{id}")
}

fn phase(value: i32) -> anyhow::Result<Phase> {
    Ok(match machine::Phase::try_from(value)? {
        machine::Phase::Stopped => Phase::Stopped,
        machine::Phase::Running => Phase::Running,
        machine::Phase::Paused => Phase::Paused,
        machine::Phase::Hibernated => Phase::Hibernated,
    })
}

/// The assets of the machine this worker runs, as it sees them now: none
/// for a machine that has none, and none, said loudly, when its vmm
/// cannot tell.
async fn seen_now(running: Option<&Running>) -> Option<SeenFile> {
    let mut orders = running?.orders.clone();
    match orders.seen(vmm::SeenRequest {}).await {
        Ok(seen) => {
            let seen = seen.into_inner();
            Some(SeenFile {
                assets: seen.assets,
                file: seen.file.into(),
            })
        }
        Err(status)
            if virtax_program::failure_detail::<vmm::NoAssets>(&status, NO_ASSETS).is_some() =>
        {
            None
        }
        Err(status) => {
            tracing::error!(status = %status.message(), "the vmm does not say what assets its machine sees; its point is kept without them");
            None
        }
    }
}

const NO_ASSETS: &str = "virtax.vmm.NoAssets";
const OTHER_ASSETS: &str = "virtax.vmm.OtherAssets";

fn refused(what: &'static str) -> impl FnOnce(tonic::Status) -> anyhow::Error {
    move |status| anyhow!("the vmm refused to {what}: {}", status.message())
}

enum Holding {
    Nothing,
    Machine(MachineId, Phase, alter::Has, u64, Vec<String>),
}

/// Shows the blocks of machine `id` its vmm cannot get back from the storage
/// server as the machine's trouble: an error when they change, and its
/// waiting reason for as long as they are lost.
fn say_lost(id: &MachineId, lost: &[String]) {
    if lost.is_empty() {
        waiting::over(id, waiting::Source::Lost);
        return;
    }
    let why = format!(
        "its block{} {} cannot be had back from the storage server: the machine gets no answer from {}",
        if lost.len() == 1 { "" } else { "s" },
        lost.join(", "),
        if lost.len() == 1 { "it" } else { "them" },
    );
    if waiting::reason(id, waiting::Source::Lost).as_deref() != Some(why.as_str()) {
        tracing::error!(%id, ?lost, "{why}");
    }
    waiting::says(id, waiting::Source::Lost, why);
}

async fn holding(orders: &mut Orders) -> anyhow::Result<Holding> {
    let answer = tokio::time::timeout(ASKING, orders.holding(vmm::HoldingRequest {}))
        .await
        .context("the vmm does not answer")?
        .map_err(refused("say what it holds"))?
        .into_inner();
    Ok(match answer.holding {
        Some(vmm::holding_answer::Holding::Busy(busy)) => {
            let held = busy.holding.context("a busy vmm named no machine")?;
            Holding::Machine(
                MachineId::from(held.id.as_str()),
                phase(busy.phase)?,
                alter::Has::from(&held),
                busy.boots,
                busy.lost,
            )
        }
        Some(vmm::holding_answer::Holding::Spare(_)) | None => Holding::Nothing,
    })
}

impl<C: Cluster, P: Processes> Worker<C, P> {
    pub fn new(parts: Parts<C, P>) -> anyhow::Result<Self> {
        let held = Held::load(&parts.paths.held)?;
        let (wake, woken) = tokio::sync::mpsc::unbounded_channel();
        Ok(Self {
            shared: Arc::new(Shared {
                parts,
                held: Mutex::new(held),
                spares: Mutex::default(),
                stocking: AtomicBool::new(false),
                saving: Mutex::default(),
                lives: Mutex::default(),
                expecting: Mutex::default(),
                using: Mutex::default(),
                routed: Mutex::default(),
                untapped: Mutex::default(),
                called_off: Mutex::default(),
                bringing: Mutex::default(),
                merge_failed: Mutex::default(),
                receiving: tokio::sync::Mutex::default(),
                arrivals: Mutex::default(),
                longest: LONGEST,
                move_way: virtax_cluster::configuration::MoveWay::default(),
                silences: Silences::default(),
                sent: Mutex::default(),
                guests: crate::services::Guests::default(),
                library: None,
                vmm_telemetry: None,
                telemetry_attached: Arc::new(Mutex::new(BTreeSet::new())),
                gate: Arc::default(),
                wake,
            }),
            slots: BTreeMap::new(),
            asks: BTreeMap::new(),
            making: Arc::default(),
            unmade: Started::default(),
            captured: BTreeSet::new(),
            asked: None,
            asked_local: Instant::now(),
            absent: None,
            woken,
            unanswered: BTreeSet::new(),
            copies: BTreeMap::new(),
        })
    }

    fn shared_mut(&mut self) -> &mut Shared<C, P> {
        Arc::get_mut(&mut self.shared).expect("a worker is set up before it works")
    }

    /// The version of init's library every running oci machine here is to
    /// use; none unless given.
    #[must_use]
    /// How many layers a region of a machine's memory may have before it is
    /// made shorter.
    pub fn with_longest(mut self, longest: usize) -> Self {
        self.shared_mut().longest = longest;
        self
    }

    /// How machines move away from this worker: straight, in rounds, unless
    /// given.
    pub fn with_move_way(mut self, way: virtax_cluster::configuration::MoveWay) -> Self {
        self.shared_mut().move_way = way;
        self
    }

    pub fn with_library(mut self, library: Option<crate::services::library::Library>) -> Self {
        self.shared_mut().library = library;
        self
    }

    pub fn with_vmm_telemetry(
        mut self,
        vmm_telemetry: Option<virtax_program::telemetry::VmmForwarder>,
    ) -> Self {
        self.shared_mut().vmm_telemetry = vmm_telemetry;
        self
    }

    /// The guest services whose files this worker gives the machines that
    /// have them; none unless given.
    #[must_use]
    pub fn with_guests(mut self, guests: crate::services::Guests) -> Self {
        self.shared_mut().guests = guests;
        self
    }

    /// How long the storage server may say nothing while work waits on it;
    /// [`SILENCE`] and [`SILENCE_SAVING`] unless given.
    #[cfg(test)]
    #[must_use]
    pub fn with_silences(mut self, silences: Silences) -> Self {
        self.shared_mut().silences = silences;
        self
    }

    pub fn answering(mut self, asked: tokio::sync::mpsc::Receiver<crate::peers::Asking>) -> Self {
        self.asked = Some(asked);
        self
    }

    pub async fn work(mut self, stop: CancellationToken) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.shared.parts.paths.vmms)?;
        self.inventory().await?;
        let mut changes = self.shared.parts.cluster.changes();
        let mut ticked = true;
        loop {
            changes.mark_unchanged();
            self.pass(ticked).await;
            ticked = false;
            let mut stopped = false;
            let asking = {
                let (asked, woken) = (&mut self.asked, &mut self.woken);
                let asked = async {
                    match asked.as_mut() {
                        Some(asked) => asked.recv().await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    _ = changes.changed() => None,
                    () = tokio::time::sleep(TICK) => {
                        ticked = true;
                        None
                    }
                    _ = woken.recv() => None,
                    asking = asked => asking,
                    () = stop.cancelled() => {
                        stopped = true;
                        None
                    }
                }
            };
            if stopped {
                self.wind_down().await;
                return Ok(());
            }
            if let Some(asking) = asking {
                let crate::peers::Asking {
                    asked,
                    answer,
                    since,
                } = asking;
                match asked {
                    crate::peers::Asked::Pages(pages) => {
                        let _ = answer.send(Ok(()));
                        let shared = Arc::clone(&self.shared);
                        let crate::peers::Pages { first, rest, held } = *pages;
                        tokio::spawn(async move {
                            let written = shared.take_pages(first, rest).await;
                            let _ = held.send(written.map_err(|error| format!("{error:#}")));
                        });
                    }
                    crate::peers::Asked::Last(last) => {
                        let _ = answer.send(Ok(()));
                        let shared = Arc::clone(&self.shared);
                        let crate::peers::Last { first, rest, ready } = *last;
                        tokio::spawn(async move {
                            let readied = shared.take_last(first, rest).await;
                            let _ = ready.send(readied.map_err(|error| format!("{error:#}")));
                        });
                    }
                    crate::peers::Asked::Run { machine, ran } => {
                        let _ = answer.send(Ok(()));
                        let shared = Arc::clone(&self.shared);
                        tokio::spawn(async move {
                            let done = shared.runs_here(&machine).await;
                            let _ = ran.send(done.map_err(|error| format!("{error:#}")));
                        });
                    }
                    asked => self.asks.entry(asked_about(&asked)).or_default().push_back(
                        crate::peers::Asking {
                            asked,
                            answer,
                            since,
                        },
                    ),
                }
            }
        }
    }

    /// The stop: from now on this worker ends no vmm and holds no machine
    /// still anew. The work that holds a machine still is waited for, at most
    /// as long as the machine may be held still and its run answered, and
    /// never longer than `STOP_WAITS_AT_MOST`; every other work is ended at
    /// once. Every vmm is left as it is, for the next worker's inventory.
    ///
    /// What a cut leaves, by the kind of work: a move cut before its switch
    /// is agreed leaves the machine paused here, and the next worker resumes
    /// it; a move cut after its switch is agreed, before the other worker
    /// says the machine runs there, leaves the still copy, which the next
    /// worker never resumes and ends once the other worker says the machine
    /// runs there. A hibernation holds the machine still through saving its
    /// memory to the pool, which can outlast the wait for a big machine: cut,
    /// it leaves the machine paused, and the next worker, finding it paused
    /// and wanted hibernated, hibernates it again: correct, only slower. A
    /// capture cut leaves the machine paused; the next worker resumes it and
    /// the point is taken again.
    async fn wind_down(&mut self) {
        let still = self.shared.gate.close();
        let state = self.shared.parts.cluster.state();
        let longest = still
            .iter()
            .filter_map(|id| state.machines.get(id))
            .map(|machine| machine.held_still_at_most.unwrap_or(STILL_AFTER))
            .max()
            .unwrap_or_default()
            + RUNNING_HERE;
        if longest > STOP_WAITS_AT_MOST {
            tracing::warn!(
                asked_ms = longest.as_millis(),
                waited_ms = STOP_WAITS_AT_MOST.as_millis(),
                "a machine held still may be held longer than a stop waits: the stop waits at most {} s",
                STOP_WAITS_AT_MOST.as_secs()
            );
        }
        let longest = longest.min(STOP_WAITS_AT_MOST);
        tracing::info!(still = ?still, "the worker stops: it ends no vmm from now on; the work that holds a machine still is waited for, every other work is ended");
        for (id, slot) in &self.slots {
            if let Some(busy) = &slot.busy
                && !still.contains(id)
            {
                busy.abort();
            }
        }
        if !still.is_empty()
            && !self
                .shared
                .gate
                .released_by(tokio::time::Instant::now() + longest)
                .await
        {
            tracing::warn!(
                waited_ms = longest.as_millis(),
                "the work that holds a machine still did not end in time; it is ended, and its vmm is left as it is"
            );
        }
        for slot in self.slots.values_mut() {
            if let Some(busy) = slot.busy.take() {
                busy.abort();
                let _ = busy.await;
            }
        }
    }

    /// The vmms here that hold, paused, a machine the state has on another
    /// worker: the still copy a move left when this worker's program was
    /// stopped before the move's last step. Such a copy is never resumed: it
    /// is kept as it is, and the worker the machine moved to is told to run
    /// it (harmless when it runs there already), again at every pass until it
    /// says it does; then the copy is ended. A copy whose machine the state
    /// places here again is ended too, never resumed. Answers each copy, and
    /// whether it is ended now.
    fn still_copies(
        &mut self,
        state: &State,
        here: &BTreeSet<MachineId>,
        node: &NodeName,
        position: u64,
    ) -> BTreeMap<MachineId, bool> {
        let found: Vec<(MachineId, Option<NodeName>)> = self
            .slots
            .iter()
            .filter(|(id, slot)| {
                slot.busy.is_none()
                    && slot
                        .seen
                        .as_ref()
                        .is_some_and(|seen| seen.phase == Phase::Paused)
                    && (here.contains(*id) || moved_away(state, id, node).is_some())
                    && (!here.contains(*id) || self.copies.contains_key(*id))
            })
            .map(|(id, _)| (id.clone(), moved_away(state, id, node)))
            .collect();
        self.copies
            .retain(|id, _| found.iter().any(|(found, _)| found == id));
        let mut copies = BTreeMap::new();
        for (id, on) in found {
            let Some(on) = on else {
                tracing::warn!(%id, "the still copy of a machine that moved away is placed here again: it is ended, never resumed");
                copies.insert(id, true);
                continue;
            };
            let copy = self.copies.entry(id.clone()).or_insert_with(|| Copy {
                on: on.clone(),
                asking: None,
                runs_there: Arc::default(),
            });
            if copy.on != on {
                *copy = Copy {
                    on: on.clone(),
                    asking: None,
                    runs_there: Arc::default(),
                };
            }
            if copy
                .asking
                .as_ref()
                .is_some_and(tokio::task::JoinHandle::is_finished)
            {
                copy.asking = None;
            }
            if copy.runs_there.load(Ordering::Acquire) {
                tracing::info!(%id, %on, "the still copy of a machine that moved there runs there now: it is ended here");
                copies.insert(id, true);
                continue;
            }
            tracing::warn!(%id, %on, "this vmm holds the still copy of a machine that moved to {on}: it is kept paused and never resumed, until {on} says the machine runs there");
            if copy.asking.is_none() {
                let peer = self.shared.parts.cluster.peer(&on);
                let machine = id.0.clone();
                let runs_there = Arc::clone(&copy.runs_there);
                copy.asking = Some(tokio::spawn(async move {
                    let Some(mut peer) = peer else {
                        return;
                    };
                    let told = tokio::time::timeout(
                        TELLING_RUN,
                        peer.run(crate::proto::RunRequest {
                            machine,
                            at: position,
                        }),
                    )
                    .await;
                    if matches!(told, Ok(Ok(_))) {
                        runs_there.store(true, Ordering::Release);
                    }
                }));
            }
            copies.insert(id, false);
        }
        copies
    }

    async fn inventory(&mut self) -> anyhow::Result<()> {
        let mut sockets: Vec<PathBuf> = std::fs::read_dir(&self.shared.parts.paths.vmms)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "sock")
            })
            .collect();
        sockets.sort();
        for socket in sockets {
            self.take_in(socket).await;
        }
        Ok(())
    }

    /// Looks at one vmm found on this worker: a spare one is kept spare, one
    /// that holds a machine is that machine's, and a socket nothing listens
    /// on any more is removed. A vmm that is there but does not answer, or
    /// answers with an error, keeps its socket and is looked at again at the
    /// next pass.
    async fn take_in(&mut self, socket: PathBuf) {
        let mut orders = crate::vmm::orders(&socket);
        match holding(&mut orders).await {
            Ok(Holding::Nothing) => {
                tracing::info!(socket = %socket.display(), "found a spare vmm");
                self.shared.attach_vmm_telemetry(&socket, orders);
                lock(&self.shared.spares).push(socket);
            }
            Ok(Holding::Machine(id, phase, has, boots, _)) => {
                tracing::info!(%id, %phase, socket = %socket.display(), "found a machine running");
                self.shared.attach_vmm_telemetry(&socket, orders.clone());
                self.shared.sockets_insert(&id, &socket);
                let slot = self.slots.entry(id).or_default();
                slot.seen = Some(Seen {
                    phase,
                    has: has.clone(),
                });
                slot.running = Some(found_running(socket, orders, phase, has, boots));
            }
            Err(error) if crate::vmm::listened(&socket) => {
                tracing::warn!(socket = %socket.display(), "a vmm that does not say what it holds keeps its socket; it is looked at again: {error:#}");
                self.unanswered.insert(socket);
            }
            Err(error) => {
                tracing::warn!(socket = %socket.display(), "a vmm socket nothing listens on is removed: {error:#}");
                let _ = std::fs::remove_file(&socket);
            }
        }
    }

    /// Takes back each machine whose task has ended: its vmm, and the points
    /// it captured.
    async fn reap(&mut self) {
        for (id, slot) in &mut self.slots {
            if !slot
                .busy
                .as_ref()
                .is_some_and(tokio::task::JoinHandle::is_finished)
            {
                continue;
            }
            let Some(busy) = slot.busy.take() else {
                continue;
            };
            match busy.await {
                Ok(back) => {
                    slot.running = back.running;
                    slot.quiet = back.quiet;
                    self.captured.extend(back.captured);
                    if let Some(asked) = slot.trying.take() {
                        slot.failing = match back.failed {
                            false => None,
                            true => Some(failed_again(
                                id,
                                slot.failing.take(),
                                asked,
                                slot.running.is_some(),
                            )),
                        };
                        if let Some(failing) = &slot.failing {
                            let (wake, next) = (self.shared.wake.clone(), failing.next);
                            tokio::spawn(async move {
                                tokio::time::sleep_until(next.into()).await;
                                let _ = wake.send(());
                            });
                        }
                    }
                }
                Err(error) => {
                    tracing::error!(%id, "the work for the machine ended without handing its vmm back: {error}");
                    slot.running = found_again(&self.shared, id).await;
                    slot.quiet = None;
                }
            }
            slot.seen = slot.running.as_ref().map(|running| Seen {
                phase: running.phase,
                has: running.has.clone(),
            });
        }
    }

    /// Hands `job` for `id` to a task of the machine's own, with the vmm it
    /// has. The work is woken when the task ends, so that what follows from
    /// it, and what was wanted of the machine meanwhile, is done then; a
    /// reconcile that changed nothing is quiet until the state moves on.
    /// `seen` is the generation of this worker's view of the cluster that
    /// `state` was read at: a reconcile that changed nothing is quiet only
    /// until the view moves on, by a change agreed or by a report of this
    /// worker's own made or forgotten.
    fn hand_out(&mut self, id: &MachineId, job: Job, state: &Arc<State>, at: u64, seen: u64) {
        let slot = self.slots.entry(id.clone()).or_default();
        slot.trying = match &job {
            Job::Reconcile { wanted, .. } => Some(Box::new(asked(wanted))),
            Job::Ask(_) | Job::Leave => None,
        };
        slot.stopping = CancellationToken::new();
        let mut hand = Hand {
            shared: Arc::clone(&self.shared),
            running: slot.running.take(),
            using: Vec::new(),
            stopping: slot.stopping.clone(),
            at,
            triggered: None,
            still: None,
        };
        let (id, state) = (id.clone(), Arc::clone(state));
        slot.busy = Some(tokio::spawn(async move {
            let shared = Arc::clone(&hand.shared);
            hand.triggered = shared
                .parts
                .cluster
                .triggered(&crate::triggers::Subject::Machine(id.clone()), at)
                .await;
            let was = hand.running.as_ref().map(|running| running.phase);
            let plain = matches!(job, Job::Reconcile { .. });
            let mut back = hand.run(&id, job, &state).await;
            let now = back.running.as_ref().map(|running| running.phase);
            let quiet = plain
                && !back.failed
                && was == now
                && back.captured.is_empty()
                && shared.parts.cluster.generation() == seen;
            back.quiet = quiet.then_some(seen);
            let _ = shared.wake.send(());
            back
        }));
    }

    async fn pass(&mut self, ticked: bool) {
        self.reap().await;
        for socket in std::mem::take(&mut self.unanswered) {
            self.take_in(socket).await;
        }
        let seen = self.shared.parts.cluster.generation();
        let position = self.shared.parts.cluster.position();
        let state = Arc::new(self.shared.parts.cluster.state());
        let node = self.shared.node();
        let present: BTreeSet<MachineId> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.seen.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        lock(&self.shared.expecting).retain(|id, _| !present.contains(id));
        lock(&self.shared.arrivals).retain(|_, arrival| arrival.ran.elapsed() < ARRIVALS);
        let here: BTreeSet<MachineId> = state.here(&node).map(|(id, _)| id.clone()).collect();
        self.shared
            .parts
            .cluster
            .keep_triggers(position, &|subject| match subject {
                crate::triggers::Subject::Machine(id) => here.contains(id),
                crate::triggers::Subject::Disk(disk) => state.making.contains_key(disk),
                crate::triggers::Subject::Point(point) => state
                    .points
                    .get(point)
                    .is_some_and(|found| here.contains(&found.of)),
            })
            .await;
        let copies = self.still_copies(&state, &here, &node, position);
        let kept: BTreeSet<MachineId> = self
            .slots
            .iter()
            .filter(|(id, slot)| slot.busy.is_none() && !copies.contains_key(*id))
            .filter_map(|(id, slot)| Some((id, slot.seen.as_ref()?.phase)))
            .filter(|(id, phase)| {
                !here.contains(*id) && runs_elsewhere_by_mistake(&state, id, *phase)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &kept {
            let on = state
                .machines
                .get(id)
                .and_then(|machine| machine.on.clone());
            tracing::warn!(%id, ?on, "the state places the machine on another worker, but it runs here and nothing moved it: it is kept running here");
        }
        let held: Vec<MachineId> = lock(&self.shared.held).0.keys().cloned().collect();
        let gone: BTreeSet<MachineId> = present
            .iter()
            .chain(&held)
            .filter(|id| !here.contains(*id) && !kept.contains(*id) && !copies.contains_key(*id))
            .chain(copies.iter().filter(|(_, ends)| **ends).map(|(id, _)| id))
            .cloned()
            .collect();
        let asked: Vec<MachineId> = self
            .asks
            .iter()
            .filter(|(_, asks)| !asks.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        for slot in self
            .slots
            .iter()
            .filter(|(id, slot)| {
                slot.busy.is_some()
                    && state
                        .machines
                        .get(*id)
                        .is_none_or(|machine| machine.wanted == Phase::Stopped)
            })
            .map(|(_, slot)| slot)
        {
            slot.stopping.cancel();
        }
        let ids: BTreeSet<MachineId> = here.iter().chain(&gone).chain(&asked).cloned().collect();
        for id in ids {
            if let Some(slot) = self.slots.get(&id)
                && slot.busy.is_some()
                && state
                    .machines
                    .get(&id)
                    .is_none_or(|machine| machine.wanted == Phase::Stopped)
            {
                slot.stopping.cancel();
            }
            if let Some(slot) = self.slots.get(&id)
                && (slot.busy.is_some()
                    || (!ticked
                        && slot.quiet == Some(seen)
                        && !gone.contains(&id)
                        && !asked.contains(&id)))
            {
                continue;
            }
            let job = match self.asks.get_mut(&id).and_then(VecDeque::pop_front) {
                Some(asking) => Job::Ask(asking),
                None if gone.contains(&id) => {
                    tracing::info!(%id, "the machine is no longer on this worker");
                    Job::Leave
                }
                None => {
                    let Some(wanted) = state.machines.get(&id) else {
                        continue;
                    };
                    if !self.unanswered.is_empty()
                        && self
                            .slots
                            .get(&id)
                            .is_none_or(|slot| slot.running.is_none())
                    {
                        tracing::warn!(%id, unanswered = self.unanswered.len(), "the machine has no vmm known here while a vmm here does not say what it holds: nothing is done for it until that vmm is looked at again");
                        continue;
                    }
                    if let Some(slot) = self.slots.get(&id)
                        && slot.failing.as_ref().is_some_and(|failing| {
                            failing.holds(wanted, Instant::now(), slot.running.is_some())
                        })
                    {
                        continue;
                    }
                    let captures: Vec<(PointId, Point)> = state
                        .points
                        .iter()
                        .filter(|(point, found)| {
                            found.of == id
                                && found.taken.is_none()
                                && found.kept == Kept::ForCallers
                                && !self.captured.contains(*point)
                        })
                        .map(|(point, found)| (point.clone(), found.clone()))
                        .collect();
                    Job::Reconcile {
                        wanted: Box::new(wanted.clone()),
                        captures,
                    }
                }
            };
            self.hand_out(&id, job, &state, position, seen);
        }
        self.asks.retain(|_, asks| !asks.is_empty());
        self.slots
            .retain(|id, slot| slot.busy.is_some() || slot.running.is_some() || here.contains(id));
        self.drop_idle_volumes(&state);
        self.freeze_what_the_state_froze(&state);
        self.make_disks(&state);
        self.route();
        if let Err(error) = self.give_up_layers() {
            tracing::error!("{error:#}");
        }
        self.forget_layers(&state);
        if let Err(error) = self.stock() {
            tracing::error!("{error:#}");
        }
        record_machine_counts(&state, &node);
    }

    /// The disks of every machine this worker has or works on, as the state
    /// lists them and as their vmms hold them.
    fn in_use(&self, state: &State) -> BTreeSet<VolumeName> {
        self.slots
            .iter()
            .filter(|(_, slot)| slot.busy.is_some() || slot.seen.is_some())
            .flat_map(|(id, slot)| {
                state
                    .machines
                    .get(id)
                    .into_iter()
                    .flat_map(|machine| &machine.disks)
                    .chain(slot.seen.iter().flat_map(|seen| &seen.has.blocks))
                    .map(|disk| disk.volume.clone())
            })
            .collect()
    }

    /// Freezes here what the cluster's state froze and this worker has not:
    /// a volume whose live layer the state names otherwise than the storage
    /// server last said. The state is read after what was heard, and the link
    /// puts what it hears in the state before it marks it heard, so a freeze
    /// of this worker's own is never taken for one it is behind on. A freeze
    /// the storage server refused is not ordered again for the same live
    /// layer: a refusal changes what was heard, and ordering it again would
    /// go round at full speed.
    fn freeze_what_the_state_froze(&self, state: &State) {
        let node = self.shared.node();
        let open: BTreeSet<VolumeName> = self
            .slots
            .iter()
            .filter(|(_, slot)| slot.busy.is_some() || slot.seen.is_some())
            .filter_map(|(id, _)| state.machines.get(id))
            .flat_map(|machine| machine.disks.iter().map(|disk| disk.volume.clone()))
            .filter(|volume| {
                state
                    .volumes
                    .get(volume)
                    .is_some_and(|found| found.open.as_ref() == Some(&node))
            })
            .collect();
        let mut lives = lock(&self.shared.lives);
        lives.retain(|volume, _| open.contains(volume));
        let (heard, refused) = self.shared.parts.link.heard.read(|heard| {
            let refused: BTreeSet<(VolumeName, LayerName)> = heard
                .failed
                .iter()
                .filter_map(|(order, _)| match order {
                    Order::Freeze { volume, live } => Some((volume.clone(), live.clone())),
                    _ => None,
                })
                .collect();
            (heard.frozen.clone(), refused)
        });
        for (volume, live) in heard {
            if open.contains(&volume) {
                lives.insert(volume, live);
            }
        }
        let now = self.shared.parts.cluster.state();
        let behind: Vec<(VolumeName, LayerName)> = lives
            .iter()
            .filter_map(|(volume, here)| {
                let named = now.volumes.get(volume)?.live.clone()?;
                (named != *here).then(|| (volume.clone(), named))
            })
            .collect();
        for (volume, live) in behind {
            if refused.contains(&(volume.clone(), live.clone())) {
                continue;
            }
            tracing::info!(%volume, %live, "the state names a new live layer for a volume open here: it is frozen here too");
            self.shared.parts.link.order(Order::Freeze {
                volume: volume.clone(),
                live: live.clone(),
            });
            lives.insert(volume, live);
        }
    }

    fn drop_idle_volumes(&self, state: &State) {
        let in_use = self.in_use(state);
        let used: BTreeSet<&VolumeName> = in_use.iter().collect();
        let idle = self
            .shared
            .parts
            .link
            .heard
            .read(|heard| idle_volumes(&heard.warm, &heard.dropped, &used));
        for volume in idle {
            tracing::info!(%volume, "no machine here uses this warm volume; it is dropped");
            self.shared.parts.link.order(Order::Drop(volume));
        }
    }

    fn route(&self) {
        let Some(network) = self.shared.parts.network.clone() else {
            return;
        };
        let prefix = self.shared.parts.paths.taps.clone();
        let Some(routes) = self
            .shared
            .parts
            .cluster
            .routes(&|machine, net| crate::vmm::tap_name(&prefix, machine, net))
        else {
            return;
        };
        if lock(&self.shared.routed).as_ref() == Some(&routes) {
            return;
        }
        match network
            .lock()
            .expect("the network is not poisoned")
            .apply(&routes)
        {
            Ok(()) => *lock(&self.shared.routed) = Some(routes),
            Err(virtax_network::Error::NoTap(tap)) => {
                let mut untapped = lock(&self.shared.untapped);
                if untapped.as_ref() != Some(&tap) {
                    tracing::info!(%tap, "every net is routed but one whose tap is not made yet; it is routed once its machine's vmm has made it");
                    *untapped = Some(tap);
                }
            }
            Err(error) => tracing::error!("the routes are not applied: {error:#}"),
        }
    }

    fn make_disks(&mut self, state: &State) {
        self.unmade.keep_only(state.making.keys());
        let node = self.shared.node();
        for (disk, making) in state.making.iter().filter(|(_, making)| making.on == node) {
            match &making.step {
                Step::Resolve(image) => self.resolve(disk, image),
                Step::Wait => {}
                Step::Fail(why) => {
                    if self.unmade.first(disk, Stage::Make) {
                        tracing::warn!(%disk, why, "the disk cannot be made");
                        self.shared.parts.cluster.register(Change::DiskFailed {
                            disk: disk.clone(),
                            why: why.clone(),
                        });
                    }
                }
                Step::Make {
                    source,
                    layer,
                    before,
                } => self.make_disk(state, disk, source, layer, before),
            }
        }
    }

    fn maker(&mut self, disk: &VolumeName, stage: Stage) -> Option<Arc<dyn Maker>> {
        let Some(maker) = self.shared.parts.maker.clone() else {
            if self.unmade.first(disk, stage) {
                tracing::error!(%disk, "this worker cannot make disks");
            }
            return None;
        };
        self.unmade.first(disk, stage).then_some(maker)
    }

    fn resolve(&mut self, disk: &VolumeName, image: &Image) {
        let Some(maker) = self.maker(disk, Stage::Resolve) else {
            return;
        };
        let (cluster, disk, image) = (
            self.shared.parts.cluster.clone(),
            disk.clone(),
            image.clone(),
        );
        tokio::spawn(async move {
            tracing::info!(%disk, image = image.image, "resolving the disk's image");
            let resolved = tokio::task::spawn_blocking(move || maker.resolve(&image))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|resolved| resolved);
            cluster.register(match resolved {
                Ok(digest) => {
                    tracing::info!(%disk, %digest, "the disk's image is resolved");
                    Change::Resolved { disk, digest }
                }
                Err(error) => Change::DiskFailed {
                    disk,
                    why: format!("{error:#}"),
                },
            });
        });
    }

    fn make_disk(
        &mut self,
        state: &State,
        disk: &VolumeName,
        source: &Source,
        layer: &LayerName,
        before: &Before,
    ) {
        let unfrozen = state
            .volumes
            .get(disk)
            .is_some_and(|volume| volume.live.as_ref() == Some(layer));
        let known = match before {
            _ if unfrozen => Some(Change::DiskFailed {
                disk: disk.clone(),
                why: "the disk has no frozen layer to be made into".into(),
            }),
            Before::Nothing => None,
            Before::Whole { size, says } => Some(Change::DiskReady {
                disk: disk.clone(),
                size: *size,
                says: says.as_deref().and_then(|says| {
                    <virtax_machine::proto::ImageSays as prost::Message>::decode(says).ok()
                }),
            }),
            Before::Unsized => Some(Change::DiskFailed {
                disk: disk.clone(),
                why: format!(
                    "the layer {layer} is whole in the pool, and the cluster does not know how large it is"
                ),
            }),
            Before::Half => Some(Change::DiskFailed {
                disk: disk.clone(),
                why: format!("the layer {layer} was left half made in the pool by an earlier try"),
            }),
        };
        if let Some(known) = known {
            if self.unmade.first(disk, Stage::Make) {
                tracing::info!(%disk, %layer, ?known, "the disk's layer was there before");
                self.shared.parts.cluster.register(known);
            }
            return;
        }
        let Some(maker) = self.maker(disk, Stage::Make) else {
            return;
        };
        if !self
            .making
            .lock()
            .expect("the disks being made are not poisoned")
            .insert(disk.clone())
        {
            return;
        }
        let (cluster, making_now) = (self.shared.parts.cluster.clone(), self.making.clone());
        let (disk, source, layer) = (disk.clone(), source.clone(), layer.clone());
        let position = cluster.position();
        let source_kind = match &source {
            Source::Empty { .. } => "empty",
            Source::Image { .. } => "image",
            Source::Url { .. } => "url",
        };
        let is_image = matches!(source, Source::Image { .. });
        tokio::spawn(async move {
            use tracing::Instrument;
            let triggered = cluster
                .triggered(&crate::triggers::Subject::Disk(disk.clone()), position)
                .await;
            let span = raft_linked(
                tracing::info_span!(
                    parent: None,
                    "virtax.disk.make",
                    otel.name = virtax_program::telemetry::metrics::spans::DISK_MAKE,
                    "virtax.disk.id" = %disk,
                    "virtax.disk.source" = source_kind,
                    "virtax.raft.position" = raft_position(triggered.as_ref(), position),
                ),
                triggered.as_ref(),
            );
            async move {
                tracing::info!(%disk, ?source, %layer, "making a disk");
                let started = Instant::now();
                let hooks = Arc::new(ClusterHooks {
                    cluster: cluster.clone(),
                    runtime: tokio::runtime::Handle::current(),
                    disk: disk.clone(),
                    meanwhile: crate::maker::meanwhile(&source),
                    short: std::sync::atomic::AtomicBool::new(false),
                });
                if hooks.meanwhile.is_some() {
                    hooks.waiting(hooks.meanwhile.clone());
                }
                let making = Arc::clone(&hooks);
                let within = tracing::Span::current();
                let made = tokio::task::spawn_blocking(move || {
                    within.in_scope(|| maker.make(&source, &layer, making))
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|made| made);
                hooks.done();
                let outcome = crate::metered::Outcome::of(&made);
                crate::metered::operation(crate::metered::Operation::DiskMake, started, outcome);
                if is_image {
                    crate::metered::image_converted(started, outcome);
                }
                cluster.register(match made {
                    Ok(made) => Change::DiskReady {
                        disk: disk.clone(),
                        size: made.size,
                        says: made.says,
                    },
                    Err(error) => Change::DiskFailed {
                        disk: disk.clone(),
                        why: format!("{error:#}"),
                    },
                });
                making_now
                    .lock()
                    .expect("the disks being made are not poisoned")
                    .remove(&disk);
            }
            .instrument(span)
            .await;
        });
    }

    fn give_up_layers(&self) -> anyhow::Result<()> {
        let node = self.shared.node();
        let state = self.shared.parts.cluster.state();
        let mut used: BTreeSet<MemoryLayerName> = lock(&self.shared.held)
            .0
            .values()
            .flat_map(|held| &held.regions)
            .flat_map(|region| region.under.iter().cloned())
            .collect();
        used.extend(lock(&self.shared.using).keys().cloned());
        used.extend(
            lock(&self.shared.expecting)
                .values()
                .flat_map(|expected| expected.layers.iter().cloned()),
        );
        let forgettable: Vec<MemoryLayerName> = state
            .memory
            .iter()
            .filter(|(layer, found)| {
                found.here.contains(&node)
                    && !used.contains(layer)
                    && (found.whole || !state.in_points(layer))
            })
            .map(|(layer, _)| layer.clone())
            .collect();
        for layer in forgettable {
            let outcome = self.shared.parts.memory.forget(&layer)?;
            tracing::info!(%layer, ?outcome, "a layer of memory is given up");
            if outcome != Outcome::InUse {
                lock(&self.shared.saving).remove(&layer);
                self.shared.parts.cluster.register(Change::Gone {
                    layer,
                    on: node.clone(),
                });
            }
        }
        Ok(())
    }

    fn forget_layers(&mut self, state: &State) {
        if self.asked_local.elapsed() >= LOCAL_EVERY {
            self.shared.parts.link.order(Order::Local);
            self.asked_local = Instant::now();
        }
        let Some(local) = self.shared.parts.link.heard.take_local() else {
            return;
        };
        let mut held: BTreeSet<MemoryLayerName> = lock(&self.shared.held)
            .0
            .values()
            .flat_map(|held| &held.regions)
            .flat_map(|region| region.under.iter().chain(std::iter::once(&region.own)))
            .cloned()
            .collect();
        held.extend(lock(&self.shared.saving).iter().cloned());
        held.extend(lock(&self.shared.using).keys().cloned());
        let absent: BTreeSet<LocalLayer> = local
            .into_iter()
            .filter(|layer| match layer {
                LocalLayer::Disk(name) => !state.has_disk_layer(name),
                LocalLayer::Memory(name) => {
                    !state.memory.contains_key(name)
                        && !state.in_points(name)
                        && !held.contains(name)
                }
            })
            .collect();
        let position = self.shared.parts.cluster.position();
        let before = match self.absent.take() {
            Some(before) if before.seen.elapsed() < LOCAL_EVERY => {
                self.absent = Some(Absent {
                    layers: before.layers.intersection(&absent).cloned().collect(),
                    ..before
                });
                return;
            }
            before => before,
        };
        if let Some(before) = before
            && position > before.position
        {
            let forgotten: Vec<LocalLayer> = before.layers.intersection(&absent).cloned().collect();
            if !forgotten.is_empty() {
                self.shared.parts.link.order(Order::Forget(forgotten));
            }
        }
        self.absent = Some(Absent {
            seen: Instant::now(),
            position,
            layers: absent,
        });
    }

    /// Spare vmms are started away from the loop that takes the workers'
    /// requests, so that a hand-over never waits for a vmm to start.
    fn stock(&self) -> anyhow::Result<()> {
        lock(&self.shared.spares).retain(|socket| socket.exists());
        if lock(&self.shared.spares).len() >= self.shared.parts.spare
            || self.shared.stocking.swap(true, Ordering::SeqCst)
        {
            return Ok(());
        }
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move {
            if let Err(error) = shared.stock().await {
                tracing::error!("{error:#}");
            }
            shared.stocking.store(false, Ordering::SeqCst);
        });
        Ok(())
    }
}

impl<C: Cluster, P: Processes> Shared<C, P> {
    async fn stock(&self) -> anyhow::Result<()> {
        while lock(&self.spares).len() < self.parts.spare {
            let socket = self.parts.paths.vmms.join(format!("{}.sock", fresh("vmm")));
            self.parts.processes.spawn(&socket)?;
            let orders = crate::vmm::connect(&socket).await?;
            self.attach_vmm_telemetry(&socket, orders);
            tracing::info!(socket = %socket.display(), "a spare vmm is started");
            lock(&self.spares).push(socket);
        }
        Ok(())
    }

    fn node(&self) -> NodeName {
        self.parts.cluster.node().clone()
    }

    fn attach_vmm_telemetry(&self, socket: &Path, orders: Orders) {
        if let Some(forwarder) = &self.vmm_telemetry {
            crate::vmm::spawn_telemetry_pump(
                orders,
                forwarder.clone(),
                socket.to_path_buf(),
                Arc::clone(&self.telemetry_attached),
            );
        }
    }

    fn report(&self, machine: &MachineId, to: Phase) {
        self.parts.cluster.register(Change::Transition {
            machine: machine.clone(),
            to,
            on: self.node(),
        });
    }

    fn keep_held(&self) {
        if let Err(error) = lock(&self.held).store(&self.parts.paths.held) {
            tracing::error!("cannot keep what the worker holds: {error:#}");
        }
    }

    fn sockets_insert(&self, id: &MachineId, socket: &Path) {
        self.parts
            .sockets
            .write()
            .expect("the sockets are not poisoned")
            .insert(id.clone(), socket.to_owned());
    }

    fn sockets_remove(&self, id: &MachineId) {
        self.parts
            .sockets
            .write()
            .expect("the sockets are not poisoned")
            .remove(id);
    }

    async fn until(
        &self,
        patience: Duration,
        what: &str,
        of: impl Fn(&Order) -> bool,
        done: impl Fn(&State, &Heard) -> bool,
    ) -> anyhow::Result<()> {
        let mut changes = self.parts.cluster.changes();
        let mut failed = self.parts.link.heard.changes();
        let heard = &self.parts.link.heard;
        let waiting = async {
            let mut silences = 0;
            let mut ordered_again = Instant::now();
            loop {
                changes.mark_unchanged();
                failed.mark_unchanged();
                let state = self.parts.cluster.state();
                if heard.read(|heard| done(&state, heard)) {
                    return Ok(());
                }
                if let Some((_, why)) = heard.failure(&of) {
                    return Err(anyhow::Error::new(Refused {
                        what: what.to_owned(),
                        why,
                    }));
                }
                let unanswered = heard.unanswered(&of);
                let silence = match unanswered
                    .iter()
                    .any(|order| matches!(order, Order::Save(_) | Order::Bring(_)))
                {
                    true => self.silences.saving,
                    false => self.silences.any,
                };
                let quiet = heard.silent_for().min(ordered_again.elapsed());
                if !unanswered.is_empty() && quiet >= silence {
                    silences += 1;
                    if silences >= SILENCES {
                        bail!(
                            "the storage server said nothing for {} seconds, {SILENCES} times, while waiting for {what}",
                            silence.as_secs()
                        );
                    }
                    let again: Vec<Order> = unanswered
                        .into_iter()
                        .filter(Order::is_repeatable)
                        .collect();
                    tracing::warn!(
                        what,
                        orders = again.len(),
                        "the storage server said nothing for {silence:?}; what it did not answer and may be given again is ordered again"
                    );
                    for order in again {
                        self.parts.link.order(order);
                    }
                    ordered_again = Instant::now();
                    continue;
                }
                if heard.silent_for() < silence {
                    silences = 0;
                }
                tokio::select! {
                    _ = changes.changed() => {}
                    _ = failed.changed() => {}
                    () = tokio::time::sleep(silence.saturating_sub(quiet)) => {}
                }
            }
        };
        tokio::time::timeout(patience, waiting)
            .await
            .map_err(|_| anyhow!("waited {} seconds for {what}", patience.as_secs()))?
    }

    async fn warm(&self, disks: &[Disk]) -> anyhow::Result<()> {
        let volumes: Vec<VolumeName> = disks.iter().map(|disk| disk.volume.clone()).collect();
        let warm = self.parts.link.heard.read(|heard| heard.warm.clone());
        for volume in volumes.iter().filter(|volume| !warm.contains(*volume)) {
            self.parts.link.order(Order::Warm(volume.clone()));
        }
        let warmed = self
            .until(
                WARMING,
                "its disks to be ready",
                |order| matches!(order, Order::Warm(volume) if volumes.contains(volume)),
                |_, heard| volumes.iter().all(|volume| heard.warm.contains(volume)),
            )
            .await;
        if warmed.is_err() {
            self.find_unreadable(&volumes).await;
        }
        warmed
    }

    /// Orders the storage server to let `volumes` go and waits until it
    /// has: each one's live layer frozen, whole in the pool and given up.
    async fn drop_volumes(&self, volumes: &[VolumeName]) -> anyhow::Result<()> {
        for volume in volumes {
            self.parts.link.order(Order::Drop(volume.clone()));
        }
        self.until(
            DROPPING,
            "its disks to be let go",
            |order| matches!(order, Order::Drop(volume) if volumes.contains(volume)),
            |_, heard| volumes.iter().all(|volume| heard.dropped.contains(volume)),
        )
        .await
    }

    /// Lets the disks of a machine that stopped go, so that no other worker
    /// opens them while this one still has them.
    async fn let_disks_go(&self, id: &MachineId, wanted: &Machine) -> anyhow::Result<()> {
        let volumes: Vec<VolumeName> = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        self.drop_volumes(&volumes)
            .await
            .context("the machine's disks are not let go yet")?;
        if let Some(entry) = lock(&self.held).0.get_mut(id) {
            entry.volumes.clear();
        }
        self.keep_held();
        Ok(())
    }

    async fn fetch(&self, point: &PointId) -> anyhow::Result<Saved> {
        if let Some(fetched) = self
            .parts
            .link
            .heard
            .read(|heard| heard.fetched.get(point).cloned())
        {
            return Ok(fetched);
        }
        self.parts.link.order(Order::Fetch {
            point: point.clone(),
            seen: false,
        });
        self.until(
            FETCHING,
            "the state of its point to come from the pool",
            |order| matches!(order, Order::Fetch { point: fetched, .. } if fetched == point),
            |_, heard| heard.fetched.contains_key(point),
        )
        .await?;
        self.parts
            .link
            .heard
            .read(|heard| heard.fetched.get(point).cloned())
            .ok_or_else(|| anyhow!("the state of {point} was fetched and is gone"))
    }

    /// Brings from the pool the assets `point`'s state was taken on, as a
    /// file on this worker.
    async fn fetch_seen(&self, point: &PointId) -> anyhow::Result<SeenFile> {
        self.parts.link.order(Order::Fetch {
            point: point.clone(),
            seen: true,
        });
        self.until(
            FETCHING,
            "the assets of its point to come from the pool",
            |order| matches!(order, Order::Fetch { point: fetched, .. } if fetched == point),
            |_, heard| heard.fetched.contains_key(point),
        )
        .await?;
        self.parts
            .link
            .heard
            .read(|heard| heard.seen.get(point).cloned())
            .ok_or_else(|| anyhow!("the pool keeps no assets beside the state of {point}"))
    }

    async fn find_unreadable(&self, volumes: &[VolumeName]) {
        let Some(maker) = self.parts.maker.clone() else {
            return;
        };
        let state = self.parts.cluster.state();
        let layers: BTreeSet<&LayerName> = volumes
            .iter()
            .filter_map(|volume| state.volumes.get(volume))
            .flat_map(|volume| &volume.frozen)
            .filter(|layer| state.images.contains(*layer))
            .collect();
        for layer in layers {
            let Some(found) = state.layers.get(layer).filter(|found| found.is_whole()) else {
                continue;
            };
            let (checking, layer, segments) =
                (maker.clone(), layer.clone(), found.segments.clone());
            let checked = tokio::task::spawn_blocking({
                let layer = layer.clone();
                move || checking.readability(&layer, &segments)
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|checked| checked);
            match checked {
                Ok(Readability::Readable) => {}
                Ok(Readability::Unreadable { why }) => {
                    tracing::warn!(%layer, why, "an image's layer cannot be read");
                    self.parts
                        .cluster
                        .register(Change::Unreadable { layer, why });
                }
                Err(error) => {
                    tracing::warn!(%layer, "cannot tell whether an image's layer can be read: {error:#}")
                }
            }
        }
    }

    async fn spare(&self) -> anyhow::Result<(PathBuf, Orders)> {
        loop {
            let popped = lock(&self.spares).pop();
            let Some(socket) = popped else {
                break;
            };
            let mut orders = crate::vmm::orders(&socket);
            let popped = guard::Taken::new(
                socket,
                Arc::clone(&self.parts.processes),
                Arc::clone(&self.gate),
            );
            let held = holding(&mut orders).await;
            let socket = popped.handed();
            match held {
                Ok(Holding::Nothing) => {
                    self.attach_vmm_telemetry(&socket, orders.clone());
                    return Ok((socket, orders));
                }
                Ok(Holding::Machine(..)) | Err(_) => {
                    tracing::warn!(socket = %socket.display(), "a spare vmm is not spare any more");
                }
            }
        }
        let socket = self.parts.paths.vmms.join(format!("{}.sock", fresh("vmm")));
        self.parts.processes.spawn(&socket)?;
        let spawned = guard::Taken::new(
            socket,
            Arc::clone(&self.parts.processes),
            Arc::clone(&self.gate),
        );
        let orders = crate::vmm::connect(spawned.socket()).await?;
        let socket = spawned.handed();
        self.attach_vmm_telemetry(&socket, orders.clone());
        Ok((socket, orders))
    }

    fn nets_of(&self, id: &MachineId, wanted: &Machine) -> Vec<(String, std::net::Ipv4Addr)> {
        wanted
            .shape
            .nets
            .iter()
            .filter_map(|net| {
                Some((
                    crate::vmm::tap_name(&self.parts.paths.taps, &id.0, &net.name.0),
                    net.address.parse().ok()?,
                ))
            })
            .collect()
    }

    /// Orders the storage server to save the layers of `taken` that are not
    /// whole yet. It is called only once the report that names them is
    /// registered, so the cluster never agrees one whole while nothing names
    /// it.
    /// Writes one sender's pages of a round into the machine's memory here,
    /// making its regions first when they are not made yet, and says how many
    /// bytes the call carried.
    async fn take_pages(
        self: &Arc<Self>,
        first: crate::proto::PageChunk,
        mut rest: tonic::Streaming<crate::proto::PageChunk>,
    ) -> anyhow::Result<u64> {
        let id = MachineId::from(first.machine.as_str());
        let round = first.round;
        let started = Instant::now();
        let over: BTreeSet<MemoryLayerName> = if round == 0 {
            first
                .over
                .split(',')
                .filter(|name| !name.is_empty())
                .map(MemoryLayerName::from)
                .collect()
        } else {
            BTreeSet::new()
        };
        self.receive(&id, &over).await?;
        if !over.is_empty()
            && let Some(receiving) = self.receiving.lock().await.get_mut(&id)
        {
            receiving.over.extend(over);
        }
        let memory = memory_name(&id);
        let mut bytes = 0;
        let mut next = Some(first);
        loop {
            let chunk = match next.take() {
                Some(chunk) => chunk,
                None => match rest.message().await? {
                    Some(chunk) => chunk,
                    None => break,
                },
            };
            bytes += lay(
                &self.parts.memory,
                &memory,
                chunk.at,
                chunk.data,
                chunk.zeros,
            )
            .await?;
        }
        tracing::info!(%id, round, bytes, took_us = started.elapsed().as_micros(), "a round's pages from one sender are held");
        Ok(bytes)
    }

    /// What a vmm is handed with a machine: the machine as the vmm sees it,
    /// fitted with its taps, its memory, its assets and, carried on, its
    /// state; and the services the machine is given.
    fn handed(
        &self,
        id: &MachineId,
        wanted: &Machine,
        taps: Vec<String>,
        state: Option<&Saved>,
    ) -> (vmm::TakeRequest, Vec<(String, PathBuf)>) {
        let services = self.guests.of(wanted.begin.as_deref());
        let request = vmm::TakeRequest {
            machine: Some(machine::Machine {
                id: id.0.clone(),
                cpus: wanted.shape.cpus,
                memory: wanted.shape.memory,
                most: Some(machine::Most {
                    cpus: wanted.most().cpus,
                    memory: wanted.most().memory,
                }),
                blocks: wanted
                    .disks
                    .iter()
                    .map(|disk| machine::Block {
                        name: disk.name.0.clone(),
                        volume: disk.volume.0.clone(),
                    })
                    .collect(),
                boot: Some(machine::Boot {
                    by: by(&wanted.boot).into(),
                    block: wanted.shape.boot.0.clone(),
                }),
                nets: wanted
                    .shape
                    .nets
                    .iter()
                    .map(|net| machine::Net {
                        name: net.name.0.clone(),
                        address: net.address.clone(),
                    })
                    .collect(),
            }),
            fittings: Some(vmm::Fittings {
                boot: Some(fitted_boot(&wanted.boot)),
                taps: wanted
                    .shape
                    .nets
                    .iter()
                    .zip(taps)
                    .map(|(net, tap)| vmm::Tap {
                        net: net.name.0.clone(),
                        tap,
                        largest: None,
                    })
                    .collect(),
                memory: Some(memory_name(id)),
                files: Vec::new(),
                state: state.map(|saved| vmm::Saved {
                    bytes: saved.0.clone(),
                }),
                seen: None,
                assets: crate::services::guest::with_parts(assets(&wanted.boot), &services),
            }),
        };
        (request, services)
    }

    /// The machine's regions here for its pages, made over the layers of its
    /// memory the pool has and this worker brought, and mapped into its
    /// memory at their places.
    async fn receive(
        self: &Arc<Self>,
        id: &MachineId,
        over: &BTreeSet<MemoryLayerName>,
    ) -> anyhow::Result<()> {
        let mut receiving = self.receiving.lock().await;
        if receiving.contains_key(id) {
            return Ok(());
        }
        if !lock(&self.expecting).contains_key(id) {
            bail!("no machine {id} is on its way here");
        }
        let started = Instant::now();
        let regions: Vec<Region> = self
            .parts
            .cluster
            .state()
            .machines
            .get(id)
            .map(|machine| machine.regions.clone())
            .unwrap_or_default();
        if regions.is_empty() {
            bail!("the cluster does not know the regions of machine {id}'s memory");
        }
        let under = |region: &Region| -> Vec<MemoryLayerName> {
            region.layers[..region.layers.len().saturating_sub(1)]
                .iter()
                .filter(|layer| !over.contains(*layer))
                .cloned()
                .collect()
        };
        let needed: BTreeSet<MemoryLayerName> = regions.iter().flat_map(under).collect();
        let brought = tokio::time::timeout(RECEIVING, async {
            loop {
                if !self.bring_lacking(id, &needed)? {
                    return anyhow::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        match brought {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => bail!(
                "the layers of machine {id}'s memory the pool has are not brought here within {} s",
                RECEIVING.as_secs()
            ),
        }
        let memory = memory_name(id);
        let mut made = Vec::new();
        for region in &regions {
            let own = MemoryLayerName::from(fresh(&id.0));
            let region_made = self
                .parts
                .memory
                .create(region.size, &under(region), &own)?;
            self.parts
                .memory
                .map(&region_made.name, &memory, region.at)?;
            made.push(HeldRegion {
                name: region_made.name,
                at: region.at,
                size: region.size,
                under: region_made.under,
                own: region_made.own,
            });
        }
        tracing::info!(%id, regions = made.len(), took_us = started.elapsed().as_micros(), "the regions for a coming machine's pages are made");
        let (prepared, told) = tokio::sync::watch::channel(None);
        receiving.insert(
            id.clone(),
            Receiving {
                regions: made,
                prepared: told,
                state: None,
                over: BTreeSet::new(),
            },
        );
        drop(receiving);
        let shared = Arc::clone(self);
        let id = id.clone();
        tokio::spawn(async move {
            let done = shared.prepare(&id).await;
            prepared.send_replace(Some(done));
        });
        Ok(())
    }

    /// Builds the vmm kept for a coming machine ahead as its vmm where it
    /// runs now says it is built, once its memory is made here: all of it
    /// but its state. Without that told, or with a vmm that cannot, the
    /// machine is taken and started at its carry-on as before.
    async fn prepare(&self, id: &MachineId) -> Prepared {
        let started = Instant::now();
        let kept = lock(&self.expecting).get(id).map(|expected| {
            (
                expected.built.clone(),
                expected.vmm.clone(),
                expected
                    .nets
                    .iter()
                    .map(|(tap, _)| tap.clone())
                    .collect::<Vec<_>>(),
            )
        });
        let (built, socket, taps) = match kept {
            Some((Some(built), Some(socket), taps)) => (built, socket, taps),
            Some((None, ..)) => {
                return Prepared::Not(
                    "the worker it moves from did not say how it is built".into(),
                );
            }
            Some((_, None, _)) | None => {
                return Prepared::Not("no vmm is kept for it".into());
            }
        };
        let Some(wanted) = self.parts.cluster.state().machines.get(id).cloned() else {
            return Prepared::Not("the cluster does not know it".into());
        };
        let (request, _) = self.handed(id, &wanted, taps, None);
        let prepared = async {
            let mut orders = crate::vmm::connect(&socket).await?;
            orders
                .prepare(vmm::PrepareRequest {
                    machine: request.machine,
                    fittings: request.fittings,
                    built: Some(built),
                })
                .await
                .map_err(anyhow::Error::from)
        }
        .await;
        match prepared {
            Ok(_) => {
                tracing::info!(%id, took_us = started.elapsed().as_micros(), "the vmm kept for a coming machine is built ahead: only its state is lacking");
                Prepared::Ready
            }
            Err(error) => {
                let unimplemented = error
                    .downcast_ref::<tonic::Status>()
                    .is_some_and(|status| status.code() == tonic::Code::Unimplemented);
                if unimplemented {
                    tracing::info!(%id, "its vmm cannot be built ahead; it is taken and started at its carry-on");
                    Prepared::Not("its vmm cannot be built ahead".to_owned())
                } else {
                    tracing::warn!(%id, "its vmm is not built ahead; it is taken and started at its carry-on: {error:#}");
                    Prepared::Failed(format!("its vmm is not built ahead: {error:#}"))
                }
            }
        }
    }

    /// Ends the vmm kept for a coming machine, which then is taken by
    /// another: one built ahead, or being built, maps the regions made for
    /// its pages.
    async fn end_kept(&self, id: &MachineId) {
        let kept = lock(&self.expecting)
            .get_mut(id)
            .and_then(|expected| expected.vmm.take());
        if let Some(socket) = kept
            && let Err(error) = async {
                self.gate.may_end()?;
                self.parts.processes.end(&socket, crate::vmm::ENDING).await
            }
            .await
        {
            tracing::warn!(%id, socket = %socket.display(), "the vmm kept for a coming machine does not end: {error:#}");
        }
    }

    /// Ends the vmm kept for a coming machine unless it was left as it was,
    /// so that the regions made for its pages can be let go.
    async fn unprepare(&self, id: &MachineId, received: &Receiving) {
        let untouched = matches!(&*received.prepared.borrow(), Some(Prepared::Not(_)));
        if !untouched {
            self.end_kept(id).await;
        }
    }

    /// Whether any of `layers` is still lacking here; each lacking one is
    /// ordered from the pool once this worker's view has it whole, and kept
    /// for the coming machine.
    fn bring_lacking(
        &self,
        id: &MachineId,
        layers: &BTreeSet<MemoryLayerName>,
    ) -> anyhow::Result<bool> {
        let state = self.parts.cluster.state();
        let node = self.node();
        let mut lacking = false;
        let mut ordered = Vec::new();
        for layer in layers {
            let here = match state.memory.get(layer) {
                Some(found) => found.here.contains(&node),
                None => self.parts.memory.held(layer).is_ok(),
            };
            if here {
                lock(&self.bringing).remove(layer);
                continue;
            }
            lacking = true;
            let Some(found) = state.memory.get(layer).filter(|found| found.whole) else {
                continue;
            };
            let under_way = lock(&self.bringing)
                .get(layer)
                .is_some_and(|since| since.elapsed() < BRINGING);
            if under_way {
                continue;
            }
            self.parts
                .memory
                .receive(layer, found.size)
                .context("its memory cannot be received from the pool")?;
            lock(&self.bringing).insert(layer.clone(), Instant::now());
            ordered.push(layer.clone());
        }
        if !ordered.is_empty() {
            tracing::info!(%id, layers = ?ordered, "layers of a coming machine's memory the rounds did not send are brought from the pool");
            if let Some(expected) = lock(&self.expecting).get_mut(id) {
                expected.layers.extend(ordered.iter().cloned());
            }
            self.parts.link.order(Order::Bring(ordered));
        }
        Ok(lacking)
    }

    /// Lets go of what was made here for a coming machine's pages.
    async fn stop_receiving(&self, id: &MachineId) {
        let Some(received) = self.receiving.lock().await.remove(id) else {
            return;
        };
        {
            let mut bringing = lock(&self.bringing);
            for layer in received.regions.iter().flat_map(|region| &region.under) {
                bringing.remove(layer);
            }
        }
        self.unprepare(id, &received).await;
        self.parts.memory.unmap(&memory_name(id));
        for region in &received.regions {
            let region = &region.name;
            if let Err(error) = self.parts.memory.remove(region) {
                tracing::warn!(%id, %region, "a region made for a coming machine's pages is not removed: {error:#}");
            }
        }
    }

    /// Takes the last of a moving machine while it is held still where it
    /// ran: its last pages written into its regions here, and its state kept
    /// for the carry-on. Says how long that took, in microseconds.
    async fn take_last(
        self: &Arc<Self>,
        first: crate::proto::LastChunk,
        mut rest: tonic::Streaming<crate::proto::LastChunk>,
    ) -> anyhow::Result<u64> {
        let started = Instant::now();
        let id = MachineId::from(first.machine.as_str());
        if first.state.is_empty() {
            bail!("the last of machine {id} carries no state");
        }
        self.receive(&id, &BTreeSet::new()).await?;
        let made = started.elapsed();
        let memory = memory_name(&id);
        let state = Saved(first.state.clone());
        let mut bytes = 0;
        let mut next = Some(first);
        loop {
            let chunk = match next.take() {
                Some(chunk) => chunk,
                None => match rest.message().await? {
                    Some(chunk) => chunk,
                    None => break,
                },
            };
            bytes += lay(
                &self.parts.memory,
                &memory,
                chunk.at,
                chunk.data,
                chunk.zeros,
            )
            .await?;
        }
        let written = started.elapsed();
        match self.receiving.lock().await.get_mut(&id) {
            Some(receiving) => receiving.state = Some(state),
            None => bail!("the move of machine {id} was called off while its last came"),
        }
        let ready = started.elapsed();
        tracing::info!(%id, bytes, regions_us = made.as_micros(), written_us = written.as_micros(), ready_us = ready.as_micros(), "the last of a moving machine is here: it is ready to run");
        Ok(u64::try_from(ready.as_micros()).unwrap_or(u64::MAX))
    }

    /// Answers a move's run once the machine runs here, or is paused here as
    /// it was wanted: in microseconds from being told.
    async fn runs_here(&self, id: &MachineId) -> anyhow::Result<u64> {
        let started = Instant::now();
        let node = self.node();
        let mut changes = self.parts.cluster.changes();
        let ran = tokio::time::timeout(RUNNING_HERE, async {
            loop {
                let here = self
                    .parts
                    .cluster
                    .state()
                    .machines
                    .get(id)
                    .is_some_and(|machine| {
                        machine.on.as_ref() == Some(&node)
                            && matches!(machine.phase, Phase::Running | Phase::Paused)
                    });
                if here {
                    return;
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        if ran.is_err() {
            bail!(
                "machine {id} does not run here within {} s of being told",
                RUNNING_HERE.as_secs()
            );
        }
        let ran = started.elapsed();
        match lock(&self.arrivals).remove(id) {
            Some(arrival) => tracing::info!(
                %id,
                ran_us = ran.as_micros(),
                told_to_seen_us = signed_us(started, arrival.seen),
                seen_to_ran_us = signed_us(arrival.seen, arrival.ran),
                restored = arrival.restored,
                "a moved machine runs here, as it was told"
            ),
            None => {
                tracing::info!(%id, ran_us = ran.as_micros(), "a moved machine runs here, as it was told");
            }
        }
        Ok(u64::try_from(ran.as_micros()).unwrap_or(u64::MAX))
    }

    /// The regions and the state of a machine whose last came straight, taken
    /// out of what was made for its pages, for its carry-on here.
    async fn last_here(&self, id: &MachineId) -> Option<(Saved, Vec<HeldRegion>, Prepared)> {
        let mut told = {
            let receiving = self.receiving.lock().await;
            let found = receiving.get(id)?;
            found.state.as_ref()?;
            found.prepared.clone()
        };
        let prepared = match tokio::time::timeout(PREPARING, told.wait_for(Option::is_some)).await {
            Ok(Ok(prepared)) => prepared
                .clone()
                .unwrap_or_else(|| Prepared::Not("its vmm was not built ahead".into())),
            Ok(Err(_)) => Prepared::Not("its vmm was not built ahead".into()),
            Err(_) => Prepared::Not(format!(
                "its vmm is not built ahead within {} s",
                PREPARING.as_secs()
            )),
        };
        let received = self.receiving.lock().await.remove(id)?;
        self.parts.memory.unmap(&memory_name(id));
        Some((received.state?, received.regions, prepared))
    }

    /// The regions a machine carried on here is made of, with what its pages
    /// sent straight stand for in place: each region made for its pages is
    /// frozen where it is, so that its own layer, which holds them, becomes a
    /// layer of its own here, and that layer takes the place in `regions` of
    /// the frozen layer of the worker it moved from whose pages round 0 sent.
    /// That layer is then not brought from the pool. Without one named, the
    /// regions made for its pages are let go, and `regions` stay as they are.
    async fn carry_rounds(&self, id: &MachineId, regions: &[Region]) -> Vec<Region> {
        let received = self.receiving.lock().await.remove(id);
        let Some(received) = received else {
            return regions.to_vec();
        };
        let started = Instant::now();
        self.unprepare(id, &received).await;
        self.parts.memory.unmap(&memory_name(id));
        let mut sent: BTreeMap<u64, MemoryLayerName> = BTreeMap::new();
        for HeldRegion {
            name: region, at, ..
        } in &received.regions
        {
            if !received.over.is_empty() {
                match self
                    .parts
                    .memory
                    .freeze(region, &MemoryLayerName::from(fresh(&id.0)))
                {
                    Ok(frozen) => {
                        if let Some(layer) = frozen.under.last() {
                            sent.insert(*at, layer.clone());
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%id, %region, "the pages sent straight are not kept: {error:#}");
                    }
                }
            }
            if let Err(error) = self.parts.memory.remove(region) {
                tracing::warn!(%id, %region, "a region made for a coming machine's pages is not removed: {error:#}");
            }
        }
        let regions: Vec<Region> = regions
            .iter()
            .map(|region| {
                let mut region = region.clone();
                if let Some(own) = sent.get(&region.at) {
                    region.layers = stood_in(&region.layers, &received.over, own);
                }
                region
            })
            .collect();
        tracing::info!(%id, layers = sent.len(), took_us = started.elapsed().as_micros(), "the pages sent straight stand in place of the layers they were sent from");
        regions
    }

    /// Has the storage server bring the state of `point`, which a machine
    /// handed over to this worker is carried on from, as soon as this
    /// worker's view has it kept, while the cluster has yet to agree that the
    /// machine is here. It only reads: the machine is taken and started once
    /// the move is agreed, and the start finds the state here already.
    async fn fetch_ahead(&self, id: &MachineId, point: &PointId) {
        let node = self.node();
        let mut changes = self.parts.cluster.changes();
        let ahead = tokio::time::timeout(FETCHING_AHEAD, async {
            loop {
                let state = self.parts.cluster.state();
                if state
                    .machines
                    .get(id)
                    .is_some_and(|machine| machine.on.as_ref() == Some(&node))
                {
                    return false;
                }
                if state
                    .points
                    .get(point)
                    .is_some_and(|found| found.kept_in_pool)
                {
                    return true;
                }
                if changes.changed().await.is_err() {
                    return false;
                }
            }
        })
        .await;
        if ahead == Ok(true)
            && self
                .parts
                .link
                .heard
                .read(|heard| !heard.fetched.contains_key(point))
        {
            tracing::info!(%id, %point, "the state of a machine handed over here is brought ahead of the agreed move");
            self.parts.link.order(Order::Fetch {
                point: point.clone(),
                seen: false,
            });
        }
    }

    fn save(&self, taken: &Taken) {
        let state = self.parts.cluster.state();
        for layer in taken.memory.iter().flat_map(|region| &region.layers) {
            let whole = state.memory.get(layer).is_some_and(|found| found.whole);
            if !whole && lock(&self.saving).insert(layer.clone()) {
                self.parts.link.order(Order::Save(layer.clone()));
            }
        }
    }
}

impl<C: Cluster, P: Processes> Hand<C, P> {
    async fn run(mut self, id: &MachineId, job: Job, state: &State) -> Back {
        let mut captured = Vec::new();
        let mut failed = false;
        match job {
            Job::Ask(asking) => {
                let waited = asking.since.elapsed();
                if waited > ASK_WAITED {
                    tracing::warn!(%id, waited_ms = waited.as_millis(), "a worker's request about the machine waited before it was taken up");
                }
                let answer = self.answer(asking.asked).await;
                let _ = asking
                    .answer
                    .send(answer.map_err(|error| format!("{error:#}")));
            }
            Job::Leave => {
                if let Err(error) = self.give_up_machine(id, Leaving::Leaves).await {
                    tracing::error!(%id, "{error:#}");
                }
            }
            Job::Reconcile { wanted, captures } => {
                let reconciled = match self.look(id).await {
                    Ok(()) => self.reconcile(state, id, &wanted).await,
                    Err(error) => Err(error),
                };
                match reconciled {
                    Ok(()) => {
                        if self
                            .running
                            .as_ref()
                            .map_or(Phase::Stopped, |running| running.phase)
                            == wanted.wanted
                        {
                            waiting::over(id, waiting::Source::Worker);
                        }
                    }
                    Err(error) if self.stopping.is_cancelled() && self.running.is_none() => {
                        tracing::info!(%id, "what the machine was waiting for is left: it is wanted stopped ({error:#})");
                        waiting::over(id, waiting::Source::Worker);
                    }
                    Err(error) => {
                        tracing::error!(%id, "{error:#}");
                        waiting::says(id, waiting::Source::Worker, format!("{error:#}"));
                        failed = true;
                    }
                }
                for (point, found) in captures {
                    use tracing::Instrument;
                    if self.running.is_none() {
                        break;
                    }
                    let triggered = self
                        .parts
                        .cluster
                        .triggered(&crate::triggers::Subject::Point(point.clone()), self.at)
                        .await
                        .or_else(|| self.triggered.clone());
                    let span = raft_linked(
                        tracing::info_span!(
                            parent: None,
                            "virtax.machine.capture",
                            otel.name = virtax_program::telemetry::metrics::spans::MACHINE_CAPTURE,
                            "virtax.machine.id" = %found.of,
                            "virtax.point.id" = %point,
                            "virtax.raft.position" = raft_position(triggered.as_ref(), self.at),
                        ),
                        triggered.as_ref(),
                    );
                    let started = Instant::now();
                    let outcome = self.capture(&point, &found).instrument(span).await;
                    crate::metered::operation(
                        crate::metered::Operation::Capture,
                        started,
                        crate::metered::Outcome::of(&outcome),
                    );
                    match outcome {
                        Ok(_) => {
                            tracing::info!(%point, machine = %found.of, "captured");
                            captured.push(point);
                        }
                        Err(error) => tracing::error!(%point, "{error:#}"),
                    }
                }
            }
        }
        Back {
            running: self.running.take(),
            captured,
            quiet: None,
            failed,
        }
    }

    /// Asks the machine's vmm what it holds, and how. A machine that booted
    /// again since it was last looked at, having restarted itself, keeps
    /// nothing inside as it was: init is told everything again, the guest
    /// services' files included.
    async fn look(&mut self, id: &MachineId) -> anyhow::Result<()> {
        let Some(running) = self.running.as_mut() else {
            return Ok(());
        };
        match holding(&mut running.orders).await {
            Ok(Holding::Machine(held, phase, has, boots, lost)) if held == *id => {
                running.phase = phase;
                running.has = has;
                say_lost(id, &lost);
                if boots != running.boots {
                    tracing::info!(%id, boots, "the machine restarted itself; init is told everything again");
                    running.boots = boots;
                    running.telling = None;
                    running.begun = Arc::new(AtomicBool::new(false));
                    running.library_checked = Arc::default();
                    running.given = Given::default();
                    running.altered = alter::Altered::default();
                }
            }
            Ok(_) => {
                tracing::warn!(%id, "the vmm no longer holds the machine");
                running.phase = Phase::Stopped;
            }
            Err(error) if crate::vmm::listened(&running.socket) => {
                bail!(
                    "its vmm does not say what it holds, but it is there: it is looked at again later ({error:#})"
                );
            }
            Err(error) => {
                tracing::warn!(%id, "the machine's vmm is gone: nothing listens on its socket ({error:#})");
                running.phase = Phase::Stopped;
            }
        }
        Ok(())
    }

    async fn answer(&mut self, asked: crate::peers::Asked) -> anyhow::Result<()> {
        use crate::peers::Asked;
        match asked {
            Asked::Expect {
                machine,
                from,
                built,
            } => self.expect(&machine, from, built).await,
            Asked::Bring(coming) => self.bring_coming(coming).await,
            Asked::Forget { machine, from } => {
                self.forget_coming(&machine, &from).await;
                Ok(())
            }
            Asked::Last(_) | Asked::Run { .. } => {
                bail!("a moving machine's last and its run are handled by tasks of their own")
            }
            Asked::Pages(_) => bail!("a machine's pages are written by a task of their own"),
        }
    }

    async fn expect(
        &mut self,
        id: &MachineId,
        from: NodeName,
        built: Option<vmm::AsBuilt>,
    ) -> anyhow::Result<()> {
        let state = self.parts.cluster.state();
        let machine = state
            .machines
            .get(id)
            .ok_or_else(|| anyhow!("no such machine {id} is on its way here"))?;
        if machine.moving.as_ref() != Some(&self.node()) {
            bail!("machine {id} is not being moved to this worker");
        }
        let earlier = lock(&self.expecting)
            .get(id)
            .map(|expected| expected.from.clone());
        match earlier {
            Some(earlier) if earlier == from => {
                tracing::info!(%id, %from, "a machine expected here already is expected again: nothing more is made for it");
                return Ok(());
            }
            Some(earlier) => self.forget_coming(id, &earlier).await,
            None => {}
        }
        let mut nets = Vec::new();
        for net in &machine.shape.nets {
            let tap = crate::vmm::tap_name(&self.parts.paths.taps, &id.0, &net.name.0);
            let address: std::net::Ipv4Addr = net
                .address
                .parse()
                .with_context(|| format!("net {} of {id} has no address", net.name))?;
            match &self.parts.network {
                Some(network) => {
                    network
                        .lock()
                        .expect("the network is not poisoned")
                        .tap(&tap.parse()?, address)?;
                }
                None => self.parts.processes.make_tap(&tap)?,
            }
            nets.push((tap, address));
        }
        let (socket, mut orders) = self.spare().await?;
        let held = orders
            .hold(vmm::HoldRequest {
                taps: nets.iter().map(|(tap, _)| tap.clone()).collect(),
            })
            .await;
        if let Err(status) = held {
            lock(&self.spares).push(socket);
            bail!("a vmm does not hold the taps of {id}: {}", status.message());
        }
        tracing::info!(%id, %from, "a machine is expected here: a vmm holds its taps");
        let under: Vec<MemoryLayerName> = machine
            .regions
            .iter()
            .flat_map(|region| region.layers[..region.layers.len().saturating_sub(1)].iter())
            .filter(|layer| self.parts.memory.held(layer).is_err())
            .filter(|layer| state.memory.get(*layer).is_some_and(|found| found.whole))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        lock(&self.expecting).insert(
            id.clone(),
            Expected {
                from,
                built,
                nets,
                vmm: Some(socket),
                layers: BTreeSet::new(),
            },
        );
        if !under.is_empty() {
            let started = Instant::now();
            self.bring(Some(id), &under)
                .await
                .context("the layers of its memory the pool has are not brought here")?;
            tracing::info!(%id, layers = under.len(), took_ms = started.elapsed().as_millis(), "the layers of an expected machine's memory the pool has are brought here ahead of its rounds");
            if let Some(expected) = lock(&self.expecting).get_mut(id) {
                expected.layers.extend(under);
            }
        }
        Ok(())
    }

    async fn bring_coming(&mut self, coming: crate::proto::Coming) -> anyhow::Result<()> {
        let id = MachineId::from(coming.machine.as_str());
        let Some(nets) = lock(&self.expecting)
            .get(&id)
            .map(|expected| expected.nets.clone())
        else {
            bail!("no machine {id} is on its way here");
        };
        let state = self.parts.cluster.state();
        let carried_from_last = coming.handed_over
            && self
                .receiving
                .lock()
                .await
                .get(&id)
                .is_some_and(|received| received.state.is_some());
        let layers: Vec<MemoryLayerName> = coming
            .memory
            .iter()
            .map(|layer| MemoryLayerName::from(layer.as_str()))
            .filter(|layer| {
                !carried_from_last && state.memory.get(layer).is_some_and(|found| found.whole)
            })
            .collect();
        if carried_from_last && !coming.memory.is_empty() {
            tracing::info!(%id, layers = coming.memory.len(), "a machine whose last came straight is carried on from the pages sent: the layers of its point are not brought");
        }
        self.bring(Some(&id), &layers).await?;
        if let Some(expected) = lock(&self.expecting).get_mut(&id) {
            expected.layers.extend(layers.iter().cloned());
        }
        if !coming.handed_over {
            tracing::info!(%id, layers = layers.len(), from = %coming.from, "a round of a coming machine is here; its packets still go where it runs");
            return Ok(());
        }
        if !coming.point.is_empty() {
            let shared = Arc::clone(&self.shared);
            let point = PointId::from(coming.point.as_str());
            let coming_id = id.clone();
            tokio::spawn(async move { shared.fetch_ahead(&coming_id, &point).await });
        }
        let Some(network) = self.parts.network.clone() else {
            return Ok(());
        };
        let at = virtax_network::Position(self.parts.cluster.position());
        let mut network = network.lock().expect("the network is not poisoned");
        if let Some(connections) = &coming.connections {
            network.carry(
                &crate::peers::connections_of(connections),
                Duration::from_millis(coming.left_behind_ms),
            )?;
        }
        for (tap, address) in &nets {
            network.moved(
                *address,
                &virtax_network::Place::Here { tap: tap.parse()? },
                at,
            )?;
        }
        tracing::info!(%id, layers = layers.len(), "what of a coming machine is in the pool is here, and its packets come here");
        Ok(())
    }

    async fn forget_coming(&mut self, id: &MachineId, from: &NodeName) {
        let removed = lock(&self.expecting).remove(id);
        if let Some(socket) = removed.as_ref().and_then(|expected| expected.vmm.as_ref())
            && let Err(error) = async {
                self.gate.may_end()?;
                self.parts.processes.end(socket, crate::vmm::ENDING).await
            }
            .await
        {
            tracing::warn!(socket = %socket.display(), "the vmm held for a machine that is not coming does not end: {error:#}");
        }
        self.stop_receiving(id).await;
        let Some(expected) = removed else {
            return;
        };
        {
            let mut bringing = lock(&self.bringing);
            for layer in &expected.layers {
                bringing.remove(layer);
            }
        }
        let back = self.parts.cluster.worker_at(from);
        for (tap, address) in &expected.nets {
            match &self.parts.network {
                Some(network) => {
                    let mut network = network.lock().expect("the network is not poisoned");
                    if let Some(worker) = back {
                        let at = virtax_network::Position(self.parts.cluster.position());
                        if let Err(error) =
                            network.moved(*address, &virtax_network::Place::On { worker }, at)
                        {
                            tracing::warn!(%id, %address, "the net is not sent back: {error:#}");
                        }
                    }
                    if let Err(error) = tap.parse().and_then(|tap| network.untap(&tap)) {
                        tracing::warn!(%tap, "the tap stays: {error:#}");
                    }
                }
                None => self.parts.processes.remove_tap(tap),
            }
        }
        tracing::info!(%id, from = %expected.from, "a machine that was on its way here is not coming");
    }

    async fn reconcile(
        &mut self,
        state: &State,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<()> {
        let local = self.running.as_ref().map(|running| running.phase);
        if wanted.wanted != Phase::Hibernated || !self.called_off(state, id) {
            lock(&self.called_off).remove(id);
        }
        use tracing::Instrument;
        let machine_span =
            |name: &'static str, extra_point: Option<&PointId>, extra_node: Option<&NodeName>| {
                let triggered = self.triggered.as_ref();
                let pos = raft_position(triggered, self.at);
                let span = match (extra_point, extra_node) {
                    (Some(point), _) => tracing::info_span!(
                        parent: None,
                        "virtax.machine",
                        otel.name = name,
                        "virtax.machine.id" = %id,
                        "virtax.point.id" = %point,
                        "virtax.raft.position" = pos,
                    ),
                    (None, Some(node)) => tracing::info_span!(
                        parent: None,
                        "virtax.machine",
                        otel.name = name,
                        "virtax.machine.id" = %id,
                        "virtax.node.name" = %node,
                        "virtax.raft.position" = pos,
                    ),
                    (None, None) => tracing::info_span!(
                        parent: None,
                        "virtax.machine",
                        otel.name = name,
                        "virtax.machine.id" = %id,
                        "virtax.raft.position" = pos,
                    ),
                };
                raft_linked(span, triggered)
            };
        match (local, wanted.wanted) {
            (None, Phase::Running | Phase::Paused) => {
                let (span_name, op) = match &wanted.from {
                    Some(_) => (
                        virtax_program::telemetry::metrics::spans::MACHINE_CARRY_ON,
                        crate::metered::Operation::CarryOn,
                    ),
                    None => (
                        virtax_program::telemetry::metrics::spans::MACHINE_START,
                        crate::metered::Operation::Start,
                    ),
                };
                let span = machine_span(span_name, wanted.from.as_ref(), None);
                let started = Instant::now();
                let stopping = self.stopping.clone();
                let res = async {
                    unless_stopped(&stopping, self.start(state, id, wanted)).await?;
                    if wanted.wanted == Phase::Running {
                        self.tell(id, wanted);
                    }
                    match wanted.wanted {
                        Phase::Paused => {
                            if self.running.as_ref().map(|running| running.phase)
                                != Some(Phase::Paused)
                            {
                                self.order(Steer::Pause).await?;
                            }
                            self.report(id, Phase::Paused);
                        }
                        _ if self.reached(wanted) => self.report(id, wanted.wanted),
                        _ => {}
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .instrument(span)
                .await;
                crate::metered::operation(op, started, crate::metered::Outcome::of(&res));
                res?;
            }
            (None, Phase::Stopped) => {
                let holds = lock(&self.held)
                    .0
                    .get(id)
                    .is_some_and(|held| !held.regions.is_empty() || !held.taps.is_empty());
                if holds {
                    self.give_up_machine(id, Leaving::Stays).await?;
                }
                if wanted.phase != Phase::Stopped || wanted.on.as_ref() == Some(&self.node()) {
                    self.let_disks_go(id, wanted).await?;
                    self.report(id, Phase::Stopped);
                }
            }
            (None, Phase::Hibernated) => {
                if matches!(wanted.phase, Phase::Running | Phase::Paused) {
                    self.no_vmm_to_hibernate(state, id, wanted).await?;
                }
            }
            (Some(Phase::Stopped | Phase::Hibernated), _) => {
                self.give_up_machine(id, Leaving::Stays).await?;
                self.let_disks_go(id, wanted).await?;
                self.report(id, Phase::Stopped);
            }
            (Some(phase), Phase::Stopped) => {
                let span = machine_span(
                    virtax_program::telemetry::metrics::spans::MACHINE_STOP,
                    None,
                    None,
                );
                let started = Instant::now();
                let res = async {
                    let gently = wanted.gently.filter(|_| phase == Phase::Running);
                    let stopped = match gently {
                        Some(grace) => self.stop_gently(id, grace, wanted.begin.is_some()).await,
                        None => false,
                    };
                    if !stopped {
                        self.end_now(id).await?;
                    }
                    self.give_up_machine(id, Leaving::Stays).await?;
                    self.let_disks_go(id, wanted).await?;
                    self.report(id, Phase::Stopped);
                    Ok::<_, anyhow::Error>(())
                }
                .instrument(span)
                .await;
                crate::metered::operation(
                    crate::metered::Operation::Stop,
                    started,
                    crate::metered::Outcome::of(&res),
                );
                res?;
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), Phase::Hibernated)
                if lock(&self.called_off).contains_key(id) =>
            {
                if phase == Phase::Running {
                    self.alter(state, id, wanted).await;
                    self.tell(id, wanted);
                }
            }
            (Some(_), Phase::Hibernated) => {
                let span = machine_span(
                    virtax_program::telemetry::metrics::spans::MACHINE_HIBERNATE,
                    None,
                    None,
                );
                let started = Instant::now();
                let res = self.hibernate(state, id).instrument(span).await;
                crate::metered::operation(
                    crate::metered::Operation::Hibernate,
                    started,
                    crate::metered::Outcome::of(&res),
                );
                res?;
            }
            (Some(Phase::Running), Phase::Paused) => {
                let span = machine_span(
                    virtax_program::telemetry::metrics::spans::MACHINE_PAUSE,
                    None,
                    None,
                );
                let started = Instant::now();
                let res = async {
                    self.order(Steer::Pause).await?;
                    self.report(id, Phase::Paused);
                    Ok::<_, anyhow::Error>(())
                }
                .instrument(span)
                .await;
                crate::metered::operation(
                    crate::metered::Operation::Pause,
                    started,
                    crate::metered::Outcome::of(&res),
                );
                res?;
            }
            (Some(Phase::Paused), Phase::Running) => {
                let span = machine_span(
                    virtax_program::telemetry::metrics::spans::MACHINE_RESUME,
                    None,
                    None,
                );
                let started = Instant::now();
                let res = async {
                    self.warm(&wanted.disks)
                        .await
                        .context("its disks are not ready to be resumed on")?;
                    self.order(Steer::Resume).await?;
                    self.alter(state, id, wanted).await;
                    self.tell(id, wanted);
                    if self.reached(wanted) {
                        self.report(id, Phase::Running);
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .instrument(span)
                .await;
                crate::metered::operation(
                    crate::metered::Operation::Resume,
                    started,
                    crate::metered::Outcome::of(&res),
                );
                res?;
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), wanted_phase)
                if phase == wanted_phase
                    && wanted
                        .moving
                        .as_ref()
                        .is_some_and(|to| *to != self.shared.node()) =>
            {
                let to = wanted.moving.clone().expect("the machine is moving");
                let span = machine_span(
                    virtax_program::telemetry::metrics::spans::MACHINE_MOVE,
                    None,
                    Some(&to),
                );
                let started = Instant::now();
                let res = self.move_out(id, wanted, &to).instrument(span).await;
                crate::metered::operation(
                    crate::metered::Operation::Move,
                    started,
                    crate::metered::Outcome::of(&res),
                );
                res?;
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), _) => {
                if phase == Phase::Running {
                    self.alter(state, id, wanted).await;
                    self.tell(id, wanted);
                }
                if wanted.phase != phase && (phase == Phase::Paused || self.reached(wanted)) {
                    self.report(id, phase);
                }
                if wanted.phase == phase {
                    self.keep_short(state, id).await;
                }
            }
        }
        Ok(())
    }

    /// Keeps the memory of `id` short: a region with more than `longest`
    /// layers has the run of them that only this machine has merged into
    /// one, which the pool is given. The cluster learns of the merged layer
    /// beside the ones it replaces first, and in their place once the pool
    /// has it; the replaced ones are forgotten here. A merge cut short, by a
    /// restart or a failure, is finished first, from the chain as the host
    /// module has it and the regions as the cluster has them.
    async fn keep_short(&mut self, state: &State, id: &MachineId) {
        if lock(&self.merge_failed)
            .get(id)
            .is_some_and(|since| since.elapsed() < MERGE_AGAIN)
        {
            return;
        }
        let done = match self.agree_chain(state, id).await {
            Ok(true) => self.merge_one(state, id).await,
            Ok(false) => Ok(()),
            Err(error) => Err(error),
        };
        match done {
            Ok(()) => {
                lock(&self.merge_failed).remove(id);
            }
            Err(error) => {
                tracing::warn!(%id, "the layers of its memory are not merged: {error:#}");
                lock(&self.merge_failed).insert(id.clone(), Instant::now());
            }
        }
    }

    async fn merge_one(&mut self, state: &State, id: &MachineId) -> anyhow::Result<()> {
        let Some(held) = lock(&self.held).0.get(id).cloned() else {
            return Ok(());
        };
        let Some((region, run)) = held
            .regions
            .iter()
            .filter(|region| region.under.len() + 1 > self.longest)
            .map(|region| (region, mergeable(state, id, &region.under)))
            .find(|(_, run)| !run.is_empty())
        else {
            return Ok(());
        };
        let merged = MemoryLayerName::from(fresh(&id.0));
        let made = self
            .parts
            .memory
            .merge(&region.name, &run, &merged)
            .context("the host module does not merge them")?;
        if let Some(entry) = lock(&self.held).0.get_mut(id) {
            for found in entry
                .regions
                .iter_mut()
                .filter(|found| found.name == region.name)
            {
                found.under.clone_from(&made.under);
            }
        }
        self.keep_held();
        tracing::info!(%id, region = %region.name, %merged, layers = run.len(), "layers of the machine's memory are merged into one");
        for layer in &run {
            if let Err(error) = self.parts.memory.forget(layer) {
                tracing::warn!(%id, %layer, "a layer of memory merged into another is not forgotten: {error:#}");
            }
        }
        let state = self.parts.cluster.state();
        self.agree_chain(&state, id).await.map(|_| ())
    }

    /// Brings the regions the cluster has of `id` to the chain the host
    /// module has, so that they always read as a chain the pool can give:
    /// a layer here that the pool does not have yet is named beside the
    /// layers it replaced, put into the pool, and only then named in their
    /// place; a layer the cluster names that is no longer here is dropped.
    /// Says whether the two agree, which is when a merge may begin.
    async fn agree_chain(&mut self, state: &State, id: &MachineId) -> anyhow::Result<bool> {
        let Some(held) = lock(&self.held).0.get(id).cloned() else {
            return Ok(false);
        };
        let Some(machine) = state.machines.get(id) else {
            return Ok(false);
        };
        let here: Vec<Region> = held.regions.iter().map(HeldRegion::region).collect();
        if machine.regions == here {
            return Ok(true);
        }
        let named: BTreeSet<&MemoryLayerName> =
            here.iter().flat_map(|region| &region.layers).collect();
        let replaced: Vec<MemoryLayerName> = machine
            .regions
            .iter()
            .flat_map(|region| &region.layers)
            .filter(|layer| !named.contains(layer))
            .cloned()
            .collect();
        let unsaved: Vec<MemoryLayerName> = held
            .regions
            .iter()
            .flat_map(|region| &region.under)
            .filter(|layer| !state.memory.get(*layer).is_some_and(|found| found.whole))
            .cloned()
            .collect();
        if !unsaved.is_empty() {
            let agreed: BTreeSet<&MemoryLayerName> = machine
                .regions
                .iter()
                .flat_map(|region| &region.layers)
                .collect();
            if unsaved.iter().any(|layer| !agreed.contains(layer)) {
                let beside: Vec<Region> = held
                    .regions
                    .iter()
                    .map(|region| {
                        let mut beside = region.clone();
                        if let Some(at) = region
                            .under
                            .iter()
                            .position(|layer| unsaved.contains(layer))
                        {
                            beside
                                .under
                                .splice(at + 1..at + 1, replaced.iter().cloned());
                        }
                        beside.region()
                    })
                    .collect();
                self.parts.cluster.register(Change::Regions {
                    machine: id.clone(),
                    regions: beside,
                });
            }
            for layer in &unsaved {
                if lock(&self.saving).insert(layer.clone()) {
                    self.parts.link.order(Order::Save(layer.clone()));
                }
            }
            self.until(
                SAVING,
                "its merged layer of memory to be in the pool",
                |order| matches!(order, Order::Save(layer) if unsaved.contains(layer)),
                |state, _| {
                    unsaved
                        .iter()
                        .all(|layer| state.memory.get(layer).is_some_and(|found| found.whole))
                },
            )
            .await?;
        }
        self.parts.cluster.register(Change::Regions {
            machine: id.clone(),
            regions: here,
        });
        for layer in &replaced {
            if let Err(error) = self.parts.memory.forget(layer) {
                tracing::warn!(%id, %layer, "a layer of memory merged into another is not forgotten: {error:#}");
            }
        }
        Ok(false)
    }

    fn reached(&self, wanted: &Machine) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.reached(wanted))
    }

    fn tell(&mut self, id: &MachineId, wanted: &Machine) {
        let told = match self.told(wanted) {
            Some(Ok(told)) => told,
            Some(Err(error)) => {
                tracing::error!(%id, "{error:#}");
                return;
            }
            None => return,
        };
        let (Some(begin), Some(running)) = (&wanted.begin, self.running.as_mut()) else {
            return;
        };
        let missing =
            crate::services::guest::missing(id, &self.shared.guests, begin, &running.given);
        if missing.is_empty()
            && running
                .telling
                .as_ref()
                .is_some_and(|telling| telling.told == told)
        {
            return;
        }
        let gaining = crate::services::guest::gaining(
            id,
            running.orders.clone(),
            missing,
            Arc::clone(&running.given),
        );
        let telling = crate::inside::tell(id.0.clone(), running.socket.clone(), told.clone());
        let (after, mut told_orders, machine) = (
            Arc::clone(&running.after),
            running.orders.clone(),
            id.clone(),
        );
        let library = self
            .shared
            .library
            .clone()
            .filter(|_| !running.library_checked.load(Ordering::Acquire));
        let library_checked = Arc::clone(&running.library_checked);
        let begun = Arc::clone(&running.begun);
        let beginning = Arc::clone(&running.beginning);
        let answered = Arc::new(AtomicBool::new(false));
        let answering = Arc::clone(&answered);
        let report =
            (wanted.wanted == Phase::Running && wanted.phase != Phase::Running).then(|| {
                (
                    Arc::clone(&self.shared.parts.cluster),
                    Change::Transition {
                        machine: id.clone(),
                        to: Phase::Running,
                        on: self.shared.parts.cluster.node().clone(),
                    },
                )
            });
        let telling_span = {
            use opentelemetry::trace::TraceContextExt;
            use tracing_opentelemetry::OpenTelemetrySpanExt;
            let within = tracing::Span::current().context();
            match within.span().span_context().is_valid() {
                true => {
                    let span = tracing::info_span!(
                        parent: None,
                        "virtax.machine.begin",
                        otel.name = "virtax.machine.begin",
                        "virtax.machine.id" = %id,
                    );
                    let _ = span.set_parent(within);
                    span
                }
                false => tracing::Span::none(),
            }
        };
        let task = tokio::spawn(async move {
            use tracing::Instrument;
            async move {
            gaining.await;
            telling.await;
            beginning.answered();
            answering.store(true, Ordering::Release);
            if let Some(library) = library {
                match crate::services::library::ensure(&machine, &mut told_orders, &library).await {
                    Ok(_) => library_checked.store(true, Ordering::Release),
                    Err(error) => {
                        tracing::warn!(%machine, "the machine's init library could not be checked: {error:#}");
                    }
                }
            }
            let moment = after.lock().ok().and_then(|mut after| after.take());
            if let Some(moment) = moment {
                crate::services::hooks::tell(&machine, &mut told_orders, moment).await;
            }
            begun.store(true, Ordering::Release);
            if let Some((cluster, running)) = report {
                cluster.register(running);
            }
            }
            .instrument(telling_span)
            .await;
        })
        .abort_handle();
        running.telling = Some(Telling {
            told,
            answered,
            since: Instant::now(),
            task,
        });
    }

    async fn order(&mut self, order: Steer) -> anyhow::Result<()> {
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
        let busy = match order {
            Steer::Pause => running
                .orders
                .pause(vmm::PauseRequest {})
                .await
                .map_err(refused("pause"))?,
            Steer::Resume => running
                .orders
                .resume(vmm::ResumeRequest {})
                .await
                .map_err(refused("resume"))?,
            Steer::Stop { power_button } => running
                .orders
                .stop(vmm::StopRequest {
                    grace: power_button.map(|grace| grace.as_secs_f64()),
                })
                .await
                .map_err(refused("stop"))?,
        };
        running.phase = phase(busy.into_inner().phase)?;
        Ok(())
    }

    /// Waits, at most [`HANDED`], until this worker's view of the cluster
    /// shows `done`; the machine `id` says meanwhile that it waits for
    /// `what`.
    async fn in_view(
        &self,
        id: Option<&MachineId>,
        what: &str,
        done: impl Fn(&State) -> bool,
    ) -> anyhow::Result<()> {
        if done(&self.parts.cluster.state()) {
            return Ok(());
        }
        if let Some(id) = id {
            waiting::says(id, waiting::Source::Worker, format!("it waits for {what}"));
        }
        self.until(HANDED, what, |_| false, |state, _| done(state))
            .await
    }

    /// The state of `point`, once this worker's view shows it kept: a
    /// storage server that answers that it is not whole yet is asked again,
    /// for [`HANDED`] at most.
    async fn fetch_whole(&self, id: Option<&MachineId>, point: &PointId) -> anyhow::Result<Saved> {
        self.in_view(id, "its point's state to be in the pool", |state| {
            state
                .points
                .get(point)
                .is_some_and(|found| found.kept_in_pool)
        })
        .await?;
        let since = Instant::now();
        loop {
            match self.fetch(point).await {
                Ok(kept) => return Ok(kept),
                Err(error)
                    if error.downcast_ref::<Refused>().is_some() && since.elapsed() < HANDED =>
                {
                    tracing::warn!(%point, "the state of the point is not read yet; it is read again: {error:#}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn bring(
        &mut self,
        id: Option<&MachineId>,
        layers: &[MemoryLayerName],
    ) -> anyhow::Result<()> {
        let node = self.node();
        let memory = Arc::clone(&self.parts.memory);
        self.in_view(id, "its memory to be in the pool", |state| {
            layers.iter().all(|layer| match state.memory.get(layer) {
                Some(found) => found.here.contains(&node) || found.whole,
                None => memory.held(layer).is_ok(),
            })
        })
        .await?;
        let shared = Arc::clone(&self.shared);
        let progress = move || {
            let (done, all) = brought(
                &shared.parts.cluster.state(),
                shared.parts.memory.as_ref(),
                layers,
                &node,
            );
            format!(
                "its memory is being brought from the pool: {} of {} GiB",
                gib(done),
                gib(all)
            )
        };
        let since = Instant::now();
        let bringing = async {
            loop {
                let brought = self.bring_once(layers).await;
                match brought {
                    Err(error)
                        if error.downcast_ref::<Refused>().is_some()
                            && since.elapsed() < HANDED =>
                    {
                        tracing::warn!(
                            "a layer of memory is not brought yet; it is ordered again: {error:#}"
                        );
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    brought => return brought,
                }
            }
        };
        match id {
            Some(id) => saying(id, bringing, progress).await,
            None => bringing.await,
        }
    }

    async fn bring_once(&mut self, layers: &[MemoryLayerName]) -> anyhow::Result<()> {
        let node = self.node();
        self.uses(layers.iter().cloned());
        let listed = self.parts.cluster.state();
        for layer in layers.iter().filter(|layer| {
            listed
                .memory
                .get(*layer)
                .is_some_and(|found| found.here.contains(&node))
                && self.parts.memory.held(layer).is_err()
        }) {
            tracing::info!(%layer, "a layer of memory the cluster lists here is not in the host module: it is brought again");
            self.parts.cluster.register(Change::Gone {
                layer: layer.clone(),
                on: node.clone(),
            });
        }
        let state = self.parts.cluster.state();
        let state = &state;
        let lacking: Vec<(MemoryLayerName, u64)> = layers
            .iter()
            .filter_map(|layer| match state.memory.get(layer) {
                Some(found) if found.here.contains(&node) => None,
                Some(found) if found.whole => Some(Ok((layer.clone(), found.size))),
                Some(_) => Some(Err(anyhow!(
                    "its memory is neither on this worker nor in the pool yet"
                ))),
                None if self.parts.memory.held(layer).is_ok() => None,
                None => Some(Err(anyhow!("a part of its memory is known nowhere"))),
            })
            .collect::<anyhow::Result<_>>()?;
        if lacking.is_empty() {
            return Ok(());
        }
        self.uses(lacking.iter().map(|(layer, _)| layer.clone()));
        let names: Vec<MemoryLayerName> = lacking.iter().map(|(layer, _)| layer.clone()).collect();
        let mut ordered = Vec::new();
        for (layer, size) in &lacking {
            let under_way = lock(&self.bringing)
                .get(layer)
                .is_some_and(|since| since.elapsed() < BRINGING);
            if under_way {
                tracing::info!(%layer, "a layer of memory is being brought already; it is waited for, not ordered again");
                continue;
            }
            let received = self
                .parts
                .memory
                .receive(layer, *size)
                .with_context(|| String::from("its memory cannot be received from the pool"))?;
            if received == Received::HeldAlready {
                tracing::info!(%layer, "a layer of memory is here already from an earlier try; it is brought again whole");
            }
            lock(&self.bringing).insert(layer.clone(), Instant::now());
            ordered.push(layer.clone());
        }
        if !ordered.is_empty() {
            self.parts.link.order(Order::Bring(ordered));
        }
        let brought = self
            .until(
                BRINGING,
                "its memory to come from the pool",
                |order| matches!(order, Order::Bring(brought) if brought.iter().any(|layer| names.contains(layer))),
                |state, _| {
                    names.iter().all(|layer| {
                        state
                            .memory
                            .get(layer)
                            .is_some_and(|found| found.here.contains(&node))
                    })
                },
            )
            .await;
        if brought.is_ok()
            || brought
                .as_ref()
                .is_err_and(|error| error.downcast_ref::<Refused>().is_some())
        {
            let mut bringing = lock(&self.bringing);
            for layer in &names {
                bringing.remove(layer);
            }
        }
        brought
    }

    async fn start(
        &mut self,
        state: &State,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<()> {
        let seen = Instant::now();
        let mut adopted = None;
        let mut prepared = None;
        let from = match &wanted.from {
            Some(point) => {
                self.in_view(Some(id), &format!("point {point} to be taken"), |state| {
                    state
                        .points
                        .get(point)
                        .is_some_and(|found| found.taken.is_some())
                })
                .await
                .with_context(|| {
                    format!("it starts from point {point}, which has not been taken")
                })?;
                let mut taken = self
                    .parts
                    .cluster
                    .state()
                    .points
                    .get(point)
                    .and_then(|found| found.taken.clone())
                    .ok_or_else(|| {
                        anyhow!("it starts from point {point}, which has not been taken yet")
                    })?;
                match self.last_here(id).await {
                    Some((last, regions, ready)) => {
                        taken.state = last;
                        adopted = Some(self.adopt(id, wanted, regions)?);
                        prepared = Some(ready);
                    }
                    None if taken.on != self.shared.node() => {
                        taken.state = self.fetch_whole(Some(id), point).await?;
                    }
                    None => {}
                }
                Some(taken)
            }
            None => None,
        };
        if let Err(error) = self.warm(&wanted.disks).await {
            if adopted.is_some() {
                self.shared.end_kept(id).await;
                self.give_up_machine(id, Leaving::Stays).await?;
            }
            return Err(error);
        }
        for disk in &wanted.disks {
            if let Some(live) = state
                .volumes
                .get(&disk.volume)
                .and_then(|volume| volume.live.clone())
            {
                lock(&self.lives).insert(disk.volume.clone(), live);
            }
        }
        let straight = adopted.is_some();
        let held = match adopted {
            Some(held) => held,
            None => self.make_or_bring(id, wanted, from.as_ref()).await?,
        };
        let restored = match (&prepared, &from) {
            (Some(Prepared::Ready), Some(taken)) => {
                match self.restore(id, wanted, &taken.state).await {
                    Ok(running) => Some(running),
                    Err(error) => {
                        tracing::warn!(%id, "the vmm built ahead for the machine does not run it; it is taken and started instead: {error:#}");
                        None
                    }
                }
            }
            (Some(Prepared::Not(why)), _) => {
                tracing::info!(%id, "the machine is taken and started: {why}");
                None
            }
            (Some(Prepared::Failed(why)), _) => {
                tracing::info!(%id, "the machine is taken and started by another vmm: {why}");
                self.shared.end_kept(id).await;
                None
            }
            _ => None,
        };
        let restored_here = restored.is_some();
        let taken = match restored {
            Some(running) => Ok(running),
            None => {
                self.take(
                    id,
                    wanted,
                    from.as_ref()
                        .zip(wanted.from.as_ref())
                        .map(|(taken, point)| (point, &taken.state)),
                )
                .await
            }
        };
        match taken {
            Ok(running) => {
                if let Ok(mut after) = running.after.lock() {
                    *after = crate::services::hooks::after_start(state, id, wanted.from.as_ref());
                }
                self.sockets_insert(id, &running.socket);
                self.running = Some(running);
                if straight {
                    let ran = Instant::now();
                    tracing::info!(%id, seen_to_ran_us = signed_us(seen, ran), restored = restored_here, "a machine whose last came straight runs here");
                    lock(&self.shared.arrivals).insert(
                        id.clone(),
                        Arrival {
                            seen,
                            ran,
                            restored: restored_here,
                        },
                    );
                }
                self.parts.cluster.register(Change::Regions {
                    machine: id.clone(),
                    regions: held.regions.iter().map(HeldRegion::region).collect(),
                });
                tracing::info!(%id, "the machine runs");
                Ok(())
            }
            Err(error) => {
                self.give_up_machine(id, Leaving::Stays).await?;
                Err(error)
            }
        }
    }

    /// The machine's regions made here for its start: over the layers of
    /// the point it starts from, brought from the pool when this worker lacks
    /// them, with what its pages sent straight stand in place of; or one empty
    /// region of its memory's size.
    async fn make_or_bring(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        from: Option<&Taken>,
    ) -> anyhow::Result<HeldMachine> {
        let regions: Vec<Region> = match from {
            Some(taken) => self.carry_rounds(id, &taken.memory).await,
            None => {
                self.stop_receiving(id).await;
                vec![Region {
                    at: 0,
                    size: wanted.most().memory,
                    layers: Vec::new(),
                }]
            }
        };
        if from.is_some() {
            let layers: Vec<MemoryLayerName> = regions
                .iter()
                .flat_map(|region| region.layers.iter().cloned())
                .collect();
            self.bring(Some(id), &layers).await?;
        }
        match self.make(id, wanted, &regions) {
            Ok(held) => Ok(held),
            Err(error) => {
                self.give_up_machine(id, Leaving::Stays).await?;
                Err(error)
            }
        }
    }

    /// Takes as the machine's own the regions made here for its pages, which
    /// hold its memory as its last left it, mapped into its memory already.
    fn adopt(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        regions: Vec<HeldRegion>,
    ) -> anyhow::Result<HeldMachine> {
        {
            let mut held = lock(&self.held);
            let entry = held.0.entry(id.clone()).or_default();
            entry.volumes = wanted
                .disks
                .iter()
                .map(|disk| disk.volume.clone())
                .collect();
            entry.regions.extend(regions);
        }
        for net in &wanted.shape.nets {
            self.tap(id, net)?;
        }
        let held = lock(&self.held).0.get(id).cloned().unwrap_or_default();
        self.keep_held();
        Ok(held)
    }

    fn make(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        regions: &[Region],
    ) -> anyhow::Result<HeldMachine> {
        lock(&self.held).0.entry(id.clone()).or_default().volumes = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        let memory = memory_name(id);
        for region in regions {
            let own = MemoryLayerName::from(fresh(&id.0));
            let made = self
                .parts
                .memory
                .create(region.size, &region.layers, &own)?;
            lock(&self.held)
                .0
                .entry(id.clone())
                .or_default()
                .regions
                .push(HeldRegion {
                    name: made.name.clone(),
                    at: region.at,
                    size: region.size,
                    under: made.under,
                    own: made.own,
                });
            self.parts.memory.map(&made.name, &memory, region.at)?;
        }
        for net in &wanted.shape.nets {
            self.tap(id, net)?;
        }
        let held = lock(&self.held).0.get(id).cloned().unwrap_or_default();
        self.keep_held();
        Ok(held)
    }

    /// Runs a moved machine in the vmm built ahead for it: its disks joined,
    /// its processors and devices set from its state, and let run, or left
    /// paused as it was wanted. A vmm that does not is ended.
    async fn restore(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        state: &Saved,
    ) -> anyhow::Result<Running> {
        let socket = lock(&self.expecting)
            .get_mut(id)
            .and_then(|expected| expected.vmm.take())
            .ok_or_else(|| anyhow!("no vmm was built ahead for it"))?;
        let socket = guard::Taken::new(
            socket,
            Arc::clone(&self.parts.processes),
            Arc::clone(&self.gate),
        );
        let started = Instant::now();
        let restored = async {
            let mut orders = crate::vmm::connect(socket.socket()).await?;
            let busy = orders
                .restore(vmm::RestoreRequest {
                    state: state.0.clone(),
                    paused: (wanted.wanted == Phase::Paused).then_some(true),
                })
                .await
                .map_err(refused("restore the machine"))?
                .into_inner();
            Ok::<_, anyhow::Error>((orders, busy))
        }
        .await;
        let (orders, busy) = match restored {
            Ok(restored) => restored,
            Err(error) => {
                socket.end().await?;
                return Err(error);
            }
        };
        let phase = phase(busy.phase)?;
        let socket = socket.handed();
        tracing::info!(%id, restored_us = started.elapsed().as_micros(), "the moved machine runs in the vmm built ahead for it");
        let services = self.shared.guests.of(wanted.begin.as_deref());
        Ok(Running {
            socket,
            orders,
            phase,
            has: busy
                .holding
                .as_ref()
                .map(alter::Has::from)
                .unwrap_or_default(),
            boots: busy.boots,
            altered: alter::Altered::default(),
            telling: None,
            begun: Arc::new(AtomicBool::new(true)),
            beginning: Arc::new(crate::metered::Beginning::since(None)),
            given: Arc::new(Mutex::new(
                services.into_iter().map(|(service, _)| service).collect(),
            )),
            after: After::default(),
            library_checked: Arc::default(),
        })
    }

    async fn take(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        from: Option<(&PointId, &Saved)>,
    ) -> anyhow::Result<Running> {
        let state = from.map(|(_, state)| state);
        let carried_on = state.is_some();
        let held_for_it = lock(&self.expecting)
            .get_mut(id)
            .and_then(|expected| expected.vmm.take());
        let (socket, mut orders) = match held_for_it {
            Some(socket) => {
                let socket = guard::Taken::new(
                    socket,
                    Arc::clone(&self.parts.processes),
                    Arc::clone(&self.gate),
                );
                let orders = crate::vmm::connect(socket.socket()).await?;
                (socket, orders)
            }
            None => {
                let (socket, orders) = self.spare().await?;
                (
                    guard::Taken::new(
                        socket,
                        Arc::clone(&self.parts.processes),
                        Arc::clone(&self.gate),
                    ),
                    orders,
                )
            }
        };
        let taps = lock(&self.held)
            .0
            .get(id)
            .map(|held| held.taps.clone())
            .unwrap_or_default();
        let (request, services) = self.shared.handed(id, wanted, taps, state);
        let machine_kind = match (&wanted.boot, &wanted.begin) {
            (_, Some(_)) => crate::metered::MachineKind::Oci,
            (Boot::Firmware { .. }, None) => crate::metered::MachineKind::Efi,
            (Boot::Kernel { .. }, None) => crate::metered::MachineKind::Kernel,
        };
        let mut begin_started_at = None;
        let started = async {
            let took = orders.take(request.clone()).await;
            let took = match (took, from) {
                (Err(status), Some((point, _))) => {
                    match virtax_program::failure_detail::<vmm::OtherAssets>(&status, OTHER_ASSETS) {
                        Some(other) => {
                            tracing::info!(%id, %point, taken = other.taken, handed = ?other.handed, "this worker cannot show the machine the assets its state was taken on; they are brought from the pool");
                            let seen = self.fetch_seen(point).await.with_context(|| {
                                format!(
                                    "the machine's state was taken on the assets {}, which this worker does not have ({})",
                                    other.taken,
                                    other.handed.as_deref().map_or_else(
                                        || "it has none".to_owned(),
                                        |handed| format!("its own are {handed}")
                                    )
                                )
                            })?;
                            tracing::info!(%id, %point, assets = seen.assets, file = %seen.file.display(), "the assets the machine's state was taken on came from the pool; the vmm is handed them");
                            let mut request = request;
                            if let Some(fittings) = request.fittings.as_mut() {
                                fittings.seen = Some(vmm::Seen {
                                    assets: seen.assets,
                                    file: seen.file.display().to_string(),
                                });
                            }
                            orders.take(request).await
                        }
                        None => Err(status),
                    }
                }
                (took, _) => took,
            };
            took.map_err(refused("take the machine"))?;
            let vmm_start_at = Instant::now();
            if wanted.begin.is_some() {
                begin_started_at = Some(vmm_start_at);
            }
            let start_res = orders
                .start(vmm::StartRequest {
                    paused: (wanted.wanted == Phase::Paused).then_some(true),
                })
                .await;
            let outcome = crate::metered::Outcome::of(&start_res);
            crate::metered::vmm_started(vmm_start_at, machine_kind, outcome);
            if outcome == crate::metered::Outcome::Error && wanted.begin.is_some() {
                crate::metered::begun(vmm_start_at, outcome);
            }
            let busy = start_res
                .map_err(refused("start the machine"))?
                .into_inner();
            Ok::<_, anyhow::Error>((
                phase(busy.phase)?,
                busy.holding
                    .as_ref()
                    .map(alter::Has::from)
                    .unwrap_or_default(),
                busy.boots,
            ))
        }
        .await;
        match started {
            Ok((phase, has, boots)) => Ok(Running {
                socket: socket.handed(),
                orders,
                phase,
                has,
                boots,
                altered: alter::Altered::default(),
                telling: None,
                begun: Arc::new(AtomicBool::new(carried_on)),
                beginning: Arc::new(crate::metered::Beginning::since(begin_started_at)),
                given: Arc::new(Mutex::new(
                    services.into_iter().map(|(service, _)| service).collect(),
                )),
                after: After::default(),
                library_checked: Arc::default(),
            }),
            Err(error) => {
                socket.end().await?;
                Err(error)
            }
        }
    }

    async fn held_still(
        &mut self,
        id: &MachineId,
        point: &PointId,
        kept: &Kept,
    ) -> anyhow::Result<Taken> {
        let state = self.parts.cluster.state();
        let found = state
            .machines
            .get(id)
            .ok_or_else(|| anyhow!("no such machine {id}"))?
            .clone();
        let held = lock(&self.held)
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("it has no memory on this worker"))?;
        let made = state
            .points
            .get(point)
            .map(|known| known.disks.clone())
            .unwrap_or_default();
        let lives: Vec<(VolumeName, LayerName)> = found
            .disks
            .iter()
            .map(|disk| {
                let named = match made.is_empty() {
                    true => None,
                    false => state
                        .volumes
                        .get(&disk.volume)
                        .and_then(|volume| volume.live.clone()),
                };
                (
                    disk.volume.clone(),
                    named.unwrap_or_else(|| LayerName::from(fresh(&disk.volume.0))),
                )
            })
            .collect();
        if self.still.is_none() {
            self.still = Some(self.shared.gate.hold(id)?);
        }
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
        let was = running.phase;
        if was == Phase::Running && found.begin.is_some() {
            crate::services::hooks::tell(
                id,
                &mut running.orders,
                virtax_init_proto::init::Hook::BeforeCapture,
            )
            .await;
        }
        if was == Phase::Running {
            running
                .orders
                .pause(vmm::PauseRequest {})
                .await
                .map_err(refused("pause"))?;
        }
        let memory = self.shared.parts.memory.clone();
        let still = async {
            let saved = running
                .orders
                .save(vmm::SaveRequest {})
                .await
                .map_err(refused("save"))?
                .into_inner();
            let seen = seen_now(Some(&*running)).await;
            let mut frozen = Vec::new();
            for region in &held.regions {
                let own = MemoryLayerName::from(fresh(&id.0));
                frozen.push(memory.freeze(&region.name, &own).map_err(freeze_failed)?);
            }
            anyhow::Ok((saved, frozen, seen))
        }
        .await;
        let resume = |kept: &Kept| was == Phase::Running && *kept == Kept::ForCallers;
        let (saved, frozen, seen) = match still {
            Ok(still) => still,
            Err(error) => {
                if was == Phase::Running {
                    running
                        .orders
                        .resume(vmm::ResumeRequest {})
                        .await
                        .map_err(refused("resume"))?;
                }
                return Err(error);
            }
        };
        for (volume, live) in &lives {
            self.parts.link.order(Order::Freeze {
                volume: volume.clone(),
                live: live.clone(),
            });
        }
        let waited = self
            .until(
                FREEZING,
                "its disks to be frozen",
                |order| matches!(order, Order::Freeze { live, .. } if lives.iter().any(|(_, ours)| ours == live)),
                |_, heard| {
                    lives
                        .iter()
                        .all(|(volume, live)| heard.frozen.get(volume) == Some(live))
                },
            )
            .await;
        if waited.is_err() || resume(kept) {
            let running = self
                .running
                .as_mut()
                .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
            if was == Phase::Running {
                running
                    .orders
                    .resume(vmm::ResumeRequest {})
                    .await
                    .map_err(refused("resume"))?;
            }
        }
        if let Some(entry) = lock(&self.held).0.get_mut(id) {
            for (region, made) in entry.regions.iter_mut().zip(&frozen) {
                region.under.clone_from(&made.under);
                region.own = made.own.clone();
            }
        }
        self.keep_held();
        waited?;
        let taken = Taken {
            on: self.shared.node(),
            state: Saved(saved.bytes),
            memory: held
                .regions
                .iter()
                .zip(&frozen)
                .map(|(region, made)| Region {
                    at: region.at,
                    size: region.size,
                    layers: made.under.clone(),
                })
                .collect(),
            disks: found
                .disks
                .iter()
                .map(|disk| Disk {
                    name: disk.name.clone(),
                    volume: made
                        .iter()
                        .find(|known| known.name == disk.name)
                        .map_or_else(
                            || VolumeName::from(format!("{point}.{}", disk.name)),
                            |known| known.volume.clone(),
                        ),
                })
                .collect(),
        };
        self.parts.cluster.register(Change::Taken {
            point: point.clone(),
            machine: id.clone(),
            taken: taken.clone(),
        });
        let node = self.shared.node();
        for layer in taken
            .memory
            .iter()
            .flat_map(|region| &region.layers)
            .collect::<BTreeSet<_>>()
        {
            self.parts.cluster.register(Change::Here {
                layer: layer.clone(),
                on: node.clone(),
            });
        }
        self.save(&taken);
        self.keep(point, &taken, seen).await;
        let regions = lock(&self.held)
            .0
            .get(id)
            .map(|entry| entry.regions.iter().map(HeldRegion::region).collect());
        if let Some(regions) = regions {
            self.parts.cluster.register(Change::Regions {
                machine: id.clone(),
                regions,
            });
        }
        Ok(taken)
    }

    async fn capture(&mut self, point: &PointId, found: &Point) -> anyhow::Result<Taken> {
        self.held_still(&found.of, point, &found.kept).await
    }

    /// Orders the storage server to keep `point`'s state, once the cluster
    /// has agreed that the point was taken, so that the worker can answer
    /// for it when the storage server asks: this worker's own report of the
    /// taking, still on its way, is not enough.
    async fn keep(&self, point: &PointId, taken: &Taken, seen: Option<SeenFile>) {
        if taken.state.0.is_empty() {
            tracing::error!(%point, "a point's state is not kept without its bytes");
            return;
        }
        let cluster = Arc::clone(&self.parts.cluster);
        let agreed = self
            .until(
                KNOWING,
                "the cluster to agree that its point was taken",
                |_| false,
                |_, _| {
                    cluster
                        .agreed()
                        .points
                        .get(point)
                        .is_some_and(|found| found.taken.is_some())
                },
            )
            .await;
        if let Err(error) = agreed {
            tracing::warn!(%point, "the point's state is not kept yet: {error:#}");
            return;
        }
        lock(&self.sent).insert(point.clone(), taken.state.clone());
        self.parts.link.order(Order::Keep {
            point: point.clone(),
            state: taken.state.clone(),
            seen,
        });
    }

    /// Hibernates `id` into a point of its own. The machine's region and vmm
    /// are given up only once the point's state and every layer of its memory
    /// are in the pool; until then it stays held, paused, and says why.
    async fn hibernate(&mut self, state: &State, id: &MachineId) -> anyhow::Result<()> {
        let (point, taken) = state
            .points
            .iter()
            .find(|(_, point)| point.of == *id && point.kept == Kept::ForTheMachineAlone)
            .map(|(point, found)| (point.clone(), found.taken.clone()))
            .unwrap_or_else(|| (PointId::from(fresh(&id.0)), None));
        let taken = match taken {
            Some(mut taken) => {
                let kept = state
                    .points
                    .get(&point)
                    .is_some_and(|found| found.kept_in_pool)
                    || self
                        .parts
                        .link
                        .heard
                        .read(|heard| heard.kept.contains(&point));
                if self
                    .running
                    .as_ref()
                    .is_none_or(|running| running.phase != Phase::Paused)
                {
                    let error = anyhow!("it has run on since its state was taken");
                    return self.call_off(state, id, &point, &error).await;
                }
                let sent = lock(&self.sent).get(&point).cloned();
                match sent {
                    Some(sent) => taken.state = sent,
                    None => {
                        let stopping = self.stopping.clone();
                        match unless_stopped(&stopping, self.state_again()).await {
                            Ok(again) => taken.state = again,
                            Err(error) if stopping.is_cancelled() => return Err(error),
                            Err(error) => return self.call_off(state, id, &point, &error).await,
                        }
                    }
                }
                if !kept {
                    tracing::info!(%id, %point, "the hibernation's state is not kept yet; the storage server is ordered to keep it");
                    let seen = seen_now(self.running.as_ref()).await;
                    self.keep(&point, &taken, seen).await;
                }
                taken
            }
            None => {
                self.held_still(id, &point, &Kept::ForTheMachineAlone)
                    .await?
            }
        };
        let layers: Vec<MemoryLayerName> = taken
            .memory
            .iter()
            .flat_map(|region| region.layers.iter().cloned())
            .collect();
        let ordered = |order: &Order| {
            matches!(order, Order::Save(layer) if layers.contains(layer))
                || matches!(order, Order::Keep { point: kept, .. } if *kept == point)
        };
        let kept = |state: &State, heard: &Heard| {
            heard.kept.contains(&point)
                || state
                    .points
                    .get(&point)
                    .is_some_and(|found| found.kept_in_pool)
        };
        let shared = Arc::clone(&self.shared);
        let said_layers = layers.clone();
        saying(
            id,
            unless_stopped(
                &self.stopping,
                self.until(
                    SAVING,
                    "its memory and state to be in the pool",
                    ordered,
                    |state, heard| {
                        layers.iter().all(|layer| {
                            heard.saved.contains(layer)
                                || state.memory.get(layer).is_some_and(|held| held.whole)
                        }) && kept(state, heard)
                    },
                ),
            ),
            || {
                let (done, all) = saved(
                    &shared.parts.cluster.state(),
                    shared.parts.memory.as_ref(),
                    &shared.parts.link.heard.read(|heard| heard.saving.clone()),
                    &said_layers,
                );
                format!(
                    "it waits for its memory to be saved in the pool: {} of {} GiB",
                    gib(done),
                    gib(all)
                )
            },
        )
        .await
        .context(
            "the machine stays held here, paused, until its hibernation is safe in the pool",
        )?;
        let (agreed, read) = tokio::join!(
            saying(
                id,
                unless_stopped(
                    &self.stopping,
                    self.until(
                        SAVING,
                        "the cluster to agree that its memory and state are in the pool",
                        ordered,
                        |state, heard| {
                            layers
                                .iter()
                                .all(|layer| state.memory.get(layer).is_some_and(|held| held.whole))
                                && kept(state, heard)
                        },
                    ),
                ),
                || String::from(
                    "it waits for the cluster to agree that its memory and state are in the pool"
                ),
            ),
            unless_stopped(&self.stopping, self.read_back(id, &point, &taken.state)),
        );
        agreed.context(
            "the machine stays held here, paused, until its hibernation is safe in the pool",
        )?;
        if let Err(error) = read {
            if self.stopping.is_cancelled() {
                return Err(error);
            }
            return self.call_off(state, id, &point, &error).await;
        }
        self.give_up_machine(id, Leaving::Leaves).await?;
        lock(&self.sent).remove(&point);
        self.report(id, Phase::Hibernated);
        Ok(())
    }

    /// A machine wanted hibernated that has no vmm here though the cluster
    /// has it running or paused. Its own hibernation, when one is in the
    /// pool, is what it is: it is reported hibernated, and its memory is
    /// safe. One whose state is not kept yet is waited for. Only a machine
    /// with no hibernation of its own at all has lost its memory, and that is
    /// said, never only reported as a stop.
    async fn no_vmm_to_hibernate(
        &mut self,
        state: &State,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<()> {
        let own: Vec<&Point> = state
            .points
            .values()
            .filter(|point| {
                point.of == *id && point.kept == Kept::ForTheMachineAlone && point.taken.is_some()
            })
            .collect();
        if own.iter().any(|point| point.kept_in_pool) {
            tracing::warn!(%id, "the machine has no vmm here and its hibernation is kept in the pool: it is hibernated");
            self.give_up_machine(id, Leaving::Leaves).await?;
            self.report(id, Phase::Hibernated);
            return Ok(());
        }
        if !own.is_empty() {
            bail!("its hibernation waits for its state to be kept in the pool");
        }
        let why = "its memory is lost: it has no vmm on this worker and no hibernation of it is in the pool";
        tracing::error!(%id, "{why}");
        self.parts.cluster.register(Change::Stayed {
            machine: id.clone(),
            why: why.to_owned(),
            doing: crate::state::Doing::Hibernation,
            point: None,
        });
        self.give_up_machine(id, Leaving::Stays).await?;
        self.let_disks_go(id, wanted).await?;
        self.report(id, Phase::Stopped);
        bail!("{why}")
    }

    /// Reads back the state the storage server says it keeps for `point`:
    /// a machine is given up only once its hibernation's state comes back
    /// from the pool as the bytes its vmm gave.
    async fn read_back(&self, id: &MachineId, point: &PointId, sent: &Saved) -> anyhow::Result<()> {
        if sent.0.is_empty() {
            bail!("no state was taken for it");
        }
        let kept = self.fetch_whole(Some(id), point).await?;
        if kept != *sent {
            bail!(
                "what the pool keeps for its point {point} is {} bytes, not the {} bytes saved",
                kept.0.len(),
                sent.0.len()
            );
        }
        Ok(())
    }

    /// The state of the machine, taken again from its vmm, which still holds
    /// it paused as its hibernation left it. The bytes are never in the
    /// cluster's state, so a hibernation that is carried on and that this
    /// worker did not send them for itself, as after a restart, takes them
    /// again; the vmm is given [`STATE_AGAIN`] to give them.
    async fn state_again(&mut self) -> anyhow::Result<Saved> {
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| anyhow!("it has no vmm on this worker any more"))?;
        if running.phase != Phase::Paused {
            bail!("it has run on since its state was taken");
        }
        let since = Instant::now();
        loop {
            let left = STATE_AGAIN.saturating_sub(since.elapsed());
            let why =
                match tokio::time::timeout(left, running.orders.save(vmm::SaveRequest {})).await {
                    Ok(Ok(saved)) if !saved.get_ref().bytes.is_empty() => {
                        return Ok(Saved(saved.into_inner().bytes));
                    }
                    Ok(Ok(_)) => "its vmm gave it empty".to_owned(),
                    Ok(Err(status)) => format!("its vmm did not give it: {}", status.message()),
                    Err(_) => format!(
                        "its vmm did not give it within {} seconds",
                        STATE_AGAIN.as_secs()
                    ),
                };
            if since.elapsed() + ASKING >= STATE_AGAIN {
                bail!(why);
            }
            tracing::warn!("the machine's state is asked of its vmm again: {why}");
            tokio::time::sleep(ASKING).await;
        }
    }

    /// Whether the hibernation of `id` that this worker called off is still
    /// the one the cluster has: its point is still there. Once the cluster
    /// has dropped it, a wish to hibernate the machine is a new one, though
    /// the wish never read otherwise in between.
    fn called_off(&self, state: &State, id: &MachineId) -> bool {
        lock(&self.called_off)
            .get(id)
            .is_some_and(|point| state.points.contains_key(point))
    }

    /// Calls off the hibernation of `id`, whose state could not be taken
    /// again: the machine goes on as the cluster last knew it, running or
    /// paused, and the cluster is told, once, that the hibernation is called
    /// off and why; by that the wish goes back to that phase and the
    /// hibernation's point is dropped. Nothing else is reported of it: the
    /// machine's phase in the cluster never changed while it was held, and a
    /// second report that calls it off could land after a new wish to
    /// hibernate and undo it.
    async fn call_off(
        &mut self,
        state: &State,
        id: &MachineId,
        point: &PointId,
        why: &anyhow::Error,
    ) -> anyhow::Result<()> {
        let before = state
            .machines
            .get(id)
            .map_or(Phase::Running, |machine| machine.phase);
        self.look(id).await?;
        let paused = self
            .running
            .as_ref()
            .is_some_and(|running| running.phase == Phase::Paused);
        if before == Phase::Running && paused {
            self.order(Steer::Resume).await?;
        }
        let said = format!("its state could not be saved: {why}");
        self.parts.cluster.register(Change::Stayed {
            machine: id.clone(),
            why: said.clone(),
            doing: crate::state::Doing::Hibernation,
            point: Some(point.clone()),
        });
        lock(&self.called_off).insert(id.clone(), point.clone());
        crate::metered::called_off(crate::metered::CalledOff::Hibernate);
        tracing::warn!(%id, "the hibernation is called off: {why:#}");
        bail!("its hibernation was called off: {said}")
    }

    async fn move_out(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
    ) -> anyhow::Result<()> {
        let point = PointId::from(fresh(&id.0));
        self.progress(id, to, crate::progress::Step::Preparing);
        let built = self.as_built().await;
        if let Some(mut peer) = self.parts.cluster.peer(to) {
            let since = Instant::now();
            let expected = loop {
                let expected = tokio::time::timeout(
                    EXPECTING,
                    peer.expect(crate::proto::ExpectRequest {
                        machine: id.0.clone(),
                        from: self.shared.node().0,
                        built: built.clone(),
                    }),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(tonic::Status::deadline_exceeded(format!(
                        "it did not say within {} s that it expects the machine",
                        EXPECTING.as_secs()
                    )))
                });
                match expected {
                    Err(status)
                        if status.code() == tonic::Code::Unavailable
                            && since.elapsed() < REACHING =>
                    {
                        tracing::info!(%id, %to, "the worker it moves to does not answer yet; it is asked again: {}", status.message());
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    expected => break expected,
                }
            };
            if let Err(status) = expected {
                let why = format!("{to} does not expect the machine: {}", status.message());
                tracing::warn!(%id, %to, "the move is called off: {why}");
                self.stay(id, wanted, to, &why, None).await;
                return Ok(());
            }
        }
        let rounds = match self.move_way {
            virtax_cluster::configuration::MoveWay::Straight => self.rounds(id, wanted, to).await,
            virtax_cluster::configuration::MoveWay::Pool => {
                tracing::info!(%id, %to, way = "pool", "the machine moves through the pool, with no rounds, as this worker's configuration says: the move goes to the switch");
                Ok(Vec::new())
            }
        };
        let left = match rounds {
            Ok(left) => left,
            Err(why) => {
                let why = format!("{why:#}");
                tracing::warn!(%id, %to, "the move is called off: {why}");
                self.stay(id, wanted, to, &why, None).await;
                return Ok(());
            }
        };
        let still = Instant::now();
        self.progress(id, to, crate::progress::Step::SwitchingOver);
        tracing::info!(%id, %to, "moving the machine: it is held still");
        let handed = match self.hand_over(id, wanted, to, &point, still, left).await {
            Ok(handed) => handed,
            Err(why) => {
                tracing::warn!(%id, %to, "the move is called off: {why:#}");
                self.stay(id, wanted, to, &format!("{why:#}"), Some(&point))
                    .await;
                return Ok(());
            }
        };
        let moved_on = self
            .until(
                MOVING_ON,
                "the worker the machine moved to to run it",
                |_| false,
                |state, _| {
                    state.machines.get(id).is_some_and(|machine| {
                        machine.on.as_ref() == Some(to) && machine.phase == wanted.wanted
                    })
                },
            )
            .await;
        let held = still.elapsed();
        self.progress(
            id,
            to,
            match &moved_on {
                Ok(()) => crate::progress::Step::Done {
                    held_still_ms: u64::try_from(handed.held.as_millis()).unwrap_or(u64::MAX),
                },
                Err(error) => crate::progress::Step::Failed {
                    why: format!("the machine moved but does not run there yet: {error:#}"),
                },
            },
        );
        if moved_on.is_ok()
            && let Some(still) = self.still.as_mut()
        {
            still.ran_there();
        }
        match &moved_on {
            Ok(()) => tracing::info!(
                %id,
                %to,
                held_ms = held.as_millis(),
                frozen_ms = handed.frozen.as_millis(),
                saved_ms = handed.saved.as_millis(),
                dropped_ms = handed.dropped.as_millis(),
                agreed_ms = handed.agreed.as_millis(),
                "the machine moved and runs there"
            ),
            Err(error) => {
                tracing::warn!(%id, %to, "the machine moved but does not run there yet: {error:#}")
            }
        }
        self.give_up_machine(id, Leaving::Leaves).await
    }

    async fn hand_over(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        point: &PointId,
        still: Instant,
        left: Vec<straight::Run>,
    ) -> anyhow::Result<Handed> {
        let at_most = wanted.held_still_at_most.unwrap_or(STILL_AFTER);
        let taken = self
            .held_still(id, point, &Kept::ForTheMachineAlone)
            .await?;
        let frozen = still.elapsed();
        let layers: Vec<MemoryLayerName> = taken
            .memory
            .iter()
            .flat_map(|region| region.layers.iter().cloned())
            .collect();
        let shared = Arc::clone(&self.shared);
        let progress = || {
            let (done, all) = saved(
                &shared.parts.cluster.state(),
                shared.parts.memory.as_ref(),
                &shared.parts.link.heard.read(|heard| heard.saving.clone()),
                &layers,
            );
            format!("{} of {} GiB", gib(done), gib(all))
        };
        let peer = self.parts.cluster.peer(to);
        let mut last = None;
        if let Some(peer) = &peer {
            let held = lock(&self.held)
                .0
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow!("it has no memory on this worker"))?;
            let memory = self.parts.memory.clone();
            let carried: u64 = left.iter().map(|run| run.len).sum();
            let mut runs = left;
            let mut written_since = 0;
            for region in &held.regions {
                for (from, len) in memory
                    .written(&region.name, region.size)
                    .context("the host module does not say what the machine wrote last")?
                {
                    written_since += len;
                    runs.push(straight::Run {
                        at: region.at + from,
                        len,
                    });
                }
            }
            tracing::info!(%id, %to, carried_bytes = carried, written_bytes = written_since, "the last carries what the rounds left and what was written since");
            let reader = memory
                .reader(&memory_name(id))
                .context("the machine's memory cannot be read to be sent")?;
            let collected = still.elapsed();
            let (sent, ready_us) = tokio::time::timeout(
                at_most.saturating_sub(still.elapsed()),
                straight::send_last(
                    peer,
                    reader,
                    straight::units(&runs),
                    &id.0,
                    taken.state.0.clone(),
                ),
            )
            .await
            .map_err(|_| {
                anyhow!(
                    "{to} did not take the last of the machine within {} s; it runs on here",
                    at_most.as_secs_f64()
                )
            })??;
            last = Some((collected, sent, ready_us, still.elapsed()));
            self.until(
                at_most.saturating_sub(still.elapsed()),
                "its point to be taken in the cluster",
                |_| false,
                |state, _| {
                    state
                        .points
                        .get(point)
                        .is_some_and(|found| found.taken.is_some())
                },
            )
            .await
            .with_context(|| {
                format!(
                    "its point was not taken in the cluster within the {} s a moving machine may be held still; it runs on here",
                    at_most.as_secs_f64()
                )
            })?;
        } else {
            saying(
                id,
                self.until(
                    at_most.saturating_sub(still.elapsed()),
                    "its memory and state to be in the pool",
                    |order| {
                        matches!(order, Order::Save(layer) if layers.contains(layer))
                            || matches!(order, Order::Keep { point: kept, .. } if kept == point)
                    },
                    |state, heard| {
                        layers
                            .iter()
                            .all(|layer| state.memory.get(layer).is_some_and(|held| held.whole))
                            && heard.kept.contains(point)
                    },
                ),
                || format!("it is held still while its memory and state are saved in the pool: {}", progress()),
            )
            .await
            .with_context(|| {
                format!(
                    "its memory and state did not reach the pool within the {} s a moving machine may be held still ({} saved): the pool is too slow for a move now, and the move can be tried again",
                    at_most.as_secs_f64(),
                    progress()
                )
            })?;
        }
        let saved = still.elapsed();
        let volumes: Vec<VolumeName> = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        self.drop_volumes(&volumes)
            .await
            .context("the machine's disks are not let go in time; the move is called off")?;
        let dropped = still.elapsed();
        if dropped > at_most {
            bail!(
                "it would be held still {:.1} s, more than the {} s a moving machine may be: saving its memory and state took {:.1} s and letting its disks go {:.1} s; the pool is too slow for a move now, and the move can be tried again",
                dropped.as_secs_f64(),
                at_most.as_secs_f64(),
                saved.saturating_sub(frozen).as_secs_f64(),
                dropped.saturating_sub(saved).as_secs_f64()
            );
        }
        tokio::time::timeout(
            at_most.saturating_sub(dropped),
            self.send_ahead(id, wanted, to, &layers, &volumes, point),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "{to} did not take the machine within {} s; it runs on here (its disks were let go after {:.1} s), and the move can be tried again",
                at_most.as_secs_f64(),
                dropped.as_secs_f64()
            )
        })??;
        self.parts
            .cluster
            .decide(Change::Moved {
                machine: id.clone(),
                to: to.clone(),
                from: point.clone(),
            })
            .await
            .map_err(|refused| anyhow!("the cluster refused the move: {refused}"))?;
        let agreed = still.elapsed();
        let mut ran_us = 0;
        if let Some(mut peer) = peer {
            let at = self.parts.cluster.position();
            let told = tokio::time::timeout(
                TELLING_RUN,
                peer.run(crate::proto::RunRequest {
                    machine: id.0.clone(),
                    at,
                }),
            )
            .await
            .unwrap_or_else(|_| {
                Err(tonic::Status::deadline_exceeded(format!(
                    "it did not answer within {} s",
                    TELLING_RUN.as_secs()
                )))
            });
            match told {
                Ok(answer) => ran_us = answer.into_inner().ran_us,
                Err(status) => {
                    tracing::warn!(%id, %to, "the worker it moved to was not told to run it; it runs it once its view shows the move: {}", status.message())
                }
            }
        }
        let told = still.elapsed();
        if let Some((collected, sent, ready_us, lasted)) = last {
            tracing::info!(
                %id,
                %to,
                pause_save_freeze_us = frozen.as_micros(),
                collect_us = collected.saturating_sub(frozen).as_micros(),
                last_us = sent.took.as_micros(),
                last_bytes = sent.data,
                last_zero_bytes = sent.zeros,
                ready_us,
                taken_us = saved.saturating_sub(lasted).as_micros(),
                disks_us = dropped.saturating_sub(saved).as_micros(),
                handed_over_and_agreed_us = agreed.saturating_sub(dropped).as_micros(),
                run_us = told.saturating_sub(agreed).as_micros(),
                ran_us,
                held_us = told.as_micros(),
                "the move's switch, step by step"
            );
        }
        Ok(Handed {
            frozen,
            saved,
            dropped,
            agreed,
            held: told,
        })
    }

    /// The move's rounds: the machine's memory goes straight to `to` while it
    /// runs. One freeze first, of its memory and disks, so that round 0 can
    /// send what it had of its own up to then and the switch's last freeze
    /// holds only what it wrote while the rounds ran; then each round sends
    /// what it wrote since the one before, until boxd's rule ends them.
    async fn rounds(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
    ) -> anyhow::Result<Vec<straight::Run>> {
        let deepest = lock(&self.held)
            .0
            .get(id)
            .into_iter()
            .flat_map(|held| &held.regions)
            .map(|region| region.under.len() + 1)
            .max()
            .unwrap_or(0);
        if deepest + 2 > MOST_LAYERS {
            tracing::info!(%id, %to, layers = deepest, "its memory has too many layers for the rounds' freeze: the move goes to the switch");
            return Ok(Vec::new());
        }
        let memory = self.parts.memory.clone();
        let regions_before: Vec<(RegionName, u64)> = lock(&self.held)
            .0
            .get(id)
            .into_iter()
            .flat_map(|held| &held.regions)
            .map(|region| (region.name.clone(), region.size))
            .collect();
        for (region, size) in &regions_before {
            memory
                .written(region, *size)
                .context("the host module does not say what the machine wrote")?;
        }
        let (frozen, frozen_for) = self.freeze_round(id, wanted).await?;
        for layer in &frozen {
            if lock(&self.saving).insert(layer.clone()) {
                self.parts.link.order(Order::Save(layer.clone()));
            }
        }
        let peer = self.parts.cluster.peer(to);
        let held = lock(&self.held)
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("it has no memory on this worker"))?;
        let written =
            |memory: &Arc<dyn crate::memory::Memory>| -> anyhow::Result<Vec<straight::Run>> {
                let mut runs = Vec::new();
                for region in &held.regions {
                    for (from, len) in memory
                        .written(&region.name, region.size)
                        .context("the host module does not say what the machine wrote")?
                    {
                        runs.push(straight::Run {
                            at: region.at + from,
                            len,
                        });
                    }
                }
                Ok(runs)
            };
        let state = self.parts.cluster.state();
        let mut runs = Vec::new();
        let mut sent: BTreeSet<MemoryLayerName> = frozen.iter().cloned().collect();
        for region in &held.regions {
            for layer in &region.under {
                if state.memory.get(layer).is_some_and(|found| found.whole) {
                    continue;
                }
                sent.insert(layer.clone());
                for (from, len) in memory.holds(layer).context(
                    "the host module does not say what a layer of the machine's memory holds",
                )? {
                    runs.push(straight::Run {
                        at: region.at + from,
                        len,
                    });
                }
            }
        }
        let regions: Vec<(RegionName, u64, u64)> = held
            .regions
            .iter()
            .map(|region| (region.name.clone(), region.at, region.size))
            .collect();
        let reader = memory
            .reading(&memory_name(id), &regions)
            .context("the machine's memory cannot be read to be sent")?;
        let Some(peer) = peer else {
            self.saved_before_rounds(id, &frozen).await?;
            return Ok(runs);
        };
        let over = sent
            .iter()
            .map(|layer| layer.0.as_str())
            .collect::<Vec<_>>()
            .join(",");
        tracing::info!(%id, %to, frozen_us = frozen_for.as_micros(), over = %over, "the move's rounds begin: its memory goes straight to the other worker");
        let mut round = 0;
        let mut before = None;
        let rounds_began = Instant::now();
        loop {
            let units = straight::units(&runs);
            let bytes: u64 = units.iter().map(|unit| unit.len).sum();
            let bound = straight::round_bound(bytes, rounds_began.elapsed());
            let sent = tokio::time::timeout(
                bound,
                straight::send_round(&peer, Arc::clone(&reader), units, &id.0, round, &over),
            )
            .await
            .map_err(|_| {
                anyhow!(
                    "round {round} of the machine's memory did not reach {to} within {:.0} s",
                    bound.as_secs_f64()
                )
            })?
            .with_context(|| format!("round {round} of the machine's memory did not reach {to}"))?;
            runs = written(&memory)?;
            let left: u64 = runs.iter().map(|run| run.len).sum();
            let next = straight::next(
                round,
                left,
                before,
                sent.rate(),
                straight::aim(wanted.held_still_at_most),
                straight::SWITCH_FIXED,
                straight::MOST_ROUNDS,
            );
            tracing::info!(
                %id,
                %to,
                round,
                sent_bytes = sent.data,
                zero_bytes = sent.zeros,
                ms = sent.took.as_millis(),
                read_us = reader.took().as_micros(),
                mb_per_s = format!("{:.0}", sent.rate() / 1e6),
                left_bytes = left,
                "a round of the move went straight to the other worker"
            );
            self.progress(
                id,
                to,
                crate::progress::Step::CopyingMemory {
                    round,
                    remaining: left,
                },
            );
            match next {
                straight::Next::Round => {
                    before = Some(left);
                    round += 1;
                }
                straight::Next::Switch(why) => {
                    tracing::info!(%id, %to, rounds = round + 1, left_bytes = left, why, "the move's rounds end");
                    break;
                }
            }
        }
        self.saved_before_rounds(id, &frozen).await?;
        Ok(runs)
    }

    /// Waits until what the machine's memory had before the rounds, which the
    /// one freeze made into layers, is in the pool, so that the switch does
    /// not save it while the machine is held still.
    async fn saved_before_rounds(
        &mut self,
        id: &MachineId,
        frozen: &[MemoryLayerName],
    ) -> anyhow::Result<()> {
        let frozen = frozen.to_vec();
        let shared = Arc::clone(&self.shared);
        saying(
            id,
            self.until(
                SAVING,
                "what its memory had before the rounds to be in the pool",
                |order| matches!(order, Order::Save(layer) if frozen.contains(layer)),
                |state, _| {
                    frozen
                        .iter()
                        .all(|layer| state.memory.get(layer).is_some_and(|held| held.whole))
                },
            ),
            || {
                let (done, all) = saved(
                    &shared.parts.cluster.state(),
                    shared.parts.memory.as_ref(),
                    &shared.parts.link.heard.read(|heard| heard.saving.clone()),
                    &frozen,
                );
                format!(
                    "its move waits for what its memory had before the rounds to be saved in the pool: {} of {} GiB",
                    gib(done),
                    gib(all)
                )
            },
        )
        .await?;
        Ok(())
    }

    async fn freeze_round(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<(Vec<MemoryLayerName>, Duration)> {
        let held = lock(&self.held)
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("it has no memory on this worker"))?;
        let lives: Vec<(VolumeName, LayerName)> = wanted
            .disks
            .iter()
            .map(|disk| (disk.volume.clone(), LayerName::from(fresh(&disk.volume.0))))
            .collect();
        let _held = self.shared.gate.hold(id)?;
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
        let was = running.phase;
        let still = Instant::now();
        if was == Phase::Running {
            running
                .orders
                .pause(vmm::PauseRequest {})
                .await
                .map_err(refused("pause"))?;
        }
        let memory = self.shared.parts.memory.clone();
        let frozen: anyhow::Result<Vec<crate::memory::Made>> = held
            .regions
            .iter()
            .map(|region| {
                memory
                    .freeze(&region.name, &MemoryLayerName::from(fresh(&id.0)))
                    .map_err(freeze_failed)
            })
            .collect();
        for (volume, live) in &lives {
            self.parts.link.order(Order::Freeze {
                volume: volume.clone(),
                live: live.clone(),
            });
        }
        let waited = self
            .until(
                FREEZING,
                "its disks to be frozen",
                |order| matches!(order, Order::Freeze { live, .. } if lives.iter().any(|(_, ours)| ours == live)),
                |_, heard| {
                    lives
                        .iter()
                        .all(|(volume, live)| heard.frozen.get(volume) == Some(live))
                },
            )
            .await;
        if was == Phase::Running {
            let running = self
                .running
                .as_mut()
                .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
            running
                .orders
                .resume(vmm::ResumeRequest {})
                .await
                .map_err(refused("resume"))?;
        }
        let still = still.elapsed();
        let frozen = frozen?;
        waited?;
        let mut newly = Vec::new();
        let regions = {
            let mut held = lock(&self.held);
            let entry = held.0.get_mut(id);
            entry.map(|entry| {
                for (region, made) in entry.regions.iter_mut().zip(&frozen) {
                    newly.extend(made.under.last().cloned());
                    region.under.clone_from(&made.under);
                    region.own = made.own.clone();
                }
                entry
                    .regions
                    .iter()
                    .map(HeldRegion::region)
                    .collect::<Vec<_>>()
            })
        };
        self.keep_held();
        if let Some(regions) = regions {
            self.parts.cluster.register(Change::Regions {
                machine: id.clone(),
                regions,
            });
        }
        Ok((newly, still))
    }

    async fn send_ahead(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        layers: &[MemoryLayerName],
        volumes: &[VolumeName],
        point: &PointId,
    ) -> anyhow::Result<()> {
        let nets = self.nets_of(id, wanted);
        let connections = match &self.parts.network {
            Some(network) => {
                let mut network = network.lock().expect("the network is not poisoned");
                let mut all = virtax_network::Connections::default();
                for (_, address) in &nets {
                    let found = network
                        .connections(*address)
                        .context("its connections are not read from this worker's network")?;
                    all.public.extend(found.public);
                    all.outside.extend(found.outside);
                }
                Some(crate::peers::connections_to_wire(&all))
            }
            None => None,
        };
        if let Some(mut peer) = self.parts.cluster.peer(to) {
            peer.bring(crate::proto::Coming {
                machine: id.0.clone(),
                memory: layers.iter().map(|layer| layer.0.clone()).collect(),
                volumes: volumes.iter().map(|volume| volume.0.clone()).collect(),
                connections,
                left_behind_ms: u64::try_from(LEFT_BEHIND.as_millis()).unwrap_or(u64::MAX),
                from: self.shared.node().0,
                handed_over: true,
                point: point.0.clone(),
            })
            .await
            .map_err(|status| {
                anyhow!(
                    "{to} did not take what of the machine is in the pool: {}",
                    status.message()
                )
            })?;
        }
        if let (Some(network), Some(worker)) =
            (&self.parts.network, self.parts.cluster.worker_at(to))
        {
            let at = virtax_network::Position(self.parts.cluster.position());
            let mut network = network.lock().expect("the network is not poisoned");
            for (_, address) in &nets {
                network
                    .moved(*address, &virtax_network::Place::On { worker }, at)
                    .with_context(|| format!("its packets are not sent on to {to}"))?;
            }
        }
        Ok(())
    }

    /// Tells whoever follows the move of `id` to `to` where it stands.
    fn progress(&self, id: &MachineId, to: &NodeName, step: crate::progress::Step) {
        crate::progress::told(crate::progress::Moving {
            machine: id.clone(),
            from: self.node(),
            to: to.clone(),
            step,
        });
    }

    async fn stay(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        why: &str,
        point: Option<&PointId>,
    ) {
        self.progress(
            id,
            to,
            crate::progress::Step::Failed {
                why: why.to_owned(),
            },
        );
        if let Some(network) = &self.parts.network {
            let at = virtax_network::Position(self.parts.cluster.position());
            let mut network = network.lock().expect("the network is not poisoned");
            for (tap, address) in self.nets_of(id, wanted) {
                let back = tap.parse().map_err(anyhow::Error::from).and_then(|tap| {
                    Ok(network.moved(address, &virtax_network::Place::Here { tap }, at)?)
                });
                if let Err(error) = back {
                    tracing::warn!(%id, %address, "the net does not come back here: {error:#}");
                }
            }
        }
        let resumed = match self.warm(&wanted.disks).await {
            Err(error) => Err(error.context("its disks are not ready here again")),
            Ok(()) if wanted.wanted == Phase::Running && self.paused_here(id).await => {
                self.order(Steer::Resume).await
            }
            Ok(()) => Ok(()),
        };
        if let Err(error) = resumed {
            let why = format!(
                "its move was called off and it does not run on here yet: {error:#}; it stays paused and is tried again"
            );
            tracing::error!(%id, "{why}");
            waiting::says(id, waiting::Source::Worker, why);
            self.report(id, Phase::Paused);
        }
        if let Some(mut peer) = self.parts.cluster.peer(to) {
            let (id, to, from) = (id.clone(), to.clone(), self.shared.node().0);
            tokio::spawn(async move {
                let forgotten = peer
                    .forget(crate::proto::ForgetRequest {
                        machine: id.0.clone(),
                        from,
                    })
                    .await;
                if let Err(status) = forgotten {
                    tracing::warn!(%id, %to, "the worker it was going to did not forget it: {}", status.message());
                }
            });
        }
        self.parts.cluster.register(Change::Stayed {
            machine: id.clone(),
            why: why.to_owned(),
            doing: crate::state::Doing::Move,
            point: point.cloned(),
        });
        crate::metered::called_off(crate::metered::CalledOff::Move);
    }

    /// Whether this worker's vmm holds `id` paused: a machine wanted
    /// running that is paused here was paused by its move, and only such a
    /// machine is resumed when the move is called off.
    async fn paused_here(&mut self, id: &MachineId) -> bool {
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        match holding(&mut running.orders).await {
            Ok(Holding::Machine(held, phase, ..)) if held == *id => {
                running.phase = phase;
                phase == Phase::Paused
            }
            Ok(_) => false,
            Err(error) => {
                tracing::warn!(%id, "the vmm does not say whether it holds the machine paused; it is asked to resume: {error:#}");
                true
            }
        }
    }

    async fn give_up_machine(&mut self, id: &MachineId, leaving: Leaving) -> anyhow::Result<()> {
        match &self.still {
            Some(still) => still.may_end()?,
            None => self.shared.gate.may_end()?,
        }
        if matches!(leaving, Leaving::Leaves) {
            waiting::forget(id);
        }
        if let Some(running) = self.running.take() {
            self.sockets_remove(id);
            let within = match running.phase {
                Phase::Stopped => crate::vmm::STOPPED,
                Phase::Running | Phase::Paused | Phase::Hibernated => crate::vmm::ENDING,
            };
            self.parts.processes.end(&running.socket, within).await?;
        }
        let found = lock(&self.held).0.get(id).cloned();
        let Some(held) = found else {
            return Ok(());
        };
        for region in &held.regions {
            let since = Instant::now();
            let mut outcome = self.parts.memory.remove(&region.name)?;
            while outcome == Outcome::InUse && since.elapsed() < LETTING_GO {
                tokio::time::sleep(Duration::from_millis(50)).await;
                outcome = self.parts.memory.remove(&region.name)?;
            }
            if outcome == Outcome::InUse && self.end_forgotten(id).await > 0 {
                outcome = self.parts.memory.remove(&region.name)?;
            }
            if outcome == Outcome::InUse {
                bail!("its memory on this worker is still in use");
            }
            tracing::info!(%id, region = %region.name, ?outcome, "a region is given up");
        }
        for tap in &held.taps {
            self.untap(tap);
        }
        match leaving {
            Leaving::Stays => {
                if let Some(entry) = lock(&self.held).0.get_mut(id) {
                    entry.regions.clear();
                    entry.taps.clear();
                }
            }
            Leaving::Leaves => {
                self.drop_volumes(&held.volumes).await?;
                lock(&self.held).0.remove(id);
            }
        }
        self.keep_held();
        Ok(())
    }

    /// Asks `id` to shut down within `grace`, init for an oci machine and
    /// the power button for an efi one, for as long as the stop still wants
    /// it: a later stop without a grace ends the wait at once, and one with
    /// a shorter grace shortens it. Says whether the machine stopped by
    /// itself; when it did not, it is still to be ended.
    async fn stop_gently(&mut self, id: &MachineId, grace: Duration, oci: bool) -> bool {
        let Some(running) = &self.running else {
            return false;
        };
        let started = Instant::now();
        let mut deadline: Option<Instant> = None;
        let mut changes = self.parts.cluster.changes();
        let socket = running.socket.clone();
        let mut orders = running.orders.clone();
        let gentle = async move {
            match oci {
                true => crate::inside::stop(&socket, grace).await.map(|()| None),
                false => orders
                    .stop(vmm::StopRequest {
                        grace: Some(grace.as_secs_f64()),
                    })
                    .await
                    .map(|busy| Some(busy.into_inner().phase))
                    .map_err(|status| anyhow!("the vmm did not stop it: {}", status.message())),
            }
        };
        tokio::pin!(gentle);
        match oci {
            true => {
                tracing::info!(%id, grace_ms = grace.as_millis(), "init is asked to shut the machine down")
            }
            false => {
                tracing::info!(%id, grace_ms = grace.as_millis(), "the machine's power button is pressed")
            }
        }
        loop {
            let until = deadline.map(tokio::time::Instant::from_std);
            tokio::select! {
                done = &mut gentle => {
                    return match done {
                        Ok(None) => {
                            tracing::info!(%id, took_ms = started.elapsed().as_millis(), "init shut the machine down");
                            false
                        }
                        Ok(Some(now)) => match (phase(now), self.running.as_mut()) {
                            (Ok(now), Some(running)) => {
                                running.phase = now;
                                now == Phase::Stopped
                            }
                            _ => false,
                        },
                        Err(error) => {
                            tracing::warn!(%id, "the machine is ended without having shut down: {error:#}");
                            false
                        }
                    };
                }
                changed = changes.changed() => {
                    if changed.is_err() {
                        continue;
                    }
                    let now = self.parts.cluster.state().machines.get(id).map(|machine| machine.gently);
                    match now {
                        Some(None) => {
                            tracing::info!(%id, "a later stop ends the machine at once");
                            return false;
                        }
                        Some(Some(shorter)) if shorter < grace => {
                            let sooner = started + shorter;
                            if deadline.is_none_or(|was| sooner < was) {
                                tracing::info!(%id, grace_ms = shorter.as_millis(), "a later stop gives the machine less time to shut down");
                                deadline = Some(sooner);
                            }
                        }
                        _ => {}
                    }
                }
                () = async {
                    match until {
                        Some(until) => tokio::time::sleep_until(until).await,
                        None => std::future::pending().await,
                    }
                } => {
                    tracing::info!(%id, "the machine did not shut down within the shorter grace; it is ended");
                    return false;
                }
            }
        }
    }

    /// Ends `id` at once; a machine its vmm already holds stopped is ended.
    async fn end_now(&mut self, id: &MachineId) -> anyhow::Result<()> {
        let Err(error) = self.order(Steer::Stop { power_button: None }).await else {
            return Ok(());
        };
        let Some(running) = self.running.as_mut() else {
            return Err(error);
        };
        match holding(&mut running.orders).await {
            Ok(Holding::Machine(held, Phase::Stopped, ..)) if held == *id => {
                running.phase = Phase::Stopped;
                Ok(())
            }
            _ => Err(error),
        }
    }

    /// Keeps `layers` from being given up while this task uses them, before
    /// they are held.
    fn uses(&mut self, layers: impl IntoIterator<Item = MemoryLayerName>) {
        let mut using = lock(&self.shared.using);
        for layer in layers {
            *using.entry(layer.clone()).or_default() += 1;
            self.using.push(layer);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Resolve,
    Make,
}

fn record_machine_counts(state: &State, node: &NodeName) {
    crate::metered::machines(state.here(node).map(|(_, machine)| machine.phase));
}

#[derive(Debug, Default)]
struct Started(BTreeSet<(VolumeName, Stage)>);

impl Started {
    fn keep_only<'a>(&mut self, listed: impl Iterator<Item = &'a VolumeName>) {
        let listed: BTreeSet<&VolumeName> = listed.collect();
        self.0.retain(|(disk, _)| listed.contains(disk));
    }

    fn first(&mut self, disk: &VolumeName, stage: Stage) -> bool {
        self.0.insert((disk.clone(), stage))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    Stays,
    Leaves,
}

enum Steer {
    Pause,
    Resume,
    /// Ends the machine; with `power_button`, the vmm first presses its power
    /// button and waits up to that long for it to power itself off.
    Stop {
        power_button: Option<Duration>,
    },
}

/// What `work` comes to, unless the machine is wanted stopped meanwhile
/// (`stopping`): a stop, forced or not, waits for nothing the machine's work
/// waits for.
async fn unless_stopped<T>(
    stopping: &CancellationToken,
    work: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::select! {
        done = work => done,
        () = stopping.cancelled() => bail!("it is wanted stopped"),
    }
}

/// What follows the failure of the work for `id` asked `asked`: tried again
/// after a while that grows with each failure in a row for the same thing
/// asked, and, with no vmm here, left as it is after [`TRIES`] of them.
fn failed_again(
    id: &MachineId,
    before: Option<Failing>,
    asked: Box<Asked>,
    has_vmm: bool,
) -> Failing {
    let tries = before
        .filter(|before| before.asked == asked)
        .map_or(0, |before| before.tries)
        + 1;
    let wait = AGAIN_AFTER[(tries as usize - 1).min(AGAIN_AFTER.len() - 1)];
    match (has_vmm, tries >= TRIES) {
        (false, true) => {
            tracing::warn!(%id, tries, "the machine is left as it is after failing this many times in a row, until what is wanted of it changes")
        }
        _ => {
            tracing::info!(%id, tries, wait_s = wait.as_secs(), "the machine's work failed; it is tried again later")
        }
    }
    Failing {
        asked,
        tries,
        next: Instant::now() + wait,
    }
}

/// The worker a machine that is not placed here moved to, when the state has
/// it wanted running or paused there.
fn moved_away(state: &State, id: &MachineId, node: &NodeName) -> Option<NodeName> {
    state
        .machines
        .get(id)
        .filter(|machine| matches!(machine.wanted, Phase::Running | Phase::Paused))
        .and_then(|machine| machine.on.clone())
        .filter(|on| on != node)
}

fn runs_elsewhere_by_mistake(state: &State, id: &MachineId, phase: Phase) -> bool {
    phase == Phase::Running
        && state.machines.get(id).is_some_and(|machine| {
            matches!(machine.wanted, Phase::Running | Phase::Paused) && machine.on.is_some()
        })
}

/// Lays one chunk of a coming machine's pages into its memory here, off the
/// threads that read the senders' streams: its data at `at`, or `zeros` bytes
/// of zeros there when it carries no data. Answers the bytes laid.
async fn lay(
    memory: &Arc<dyn crate::memory::Memory>,
    name: &str,
    at: u64,
    data: Vec<u8>,
    zeros: u64,
) -> anyhow::Result<u64> {
    let (memory, name) = (Arc::clone(memory), name.to_owned());
    tokio::task::spawn_blocking(move || {
        if data.is_empty() {
            if zeros > 0 {
                memory.zero(&name, at, zeros)?;
            }
            Ok(zeros)
        } else {
            memory.write(&name, at, &data)?;
            Ok(data.len() as u64)
        }
    })
    .await
    .context("laying a chunk of a coming machine's pages ended early")?
}

fn idle_volumes(
    warm: &BTreeSet<VolumeName>,
    dropped: &BTreeSet<VolumeName>,
    used: &BTreeSet<&VolumeName>,
) -> Vec<VolumeName> {
    warm.difference(dropped)
        .filter(|volume| !used.contains(volume))
        .cloned()
        .collect()
}

/// A point's chain of layers with the pages sent straight standing in for
/// the layers they were sent of: every one of those leaves the chain, and
/// `own`, which holds the pages, takes the place of the topmost of them.
fn stood_in(
    layers: &[MemoryLayerName],
    over: &BTreeSet<MemoryLayerName>,
    own: &MemoryLayerName,
) -> Vec<MemoryLayerName> {
    let Some(top) = layers.iter().rposition(|layer| over.contains(layer)) else {
        return layers.to_vec();
    };
    layers
        .iter()
        .enumerate()
        .filter_map(|(at, layer)| match at == top {
            true => Some(own.clone()),
            false => (!over.contains(layer)).then(|| layer.clone()),
        })
        .collect()
}

fn by(boot: &Boot) -> machine::boot::By {
    match boot {
        Boot::Kernel { .. } => machine::boot::By::Kernel,
        Boot::Firmware { .. } => machine::boot::By::Firmware,
    }
}

fn fitted_boot(boot: &Boot) -> vmm::fittings::Boot {
    match boot {
        Boot::Kernel {
            kernel,
            command_line,
            ..
        } => vmm::fittings::Boot::Kernel(vmm::KernelBoot {
            kernel: kernel.display().to_string(),
            command_line: command_line.clone(),
            initramfs: None,
        }),
        Boot::Firmware { firmware } => vmm::fittings::Boot::Firmware(vmm::FirmwareBoot {
            firmware: firmware.display().to_string(),
        }),
    }
}

fn assets(boot: &Boot) -> Option<vmm::Assets> {
    match boot {
        Boot::Kernel {
            assets: Some(assets),
            ..
        } => Some(vmm::Assets {
            from: vec![assets.display().to_string()],
        }),
        Boot::Kernel { assets: None, .. } | Boot::Firmware { .. } => None,
    }
}

#[cfg(test)]
mod tests;

mod alter;
mod built;
mod forgotten;
mod guard;
mod stopping;
mod straight;

#[cfg(test)]
mod started {
    use super::*;

    #[test]
    fn a_disk_is_started_once_at_each_stage_until_the_state_no_longer_lists_it() {
        let mut started = Started::default();
        let disk = VolumeName::from("dsk_a");
        assert!(started.first(&disk, Stage::Resolve));
        started.keep_only([&disk].into_iter());
        assert!(!started.first(&disk, Stage::Resolve));
        assert!(started.first(&disk, Stage::Make));
        assert!(!started.first(&disk, Stage::Make));
        started.keep_only(std::iter::empty());
        assert!(started.first(&disk, Stage::Resolve));
        assert!(started.first(&disk, Stage::Make));
    }
}
