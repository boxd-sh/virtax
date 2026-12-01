use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use virtax_machine::proto as machine;
use virtax_vmm as vmm;

use crate::cluster::Cluster;
use crate::config::Paths;
use crate::link::{Heard, Link, Order};
use crate::maker::{ClusterHooks, Maker};
use crate::memory::{Memory, Outcome};
use crate::names::*;
use crate::state::{
    Before, Change, Disk, Kept, Machine, Phase, Point, Region, Saved, State, Taken,
};
use crate::vmm::{Orders, Processes};

const TICK: Duration = Duration::from_secs(5);
const ASKING: Duration = Duration::from_secs(2);
const FREEZING: Duration = Duration::from_secs(30);
const SAVING: Duration = Duration::from_secs(600);
const BRINGING: Duration = Duration::from_secs(600);
const LETTING_GO: Duration = Duration::from_secs(10);
const WARMING: Duration = Duration::from_secs(120);
const DROPPING: Duration = Duration::from_secs(60);
const FETCHING: Duration = Duration::from_secs(120);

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
}

pub struct Worker<C, P> {
    parts: Parts<C, P>,
    running: BTreeMap<MachineId, Running>,
    spares: Vec<PathBuf>,
    held: Held,
    saving: BTreeSet<MemoryLayerName>,
    making: Arc<Mutex<BTreeSet<VolumeName>>>,
    unmade: Started,
    layers: Arc<Mutex<Layers>>,
    routed: Option<virtax_network::Routes>,
    captured: BTreeSet<PointId>,
}

fn fresh(of: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{of}.{nanos:x}")
}

fn layers_path(paths: &Paths) -> PathBuf {
    paths.held.with_file_name("layers.json")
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
    Machine(MachineId, Phase),
}

async fn holding(orders: &mut Orders) -> anyhow::Result<Holding> {
    let answer = tokio::time::timeout(ASKING, orders.holding(vmm::HoldingRequest {}))
        .await
        .context("the vmm does not answer")?
        .map_err(refused("say what it holds"))?
        .into_inner();
    Ok(match answer.holding {
        Some(vmm::holding_answer::Holding::Busy(busy)) => Holding::Machine(
            busy.holding
                .map(|held| MachineId::from(held.id))
                .context("a busy vmm named no machine")?,
            phase(busy.phase)?,
        ),
        Some(vmm::holding_answer::Holding::Spare(_)) | None => Holding::Nothing,
    })
}

impl<C: Cluster, P: Processes> Worker<C, P> {
    pub fn new(parts: Parts<C, P>) -> anyhow::Result<Self> {
        let held = Held::load(&parts.paths.held)?;
        let layers = Arc::new(Mutex::new(Layers::load(&layers_path(&parts.paths))));
        Ok(Self {
            parts,
            running: BTreeMap::new(),
            spares: Vec::new(),
            held,
            saving: BTreeSet::new(),
            making: Arc::default(),
            unmade: Started::default(),
            layers,
            routed: None,
            captured: BTreeSet::new(),
        })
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

    pub async fn work(mut self, stop: CancellationToken) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.parts.paths.vmms)?;
        self.inventory().await?;
        let mut changes = self.parts.cluster.changes();
        loop {
            changes.mark_unchanged();
            self.pass().await;
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep(TICK) => {}
                () = stop.cancelled() => return Ok(()),
            }
        }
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
                Ok(Holding::Machine(id, phase)) => {
                    tracing::info!(%id, %phase, socket = %socket.display(), "found a machine running");
                    self.sockets_insert(&id, &socket);
                    self.running.insert(
                        id,
                        Running {
                            socket,
                            orders,
                            phase,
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
        let state = self.parts.cluster.state();
        let node = self.node();
        let ids: Vec<MachineId> = self.running.keys().cloned().collect();
        for id in ids {
            let Some(running) = self.running.get_mut(&id) else {
                continue;
            };
            match holding(&mut running.orders).await {
                Ok(Holding::Machine(held, phase)) if held == id => running.phase = phase,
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
        let gone: Vec<MachineId> = self
            .running
            .keys()
            .chain(self.held.0.keys())
            .filter(|id| !here.contains(*id))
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
            if let Err(error) = self.reconcile(&state, id, wanted).await {
                tracing::error!(%id, "{error:#}");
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
        self.make_disks(&state);
        self.route();
        if let Err(error) = self.give_up_layers() {
            tracing::error!("{error:#}");
        }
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
        let local = self.running.get(id).map(|running| running.phase);
        match (local, wanted.wanted) {
            (None, Phase::Running | Phase::Paused) => {
                self.start(state, id, wanted).await?;
                if let (Some(begin), Some(running)) = (&wanted.begin, self.running.get(id)) {
                    tokio::spawn(crate::inside::tell(
                        id.0.clone(),
                        running.socket.clone(),
                        begin.clone(),
                    ));
                }
                if wanted.wanted == Phase::Paused {
                    self.order(id, Steer::Pause).await?;
                }
                self.report(id, wanted.wanted);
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
            (Some(_), Phase::Stopped) => {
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
                self.report(id, Phase::Running);
            }
            (Some(phase @ (Phase::Running | Phase::Paused)), _) => {
                if wanted.phase != phase {
                    self.report(id, phase);
                }
            }
        }
        Ok(())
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
        self.until(
            WARMING,
            "the storage server to say each volume is warm",
            |order| matches!(order, Order::Warm(volume) if volumes.contains(volume)),
            |_, heard| volumes.iter().all(|volume| heard.warm.contains(volume)),
        )
        .await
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
        let regions: Vec<Region> = match &from {
            Some(taken) => taken.memory.clone(),
            None => vec![Region {
                at: 0,
                size: wanted.shape.memory,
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
            let tap = crate::vmm::tap_name(&self.parts.paths.taps, &id.0, &net.name.0);
            entry.taps.push(tap.clone());
            match &self.parts.network {
                Some(network) => {
                    let address = net
                        .address
                        .parse()
                        .with_context(|| format!("{} is not an address of a net", net.address))?;
                    network
                        .lock()
                        .expect("the network is not poisoned")
                        .tap(&tap.parse()?, address)?;
                }
                None => crate::vmm::make_tap(&tap)?,
            }
        }
        let held = entry.clone();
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
        let (socket, mut orders) = self.spare().await?;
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
                    cpus: wanted.shape.cpus,
                    memory: wanted.shape.memory,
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
                    by: machine::boot::By::Kernel.into(),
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
                boot: Some(vmm::fittings::Boot::Kernel(vmm::KernelBoot {
                    kernel: wanted.boot.kernel.display().to_string(),
                    command_line: wanted.boot.command_line.clone(),
                    initramfs: None,
                })),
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
                assets: wanted.boot.assets.as_ref().map(|assets| vmm::Assets {
                    from: vec![assets.display().to_string()],
                }),
            }),
        };
        let started = async {
            orders
                .take(request)
                .await
                .map_err(refused("take the machine"))?;
            let busy = orders
                .start(vmm::StartRequest {})
                .await
                .map_err(refused("start the machine"))?
                .into_inner();
            phase(busy.phase)
        }
        .await;
        match started {
            Ok(phase) => Ok(Running {
                socket,
                orders,
                phase,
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
            taken: taken.clone(),
        });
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

    async fn give_up_machine(&mut self, id: &MachineId, leaving: Leaving) -> anyhow::Result<()> {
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
            match &self.parts.network {
                Some(network) => {
                    let untapped = tap.parse().and_then(|tap| {
                        network
                            .lock()
                            .expect("the network is not poisoned")
                            .untap(&tap)
                    });
                    if let Err(error) = untapped {
                        tracing::warn!(%tap, "the tap stays: {error:#}");
                    }
                }
                None => crate::vmm::remove_tap(tap),
            }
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
            if state
                .volumes
                .get(disk)
                .is_some_and(|volume| volume.live.as_ref() == Some(&making.layer))
            {
                if self.unmade.first(disk) {
                    self.parts.cluster.register(Change::DiskFailed {
                        disk: disk.clone(),
                        why: "the disk has no frozen layer to be made into".into(),
                    });
                }
                continue;
            }
            let known = match &making.before {
                Before::Nothing => None,
                Before::Whole { size, says } => Some(Change::DiskReady {
                    disk: disk.clone(),
                    size: *size,
                    says: says.as_deref().and_then(|says| {
                        <virtax_machine::proto::ImageSays as prost::Message>::decode(says).ok()
                    }),
                }),
                Before::Unknown
                    if let Some(known) = self
                        .layers
                        .lock()
                        .expect("the layers made are not poisoned")
                        .0
                        .get(&making.layer) =>
                {
                    Some(Change::DiskReady {
                        disk: disk.clone(),
                        size: known.size,
                        says: known.says.as_deref().and_then(|says| {
                            <virtax_machine::proto::ImageSays as prost::Message>::decode(says).ok()
                        }),
                    })
                }
                Before::Unknown => Some(Change::DiskFailed {
                    disk: disk.clone(),
                    why: format!(
                        "the layer {} is whole in the pool already, and no ready disk says how large it is",
                        making.layer
                    ),
                }),
                Before::Half => Some(Change::DiskFailed {
                    disk: disk.clone(),
                    why: format!(
                        "the layer {} was left half made in the pool by an earlier try",
                        making.layer
                    ),
                }),
            };
            if let Some(known) = known {
                if self.unmade.first(disk) {
                    tracing::info!(%disk, layer = %making.layer, "the disk's layer was made before");
                    self.parts.cluster.register(known);
                }
                continue;
            }
            let Some(maker) = self.parts.maker.clone() else {
                if self.unmade.first(disk) {
                    tracing::error!(%disk, "this worker cannot make disks");
                }
                continue;
            };
            if !self.unmade.first(disk) {
                continue;
            }
            if !self
                .making
                .lock()
                .expect("the disks being made are not poisoned")
                .insert(disk.clone())
            {
                continue;
            }
            let (cluster, making_now) = (self.parts.cluster.clone(), self.making.clone());
            let (layers, kept) = (self.layers.clone(), layers_path(&self.parts.paths));
            let (disk, making) = (disk.clone(), making.clone());
            tokio::spawn(async move {
                tracing::info!(%disk, source = ?making.source, layer = %making.layer, "making a disk");
                let hooks = Arc::new(ClusterHooks {
                    cluster: cluster.clone(),
                    runtime: tokio::runtime::Handle::current(),
                });
                let (source, layer) = (making.source.clone(), making.layer.clone());
                let made = tokio::task::spawn_blocking(move || maker.make(&source, &layer, hooks))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|made| made);
                if let Ok(made) = &made {
                    let mut known = layers.lock().expect("the layers made are not poisoned");
                    known.0.insert(
                        making.layer.clone(),
                        Known {
                            size: made.size,
                            says: made.says.as_ref().map(prost::Message::encode_to_vec),
                        },
                    );
                    known.keep(&kept);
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
            });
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

#[derive(Debug, Default, Serialize, Deserialize)]
struct Known {
    size: u64,
    says: Option<Vec<u8>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Layers(BTreeMap<LayerName, Known>);

impl Layers {
    fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn keep(&self, path: &Path) {
        let kept = serde_json::to_vec_pretty(self)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| std::fs::write(path, bytes).map_err(anyhow::Error::from));
        if let Err(error) = kept {
            tracing::warn!("cannot keep what the worker made: {error:#}");
        }
    }
}

#[derive(Debug, Default)]
struct Started(BTreeSet<VolumeName>);

impl Started {
    fn keep_only<'a>(&mut self, listed: impl Iterator<Item = &'a VolumeName>) {
        let listed: BTreeSet<&VolumeName> = listed.collect();
        self.0.retain(|disk| listed.contains(disk));
    }

    fn first(&mut self, disk: &VolumeName) -> bool {
        self.0.insert(disk.clone())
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod started {
    use super::*;

    #[test]
    fn a_disk_is_started_once_until_the_state_no_longer_lists_it() {
        let mut started = Started::default();
        let disk = VolumeName::from("dsk_a");
        assert!(started.first(&disk));
        started.keep_only([&disk].into_iter());
        assert!(!started.first(&disk));
        started.keep_only(std::iter::empty());
        assert!(started.first(&disk));
    }
}
