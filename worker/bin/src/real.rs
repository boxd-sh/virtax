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
    self, AnyLayer, Boot, Change, Disk, Kept, Layer, LayerIs, Machine, MemoryLayer, Net, Phase,
    Placed, Point, Refused, Region, Shape, Source, State, Stretch, Taken, Volume,
};

const AGAIN: Duration = Duration::from_secs(1);
const BOOT: &str = "boot";

#[derive(Debug, Clone)]
pub struct Fitted {
    pub kernel: PathBuf,
    pub command_line: String,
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
        match (model::Kind::try_from(kind), &self.inside) {
            (Ok(model::Kind::Oci), Some(inside)) => Boot {
                kernel: self.kernel.clone(),
                command_line: format!(
                    "console=ttyS0 panic=-1 root=/dev/pmem0 rootfstype=erofs rootflags=dax ro init=/init/root -- --library {}",
                    inside.library
                ),
                assets: Some(inside.assets.clone()),
            },
            _ => Boot {
                kernel: self.kernel.clone(),
                command_line: self.command_line.clone(),
                assets: None,
            },
        }
    }
}

pub struct Real {
    node: NodeName,
    cluster: Arc<virtax_cluster::Cluster>,
    stretches: Vec<Stretch>,
    fitted: Fitted,
    changed: watch::Sender<u64>,
    granting: tokio::sync::Mutex<()>,
    granted: Mutex<BTreeSet<(PoolVolumeName, u64)>>,
    usage: virtax_cluster::proto::nodes_client::NodesClient<
        tonic::service::interceptor::InterceptedService<
            tonic::transport::Channel,
            virtax_cluster::proof::Carry,
        >,
    >,
}

impl Real {
    pub async fn start(
        node: virtax_cluster::Node,
        common: Common,
        keep: &Path,
        stretches: Vec<Stretch>,
        fitted: Fitted,
    ) -> anyhow::Result<Arc<Self>> {
        let name = NodeName::from(node.name().as_str());
        let proof = virtax_cluster::proof::NodeProof::new(common.node_key.as_ref());
        let first = common
            .controls
            .first()
            .ok_or_else(|| anyhow::anyhow!("the configuration names no control node"))?;
        tracing::info!(control = %first.name.as_str(), at = %first.at.as_str(), port = virtax_cluster::ports::NODES, "usage goes to the first control node");
        let usage = virtax_cluster::proto::nodes_client::NodesClient::with_interceptor(
            virtax_program::tcp_channel(first.at.as_str(), virtax_cluster::ports::NODES)?,
            proof.carry(),
        );
        let cluster = Arc::new(virtax_cluster::Cluster::start(node, common, keep).await?);
        let real = Arc::new(Self {
            node: name,
            cluster,
            stretches,
            fitted,
            changed: watch::Sender::new(0),
            granting: tokio::sync::Mutex::new(()),
            granted: Mutex::new(BTreeSet::new()),
            usage,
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
            change: Some(cluster::change::Change::Reported(reported)),
        };
        let repository = Arc::clone(self.cluster.repository());
        repository.register(change.clone());
        self.changed.send_modify(|generation| *generation += 1);
        let proposer = Arc::clone(self.cluster.proposer());
        let changed = self.changed.clone();
        tokio::spawn(async move {
            loop {
                match proposer.propose(change.clone()).await {
                    Ok((at, outcome)) => {
                        tracing::debug!(?change, ?outcome, "the cluster took a change");
                        repository.reached(at).await;
                        repository.forget(&change);
                        changed.send_modify(|generation| *generation += 1);
                        return;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "proposing again");
                        tokio::time::sleep(AGAIN).await;
                    }
                }
            }
        });
    }
}

impl Cluster for Real {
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
            AnyLayer::State(_) => {
                return Err(Refused::Wrong(
                    "the cluster keeps no segments of a point's state".into(),
                ));
            }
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

    fn routes(&self, tap: &dyn Fn(&str, &str) -> String) -> Option<virtax_network::Routes> {
        let (at, agreed) = self.cluster.repository().agreed();
        let _ = agreed;
        let state = self.cluster.repository().state();
        Some(crate::net::routes(&state, at.0, &self.node, tap))
    }

    async fn usage(&self, usage: Usage) {
        let request = cluster::UsageRequest {
            from: self.node.0.clone(),
            usage: Some(cluster::Usage {
                load: usage.load,
                cpu: usage.cpu,
                memory: usage.memory,
            }),
        };
        match self.usage.clone().usage(request).await {
            Ok(_) => tracing::debug!(?usage, "the usage was taken"),
            Err(status) => tracing::warn!(%status, "the usage was not taken"),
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

fn before(
    agreed: &cluster::State,
    state: &State,
    layer: &LayerName,
    disk: &VolumeName,
) -> state::Before {
    use prost::Message;
    let Some(found) = state.layers.get(layer) else {
        return state::Before::Nothing;
    };
    match (found.is_whole(), found.segments.is_empty()) {
        (false, true) => state::Before::Nothing,
        (false, false) => state::Before::Half,
        (true, _) => agreed
            .disks
            .iter()
            .filter(|known| known.ready && known.id != disk.0)
            .find(|known| {
                state
                    .volumes
                    .get(&VolumeName::from(known.id.as_str()))
                    .is_some_and(|volume| volume.frozen.first() == Some(layer))
            })
            .map_or(state::Before::Unknown, |known| state::Before::Whole {
                size: known.size,
                says: known.says.as_ref().map(Message::encode_to_vec),
            }),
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
    Some(crate::inside::begin(&placed.id, inside, mounts, secrets))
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
            Some(AnyLayer::State(_)) | None => {}
        }
    }
    for placed in &agreed.machines {
        let (shape, disks) = shape(placed.shape.as_ref());
        state.machines.insert(
            placed.id.as_str().into(),
            Machine {
                shape,
                boot: fitted.boot(placed.shape.as_ref().map_or(0, |shape| shape.kind)),
                disks,
                on: placed.on.as_deref().map(NodeName::from),
                phase: phase(placed.phase),
                wanted: phase(placed.wanted),
                from: placed.from.as_deref().map(PointId::from),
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
        let Some(placed) = agreed
            .machines
            .iter()
            .find(|placed| placed.from.as_deref() == Some(found.point.as_str()))
        else {
            continue;
        };
        let (shape, _) = shape(placed.shape.as_ref());
        state.points.insert(
            found.point.as_str().into(),
            Point {
                of: placed.id.as_str().into(),
                kept: Kept::ForTheMachineAlone,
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
    for making in &agreed.making {
        let Some(from) = &making.from else {
            continue;
        };
        let size = agreed
            .disks
            .iter()
            .find(|disk| disk.id == making.disk)
            .map_or(0, |disk| disk.size);
        let source = match from {
            cluster::making::From::Image(image) => Source::Image {
                image: image.clone(),
                size,
                credentials: making
                    .credentials
                    .as_ref()
                    .and_then(|credentials| credentials_of(credentials, &secrets)),
            },
            cluster::making::From::Url(url) => Source::Url { url: url.clone() },
            cluster::making::From::Empty(size) => Source::Empty { size: *size },
        };
        let volume = VolumeName::from(making.disk.as_str());
        let Some(layer) = state
            .volumes
            .get(&volume)
            .and_then(|found| found.frozen.first().or(found.live.as_ref()).cloned())
        else {
            continue;
        };
        let before = before(agreed, &state, &layer, &volume);
        state.making.insert(
            volume,
            state::Making {
                source,
                on: NodeName::from(""),
                layer,
                before,
            },
        );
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
            }],
            ..Default::default()
        };
        let fitted = Fitted {
            kernel: "/kernel".into(),
            command_line: "plain".into(),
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
        assert!(machine.boot.command_line.ends_with("--library init-1"));
        assert_eq!(machine.boot.assets, Some(PathBuf::from("/assets")));
        assert!(machine.begin.is_some());
        let making = &state.making[&VolumeName::from("dsk_a")];
        assert_eq!(making.layer, LayerName::from("image"));
        assert_eq!(
            making.source,
            Source::Image {
                image: "alpine".into(),
                size: 0,
                credentials: None,
            }
        );
    }

    fn fitted() -> Fitted {
        Fitted {
            kernel: "/kernel".into(),
            command_line: String::new(),
            inside: None,
            kek: None,
        }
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

    #[test]
    fn a_layer_made_before_is_not_made_again() {
        let made = |disk: &str, from: &str| cluster::Making {
            disk: disk.into(),
            from: Some(cluster::making::From::Image(from.into())),
            credentials: None,
        };
        let agreed = cluster::State {
            volumes: vec![
                image_volume("dsk_old", "image"),
                image_volume("dsk_new", "image"),
                image_volume("dsk_half", "half"),
            ],
            segments: vec![
                sealed(0, "image"),
                cluster::Segment {
                    on: "storage-1".into(),
                    at: 64,
                    r#use: Some(segment::Use::Held(segment::Held {
                        by: "worker-0".into(),
                        layer: disk_name("half"),
                    })),
                },
            ],
            layers: vec![cluster::StoredLayer {
                layer: disk_name("image"),
                whole: true,
                here: Vec::new(),
            }],
            disks: vec![model::Disk {
                id: "dsk_old".into(),
                size: 11 << 30,
                ready: true,
                ..Default::default()
            }],
            making: vec![made("dsk_new", "alpine"), made("dsk_half", "alpine")],
            ..Default::default()
        };
        let state = from_cluster(&agreed, &fitted());
        assert_eq!(
            state.making[&VolumeName::from("dsk_new")].before,
            state::Before::Whole {
                size: 11 << 30,
                says: None
            }
        );
        assert_eq!(
            state.making[&VolumeName::from("dsk_half")].before,
            state::Before::Half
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
        })
        .await;
        let sent = usages.lock().unwrap().get("worker-0").copied();
        assert_eq!(
            sent,
            Some(Usage {
                load: 0.5,
                cpu: 0.25,
                memory: 0.75
            })
        );
        stop.cancel();
        let _ = serving.await;
    }
}
