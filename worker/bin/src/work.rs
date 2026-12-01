use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use virtax_machine::proto as machine;
use virtax_vmm as vmm;

use crate::cluster::Cluster;
use crate::config::Paths;
use crate::link::{Heard, Link, LocalLayer, Order};
use crate::maker::{ClusterHooks, Maker, Readability};
use crate::memory::{Memory, Outcome};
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
const FETCHING: Duration = Duration::from_secs(120);
const LOCAL_EVERY: Duration = Duration::from_secs(60);
const STILL_AFTER: Duration = Duration::from_secs(10);
const MOVING_ON: Duration = Duration::from_secs(120);
const LEFT_BEHIND: Duration = Duration::from_secs(3600);
const ROUNDS: usize = 3;
const SMALL: u64 = 64 << 20;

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
    given: Given,
    after: After,
    library_checked: Arc<AtomicBool>,
    shutting: Option<Shutting>,
}

/// Init shutting a machine down, in a task of its own: the machine's vmm is
/// stopped once it is done.
struct Shutting {
    grace: Duration,
    task: tokio::task::JoinHandle<()>,
}

type Given = Arc<Mutex<BTreeSet<String>>>;
type After = Arc<Mutex<Option<virtax_init_proto::init::Hook>>>;

impl Running {
    fn reached(&self, wanted: &Machine) -> bool {
        wanted.begin.is_none() || self.begun.load(Ordering::Acquire)
    }
}

struct Expected {
    from: NodeName,
    nets: Vec<(String, std::net::Ipv4Addr)>,
    vmm: Option<PathBuf>,
}

struct Handed {
    frozen: Duration,
    saved: Duration,
    dropped: Duration,
    agreed: Duration,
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

pub struct Worker<C, P> {
    parts: Parts<C, P>,
    running: BTreeMap<MachineId, Running>,
    spares: Vec<PathBuf>,
    held: Held,
    saving: BTreeSet<MemoryLayerName>,
    making: Arc<Mutex<BTreeSet<VolumeName>>>,
    unmade: Started,
    routed: Option<virtax_network::Routes>,
    captured: BTreeSet<PointId>,
    asked: Option<tokio::sync::mpsc::Receiver<crate::peers::Asking>>,
    expecting: BTreeMap<MachineId, Expected>,
    lives: BTreeMap<VolumeName, LayerName>,
    asked_local: Instant,
    absent: Option<Absent>,
    guests: crate::services::Guests,
    library: Option<crate::services::library::Library>,
    wake: tokio::sync::mpsc::UnboundedSender<()>,
    woken: tokio::sync::mpsc::UnboundedReceiver<()>,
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

fn refused(what: &'static str) -> impl FnOnce(tonic::Status) -> anyhow::Error {
    move |status| {
        anyhow!(
            "the vmm refused to {what}: {} ({:?})",
            status.message(),
            status.code()
        )
    }
}

enum Holding {
    Nothing,
    Machine(MachineId, Phase, alter::Has),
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
            parts,
            running: BTreeMap::new(),
            spares: Vec::new(),
            held,
            saving: BTreeSet::new(),
            making: Arc::default(),
            unmade: Started::default(),
            routed: None,
            captured: BTreeSet::new(),
            asked: None,
            expecting: BTreeMap::new(),
            lives: BTreeMap::new(),
            asked_local: Instant::now(),
            absent: None,
            guests: crate::services::Guests::default(),
            library: None,
            wake,
            woken,
        })
    }

    /// The version of init's library every running oci machine here is to
    /// use; none unless given.
    #[must_use]
    pub fn with_library(mut self, library: Option<crate::services::library::Library>) -> Self {
        self.library = library;
        self
    }

    /// The guest services whose files this worker gives the machines that
    /// have them; none unless given.
    #[must_use]
    pub fn with_guests(mut self, guests: crate::services::Guests) -> Self {
        self.guests = guests;
        self
    }

    fn node(&self) -> NodeName {
        self.parts.cluster.node().clone()
    }

    fn report(&self, machine: &MachineId, to: Phase) {
        self.parts.cluster.register(Change::Transition {
            machine: machine.clone(),
            to,
            on: self.node(),
        });
    }

    fn keep_held(&self) {
        if let Err(error) = self.held.store(&self.parts.paths.held) {
            tracing::error!("cannot keep what the worker holds: {error:#}");
        }
    }

    pub fn answering(mut self, asked: tokio::sync::mpsc::Receiver<crate::peers::Asking>) -> Self {
        self.asked = Some(asked);
        self
    }

    pub async fn work(mut self, stop: CancellationToken) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.parts.paths.vmms)?;
        self.inventory().await?;
        let mut changes = self.parts.cluster.changes();
        loop {
            changes.mark_unchanged();
            self.pass().await;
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
                    () = tokio::time::sleep(TICK) => None,
                    _ = woken.recv() => None,
                    asking = asked => asking,
                    () = stop.cancelled() => return Ok(()),
                }
            };
            if let Some(asking) = asking {
                let answer = self.answer(asking.asked).await;
                let _ = asking
                    .answer
                    .send(answer.map_err(|error| format!("{error:#}")));
            }
        }
    }

    async fn answer(&mut self, asked: crate::peers::Asked) -> anyhow::Result<()> {
        use crate::peers::Asked;
        match asked {
            Asked::Expect { machine, from } => self.expect(&machine, from).await,
            Asked::Bring(coming) => self.bring_coming(coming).await,
            Asked::Forget { machine, from } => {
                self.forget_coming(&machine, &from).await;
                Ok(())
            }
        }
    }

    async fn expect(&mut self, id: &MachineId, from: NodeName) -> anyhow::Result<()> {
        let state = self.parts.cluster.state();
        let machine = state
            .machines
            .get(id)
            .ok_or_else(|| anyhow!("no such machine {id} is on its way here"))?;
        if machine.moving.as_ref() != Some(&self.node()) {
            bail!("machine {id} is not being moved to this worker");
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
            self.spares.push(socket);
            bail!("a vmm does not hold the taps of {id}: {}", status.message());
        }
        tracing::info!(%id, %from, "a machine is expected here: a vmm holds its taps");
        self.expecting.insert(
            id.clone(),
            Expected {
                from,
                nets,
                vmm: Some(socket),
            },
        );
        Ok(())
    }

    async fn bring_coming(&mut self, coming: crate::proto::Coming) -> anyhow::Result<()> {
        let id = MachineId::from(coming.machine.as_str());
        if !self.expecting.contains_key(&id) {
            bail!("no machine {id} is on its way here");
        }
        let state = self.parts.cluster.state();
        let layers: Vec<MemoryLayerName> = coming
            .memory
            .iter()
            .map(|layer| MemoryLayerName::from(layer.as_str()))
            .filter(|layer| state.memory.get(layer).is_some_and(|found| found.whole))
            .collect();
        self.bring(&state, &layers).await?;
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
        for (tap, address) in &self.expecting[&id].nets {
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
        let Some(expected) = self.expecting.remove(id) else {
            return;
        };
        if let Some(socket) = &expected.vmm
            && let Err(error) = self.parts.processes.end(socket).await
        {
            tracing::warn!(socket = %socket.display(), "the vmm held for a machine that is not coming does not end: {error:#}");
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

    async fn inventory(&mut self) -> anyhow::Result<()> {
        let mut sockets: Vec<PathBuf> = std::fs::read_dir(&self.parts.paths.vmms)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "sock")
            })
            .collect();
        sockets.sort();
        for socket in sockets {
            let mut orders = vmm::vmm_client::VmmClient::new(virtax_program::unix_channel(&socket));
            match holding(&mut orders).await {
                Ok(Holding::Nothing) => {
                    tracing::info!(socket = %socket.display(), "found a spare vmm");
                    self.spares.push(socket);
                }
                Ok(Holding::Machine(id, phase, has)) => {
                    tracing::info!(%id, %phase, socket = %socket.display(), "found a machine running");
                    self.sockets_insert(&id, &socket);
                    self.running.insert(
                        id,
                        Running {
                            socket,
                            orders,
                            phase,
                            has,
                            altered: alter::Altered::default(),
                            telling: None,
                            begun: Arc::new(AtomicBool::new(true)),
                            given: Given::default(),
                            after: After::default(),
                            library_checked: Arc::default(),
                            shutting: None,
                        },
                    );
                }
                Err(error) => {
                    tracing::warn!(socket = %socket.display(), "a vmm socket nobody answers on is removed: {error:#}");
                    let _ = std::fs::remove_file(&socket);
                }
            }
        }
        Ok(())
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

    async fn pass(&mut self) {
        let running: BTreeSet<MachineId> = self.running.keys().cloned().collect();
        self.expecting.retain(|id, _| !running.contains(id));
        let state = self.parts.cluster.state();
        let node = self.node();
        let ids: Vec<MachineId> = self.running.keys().cloned().collect();
        for id in ids {
            let Some(running) = self.running.get_mut(&id) else {
                continue;
            };
            match holding(&mut running.orders).await {
                Ok(Holding::Machine(held, phase, has)) if held == id => {
                    running.phase = phase;
                    running.has = has;
                }
                Ok(_) => {
                    tracing::warn!(%id, "the vmm no longer holds the machine");
                    running.phase = Phase::Stopped;
                }
                Err(error) => {
                    tracing::warn!(%id, "the machine's vmm is gone: {error:#}");
                    running.phase = Phase::Stopped;
                }
            }
        }
        let here: BTreeSet<MachineId> = state.here(&node).map(|(id, _)| id.clone()).collect();
        let kept: BTreeSet<MachineId> = self
            .running
            .iter()
            .filter(|(id, running)| {
                !here.contains(*id) && runs_elsewhere_by_mistake(&state, id, running.phase)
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
        let gone: Vec<MachineId> = self
            .running
            .keys()
            .chain(self.held.0.keys())
            .filter(|id| !here.contains(*id) && !kept.contains(*id))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for id in gone {
            tracing::info!(%id, "the machine is no longer on this worker");
            if let Err(error) = self.give_up_machine(&id, Leaving::Leaves).await {
                tracing::error!(%id, "{error:#}");
            }
        }
        for (id, wanted) in state.here(&node) {
            match self.reconcile(&state, id, wanted).await {
                Ok(()) => {
                    if self
                        .running
                        .get(id)
                        .map_or(Phase::Stopped, |running| running.phase)
                        == wanted.wanted
                    {
                        waiting::over(id, waiting::Source::Worker);
                    }
                }
                Err(error) => {
                    tracing::error!(%id, "{error:#}");
                    waiting::says(id, waiting::Source::Worker, format!("{error:#}"));
                }
            }
        }
        let captures: Vec<(PointId, Point)> = state
            .points
            .iter()
            .filter(|(id, point)| {
                point.taken.is_none()
                    && point.kept == Kept::ForCallers
                    && !self.captured.contains(*id)
                    && self.running.contains_key(&point.of)
            })
            .map(|(id, point)| (id.clone(), point.clone()))
            .collect();
        for (id, point) in captures {
            match self.capture(&id, &point).await {
                Ok(_) => {
                    tracing::info!(point = %id, machine = %point.of, "captured");
                    self.captured.insert(id);
                }
                Err(error) => tracing::error!(point = %id, "{error:#}"),
            }
        }
        self.drop_idle_volumes(&state);
        self.freeze_what_the_state_froze(&state);
        self.make_disks(&state);
        self.route();
        if let Err(error) = self.give_up_layers() {
            tracing::error!("{error:#}");
        }
        self.forget_layers(&state);
        if let Err(error) = self.stock().await {
            tracing::error!("{error:#}");
        }
    }

    async fn reconcile(
        &mut self,
        state: &State,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<()> {
        if wanted.wanted != Phase::Stopped
            && let Some(running) = self.running.get_mut(id)
            && running
                .shutting
                .as_ref()
                .is_some_and(|shutting| shutting.task.is_finished())
        {
            running.shutting = None;
        }
        let local = self.running.get(id).map(|running| running.phase);
        match (local, wanted.wanted) {
            (None, Phase::Running | Phase::Paused) => {
                self.start(state, id, wanted).await?;
                self.tell(id, wanted);
                match wanted.wanted {
                    Phase::Paused => {
                        if self.running.get(id).map(|running| running.phase) != Some(Phase::Paused)
                        {
                            self.order(id, Steer::Pause).await?;
                        }
                        self.report(id, Phase::Paused);
                    }
                    _ if wanted.begin.is_none() => self.report(id, wanted.wanted),
                    _ => {}
                }
            }
            (None, Phase::Stopped) => {
                if self
                    .held
                    .0
                    .get(id)
                    .is_some_and(|held| !held.regions.is_empty() || !held.taps.is_empty())
                {
                    self.give_up_machine(id, Leaving::Stays).await?;
                }
                if wanted.phase != Phase::Stopped {
                    self.report(id, Phase::Stopped);
                }
            }
            (None, Phase::Hibernated) => {
                if matches!(wanted.phase, Phase::Running | Phase::Paused) {
                    tracing::warn!(%id, "the machine has no vmm here to hibernate; it is stopped");
                    self.give_up_machine(id, Leaving::Stays).await?;
                    self.report(id, Phase::Stopped);
                }
            }
            (Some(Phase::Stopped | Phase::Hibernated), _) => {
                self.give_up_machine(id, Leaving::Stays).await?;
                self.report(id, Phase::Stopped);
            }
            (Some(phase), Phase::Stopped) => {
                if phase == Phase::Running
                    && wanted.begin.is_some()
                    && let Some(grace) = wanted.gently
                    && self.shutting_down(id, grace)
                {
                    return Ok(());
                }
                self.order(id, Steer::Stop).await?;
                self.give_up_machine(id, Leaving::Stays).await?;
                self.report(id, Phase::Stopped);
            }
            (Some(_), Phase::Hibernated) => {
                self.hibernate(state, id).await?;
            }
            (Some(Phase::Running), Phase::Paused) => {
                self.order(id, Steer::Pause).await?;
                self.report(id, Phase::Paused);
            }
            (Some(Phase::Paused), Phase::Running) => {
                self.order(id, Steer::Resume).await?;
                self.alter(state, id, wanted).await;
                self.tell(id, wanted);
                if self.reached(id, wanted) {
                    self.report(id, Phase::Running);
                }
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), wanted_phase)
                if phase == wanted_phase
                    && wanted.moving.as_ref().is_some_and(|to| *to != self.node()) =>
            {
                let to = wanted.moving.clone().expect("the machine is moving");
                self.move_out(id, wanted, &to).await?;
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), _) => {
                if phase == Phase::Running {
                    self.alter(state, id, wanted).await;
                    self.tell(id, wanted);
                }
                if wanted.phase != phase && (phase == Phase::Paused || self.reached(id, wanted)) {
                    self.report(id, phase);
                }
            }
        }
        Ok(())
    }

    fn freeze_what_the_state_froze(&mut self, state: &State) {
        let open: BTreeSet<VolumeName> = self
            .running
            .keys()
            .filter_map(|id| state.machines.get(id))
            .flat_map(|machine| machine.disks.iter().map(|disk| disk.volume.clone()))
            .collect();
        self.lives.retain(|volume, _| open.contains(volume));
        let heard = self.parts.link.heard.read(|heard| heard.frozen.clone());
        for (volume, live) in heard {
            if open.contains(&volume) {
                self.lives.insert(volume, live);
            }
        }
        let behind: Vec<(VolumeName, LayerName)> = self
            .lives
            .iter()
            .filter_map(|(volume, here)| {
                let named = state.volumes.get(volume)?.live.clone()?;
                (named != *here).then(|| (volume.clone(), named))
            })
            .collect();
        for (volume, live) in behind {
            tracing::info!(%volume, %live, "the state names a new live layer for a volume open here: it is frozen here too");
            self.parts.link.order(Order::Freeze {
                volume: volume.clone(),
                live: live.clone(),
            });
            self.lives.insert(volume, live);
        }
    }

    fn drop_idle_volumes(&self, state: &State) {
        let used: BTreeSet<&VolumeName> = self
            .running
            .iter()
            .flat_map(|(id, running)| {
                state
                    .machines
                    .get(id)
                    .into_iter()
                    .flat_map(|machine| &machine.disks)
                    .chain(&running.has.blocks)
                    .map(|disk| &disk.volume)
            })
            .collect();
        let idle = self
            .parts
            .link
            .heard
            .read(|heard| idle_volumes(&heard.warm, &heard.dropped, &used));
        for volume in idle {
            tracing::info!(%volume, "no machine here uses this warm volume; it is dropped");
            self.parts.link.order(Order::Drop(volume));
        }
    }

    /// Has init shut `id` down within `grace`, in a task of its own, so that
    /// nothing else waits for it; says whether that is still under way. The
    /// work is woken when it is done.
    fn shutting_down(&mut self, id: &MachineId, grace: Duration) -> bool {
        let Some(running) = self.running.get_mut(id) else {
            return false;
        };
        if let Some(shutting) = &running.shutting {
            if !shutting.task.is_finished() {
                return true;
            }
            if shutting.grace == grace {
                running.shutting = None;
                return false;
            }
        }
        let (id, socket, wake) = (id.clone(), running.socket.clone(), self.wake.clone());
        tracing::info!(%id, grace_ms = grace.as_millis(), "init is asked to shut the machine down");
        let task = tokio::spawn(async move {
            let started = Instant::now();
            match crate::inside::stop(&socket, grace).await {
                Ok(()) => {
                    tracing::info!(%id, took_ms = started.elapsed().as_millis(), "init shut the machine down")
                }
                Err(error) => {
                    tracing::warn!(%id, "the machine is ended without init having shut it down: {error:#}")
                }
            }
            let _ = wake.send(());
        });
        running.shutting = Some(Shutting { grace, task });
        true
    }

    fn reached(&self, id: &MachineId, wanted: &Machine) -> bool {
        self.running
            .get(id)
            .is_some_and(|running| running.reached(wanted))
    }

    fn tell(&mut self, id: &MachineId, wanted: &Machine) {
        let told = match self.told(id, wanted) {
            Some(Ok(told)) => told,
            Some(Err(error)) => {
                tracing::error!(%id, "{error:#}");
                return;
            }
            None => return,
        };
        let (Some(begin), Some(running)) = (&wanted.begin, self.running.get_mut(id)) else {
            return;
        };
        let missing = crate::services::guest::missing(id, &self.guests, begin, &running.given);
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
            .library
            .clone()
            .filter(|_| !running.library_checked.load(Ordering::Acquire));
        let library_checked = Arc::clone(&running.library_checked);
        let begun = Arc::clone(&running.begun);
        let answered = Arc::new(AtomicBool::new(false));
        let answering = Arc::clone(&answered);
        let report =
            (wanted.wanted == Phase::Running && wanted.phase != Phase::Running).then(|| {
                (
                    Arc::clone(&self.parts.cluster),
                    Change::Transition {
                        machine: id.clone(),
                        to: Phase::Running,
                        on: self.parts.cluster.node().clone(),
                    },
                )
            });
        let task = tokio::spawn(async move {
            gaining.await;
            telling.await;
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
        })
        .abort_handle();
        running.telling = Some(Telling {
            told,
            answered,
            since: Instant::now(),
            task,
        });
    }

    async fn order(&mut self, id: &MachineId, order: Steer) -> anyhow::Result<()> {
        let running = self
            .running
            .get_mut(id)
            .ok_or_else(|| anyhow!("{id} has no vmm here"))?;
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
            Steer::Stop => running
                .orders
                .stop(vmm::StopRequest {})
                .await
                .map_err(refused("stop"))?,
        };
        running.phase = phase(busy.into_inner().phase)?;
        Ok(())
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
        let waiting = async {
            loop {
                changes.mark_unchanged();
                failed.mark_unchanged();
                let state = self.parts.cluster.state();
                if self.parts.link.heard.read(|heard| done(&state, heard)) {
                    return Ok(());
                }
                if let Some((order, why)) = self.parts.link.heard.failure(&of) {
                    bail!("the storage server says {order:?} failed: {why}");
                }
                tokio::select! {
                    _ = changes.changed() => {}
                    _ = failed.changed() => {}
                }
            }
        };
        tokio::time::timeout(patience, waiting)
            .await
            .map_err(|_| anyhow!("waited {patience:?} for {what}"))?
    }

    async fn warm(&self, disks: &[Disk]) -> anyhow::Result<()> {
        let volumes: Vec<VolumeName> = disks.iter().map(|disk| disk.volume.clone()).collect();
        for volume in &volumes {
            self.parts.link.order(Order::Warm(volume.clone()));
        }
        let warmed = self
            .until(
                WARMING,
                "the storage server to say each volume is warm",
                |order| matches!(order, Order::Warm(volume) if volumes.contains(volume)),
                |_, heard| volumes.iter().all(|volume| heard.warm.contains(volume)),
            )
            .await;
        if warmed.is_err() {
            self.find_unreadable(&volumes).await;
        }
        warmed
    }

    async fn drop_volumes(&self, volumes: &[VolumeName]) {
        for volume in volumes {
            self.parts.link.order(Order::Drop(volume.clone()));
        }
        let dropped = self
            .until(
                DROPPING,
                "the storage server to say each volume is dropped",
                |order| matches!(order, Order::Drop(volume) if volumes.contains(volume)),
                |_, heard| volumes.iter().all(|volume| heard.dropped.contains(volume)),
            )
            .await;
        if let Err(error) = dropped {
            tracing::warn!("{error:#}");
        }
    }

    async fn fetch(&self, point: &PointId) -> anyhow::Result<Saved> {
        self.parts.link.order(Order::Fetch(point.clone()));
        self.until(
            FETCHING,
            "the storage server to bring the point's state",
            |order| matches!(order, Order::Fetch(fetched) if fetched == point),
            |_, heard| heard.fetched.contains_key(point),
        )
        .await?;
        self.parts
            .link
            .heard
            .read(|heard| heard.fetched.get(point).cloned())
            .ok_or_else(|| anyhow!("the state of {point} was fetched and is gone"))
    }

    async fn bring(&self, state: &State, layers: &[MemoryLayerName]) -> anyhow::Result<()> {
        let node = self.node();
        let lacking: Vec<(MemoryLayerName, u64)> = layers
            .iter()
            .filter_map(|layer| match state.memory.get(layer) {
                Some(found) if found.here.contains(&node) => None,
                Some(found) if found.whole => Some(Ok((layer.clone(), found.size))),
                Some(_) => Some(Err(anyhow!(
                    "memory layer {layer} is neither here nor in the pool yet"
                ))),
                None => Some(Err(anyhow!("no such memory layer {layer}"))),
            })
            .collect::<anyhow::Result<_>>()?;
        if lacking.is_empty() {
            return Ok(());
        }
        for (layer, size) in &lacking {
            self.parts.memory.receive(layer, *size)?;
        }
        let names: Vec<MemoryLayerName> = lacking.into_iter().map(|(layer, _)| layer).collect();
        self.parts.link.order(Order::Bring(names.clone()));
        self.until(
            BRINGING,
            "the storage server to bring the memory",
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
        .await
    }

    async fn start(
        &mut self,
        state: &State,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<()> {
        let from = match &wanted.from {
            Some(point) => {
                let mut taken = state
                    .points
                    .get(point)
                    .and_then(|found| found.taken.clone())
                    .ok_or_else(|| anyhow!("{id} starts from {point}, which is not taken"))?;
                if taken.on != self.node() {
                    taken.state = self.fetch(point).await?;
                }
                Some(taken)
            }
            None => None,
        };
        self.warm(&wanted.disks).await?;
        for disk in &wanted.disks {
            if let Some(live) = state
                .volumes
                .get(&disk.volume)
                .and_then(|volume| volume.live.clone())
            {
                self.lives.insert(disk.volume.clone(), live);
            }
        }
        let regions: Vec<Region> = match &from {
            Some(taken) => taken.memory.clone(),
            None => vec![Region {
                at: 0,
                size: wanted.most().memory,
                layers: Vec::new(),
            }],
        };
        if let Some(taken) = &from {
            let layers: Vec<MemoryLayerName> = taken
                .memory
                .iter()
                .flat_map(|region| region.layers.iter().cloned())
                .collect();
            self.bring(state, &layers).await?;
        }
        let made = self.make(id, wanted, &regions);
        let held = match made {
            Ok(held) => held,
            Err(error) => {
                self.give_up_machine(id, Leaving::Stays).await?;
                return Err(error);
            }
        };
        let taken = self
            .take(id, wanted, from.as_ref().map(|taken| &taken.state))
            .await;
        match taken {
            Ok(running) => {
                if let Ok(mut after) = running.after.lock() {
                    *after = crate::services::hooks::after_start(state, id, wanted.from.as_ref());
                }
                self.sockets_insert(id, &running.socket);
                self.running.insert(id.clone(), running);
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

    fn make(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        regions: &[Region],
    ) -> anyhow::Result<HeldMachine> {
        let entry = self.held.0.entry(id.clone()).or_default();
        entry.volumes = wanted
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
            entry.regions.push(HeldRegion {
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
        let held = self.held.0.get(id).cloned().unwrap_or_default();
        self.keep_held();
        Ok(held)
    }

    async fn spare(&mut self) -> anyhow::Result<(PathBuf, Orders)> {
        while let Some(socket) = self.spares.pop() {
            let mut orders = vmm::vmm_client::VmmClient::new(virtax_program::unix_channel(&socket));
            match holding(&mut orders).await {
                Ok(Holding::Nothing) => return Ok((socket, orders)),
                Ok(Holding::Machine(..)) | Err(_) => {
                    tracing::warn!(socket = %socket.display(), "a spare vmm is not spare any more");
                }
            }
        }
        let socket = self.parts.paths.vmms.join(format!("{}.sock", fresh("vmm")));
        self.parts.processes.spawn(&socket)?;
        let orders = crate::vmm::connect(&socket).await?;
        Ok((socket, orders))
    }

    async fn take(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        state: Option<&Saved>,
    ) -> anyhow::Result<Running> {
        let held_for_it = self
            .expecting
            .get_mut(id)
            .and_then(|expected| expected.vmm.take());
        let (socket, mut orders) = match held_for_it {
            Some(socket) => {
                let orders = crate::vmm::connect(&socket).await?;
                (socket, orders)
            }
            None => self.spare().await?,
        };
        let services = self.guests.of(wanted.begin.as_deref());
        let taps = self
            .held
            .0
            .get(id)
            .map(|held| held.taps.clone())
            .unwrap_or_default();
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
                assets: crate::services::guest::with_parts(assets(&wanted.boot), &services),
            }),
        };
        let started = async {
            orders
                .take(request)
                .await
                .map_err(refused("take the machine"))?;
            let busy = orders
                .start(vmm::StartRequest {
                    paused: (wanted.wanted == Phase::Paused).then_some(true),
                })
                .await
                .map_err(refused("start the machine"))?
                .into_inner();
            Ok::<_, anyhow::Error>((
                phase(busy.phase)?,
                busy.holding
                    .as_ref()
                    .map(alter::Has::from)
                    .unwrap_or_default(),
            ))
        }
        .await;
        match started {
            Ok((phase, has)) => Ok(Running {
                socket,
                orders,
                phase,
                has,
                altered: alter::Altered::default(),
                telling: None,
                begun: Arc::new(AtomicBool::new(false)),
                given: Arc::new(Mutex::new(
                    services.into_iter().map(|(service, _)| service).collect(),
                )),
                after: After::default(),
                library_checked: Arc::default(),
                shutting: None,
            }),
            Err(error) => {
                self.parts.processes.end(&socket).await?;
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
        let held = self
            .held
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("{id} has no memory here"))?;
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
        let running = self
            .running
            .get_mut(id)
            .ok_or_else(|| anyhow!("{id} has no vmm here"))?;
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
        let memory = self.parts.memory.clone();
        let still = async {
            let saved = running
                .orders
                .save(vmm::SaveRequest {})
                .await
                .map_err(refused("save"))?
                .into_inner();
            let mut frozen = Vec::new();
            for region in &held.regions {
                let own = MemoryLayerName::from(fresh(&id.0));
                frozen.push(memory.freeze(&region.name, &own)?);
            }
            anyhow::Ok((saved, frozen))
        }
        .await;
        let resume = |kept: &Kept| was == Phase::Running && *kept == Kept::ForCallers;
        let (saved, frozen) = match still {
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
                "the storage server to say each disk is frozen",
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
                .get_mut(id)
                .ok_or_else(|| anyhow!("{id} has no vmm here"))?;
            if was == Phase::Running {
                running
                    .orders
                    .resume(vmm::ResumeRequest {})
                    .await
                    .map_err(refused("resume"))?;
            }
        }
        if let Some(entry) = self.held.0.get_mut(id) {
            for (region, made) in entry.regions.iter_mut().zip(&frozen) {
                region.under.clone_from(&made.under);
                region.own = made.own.clone();
            }
        }
        self.keep_held();
        waited?;
        let taken = Taken {
            on: self.node(),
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
        let node = self.node();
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
        self.parts.link.order(Order::Keep {
            point: point.clone(),
            state: taken.state.clone(),
        });
        if let Some(entry) = self.held.0.get(id) {
            self.parts.cluster.register(Change::Regions {
                machine: id.clone(),
                regions: entry.regions.iter().map(HeldRegion::region).collect(),
            });
        }
        self.save(&taken);
        Ok(taken)
    }

    fn save(&mut self, taken: &Taken) {
        let state = self.parts.cluster.state();
        for layer in taken.memory.iter().flat_map(|region| &region.layers) {
            let whole = state.memory.get(layer).is_some_and(|found| found.whole);
            if !whole && self.saving.insert(layer.clone()) {
                self.parts.link.order(Order::Save(layer.clone()));
            }
        }
    }

    async fn capture(&mut self, point: &PointId, found: &Point) -> anyhow::Result<Taken> {
        self.held_still(&found.of, point, &found.kept).await
    }

    async fn hibernate(&mut self, state: &State, id: &MachineId) -> anyhow::Result<()> {
        let (point, taken) = state
            .points
            .iter()
            .find(|(_, point)| point.of == *id && point.kept == Kept::ForTheMachineAlone)
            .map(|(point, found)| (point.clone(), found.taken.clone()))
            .unwrap_or_else(|| (PointId::from(fresh(&id.0)), None));
        let taken = match taken {
            Some(taken) => taken,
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
        self.until(
            SAVING,
            "the machine's memory to be in the pool",
            |order| matches!(order, Order::Save(layer) if layers.contains(layer)),
            |state, _| {
                layers
                    .iter()
                    .all(|layer| state.memory.get(layer).is_some_and(|held| held.whole))
            },
        )
        .await?;
        self.give_up_machine(id, Leaving::Leaves).await?;
        self.report(id, Phase::Hibernated);
        Ok(())
    }

    async fn move_out(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
    ) -> anyhow::Result<()> {
        let point = PointId::from(fresh(&id.0));
        if let Some(mut peer) = self.parts.cluster.peer(to) {
            let expected = peer
                .expect(crate::proto::ExpectRequest {
                    machine: id.0.clone(),
                    from: self.node().0,
                })
                .await;
            if let Err(status) = expected {
                let why = format!("{to} does not expect the machine: {}", status.message());
                tracing::warn!(%id, %to, "the move is called off: {why}");
                self.stay(id, wanted, to, &why).await;
                return Ok(());
            }
        }
        if let Err(why) = self.rounds(id, wanted, to).await {
            let why = format!("{why:#}");
            tracing::warn!(%id, %to, "the move is called off: {why}");
            self.stay(id, wanted, to, &why).await;
            return Ok(());
        }
        let still = Instant::now();
        tracing::info!(%id, %to, "moving the machine: it is held still");
        let handed = match self.hand_over(id, wanted, to, &point, still).await {
            Ok(handed) => handed,
            Err(why) => {
                tracing::warn!(%id, %to, "the move is called off: {why:#}");
                self.stay(id, wanted, to, &format!("{why:#}")).await;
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
    ) -> anyhow::Result<Handed> {
        let taken = self
            .held_still(id, point, &Kept::ForTheMachineAlone)
            .await?;
        let frozen = still.elapsed();
        let layers: Vec<MemoryLayerName> = taken
            .memory
            .iter()
            .flat_map(|region| region.layers.iter().cloned())
            .collect();
        self.until(
            STILL_AFTER.saturating_sub(still.elapsed()),
            "the machine's memory and state to be in the pool",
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
        )
        .await?;
        let saved = still.elapsed();
        let volumes: Vec<VolumeName> = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        self.drop_volumes(&volumes).await;
        let dropped = still.elapsed();
        self.send_ahead(id, wanted, to, &layers, &volumes).await?;
        if dropped > STILL_AFTER {
            bail!(
                "the machine would be held still for {} ms, more than {} ms",
                dropped.as_millis(),
                STILL_AFTER.as_millis()
            );
        }
        self.parts
            .cluster
            .decide(Change::Moved {
                machine: id.clone(),
                to: to.clone(),
                from: point.clone(),
            })
            .await
            .map_err(|refused| anyhow!("the cluster refused the move: {refused}"))?;
        Ok(Handed {
            frozen,
            saved,
            dropped,
            agreed: still.elapsed(),
        })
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

    async fn rounds(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
    ) -> anyhow::Result<()> {
        for round in 1..=ROUNDS {
            let started = Instant::now();
            let (frozen, still) = self.freeze_round(id, wanted).await?;
            let bytes = frozen.iter().try_fold(0, |sum, layer| {
                self.parts.memory.held(layer).map(|held| sum + held)
            })?;
            for layer in &frozen {
                if self.saving.insert(layer.clone()) {
                    self.parts.link.order(Order::Save(layer.clone()));
                }
            }
            self.until(
                SAVING,
                "a round of the machine's memory to be in the pool",
                |order| matches!(order, Order::Save(layer) if frozen.contains(layer)),
                |state, _| {
                    frozen
                        .iter()
                        .all(|layer| state.memory.get(layer).is_some_and(|held| held.whole))
                },
            )
            .await?;
            let state = self.parts.cluster.state();
            let whole: Vec<String> = self
                .held
                .0
                .get(id)
                .into_iter()
                .flat_map(|held| &held.regions)
                .flat_map(|region| &region.under)
                .filter(|layer| state.memory.get(*layer).is_some_and(|held| held.whole))
                .map(|layer| layer.0.clone())
                .collect();
            if let Some(mut peer) = self.parts.cluster.peer(to) {
                peer.bring(crate::proto::Coming {
                    machine: id.0.clone(),
                    memory: whole,
                    volumes: wanted
                        .disks
                        .iter()
                        .map(|disk| disk.volume.0.clone())
                        .collect(),
                    connections: None,
                    left_behind_ms: 0,
                    from: self.node().0,
                })
                .await
                .map_err(|status| {
                    anyhow!("{to} did not bring round {round}: {}", status.message())
                })?;
            }
            tracing::info!(
                %id,
                %to,
                round,
                bytes,
                still_ms = still.as_millis(),
                took_ms = started.elapsed().as_millis(),
                "a round of the move is in the pool and on the other worker"
            );
            if bytes <= SMALL {
                break;
            }
        }
        Ok(())
    }

    async fn freeze_round(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
    ) -> anyhow::Result<(Vec<MemoryLayerName>, Duration)> {
        let held = self
            .held
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("{id} has no memory here"))?;
        let lives: Vec<(VolumeName, LayerName)> = wanted
            .disks
            .iter()
            .map(|disk| (disk.volume.clone(), LayerName::from(fresh(&disk.volume.0))))
            .collect();
        let running = self
            .running
            .get_mut(id)
            .ok_or_else(|| anyhow!("{id} has no vmm here"))?;
        let was = running.phase;
        let still = Instant::now();
        if was == Phase::Running {
            running
                .orders
                .pause(vmm::PauseRequest {})
                .await
                .map_err(refused("pause"))?;
        }
        let memory = self.parts.memory.clone();
        let frozen: anyhow::Result<Vec<crate::memory::Made>> = held
            .regions
            .iter()
            .map(|region| memory.freeze(&region.name, &MemoryLayerName::from(fresh(&id.0))))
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
                "the storage server to say each disk is frozen",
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
                .get_mut(id)
                .ok_or_else(|| anyhow!("{id} has no vmm here"))?;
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
        if let Some(entry) = self.held.0.get_mut(id) {
            for (region, made) in entry.regions.iter_mut().zip(&frozen) {
                newly.extend(made.under.last().cloned());
                region.under.clone_from(&made.under);
                region.own = made.own.clone();
            }
        }
        self.keep_held();
        if let Some(entry) = self.held.0.get(id) {
            self.parts.cluster.register(Change::Regions {
                machine: id.clone(),
                regions: entry.regions.iter().map(HeldRegion::region).collect(),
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
    ) -> anyhow::Result<()> {
        let nets = self.nets_of(id, wanted);
        let connections = match &self.parts.network {
            Some(network) => {
                let mut network = network.lock().expect("the network is not poisoned");
                let mut all = virtax_network::Connections::default();
                for (_, address) in &nets {
                    let found = network.connections(*address)?;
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
                from: self.node().0,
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
                network.moved(*address, &virtax_network::Place::On { worker }, at)?;
            }
        }
        Ok(())
    }

    async fn stay(&mut self, id: &MachineId, wanted: &Machine, to: &NodeName, why: &str) {
        if let Some(mut peer) = self.parts.cluster.peer(to) {
            let forgotten = peer
                .forget(crate::proto::ForgetRequest {
                    machine: id.0.clone(),
                    from: self.node().0,
                })
                .await;
            if let Err(status) = forgotten {
                tracing::warn!(%id, %to, "the worker it was going to did not forget it: {}", status.message());
            }
        }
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
        if let Err(error) = self.warm(&wanted.disks).await {
            tracing::error!(%id, "the volumes of a machine whose move was called off do not warm again: {error:#}");
        }
        if wanted.wanted == Phase::Running
            && let Err(error) = self.order(id, Steer::Resume).await
        {
            tracing::error!(%id, "a machine whose move was called off does not resume: {error:#}");
        }
        self.parts.cluster.register(Change::Stayed {
            machine: id.clone(),
            why: why.to_owned(),
        });
    }

    async fn give_up_machine(&mut self, id: &MachineId, leaving: Leaving) -> anyhow::Result<()> {
        if matches!(leaving, Leaving::Leaves) {
            waiting::forget(id);
        }
        if let Some(running) = self.running.remove(id) {
            self.sockets_remove(id);
            self.parts.processes.end(&running.socket).await?;
        }
        let Some(held) = self.held.0.get(id).cloned() else {
            return Ok(());
        };
        for region in &held.regions {
            let since = Instant::now();
            let mut outcome = self.parts.memory.remove(&region.name)?;
            while outcome == Outcome::InUse && since.elapsed() < LETTING_GO {
                tokio::time::sleep(Duration::from_millis(50)).await;
                outcome = self.parts.memory.remove(&region.name)?;
            }
            if outcome == Outcome::InUse {
                bail!("region {} of {id} is still in use", region.name);
            }
            tracing::info!(%id, region = %region.name, ?outcome, "a region is given up");
        }
        for tap in &held.taps {
            self.untap(tap);
        }
        match leaving {
            Leaving::Stays => {
                if let Some(entry) = self.held.0.get_mut(id) {
                    entry.regions.clear();
                    entry.taps.clear();
                }
            }
            Leaving::Leaves => {
                self.drop_volumes(&held.volumes).await;
                self.held.0.remove(id);
            }
        }
        self.keep_held();
        Ok(())
    }

    fn route(&mut self) {
        let Some(network) = self.parts.network.clone() else {
            return;
        };
        let prefix = self.parts.paths.taps.clone();
        let Some(routes) = self
            .parts
            .cluster
            .routes(&|machine, net| crate::vmm::tap_name(&prefix, machine, net))
        else {
            return;
        };
        if self.routed.as_ref() == Some(&routes) {
            return;
        }
        match network
            .lock()
            .expect("the network is not poisoned")
            .apply(&routes)
        {
            Ok(()) => self.routed = Some(routes),
            Err(error) => tracing::error!("the routes are not applied: {error:#}"),
        }
    }

    fn make_disks(&mut self, state: &State) {
        self.unmade.keep_only(state.making.keys());
        let node = self.node();
        for (disk, making) in state.making.iter().filter(|(_, making)| making.on == node) {
            match &making.step {
                Step::Resolve(image) => self.resolve(disk, image),
                Step::Wait => {}
                Step::Fail(why) => {
                    if self.unmade.first(disk, Stage::Make) {
                        tracing::warn!(%disk, why, "the disk cannot be made");
                        self.parts.cluster.register(Change::DiskFailed {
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
        let Some(maker) = self.parts.maker.clone() else {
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
        let (cluster, disk, image) = (self.parts.cluster.clone(), disk.clone(), image.clone());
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
                self.parts.cluster.register(known);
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
        let (cluster, making_now) = (self.parts.cluster.clone(), self.making.clone());
        let (disk, source, layer) = (disk.clone(), source.clone(), layer.clone());
        tokio::spawn(async move {
            tracing::info!(%disk, ?source, %layer, "making a disk");
            let hooks = Arc::new(ClusterHooks {
                cluster: cluster.clone(),
                runtime: tokio::runtime::Handle::current(),
            });
            let made = tokio::task::spawn_blocking(move || maker.make(&source, &layer, hooks))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|made| made);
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
        });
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

    fn give_up_layers(&mut self) -> anyhow::Result<()> {
        let node = self.node();
        let state = self.parts.cluster.state();
        let used: BTreeSet<&MemoryLayerName> = self
            .held
            .0
            .values()
            .flat_map(|held| &held.regions)
            .flat_map(|region| &region.under)
            .collect();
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
            let outcome = self.parts.memory.forget(&layer)?;
            tracing::info!(%layer, ?outcome, "a layer of memory is given up");
            if outcome != Outcome::InUse {
                self.saving.remove(&layer);
                self.parts.cluster.register(Change::Gone {
                    layer,
                    on: node.clone(),
                });
            }
        }
        Ok(())
    }

    fn forget_layers(&mut self, state: &State) {
        if self.asked_local.elapsed() >= LOCAL_EVERY {
            self.parts.link.order(Order::Local);
            self.asked_local = Instant::now();
        }
        let Some(local) = self.parts.link.heard.take_local() else {
            return;
        };
        let held: BTreeSet<&MemoryLayerName> = self
            .held
            .0
            .values()
            .flat_map(|held| &held.regions)
            .flat_map(|region| region.under.iter().chain(std::iter::once(&region.own)))
            .chain(&self.saving)
            .collect();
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
        let position = self.parts.cluster.position();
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
                self.parts.link.order(Order::Forget(forgotten));
            }
        }
        self.absent = Some(Absent {
            seen: Instant::now(),
            position,
            layers: absent,
        });
    }

    async fn stock(&mut self) -> anyhow::Result<()> {
        self.spares.retain(|socket| socket.exists());
        while self.spares.len() < self.parts.spare {
            let socket = self.parts.paths.vmms.join(format!("{}.sock", fresh("vmm")));
            self.parts.processes.spawn(&socket)?;
            crate::vmm::connect(&socket).await?;
            tracing::info!(socket = %socket.display(), "a spare vmm is started");
            self.spares.push(socket);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Resolve,
    Make,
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
    Stop,
}

fn runs_elsewhere_by_mistake(state: &State, id: &MachineId, phase: Phase) -> bool {
    matches!(phase, Phase::Running | Phase::Paused)
        && state.machines.get(id).is_some_and(|machine| {
            matches!(machine.wanted, Phase::Running | Phase::Paused) && machine.on.is_some()
        })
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
