use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use virtax_cluster::proto::{self as cluster, ChainLayer, chain_layer, segment, stored_layer_name};
use virtax_cluster::{Common, Usage};
use virtax_machine::proto::{self as model, device};

use crate::cluster::Cluster;
use crate::names::*;
use crate::reported::{self, Reporting};
use crate::state::{
    self, AnyLayer, Boot, Change, Disk, Kept, Layer, LayerIs, Machine, MemoryLayer, Most, Net,
    Phase, Placed, Point, Refused, Region, Shape, Source, State, Step, Stretch, Taken, Volume,
};

const AGAIN: Duration = Duration::from_secs(1);
const BOOT: &str = "boot";

#[derive(Debug, Clone)]
pub struct Fitted {
    pub kernel: PathBuf,
    pub command_line: String,
    pub firmware: Option<PathBuf>,
    pub inside: Option<Inside>,
    pub kek: Option<virtax_cluster::configuration::SecretKey>,
}

struct Stores<'a> {
    kek: Option<&'a virtax_cluster::configuration::SecretKey>,
    stores: &'a [cluster::KeptStore],
}

impl Stores<'_> {
    fn sealed(&self, store: &str) -> Option<&cluster::KeptStore> {
        self.stores
            .iter()
            .find(|kept| kept.store.as_ref().is_some_and(|found| found.id == store))
    }
}

impl crate::inside::Secrets for Stores<'_> {
    fn secret(&self, secret: &model::SecretRef) -> Option<Vec<u8>> {
        let sealed = self.sealed(&secret.store)?.sealed.get(&secret.name)?;
        virtax_cluster::kek::open(self.kek?, sealed).ok()
    }

    fn store(&self, store: &str) -> Vec<(String, Vec<u8>)> {
        let (Some(kek), Some(kept)) = (self.kek, self.sealed(store)) else {
            return Vec::new();
        };
        kept.sealed
            .iter()
            .filter_map(|(name, sealed)| {
                Some((name.clone(), virtax_cluster::kek::open(kek, sealed).ok()?))
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Inside {
    pub assets: PathBuf,
    pub library: String,
}

impl Fitted {
    fn boot(&self, kind: i32) -> Boot {
        match (model::Kind::try_from(kind), &self.inside, &self.firmware) {
            (Ok(model::Kind::Efi), _, Some(firmware)) => Boot::Firmware {
                firmware: firmware.clone(),
            },
            (Ok(model::Kind::Oci), Some(inside), _) => Boot::Kernel {
                kernel: self.kernel.clone(),
                command_line: format!(
                    "console=ttyS0 panic=-1 root=/dev/pmem0 rootfstype=erofs rootflags=dax ro init=/init/root -- --library {}",
                    inside.library
                ),
                assets: Some(inside.assets.clone()),
            },
            _ => Boot::Kernel {
                kernel: self.kernel.clone(),
                command_line: self.command_line.clone(),
                assets: None,
            },
        }
    }
}

pub struct Real {
    proof: virtax_cluster::proof::NodeProof,
    node: NodeName,
    cluster: Arc<virtax_cluster::Cluster>,
    stretches: Vec<Stretch>,
    fitted: Fitted,
    changed: watch::Sender<u64>,
    reports: tokio::sync::mpsc::UnboundedSender<Queued>,
    granting: tokio::sync::Mutex<()>,
    granted: Mutex<BTreeSet<(PoolVolumeName, u64)>>,
    usage: Mutex<BTreeMap<String, Nodes>>,
    overcommit: std::sync::OnceLock<virtax_cluster::Overcommit>,
}

/// What a worker tells the control nodes of itself: its usage, its size, how
/// far its memory may be promised, and its build.
fn usage_request(
    node: &NodeName,
    usage: &Usage,
    overcommit: virtax_cluster::Overcommit,
) -> cluster::UsageRequest {
    cluster::UsageRequest {
        from: node.0.clone(),
        usage: Some(cluster::Usage {
            load: usage.load,
            cpu: usage.cpu,
            memory: usage.memory,
            cpus: usage.cpus,
            memory_total: usage.memory_total,
            memory_in_use: usage.memory_in_use,
            memory_reclaimable: usage.memory_reclaimable,
            overcommit: Some(overcommit.proto()),
            memory_put_away: None,
            put_away_room: None,
        }),
        build: virtax_cluster::BUILD.to_owned(),
    }
}

type Nodes = virtax_cluster::proto::nodes_client::NodesClient<
    tonic::service::interceptor::InterceptedService<
        tonic::transport::Channel,
        virtax_cluster::proof::Carry,
    >,
>;

impl Real {
    /// How far this worker lets placement promise its memory, which it says
    /// with every usage report; set once, from its own configuration.
    pub fn overcommits(&self, overcommit: virtax_cluster::Overcommit) {
        let _ = self.overcommit.set(overcommit);
    }

    fn overcommit(&self) -> virtax_cluster::Overcommit {
        self.overcommit.get().copied().unwrap_or_default()
    }

    pub async fn start(
        node: virtax_cluster::Node,
        common: Common,
        keep: &Path,
        stretches: Vec<Stretch>,
        fitted: Fitted,
    ) -> anyhow::Result<Arc<Self>> {
        let name = NodeName::from(node.name().as_str());
        let proof = virtax_cluster::proof::NodeProof::new(common.node_key.as_ref());
        if common.controls.is_empty() {
            anyhow::bail!("the configuration names no control node");
        }
        let cluster = Arc::new(virtax_cluster::Cluster::start(node, common, keep).await?);
        let changed = watch::Sender::new(0);
        let (reports, queued) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(report_in_order(
            Arc::clone(&cluster),
            name.clone(),
            changed.clone(),
            queued,
        ));
        let real = Arc::new(Self {
            node: name,
            cluster,
            stretches,
            fitted,
            changed,
            reports,
            granting: tokio::sync::Mutex::new(()),
            granted: Mutex::new(BTreeSet::new()),
            usage: Mutex::new(BTreeMap::new()),
            overcommit: std::sync::OnceLock::new(),
            proof: proof.clone(),
        });
        if let Some(mut agreed) = real.cluster.repository().subscribe() {
            let changed = real.changed.clone();
            tokio::spawn(async move {
                loop {
                    match agreed.recv().await {
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            changed.send_modify(|generation| *generation += 1);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                }
            });
        }
        Ok(real)
    }

    pub fn cluster(&self) -> &virtax_cluster::Cluster {
        &self.cluster
    }

    fn propose(&self, reported: cluster::Reported) {
        let change = cluster::Change {
            change: Some(cluster::change::Change::Reported(reported.clone())),
        };
        self.cluster.repository().register(change.clone());
        self.changed.send_modify(|generation| *generation += 1);
        let queued = Queued {
            reported,
            registered: Some(change),
            done: None,
        };
        if self.reports.send(queued).is_err() {
            tracing::error!("the worker's reports are no longer proposed");
        }
    }
}

struct Queued {
    reported: cluster::Reported,
    registered: Option<cluster::Change>,
    done: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

fn stamped(
    reported: &cluster::Reported,
    by: &NodeName,
    incarnation: u64,
    sequence: u64,
) -> cluster::Change {
    cluster::Change {
        change: Some(cluster::change::Change::Reported(cluster::Reported {
            by: by.0.clone(),
            incarnation,
            sequence,
            ..reported.clone()
        })),
    }
}

async fn report_in_order(
    cluster: Arc<virtax_cluster::Cluster>,
    by: NodeName,
    changed: watch::Sender<u64>,
    mut queued: tokio::sync::mpsc::UnboundedReceiver<Queued>,
) {
    let incarnation = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
        });
    let mut sequence: u64 = 0;
    let repository = Arc::clone(cluster.repository());
    let proposer = Arc::clone(cluster.proposer());
    while let Some(first) = queued.recv().await {
        let mut next = Some(first);
        while let Some(report) = next.take() {
            sequence += 1;
            let stamped = stamped(&report.reported, &by, incarnation, sequence);
            let outcome = loop {
                match proposer.propose(stamped.clone()).await {
                    Ok((at, outcome)) => {
                        repository.reached(at).await;
                        break outcome;
                    }
                    Err(error) => {
                        tracing::debug!(%error, sequence, "proposing again");
                        tokio::time::sleep(AGAIN).await;
                    }
                }
            };
            tracing::debug!(sequence, ?outcome, "the cluster took a report");
            if let Some(registered) = &report.registered {
                repository.forget(registered);
            }
            changed.send_modify(|generation| *generation += 1);
            let unordered = cluster::Change {
                change: Some(cluster::change::Change::Reported(report.reported.clone())),
            };
            if let Some(follow) = after_refusal(&unordered, outcome.as_ref()) {
                tracing::warn!(refused = ?unordered, then = ?follow, "the cluster refused a report");
                repository.register(follow.clone());
                changed.send_modify(|generation| *generation += 1);
                if let Some(cluster::change::Change::Reported(reported)) = follow.change.clone() {
                    next = Some(Queued {
                        reported,
                        registered: Some(follow),
                        done: None,
                    });
                }
            }
            if let Some(done) = report.done {
                let _ = done.send(match outcome {
                    Some(virtax_cluster::apply::Outcome::Refused(refusal)) => Err(refusal.reason),
                    Some(virtax_cluster::apply::Outcome::Done(_)) | None => Ok(()),
                });
            }
        }
    }
}

fn after_refusal(
    change: &cluster::Change,
    outcome: Option<&virtax_cluster::apply::Outcome>,
) -> Option<cluster::Change> {
    use cluster::reported::Reported as R;
    let Some(virtax_cluster::apply::Outcome::Refused(refusal)) = outcome else {
        return None;
    };
    let Some(cluster::change::Change::Reported(cluster::Reported {
        reported: Some(R::Resolved(resolved)),
        ..
    })) = &change.change
    else {
        return None;
    };
    Some(cluster::Change {
        change: Some(cluster::change::Change::Reported(cluster::Reported {
            reported: Some(R::Failed(cluster::reported::Failed {
                failed: resolved.disk.clone(),
                why: format!(
                    "the cluster refused the image's digest {}: {}",
                    resolved.digest, refusal.reason
                ),
            })),
            ..Default::default()
        })),
    })
}

impl Cluster for Real {
    async fn decide(&self, change: Change) -> Result<(), String> {
        let Reporting::Reported(reported) = reported::reporting(&change) else {
            return Err(format!("the cluster has no change for {change:?}"));
        };
        let (done, decided) = tokio::sync::oneshot::channel();
        self.reports
            .send(Queued {
                reported,
                registered: None,
                done: Some(done),
            })
            .map_err(|_| String::from("the worker's reports are no longer proposed"))?;
        decided
            .await
            .map_err(|_| String::from("the worker's reports stopped before this one was decided"))?
    }

    fn node(&self) -> &NodeName {
        &self.node
    }

    fn state(&self) -> State {
        let mut state = from_cluster(&self.cluster.repository().state(), &self.fitted);
        state.pools.clone_from(&self.stretches);
        let agreed = self.cluster.repository().state();
        let maker = agreed
            .members
            .iter()
            .filter(|member| {
                member.health() == cluster::Health::Alive
                    && member.membership() == cluster::Membership::Serving
            })
            .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
                cluster::learner::Kind::Worker(worker) => Some(worker.name.as_str()),
                cluster::learner::Kind::Ingress(_) => None,
            })
            .min();
        match maker == Some(self.node.0.as_str()) {
            true => state
                .making
                .values_mut()
                .for_each(|making| making.on = self.node.clone()),
            false => state.making.clear(),
        }
        state
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn position(&self) -> u64 {
        self.cluster.repository().agreed().0.0
    }

    fn register(&self, change: Change) {
        match reported::reporting(&change) {
            Reporting::Reported(reported) => self.propose(reported),
            Reporting::Lacking(what) => {
                tracing::warn!(
                    what,
                    ?change,
                    "the cluster has no change for this; it is lost"
                )
            }
            Reporting::Unreported => {}
        }
    }

    async fn grant(&self, layer: &AnyLayer) -> Result<Placed, Refused> {
        let _turn = self.granting.lock().await;
        let mut state = self.state();
        let mut granted = self
            .granted
            .lock()
            .expect("the grants are not poisoned")
            .clone();
        let placed = match layer {
            AnyLayer::Disk(name) => {
                state.layers.entry(name.clone()).or_insert_with(|| Layer {
                    is: LayerIs::Live { pushed: 0 },
                    segments: Vec::new(),
                });
                state.grant_avoiding(layer, &self.node, &granted)?
            }
            AnyLayer::Memory(name) => {
                state
                    .memory
                    .entry(name.clone())
                    .or_insert_with(|| MemoryLayer {
                        size: 0,
                        segments: Vec::new(),
                        whole: false,
                        here: BTreeSet::new(),
                    });
                state.grant_avoiding(layer, &self.node, &granted)?
            }
            AnyLayer::State(_) => state.grant_avoiding(layer, &self.node, &granted)?,
        };
        granted.insert((placed.on.clone(), placed.at));
        *self.granted.lock().expect("the grants are not poisoned") = granted;
        match reported::granted(&placed, layer) {
            Reporting::Reported(reported) => self.propose(reported),
            Reporting::Lacking(what) => tracing::warn!(what, "a grant the cluster cannot hold"),
            Reporting::Unreported => {}
        }
        Ok(placed)
    }

    fn worker_at(&self, worker: &NodeName) -> Option<std::net::Ipv4Addr> {
        self.cluster
            .repository()
            .state()
            .members
            .iter()
            .find_map(|member| match member.node.as_ref()?.kind.as_ref()? {
                cluster::learner::Kind::Worker(found) if found.name == worker.0 => {
                    found.at.parse().ok()
                }
                _ => None,
            })
    }

    fn peer(&self, worker: &NodeName) -> Option<crate::peers::Client> {
        let at = self.worker_at(worker)?;
        let channel =
            virtax_program::tcp_channel(&at.to_string(), virtax_cluster::ports::WORKERS).ok()?;
        Some(
            crate::proto::workers_client::WorkersClient::with_interceptor(
                channel,
                self.proof.carry(),
            ),
        )
    }

    fn routes(&self, tap: &dyn Fn(&str, &str) -> String) -> Option<virtax_network::Routes> {
        let (at, agreed) = self.cluster.repository().agreed();
        let _ = agreed;
        let state = self.cluster.repository().state();
        let mut routes = crate::net::routes(&state, at.0, &self.node, tap);
        routes.services = self
            .cluster
            .common()
            .host_services
            .iter()
            .filter_map(|service| service.at.as_str().parse().ok())
            .collect();
        Some(routes)
    }

    fn placed_at(&self, address: &str) -> Option<cluster::Placed> {
        let wanted: std::net::IpAddr = address.parse().ok()?;
        self.cluster
            .repository()
            .state()
            .machines
            .into_iter()
            .find(|placed| {
                placed.on.as_deref() == Some(self.node.0.as_str())
                    && placed.shape.iter().flat_map(|shape| &shape.devices).any(|device| {
                        matches!(&device.kind, Some(device::Kind::Net(net))
                            if net.address.as_deref().and_then(|at| at.parse().ok()) == Some(wanted))
                    })
            })
    }

    fn secret(&self, store: &str, name: &str) -> Option<Vec<u8>> {
        let state = self.cluster.repository().state();
        let stores = Stores {
            kek: self.fitted.kek.as_ref(),
            stores: &state.stores,
        };
        crate::inside::Secrets::secret(
            &stores,
            &model::SecretRef {
                store: store.to_owned(),
                name: name.to_owned(),
            },
        )
    }

    fn directory(&self) -> crate::dns::Directory {
        crate::dns::Directory::new(&self.cluster.repository().state())
    }

    async fn usage(&self, usage: Usage) {
        let request = usage_request(&self.node, &usage, self.overcommit());
        let Some(control) = self
            .cluster
            .leader()
            .or_else(|| self.cluster.controls().first())
            .cloned()
        else {
            return;
        };
        let client = {
            let mut clients = self
                .usage
                .lock()
                .expect("the usage clients are not poisoned");
            match clients.get(control.name.as_str()) {
                Some(client) => client.clone(),
                None => {
                    let Ok(channel) = virtax_program::tcp_channel(
                        control.at.as_str(),
                        virtax_cluster::ports::NODES,
                    ) else {
                        tracing::warn!(control = %control.name.as_str(), "the control node's address is unusable");
                        return;
                    };
                    let client = virtax_cluster::proto::nodes_client::NodesClient::with_interceptor(
                        channel,
                        self.proof.carry(),
                    );
                    clients.insert(control.name.as_str().to_owned(), client.clone());
                    client
                }
            }
        };
        match client.clone().usage(request).await {
            Ok(_) => {
                tracing::debug!(?usage, control = %control.name.as_str(), "the usage was taken")
            }
            Err(status) => {
                tracing::warn!(%status, control = %control.name.as_str(), "the usage was not taken")
            }
        }
    }
}

fn phase(value: i32) -> Phase {
    match model::Phase::try_from(value) {
        Ok(model::Phase::Running) => Phase::Running,
        Ok(model::Phase::Paused) => Phase::Paused,
        Ok(model::Phase::Hibernated) => Phase::Hibernated,
        Ok(model::Phase::Stopped) | Err(_) => Phase::Stopped,
    }
}

fn shape(shape: Option<&model::Shape>) -> (Shape, Vec<Disk>) {
    let devices = shape
        .map(|shape| shape.devices.as_slice())
        .unwrap_or_default();
    let disks: Vec<Disk> = devices
        .iter()
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Block(block)) => Some(block),
            Some(device::Kind::Net(_)) | None => None,
        })
        .enumerate()
        .map(|(index, block)| Disk {
            name: match index {
                0 => BlockName::from(BOOT),
                _ => block.name.as_str().into(),
            },
            volume: block.disk.as_str().into(),
        })
        .collect();
    let nets = devices
        .iter()
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Net(net)) => Some(Net {
                name: net.name.as_str().into(),
                address: net.address.clone().unwrap_or_default(),
            }),
            Some(device::Kind::Block(_)) | None => None,
        })
        .collect();
    (
        Shape {
            cpus: shape.map_or(1, |shape| shape.cpus),
            memory: shape.map_or(0, |shape| shape.memory),
            boot: disks
                .first()
                .map_or_else(|| BlockName::from("root"), |disk| disk.name.clone()),
            nets,
        },
        disks,
    )
}

fn layer_name(name: Option<&cluster::StoredLayerName>) -> Option<AnyLayer> {
    match name?.name.as_ref()? {
        stored_layer_name::Name::Disk(name) => Some(AnyLayer::Disk(name.as_str().into())),
        stored_layer_name::Name::Memory(name) => Some(AnyLayer::Memory(name.as_str().into())),
        stored_layer_name::Name::State(point) => Some(AnyLayer::State(point.as_str().into())),
    }
}

fn chain(chain: &[ChainLayer]) -> (Vec<LayerName>, Option<LayerName>) {
    let frozen = chain
        .iter()
        .filter(|layer| layer.is() == chain_layer::Is::Frozen)
        .map(|layer| LayerName::from(layer.layer.as_str()))
        .collect();
    let live = chain
        .iter()
        .find(|layer| layer.is() == chain_layer::Is::Live)
        .map(|layer| LayerName::from(layer.layer.as_str()));
    (frozen, live)
}

fn region(region: &cluster::MemoryRegion) -> Region {
    Region {
        at: region.at,
        size: region.size,
        layers: region
            .layers
            .iter()
            .map(|layer| layer.as_str().into())
            .collect(),
    }
}

fn before(state: &State, layer: &LayerName, image: Option<&cluster::ImageLayer>) -> state::Before {
    use prost::Message;
    let Some(found) = state.layers.get(layer) else {
        return state::Before::Nothing;
    };
    match (
        found.is_whole(),
        found.segments.is_empty(),
        image.filter(|image| image.made),
    ) {
        (false, true, _) => state::Before::Nothing,
        (false, false, _) => state::Before::Half,
        (true, _, Some(image)) => state::Before::Whole {
            size: image.size,
            says: image.says.as_ref().map(Message::encode_to_vec),
        },
        (true, _, None) => state::Before::Unsized,
    }
}

fn image_step(
    agreed: &cluster::State,
    state: &State,
    making: &cluster::Making,
    image: state::Image,
) -> Step {
    if making.digest.is_empty() {
        return Step::Resolve(image);
    }
    let Some(found) = agreed
        .images
        .iter()
        .find(|found| found.digest == making.digest)
    else {
        return Step::Fail(format!(
            "the cluster keeps no layer for the image's digest {}",
            making.digest
        ));
    };
    if found.maker != making.disk {
        let maker_is_made = agreed
            .making
            .iter()
            .any(|other| other.disk == found.maker && other.digest == making.digest);
        return match maker_is_made {
            true => Step::Wait,
            false if found.maker.is_empty() => Step::Fail(format!(
                "no disk makes the layer {} of the image's digest {}",
                found.layer, making.digest
            )),
            false => Step::Fail(format!(
                "disk {} was to make the layer {} of the image's digest {} and is no longer being made",
                found.maker, found.layer, making.digest
            )),
        };
    }
    let layer = LayerName::from(found.layer.as_str());
    Step::Make {
        before: before(state, &layer, Some(found)),
        source: Source::Image {
            image,
            digest: making.digest.as_str().into(),
        },
        layer,
    }
}

fn credentials_of(
    credentials: &cluster::ImageCredentials,
    secrets: &Stores<'_>,
) -> Option<state::Credentials> {
    use crate::inside::Secrets;
    let password = match credentials.password.as_ref()? {
        cluster::image_credentials::Password::Sealed(sealed) => {
            virtax_cluster::kek::open(secrets.kek?, sealed).ok()?
        }
        cluster::image_credentials::Password::Secret(secret) => secrets.secret(secret)?,
    };
    Some(state::Credentials {
        username: credentials.username.clone(),
        password: String::from_utf8(password).ok()?,
    })
}

fn begin(placed: &cluster::Placed, secrets: &Stores<'_>) -> Option<Vec<u8>> {
    let shape = placed.shape.as_ref()?;
    if model::Kind::try_from(shape.kind) != Ok(model::Kind::Oci) {
        return None;
    }
    let inside = placed.inside.as_ref()?;
    let mounts = shape
        .devices
        .iter()
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Block(block)) => Some(block),
            Some(device::Kind::Net(_)) | None => None,
        })
        .skip(1)
        .filter_map(|block| {
            Some(virtax_init_proto::init::Mount {
                block: block.name.clone(),
                at: block.mount_at.clone()?,
            })
        })
        .collect();
    Some(crate::inside::begin(
        &placed.id,
        &placed.name,
        inside,
        mounts,
        secrets,
    ))
}

pub fn from_cluster(agreed: &cluster::State, fitted: &Fitted) -> State {
    let mut state = State::new(virtax_storage::engine::SEGMENT, Vec::new());
    let secrets = Stores {
        kek: fitted.kek.as_ref(),
        stores: &agreed.stores,
    };
    for volume in &agreed.volumes {
        let (frozen, live) = chain(&volume.chain);
        for layer in &frozen {
            state.layers.insert(
                layer.clone(),
                Layer {
                    is: LayerIs::Frozen { whole: false },
                    segments: Vec::new(),
                },
            );
        }
        if let Some(layer) = &live {
            state.layers.insert(
                layer.clone(),
                Layer {
                    is: LayerIs::Live { pushed: 0 },
                    segments: Vec::new(),
                },
            );
        }
        state.volumes.insert(
            volume.name.as_str().into(),
            Volume {
                size: volume.size,
                frozen,
                live,
                open: volume.open.as_deref().map(NodeName::from),
            },
        );
    }
    let sizes: BTreeMap<MemoryLayerName, u64> = agreed
        .taken
        .iter()
        .filter_map(|taken| taken.taken.as_ref())
        .flat_map(|taken| taken.memory.iter().map(region))
        .chain(agreed.regions.iter().map(|found| {
            Region {
                at: found.at,
                size: found.size,
                layers: found
                    .layers
                    .iter()
                    .map(|layer| layer.as_str().into())
                    .collect(),
            }
        }))
        .flat_map(|region| {
            let size = region.size;
            region.layers.into_iter().map(move |layer| (layer, size))
        })
        .collect();
    for stored in &agreed.layers {
        match layer_name(stored.layer.as_ref()) {
            Some(AnyLayer::Disk(name)) => {
                let entry = state.layers.entry(name).or_insert_with(|| Layer {
                    is: LayerIs::Frozen { whole: false },
                    segments: Vec::new(),
                });
                if stored.whole {
                    entry.is = LayerIs::Frozen { whole: true };
                }
            }
            Some(AnyLayer::Memory(name)) => {
                let size = sizes.get(&name).copied().unwrap_or(0);
                state.memory.insert(
                    name,
                    MemoryLayer {
                        size,
                        segments: Vec::new(),
                        whole: stored.whole,
                        here: stored
                            .here
                            .iter()
                            .map(|node| node.as_str().into())
                            .collect(),
                    },
                );
            }
            Some(AnyLayer::State(_)) | None => {}
        }
    }
    let mut seen = BTreeSet::new();
    let mut states: Vec<(PointId, Placed)> = Vec::new();
    for segment in &agreed.segments {
        if !seen.insert((segment.on.as_str(), segment.at)) {
            continue;
        }
        let (by, layer) = match &segment.r#use {
            Some(segment::Use::Held(held)) => (held.by.as_str(), held.layer.as_ref()),
            Some(segment::Use::Sealed(sealed)) => ("", sealed.layer.as_ref()),
            Some(segment::Use::Free(_)) | None => continue,
        };
        let placed = Placed {
            on: segment.on.as_str().into(),
            at: segment.at,
            by: by.into(),
        };
        state.occupied.insert((placed.on.clone(), placed.at));
        match layer_name(layer) {
            Some(AnyLayer::Disk(name)) => {
                state
                    .layers
                    .entry(name)
                    .or_insert_with(|| Layer {
                        is: LayerIs::Frozen { whole: false },
                        segments: Vec::new(),
                    })
                    .segments
                    .push(placed);
            }
            Some(AnyLayer::Memory(name)) => {
                if let Some(found) = state.memory.get_mut(&name) {
                    found.segments.push(placed);
                }
            }
            Some(AnyLayer::State(point)) => states.push((point, placed)),
            None => {}
        }
    }
    for placed in &agreed.machines {
        let (shape, disks) = shape(placed.shape.as_ref());
        state.machines.insert(
            placed.id.as_str().into(),
            Machine {
                shape,
                most: placed
                    .shape
                    .as_ref()
                    .and_then(|shape| shape.most.as_ref())
                    .map(|most| Most {
                        cpus: most.cpus,
                        memory: most.memory,
                    }),
                boot: fitted.boot(placed.shape.as_ref().map_or(0, |shape| shape.kind)),
                disks,
                on: placed.on.as_deref().map(NodeName::from),
                phase: phase(placed.phase),
                wanted: phase(placed.wanted),
                from: placed.from.as_deref().map(PointId::from),
                moving: placed.moving.as_deref().map(NodeName::from),
                gently: placed.gently.map(Duration::from_secs),
                begin: begin(placed, &secrets),
                regions: agreed
                    .regions
                    .iter()
                    .filter(|region| region.machine == placed.id)
                    .map(|found| Region {
                        at: found.at,
                        size: found.size,
                        layers: found
                            .layers
                            .iter()
                            .map(|layer| layer.as_str().into())
                            .collect(),
                    })
                    .collect(),
            },
        );
    }
    let taken: BTreeMap<&str, &cluster::PointTaken> = agreed
        .taken
        .iter()
        .map(|taken| (taken.point.as_str(), taken))
        .collect();
    let made_of = |found: &cluster::Taken| Taken {
        on: NodeName::from(""),
        state: state::Saved(Vec::new()),
        memory: found.memory.iter().map(region).collect(),
        disks: found
            .disks
            .iter()
            .map(|disk| Disk {
                name: disk.name.as_str().into(),
                volume: disk.volume.as_str().into(),
            })
            .collect(),
    };
    for point in &agreed.points {
        let found = taken.get(point.id.as_str());
        let (shape, _) = shape(point.shape.as_ref());
        state.points.insert(
            point.id.as_str().into(),
            Point {
                of: point.of.as_str().into(),
                kept: Kept::ForCallers,
                shape,
                boot: fitted.boot(point.shape.as_ref().map_or(0, |shape| shape.kind)),
                taken: found.and_then(|found| found.taken.as_ref()).map(made_of),
                kept_in_pool: found.is_some_and(|found| found.kept),
                segments: Vec::new(),
                ready: point.ready,
                disks: point
                    .disks
                    .iter()
                    .map(|disk| Disk {
                        name: disk.name.as_str().into(),
                        volume: disk.disk.as_str().into(),
                    })
                    .collect(),
            },
        );
    }
    for found in &agreed.taken {
        if state
            .points
            .contains_key(&PointId::from(found.point.as_str()))
        {
            continue;
        }
        let tied = agreed
            .machines
            .iter()
            .find(|placed| placed.from.as_deref() == Some(found.point.as_str()));
        let taken_of = match found.machine.as_str() {
            "" => found
                .point
                .split_once('.')
                .map_or("", |(machine, _)| machine),
            machine => machine,
        };
        let (placed, kept) = match tied {
            Some(placed) => (placed, Kept::ForTheMachineAlone),
            None => match agreed.machines.iter().find(|placed| placed.id == taken_of) {
                Some(placed) => (placed, Kept::WhileMoving),
                None => continue,
            },
        };
        let (shape, _) = shape(placed.shape.as_ref());
        state.points.insert(
            found.point.as_str().into(),
            Point {
                of: placed.id.as_str().into(),
                kept,
                shape,
                boot: fitted.boot(placed.shape.as_ref().map_or(0, |shape| shape.kind)),
                taken: found.taken.as_ref().map(made_of),
                kept_in_pool: found.kept,
                segments: Vec::new(),
                ready: found.kept,
                disks: Vec::new(),
            },
        );
    }
    for (point, placed) in states {
        if let Some(found) = state.points.get_mut(&point) {
            found.segments.push(placed);
        }
    }
    state.images = agreed
        .images
        .iter()
        .map(|image| image.layer.as_str().into())
        .collect();
    for making in &agreed.making {
        let Some(from) = &making.from else {
            continue;
        };
        let volume = VolumeName::from(making.disk.as_str());
        let made_of = |source: Source| {
            let layer = state
                .volumes
                .get(&volume)
                .and_then(|found| found.frozen.first().or(found.live.as_ref()))?
                .clone();
            Some(Step::Make {
                before: before(&state, &layer, None),
                source,
                layer,
            })
        };
        let step = match from {
            cluster::making::From::Image(image) => Some(image_step(
                agreed,
                &state,
                making,
                state::Image {
                    image: image.clone(),
                    size: agreed
                        .disks
                        .iter()
                        .find(|disk| disk.id == making.disk)
                        .map_or(0, |disk| disk.size),
                    credentials: making
                        .credentials
                        .as_ref()
                        .and_then(|credentials| credentials_of(credentials, &secrets)),
                },
            )),
            cluster::making::From::Url(url) => made_of(Source::Url { url: url.clone() }),
            cluster::making::From::Empty(size) => made_of(Source::Empty { size: *size }),
        };
        if let Some(step) = step {
            state.making.insert(
                volume,
                state::Making {
                    on: NodeName::from(""),
                    step,
                },
            );
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk_name(name: &str) -> Option<cluster::StoredLayerName> {
        Some(cluster::StoredLayerName {
            name: Some(stored_layer_name::Name::Disk(name.into())),
        })
    }

    #[test]
    fn the_cluster_state_reads_as_the_worker_state() {
        let agreed = cluster::State {
            volumes: vec![cluster::Volume {
                name: "dsk_a".into(),
                size: 64 << 20,
                chain: vec![
                    ChainLayer {
                        layer: "image".into(),
                        is: chain_layer::Is::Frozen.into(),
                    },
                    ChainLayer {
                        layer: "live".into(),
                        is: chain_layer::Is::Live.into(),
                    },
                ],
                open: None,
            }],
            segments: vec![cluster::Segment {
                on: "storage-1".into(),
                at: 0,
                r#use: Some(segment::Use::Sealed(segment::Sealed {
                    layer: disk_name("image"),
                })),
            }],
            layers: vec![cluster::StoredLayer {
                layer: disk_name("image"),
                whole: true,
                here: Vec::new(),
            }],
            machines: vec![cluster::Placed {
                id: "mch_a".into(),
                on: Some("worker-0".into()),
                phase: model::Phase::Stopped.into(),
                wanted: model::Phase::Running.into(),
                shape: Some(model::Shape {
                    cpus: 2,
                    memory: 256 << 20,
                    kind: model::Kind::Oci.into(),
                    devices: vec![
                        model::Device {
                            kind: Some(device::Kind::Block(model::BlockDevice {
                                name: "root".into(),
                                disk: "dsk_a".into(),
                                mount_at: None,
                            })),
                        },
                        model::Device {
                            kind: Some(device::Kind::Net(model::NetDevice {
                                name: "eth0".into(),
                                network: "net_a".into(),
                                address: Some("10.64.0.2".into()),
                                egress: None,
                                names: Vec::new(),
                            })),
                        },
                    ],
                    ..Default::default()
                }),
                inside: Some(model::Inside {
                    run: Some(model::Run {
                        command: vec!["/bin/true".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            making: vec![cluster::Making {
                disk: "dsk_a".into(),
                from: Some(cluster::making::From::Image("alpine".into())),
                credentials: None,
                digest: String::new(),
            }],
            ..Default::default()
        };
        let fitted = Fitted {
            kernel: "/kernel".into(),
            command_line: "plain".into(),
            firmware: None,
            inside: Some(Inside {
                assets: "/assets".into(),
                library: "init-1".into(),
            }),
            kek: None,
        };
        let state = from_cluster(&agreed, &fitted);
        let volume = &state.volumes[&VolumeName::from("dsk_a")];
        assert_eq!(volume.frozen, vec![LayerName::from("image")]);
        assert_eq!(volume.live, Some(LayerName::from("live")));
        let image = &state.layers[&LayerName::from("image")];
        assert!(image.is_whole());
        assert_eq!(image.segments.len(), 1);
        let machine = &state.machines[&MachineId::from("mch_a")];
        assert_eq!(machine.on, Some(NodeName::from("worker-0")));
        assert_eq!(
            (machine.phase, machine.wanted),
            (Phase::Stopped, Phase::Running)
        );
        assert_eq!(machine.disks[0].name, BlockName::from("boot"));
        assert_eq!(machine.shape.nets[0].address, "10.64.0.2");
        assert!(matches!(
            &machine.boot,
            Boot::Kernel { command_line, assets, .. }
                if command_line.ends_with("--library init-1") && *assets == Some(PathBuf::from("/assets"))
        ));
        assert!(machine.begin.is_some());
        assert_eq!(
            state.making[&VolumeName::from("dsk_a")].step,
            Step::Resolve(state::Image {
                image: "alpine".into(),
                size: 0,
                credentials: None,
            })
        );
    }

    fn fitted() -> Fitted {
        Fitted {
            kernel: "/kernel".into(),
            command_line: String::new(),
            firmware: None,
            inside: None,
            kek: None,
        }
    }

    #[test]
    fn an_efi_machine_boots_by_the_firmware_when_the_worker_has_one() {
        let with = Fitted {
            firmware: Some("/firmware.fd".into()),
            ..fitted()
        };
        assert_eq!(
            with.boot(model::Kind::Efi.into()),
            Boot::Firmware {
                firmware: "/firmware.fd".into()
            }
        );
        assert!(matches!(
            with.boot(model::Kind::Oci.into()),
            Boot::Kernel { .. }
        ));
        assert!(matches!(
            fitted().boot(model::Kind::Efi.into()),
            Boot::Kernel { .. }
        ));
    }

    fn image_volume(name: &str, layer: &str) -> cluster::Volume {
        cluster::Volume {
            name: name.into(),
            size: 0,
            chain: vec![
                ChainLayer {
                    layer: layer.into(),
                    is: chain_layer::Is::Frozen.into(),
                },
                ChainLayer {
                    layer: format!("{name}-live"),
                    is: chain_layer::Is::Live.into(),
                },
            ],
            open: None,
        }
    }

    fn sealed(at: u64, layer: &str) -> cluster::Segment {
        cluster::Segment {
            on: "storage-1".into(),
            at,
            r#use: Some(segment::Use::Sealed(segment::Sealed {
                layer: disk_name(layer),
            })),
        }
    }

    #[test]
    fn a_point_s_state_keeps_its_segments_and_takes_more() {
        let state_of = |point: &str| {
            Some(cluster::StoredLayerName {
                name: Some(stored_layer_name::Name::State(point.into())),
            })
        };
        let agreed = cluster::State {
            machines: vec![cluster::Placed {
                id: "mch_a".into(),
                from: Some("pnt_a".into()),
                ..Default::default()
            }],
            taken: vec![cluster::PointTaken {
                point: "pnt_a".into(),
                kept: true,
                ..Default::default()
            }],
            segments: vec![cluster::Segment {
                on: "storage-1".into(),
                at: 0,
                r#use: Some(segment::Use::Sealed(segment::Sealed {
                    layer: state_of("pnt_a"),
                })),
            }],
            ..Default::default()
        };
        let mut state = from_cluster(&agreed, &fitted());
        let point = PointId::from("pnt_a");
        assert_eq!(state.state_segments(&point).unwrap().len(), 1);
        state.pools = vec![Stretch {
            on: "storage-1".into(),
            from: 0,
            to: 4 * state.segment,
        }];
        let placed = state
            .grant(&AnyLayer::State(point.clone()), &NodeName::from("worker-1"))
            .unwrap();
        assert_ne!(placed.at, 0);
        assert_eq!(state.state_segments(&point).unwrap().len(), 2);
    }

    #[test]
    fn a_point_a_move_took_is_known_here_so_that_its_state_can_be_kept() {
        let agreed = cluster::State {
            machines: vec![cluster::Placed {
                id: "mch_a".into(),
                ..Default::default()
            }],
            taken: vec![
                cluster::PointTaken {
                    point: "mch_a.18ed".into(),
                    ..Default::default()
                },
                cluster::PointTaken {
                    point: "mch_gone.18ed".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let state = from_cluster(&agreed, &fitted());
        let moving = &state.points[&PointId::from("mch_a.18ed")];
        assert_eq!(moving.of, MachineId::from("mch_a"));
        assert_eq!(moving.kept, Kept::WhileMoving);
        assert!(state.state_segments(&PointId::from("mch_a.18ed")).is_ok());
        assert!(
            !state.points.contains_key(&PointId::from("mch_gone.18ed")),
            "a point of no machine the cluster has is not known here"
        );
    }

    #[test]
    fn a_segment_the_cluster_holds_for_something_gone_is_never_granted_again() {
        let held = |at: u64, point: &str| cluster::Segment {
            on: "storage-1".into(),
            at,
            r#use: Some(segment::Use::Held(segment::Held {
                by: "worker-1".into(),
                layer: Some(cluster::StoredLayerName {
                    name: Some(stored_layer_name::Name::State(point.into())),
                }),
            })),
        };
        let agreed = cluster::State {
            machines: vec![cluster::Placed {
                id: "mch_a".into(),
                from: Some("pnt_a".into()),
                ..Default::default()
            }],
            taken: vec![cluster::PointTaken {
                point: "pnt_a".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let segment = from_cluster(&agreed, &fitted()).segment;
        let agreed = cluster::State {
            segments: vec![held(0, "pnt_gone"), held(segment, "pnt_a")],
            ..agreed
        };
        let mut state = from_cluster(&agreed, &fitted());
        state.pools = vec![Stretch {
            on: "storage-1".into(),
            from: 0,
            to: 3 * segment,
        }];
        let placed = state
            .grant(
                &AnyLayer::State("pnt_a".into()),
                &NodeName::from("worker-1"),
            )
            .unwrap();
        assert_eq!(placed.at, 2 * segment);
        assert!(matches!(
            state.grant(
                &AnyLayer::State("pnt_a".into()),
                &NodeName::from("worker-1")
            ),
            Err(Refused::PoolFull)
        ));
    }

    #[test]
    fn a_report_is_proposed_with_who_sent_it_and_its_place_in_their_order() {
        let reported = cluster::Reported {
            reported: Some(cluster::reported::Reported::Kept("pnt_a".into())),
            ..Default::default()
        };
        let Some(cluster::change::Change::Reported(sent)) =
            stamped(&reported, &NodeName::from("worker-1"), 1_700, 42).change
        else {
            panic!("a report");
        };
        assert_eq!(
            (sent.by.as_str(), sent.incarnation, sent.sequence),
            ("worker-1", 1_700, 42)
        );
        assert_eq!(sent.reported, reported.reported);
    }

    #[test]
    fn a_segment_listed_twice_is_answered_once() {
        let agreed = cluster::State {
            volumes: vec![image_volume("dsk_a", "image")],
            segments: vec![sealed(0, "image"), sealed(64, "image"), sealed(0, "image")],
            layers: vec![cluster::StoredLayer {
                layer: disk_name("image"),
                whole: true,
                here: Vec::new(),
            }],
            ..Default::default()
        };
        let state = from_cluster(&agreed, &fitted());
        let (_, segments) = state.volume(&VolumeName::from("dsk_a")).unwrap();
        assert_eq!(segments.len(), 2);
    }

    const DIGEST: &str = "sha256:a3ed95caeb02ffe68cdd9fd84406680ae93d633cb16422d00e8a7c22955b46d4";

    fn from_image(disk: &str, digest: &str) -> cluster::Making {
        cluster::Making {
            disk: disk.into(),
            from: Some(cluster::making::From::Image("alpine".into())),
            credentials: None,
            digest: digest.into(),
        }
    }

    fn image_layer(layer: &str, maker: &str) -> cluster::ImageLayer {
        cluster::ImageLayer {
            digest: DIGEST.into(),
            generation: 1,
            layer: layer.into(),
            maker: maker.into(),
            ..Default::default()
        }
    }

    fn only_live(name: &str) -> cluster::Volume {
        cluster::Volume {
            name: name.into(),
            size: 0,
            chain: vec![ChainLayer {
                layer: format!("{name}-live"),
                is: chain_layer::Is::Live.into(),
            }],
            open: None,
        }
    }

    fn alpine() -> state::Image {
        state::Image {
            image: "alpine".into(),
            size: 0,
            credentials: None,
        }
    }

    #[test]
    fn an_unresolved_disk_is_resolved_the_maker_makes_by_the_digest_and_the_others_wait() {
        let agreed = cluster::State {
            volumes: vec![
                only_live("dsk_new"),
                image_volume("dsk_maker", "image-a3ed-1"),
                image_volume("dsk_waiting", "image-a3ed-1"),
            ],
            images: vec![image_layer("image-a3ed-1", "dsk_maker")],
            making: vec![
                from_image("dsk_new", ""),
                from_image("dsk_maker", DIGEST),
                from_image("dsk_waiting", DIGEST),
            ],
            ..Default::default()
        };

        let state = from_cluster(&agreed, &fitted());

        let step = |disk: &str| state.making[&VolumeName::from(disk)].step.clone();
        assert_eq!(step("dsk_new"), Step::Resolve(alpine()));
        assert_eq!(
            step("dsk_maker"),
            Step::Make {
                source: Source::Image {
                    image: alpine(),
                    digest: DIGEST.into(),
                },
                layer: "image-a3ed-1".into(),
                before: state::Before::Nothing,
            }
        );
        assert_eq!(step("dsk_waiting"), Step::Wait);
        assert_eq!(state.images, [LayerName::from("image-a3ed-1")].into());
    }

    #[test]
    fn a_resolved_disk_whose_image_layer_nobody_makes_fails_with_a_reason() {
        let agreed = cluster::State {
            volumes: vec![
                image_volume("dsk_orphan", "image-a3ed-1"),
                image_volume("dsk_lost", "image-b4fe-1"),
            ],
            images: vec![image_layer("image-a3ed-1", "dsk_removed")],
            making: vec![
                from_image("dsk_orphan", DIGEST),
                from_image("dsk_lost", "sha256:b4fe"),
            ],
            ..Default::default()
        };

        let state = from_cluster(&agreed, &fitted());

        let step = |disk: &str| state.making[&VolumeName::from(disk)].step.clone();
        assert!(matches!(step("dsk_orphan"), Step::Fail(why) if why.contains("dsk_removed")));
        assert!(matches!(step("dsk_lost"), Step::Fail(why) if why.contains("no layer")));
    }

    #[test]
    fn what_was_made_before_is_read_from_the_image_layers_in_the_state() {
        let says = model::ImageSays {
            image: "alpine".into(),
            args: vec!["/bin/sh".into()],
            ..Default::default()
        };
        let made = cluster::ImageLayer {
            made: true,
            size: 11 << 30,
            says: Some(says.clone()),
            ..image_layer("image-made-1", "dsk_made")
        };
        let held = |at: u64, layer: &str| cluster::Segment {
            on: "storage-1".into(),
            at,
            r#use: Some(segment::Use::Held(segment::Held {
                by: "worker-0".into(),
                layer: disk_name(layer),
            })),
        };
        let whole = |layer: &str| cluster::StoredLayer {
            layer: disk_name(layer),
            whole: true,
            here: Vec::new(),
        };
        let agreed = cluster::State {
            volumes: vec![
                image_volume("dsk_made", "image-made-1"),
                image_volume("dsk_unsized", "image-unsized-1"),
                image_volume("dsk_half", "image-half-1"),
            ],
            segments: vec![
                sealed(0, "image-made-1"),
                sealed(64, "image-unsized-1"),
                held(128, "image-half-1"),
            ],
            layers: vec![whole("image-made-1"), whole("image-unsized-1")],
            images: vec![
                made,
                cluster::ImageLayer {
                    digest: "sha256:unsized".into(),
                    ..image_layer("image-unsized-1", "dsk_unsized")
                },
                cluster::ImageLayer {
                    digest: "sha256:half".into(),
                    ..image_layer("image-half-1", "dsk_half")
                },
            ],
            making: vec![
                from_image("dsk_made", DIGEST),
                from_image("dsk_unsized", "sha256:unsized"),
                from_image("dsk_half", "sha256:half"),
            ],
            ..Default::default()
        };

        let state = from_cluster(&agreed, &fitted());

        let before = |disk: &str| match &state.making[&VolumeName::from(disk)].step {
            Step::Make { before, .. } => before.clone(),
            other => panic!("{disk} is {other:?}"),
        };
        assert_eq!(
            before("dsk_made"),
            state::Before::Whole {
                size: 11 << 30,
                says: Some(prost::Message::encode_to_vec(&says)),
            }
        );
        assert_eq!(before("dsk_unsized"), state::Before::Unsized);
        assert_eq!(before("dsk_half"), state::Before::Half);
    }

    #[test]
    fn a_refused_digest_fails_its_disk_with_the_refusal_and_nothing_else_is_followed_up() {
        use cluster::reported::Reported as R;
        use virtax_cluster::apply::{Answer, Outcome, Refusal};
        let reported = |reported: R| cluster::Change {
            change: Some(cluster::change::Change::Reported(cluster::Reported {
                reported: Some(reported),
                ..Default::default()
            })),
        };
        let resolved = reported(R::Resolved(cluster::reported::Resolved {
            disk: "dsk_a".into(),
            digest: "sha256:ab".into(),
        }));
        let refused = Outcome::Refused(Refusal {
            code: tonic::Code::InvalidArgument as i32,
            reason: "malformed: an image digest, such as sha256:<64 hex digits>".into(),
            detail_type: String::new(),
            detail: Vec::new(),
        });
        let done = Outcome::Done(Answer {
            type_name: String::new(),
            bytes: Vec::new(),
        });

        assert_eq!(
            after_refusal(&resolved, Some(&refused)),
            Some(reported(R::Failed(cluster::reported::Failed {
                failed: "dsk_a".into(),
                why: "the cluster refused the image's digest sha256:ab: malformed: an image digest, such as sha256:<64 hex digits>".into(),
            })))
        );
        assert_eq!(after_refusal(&resolved, Some(&done)), None);
        assert_eq!(after_refusal(&resolved, None), None);
        let failed = reported(R::Failed(cluster::reported::Failed {
            failed: "dsk_a".into(),
            why: "gone".into(),
        }));
        assert_eq!(after_refusal(&failed, Some(&refused)), None);
    }

    #[test]
    fn a_worker_says_the_overcommit_ratio_its_own_configuration_gives_and_two_unless_given() {
        let own = |line: &str| -> anyhow::Result<virtax_cluster::Overcommit> {
            let configuration: virtax_cluster::Configuration = toml::from_str(&format!(
                r#"
                [common]
                controls = [{{ name = "ctl-0", at = "127.0.0.1" }}]
                kek = "a test kek"
                node_key = "a test node key"

                [own]
                name = "worker-0"
                at = "127.0.0.1"
                {line}
                "#
            ))?;
            Ok(configuration.own.overcommit)
        };
        let said = |overcommit| {
            usage_request(
                &NodeName::from("worker-0"),
                &Usage {
                    load: 0.0,
                    cpu: 0.0,
                    memory: 0.0,
                    cpus: 8,
                    memory_total: 32 << 30,
                    memory_in_use: None,
                    memory_reclaimable: None,
                },
                overcommit,
            )
            .usage
            .and_then(|usage| usage.overcommit)
            .and_then(|overcommit| overcommit.most)
        };
        use cluster::overcommit::Most;
        assert_eq!(
            said(own("overcommit = 4.0").unwrap()),
            Some(Most::Times(4.0))
        );
        assert_eq!(said(own("overcommit = 4").unwrap()), Some(Most::Times(4.0)));
        assert_eq!(said(own("").unwrap()), Some(Most::Times(2.0)));
        assert_eq!(
            said(own("overcommit = \"disabled\"").unwrap()),
            Some(Most::Disabled(true))
        );
        assert!(own("overcommit = 0.5").is_err(), "below 1 refuses to start");
        assert!(
            own("overcommit = \"off\"").is_err(),
            "another word refuses to start"
        );
    }

    #[tokio::test]
    async fn a_worker_s_usage_reaches_the_control_node_with_its_name_and_key() {
        let [_, b, c, _] = virtax_program::testing::loopback().octets();
        let at = std::net::Ipv4Addr::new(127, b, c, 201);
        let configuration: virtax_cluster::Configuration = toml::from_str(&format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{at}" }}]
            kek = "a test kek"
            node_key = "a test node key"

            [own]
            name = "worker-0"
            at = "127.0.0.1"
            "#
        ))
        .unwrap();
        let control = virtax_cluster::Cluster::new(
            virtax_cluster::Node::Control(configuration.common.controls[0].clone()),
            configuration.common.clone(),
        )
        .unwrap();
        let usages = control.usage().clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let serving = {
            let (nodes, stop) = (control.nodes(), stop.clone());
            tokio::spawn(async move {
                virtax_program::serve_tcp(
                    tonic::transport::Server::builder().add_service(nodes),
                    std::net::SocketAddr::new(at.into(), virtax_cluster::ports::NODES),
                    stop,
                )
                .await
            })
        };
        let keep = tempfile::tempdir().unwrap();
        let real = Real::start(
            virtax_cluster::Node::Learner(virtax_cluster::Learner::Worker(
                virtax_cluster::Worker {
                    name: configuration.own.name.clone(),
                    at: configuration.own.at.clone(),
                },
            )),
            configuration.common.clone(),
            keep.path(),
            Vec::new(),
            fitted(),
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        real.usage(Usage {
            load: 0.5,
            cpu: 0.25,
            memory: 0.75,
            cpus: 8,
            memory_total: 32 << 30,
            memory_in_use: Some(24 << 30),
            memory_reclaimable: Some(600 << 30),
        })
        .await;
        let sent = usages.lock().unwrap().get("worker-0").copied();
        assert_eq!(
            sent,
            Some(Usage {
                load: 0.5,
                cpu: 0.25,
                memory: 0.75,
                cpus: 8,
                memory_total: 32 << 30,
                memory_in_use: Some(24 << 30),
                memory_reclaimable: Some(600 << 30),
            })
        );
        stop.cancel();
        let _ = serving.await;
    }
}
