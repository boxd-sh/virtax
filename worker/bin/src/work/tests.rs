use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};
use virtax_storage as wire;
use virtax_storage::storage_link_server::{StorageLink, StorageLinkServer};
use virtax_vmm::vmm_server::{Vmm, VmmServer};

use super::*;
use crate::cluster::Local;
use crate::control::{Awaited, Request as Want};
use crate::maker::{Hooks, Made as MadeDisk, Maker};
use crate::memory::Made;
use crate::state::{Boot, Net, Shape, Source, Stretch};

const MIB: u64 = 1 << 20;

#[derive(Default)]
struct Module {
    regions: BTreeMap<RegionName, (Vec<MemoryLayerName>, MemoryLayerName)>,
    layers: BTreeSet<MemoryLayerName>,
    counter: u64,
}

#[derive(Default, Clone)]
struct FakeMemory(Arc<Mutex<Module>>);

impl Memory for FakeMemory {
    fn create(
        &self,
        _: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        let mut module = self.0.lock().unwrap();
        if let Some(missing) = over.iter().find(|layer| !module.layers.contains(*layer)) {
            bail!("no such layer {missing}");
        }
        module.counter += 1;
        let name = RegionName::from(format!("region-{}", module.counter));
        module
            .regions
            .insert(name.clone(), (over.to_vec(), own.clone()));
        Ok(Made {
            name,
            under: over.to_vec(),
            own: own.clone(),
        })
    }

    fn map(&self, region: &RegionName, _: &str, _: u64) -> anyhow::Result<()> {
        match self.0.lock().unwrap().regions.contains_key(region) {
            true => Ok(()),
            false => bail!("no such region {region}"),
        }
    }

    fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Made> {
        let mut module = self.0.lock().unwrap();
        let (mut under, old) = module
            .regions
            .remove(region)
            .ok_or_else(|| anyhow!("no such region {region}"))?;
        module.layers.insert(old.clone());
        under.push(old);
        module
            .regions
            .insert(region.clone(), (under.clone(), own.clone()));
        Ok(Made {
            name: region.clone(),
            under,
            own: own.clone(),
        })
    }

    fn receive(&self, layer: &MemoryLayerName, _: u64) -> anyhow::Result<()> {
        self.0.lock().unwrap().layers.insert(layer.clone());
        Ok(())
    }

    fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome> {
        Ok(match self.0.lock().unwrap().regions.remove(region) {
            Some(_) => Outcome::Done,
            None => Outcome::Missing,
        })
    }

    fn forget(&self, layer: &MemoryLayerName) -> anyhow::Result<Outcome> {
        let mut module = self.0.lock().unwrap();
        let used = module
            .regions
            .values()
            .any(|(under, _)| under.contains(layer));
        Ok(match (used, module.layers.contains(layer)) {
            (true, _) => Outcome::InUse,
            (false, true) => {
                module.layers.remove(layer);
                Outcome::Done
            }
            (false, false) => Outcome::Missing,
        })
    }
}

#[derive(Default)]
struct Held {
    holding: Option<(String, i32)>,
    taken_with_state: bool,
}

#[derive(Clone, Default)]
struct FakeVmm(Arc<Mutex<Held>>);

impl FakeVmm {
    fn busy(&self) -> Result<Response<vmm::Busy>, Status> {
        let held = self.0.lock().unwrap();
        let (id, phase) = held
            .holding
            .clone()
            .ok_or_else(|| Status::failed_precondition("this vmm has no machine"))?;
        Ok(Response::new(vmm::Busy {
            holding: Some(machine::Machine {
                id,
                ..Default::default()
            }),
            phase,
        }))
    }

    fn to(&self, phase: machine::Phase) -> Result<Response<vmm::Busy>, Status> {
        if let Some((_, now)) = &mut self.0.lock().unwrap().holding {
            *now = phase.into();
        }
        self.busy()
    }
}

#[tonic::async_trait]
impl Vmm for FakeVmm {
    async fn holding(
        &self,
        _: Request<vmm::HoldingRequest>,
    ) -> Result<Response<vmm::HoldingAnswer>, Status> {
        let holding = match self.busy() {
            Ok(busy) => vmm::holding_answer::Holding::Busy(busy.into_inner()),
            Err(_) => vmm::holding_answer::Holding::Spare(vmm::Spare {}),
        };
        Ok(Response::new(vmm::HoldingAnswer {
            holding: Some(holding),
        }))
    }

    async fn take(
        &self,
        request: Request<vmm::TakeRequest>,
    ) -> Result<Response<vmm::Busy>, Status> {
        let request = request.into_inner();
        {
            let mut held = self.0.lock().unwrap();
            if held.holding.is_some() {
                return Err(Status::failed_precondition(
                    "this vmm already has a machine",
                ));
            }
            held.taken_with_state = request
                .fittings
                .as_ref()
                .is_some_and(|fittings| fittings.state.is_some());
            held.holding = Some((
                request
                    .machine
                    .map(|machine| machine.id)
                    .unwrap_or_default(),
                machine::Phase::Stopped.into(),
            ));
        }
        self.busy()
    }

    async fn start(&self, _: Request<vmm::StartRequest>) -> Result<Response<vmm::Busy>, Status> {
        self.to(machine::Phase::Running)
    }

    async fn stop(&self, _: Request<vmm::StopRequest>) -> Result<Response<vmm::Busy>, Status> {
        self.to(machine::Phase::Stopped)
    }

    async fn pause(&self, _: Request<vmm::PauseRequest>) -> Result<Response<vmm::Busy>, Status> {
        self.to(machine::Phase::Paused)
    }

    async fn resume(&self, _: Request<vmm::ResumeRequest>) -> Result<Response<vmm::Busy>, Status> {
        self.to(machine::Phase::Running)
    }

    async fn save(&self, _: Request<vmm::SaveRequest>) -> Result<Response<vmm::Saved>, Status> {
        Ok(Response::new(vmm::Saved {
            bytes: vec![7, 7, 7],
        }))
    }
}

#[derive(Clone, Default)]
struct FakeProcesses {
    running: Arc<Mutex<BTreeMap<PathBuf, (CancellationToken, FakeVmm)>>>,
}

impl FakeProcesses {
    fn count(&self) -> usize {
        self.running.lock().unwrap().len()
    }

    fn taken_with_state(&self) -> usize {
        self.running
            .lock()
            .unwrap()
            .values()
            .filter(|(_, vmm)| vmm.0.lock().unwrap().taken_with_state)
            .count()
    }
}

impl Processes for FakeProcesses {
    fn spawn(&self, socket: &Path) -> anyhow::Result<()> {
        let stop = CancellationToken::new();
        let vmm = FakeVmm::default();
        self.running
            .lock()
            .unwrap()
            .insert(socket.to_owned(), (stop.clone(), vmm.clone()));
        let at = socket.to_owned();
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(VmmServer::new(vmm)),
                &at,
                stop,
            )
            .await
        });
        Ok(())
    }

    async fn end(&self, socket: &Path) -> anyhow::Result<()> {
        let ended = self.running.lock().unwrap().remove(socket);
        if let Some((stop, _)) = ended {
            stop.cancel();
            while socket.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct FakeStorage {
    cluster: Arc<Local>,
    kept: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

type Told = Result<wire::TalkAnswer, Status>;

fn told(told: wire::told::Told) -> Told {
    Ok(wire::TalkAnswer {
        said: Some(wire::talk_answer::Said::Told(wire::Told {
            told: Some(told),
        })),
    })
}

fn whole(layer: wire::any_layer::Kind) -> Told {
    told(wire::told::Told::Whole(wire::TellWhole {
        layer: Some(wire::AnyLayer { kind: Some(layer) }),
    }))
}

impl FakeStorage {
    fn answer(&self, order: wire::ordered::Order) -> Vec<Told> {
        use wire::ordered::Order as O;
        match order {
            O::Warm(warm) => vec![told(wire::told::Told::Warm(wire::TellWarm {
                volume: warm.volume,
            }))],
            O::Drop(drop) => vec![told(wire::told::Told::Dropped(wire::TellDropped {
                volume: drop.volume,
            }))],
            O::Keep(keep) => {
                self.kept
                    .lock()
                    .unwrap()
                    .insert(keep.point.clone(), keep.state);
                vec![told(wire::told::Told::Kept(wire::TellKept {
                    point: keep.point,
                }))]
            }
            O::Fetch(fetch) => {
                let state = self.kept.lock().unwrap().get(&fetch.point).cloned();
                state
                    .map(|state| {
                        told(wire::told::Told::Fetched(wire::TellFetched {
                            point: fetch.point,
                            state,
                        }))
                    })
                    .into_iter()
                    .collect()
            }
            O::Freeze(freeze) => {
                let old = self
                    .cluster
                    .state()
                    .volumes
                    .get(&VolumeName::from(freeze.volume.as_str()))
                    .and_then(|volume| volume.live.clone());
                let mut said = vec![told(wire::told::Told::Frozen(wire::TellFrozen {
                    volume: freeze.volume,
                    live: freeze.live,
                }))];
                said.extend(old.map(|layer| whole(wire::any_layer::Kind::Disk(layer.0))));
                said
            }
            O::Save(save) => vec![whole(wire::any_layer::Kind::Memory(save.layer))],
            O::Bring(bring) => bring
                .layers
                .into_iter()
                .map(|layer| told(wire::told::Told::Here(wire::TellHere { layer })))
                .collect(),
        }
    }
}

#[tonic::async_trait]
impl StorageLink for FakeStorage {
    async fn talk(
        &self,
        request: Request<Streaming<wire::TalkRequest>>,
    ) -> Result<Response<tonic::codegen::BoxStream<wire::TalkAnswer>>, Status> {
        let mut from_worker = request.into_inner();
        let (saying, said) = mpsc::channel(64);
        let storage = self.clone();
        tokio::spawn(async move {
            while let Ok(Some(message)) = from_worker.message().await {
                if let Some(wire::talk_request::FromWorker::Ordered(wire::Ordered {
                    order: Some(order),
                })) = message.from_worker
                {
                    for answer in storage.answer(order) {
                        if saying.send(answer).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(said))))
    }
}

struct FakeMaker;

impl Maker for FakeMaker {
    fn make(
        &self,
        source: &Source,
        layer: &LayerName,
        hooks: Arc<dyn Hooks>,
    ) -> anyhow::Result<MadeDisk> {
        match source {
            Source::Empty { size } => {
                for _ in 0..2 {
                    hooks.grant(layer)?;
                }
                hooks.whole(layer);
                Ok(MadeDisk {
                    size: *size,
                    says: None,
                })
            }
            Source::Image { .. } | Source::Url { .. } => bail!("no such image"),
        }
    }
}

async fn want(local: &Local, request: Want) -> Vec<String> {
    crate::control::answer(local, request)
        .await
        .unwrap_or_else(|error| panic!("{error:#}"))
}

fn until(on: Awaited) -> Want {
    Want::Wait { on, seconds: 10 }
}

fn phase_of(machine: &str, phase: Phase) -> Want {
    until(Awaited::Phase {
        machine: machine.into(),
        phase,
    })
}

#[tokio::test]
async fn the_worker_creates_captures_carries_on_hibernates_wakes_and_removes_machines() {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || {
                State::new(
                    64 * MIB,
                    vec![Stretch {
                        on: "pool".into(),
                        from: 0,
                        to: 1 << 30,
                    }],
                )
            },
        )
        .unwrap(),
    );
    let stop = CancellationToken::new();
    let link_at = directory.path().join("link.sock");
    let storage = FakeStorage {
        cluster: local.clone(),
        kept: Arc::default(),
    };
    let serving = {
        let (at, stop) = (link_at.clone(), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        })
    };
    let memory = FakeMemory::default();
    let processes = Arc::new(FakeProcesses::default());
    let sockets = Sockets::default();
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(link_at, local.clone()),
        memory: Arc::new(memory.clone()),
        processes: processes.clone(),
        paths: Paths {
            vmm: "virtax-vmm".into(),
            vmms: directory.path().join("vmm"),
            blocks: directory.path().join("blocks.sock"),
            held: directory.path().join("held.json"),
            taps: "vx".into(),
        },
        spare: 1,
        sockets: sockets.clone(),
        maker: Some(Arc::new(FakeMaker)),
        network: None,
    })
    .unwrap();
    let working = tokio::spawn(worker.work(stop.clone()));

    want(
        &local,
        Want::Make {
            volume: "base".into(),
            source: Source::Url {
                url: "https://nowhere".into(),
            },
        },
    )
    .await;
    want(
        &local,
        until(Awaited::Made {
            volume: "base".into(),
        }),
    )
    .await;
    assert!(local.state().failed.contains_key(&VolumeName::from("base")));
    want(
        &local,
        Want::Make {
            volume: "m.root".into(),
            source: Source::Empty { size: 64 * MIB },
        },
    )
    .await;
    want(
        &local,
        until(Awaited::Made {
            volume: "m.root".into(),
        }),
    )
    .await;
    let state = local.state();
    let made = &state.volumes[&VolumeName::from("m.root")];
    assert_eq!(made.frozen.len(), 1);
    assert!(made.live.is_some());
    let image = &state.layers[&made.frozen[0]];
    assert!(image.is_whole());
    assert_eq!(image.segments.len(), 2);
    want(
        &local,
        Want::Create {
            machine: "m".into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: Vec::<Net>::new(),
            },
            boot: Boot {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: "m.root".into(),
            }],
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Running)).await;
    assert!(sockets.read().unwrap().contains_key(&MachineId::from("m")));
    let first = local.state().machines[&MachineId::from("m")]
        .regions
        .clone();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].layers.len(), 1);

    want(
        &local,
        Want::Capture {
            machine: "m".into(),
            point: "p".into(),
        },
    )
    .await;
    want(&local, until(Awaited::Ready { point: "p".into() })).await;
    let state = local.state();
    let taken = state.points[&PointId::from("p")].taken.clone().unwrap();
    assert_eq!(taken.memory[0].layers, first[0].layers);
    assert_eq!(taken.state, Saved(vec![7, 7, 7]));
    let m = &state.machines[&MachineId::from("m")];
    assert_eq!(m.phase, Phase::Running);
    assert_eq!(m.regions[0].layers.len(), 2);

    want(
        &local,
        Want::CarryOn {
            point: "p".into(),
            machine: "n".into(),
        },
    )
    .await;
    want(&local, phase_of("n", Phase::Running)).await;
    assert_eq!(processes.taken_with_state(), 1);
    let n = local.state().machines[&MachineId::from("n")]
        .regions
        .clone();
    assert_eq!(n[0].layers[0], first[0].layers[0]);

    want(
        &local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Hibernated,
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Hibernated)).await;
    assert!(!sockets.read().unwrap().contains_key(&MachineId::from("m")));
    assert_eq!(local.state().machines[&MachineId::from("m")].on, None);

    want(
        &local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Running,
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Running)).await;
    assert_eq!(processes.taken_with_state(), 2);
    assert!(
        local
            .state()
            .points
            .values()
            .all(|point| point.kept == Kept::ForCallers)
    );

    for machine in ["m", "n"] {
        want(
            &local,
            Want::Remove {
                machine: machine.into(),
            },
        )
        .await;
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sockets.read().unwrap().is_empty() || !memory.0.lock().unwrap().regions.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker gives up what the removed machines had");
    assert_eq!(processes.count(), 1);

    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
}

#[tokio::test]
async fn a_restarted_worker_finds_its_machines_and_spare_vmms_again() {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap(),
    );
    let serving_stop = CancellationToken::new();
    let link_at = directory.path().join("link.sock");
    let serving = {
        let (at, stop, storage) = (
            link_at.clone(),
            serving_stop.clone(),
            FakeStorage {
                cluster: local.clone(),
                kept: Arc::default(),
            },
        );
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        })
    };
    let memory = FakeMemory::default();
    let processes = Arc::new(FakeProcesses::default());
    let start = |sockets: Sockets| {
        Worker::new(Parts {
            cluster: local.clone(),
            link: Link::open(link_at.clone(), local.clone()),
            memory: Arc::new(memory.clone()),
            processes: processes.clone(),
            paths: Paths {
                vmm: "virtax-vmm".into(),
                vmms: directory.path().join("vmm"),
                blocks: directory.path().join("blocks.sock"),
                held: directory.path().join("held.json"),
                taps: "vx".into(),
            },
            spare: 2,
            sockets,
            maker: None,
            network: None,
        })
        .unwrap()
    };
    want(
        &local,
        Want::Volume {
            volume: "m.root".into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &local,
        Want::Create {
            machine: "m".into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: Vec::new(),
            },
            boot: Boot {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: "m.root".into(),
            }],
        },
    )
    .await;
    let stop = CancellationToken::new();
    let working = tokio::spawn(start(Sockets::default()).work(stop.clone()));
    want(&local, phase_of("m", Phase::Running)).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while processes.count() < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("two spare vmms beside the machine's");
    stop.cancel();
    working.await.unwrap().unwrap();
    assert_eq!(processes.count(), 3);

    let sockets = Sockets::default();
    let stop = CancellationToken::new();
    let working = tokio::spawn(start(sockets.clone()).work(stop.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sockets.read().unwrap().contains_key(&MachineId::from("m")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the machine is found again");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(processes.count(), 3);
    assert_eq!(memory.0.lock().unwrap().regions.len(), 1);

    want(
        &local,
        Want::Remove {
            machine: "m".into(),
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !memory.0.lock().unwrap().regions.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the region is given up");
    assert_eq!(processes.count(), 2);
    stop.cancel();
    working.await.unwrap().unwrap();
    serving_stop.cancel();
    let _ = serving.await;
}

struct CountingMaker(Arc<std::sync::atomic::AtomicUsize>);

impl Maker for CountingMaker {
    fn make(
        &self,
        _: &Source,
        layer: &LayerName,
        hooks: Arc<dyn Hooks>,
    ) -> anyhow::Result<MadeDisk> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        hooks.grant(layer)?;
        Ok(MadeDisk {
            size: 1 << 30,
            says: None,
        })
    }
}

#[tokio::test]
async fn a_disk_made_here_is_made_once_and_a_second_disk_of_its_layer_takes_its_size() {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || {
                State::new(
                    64 * MIB,
                    vec![Stretch {
                        on: "pool".into(),
                        from: 0,
                        to: 1 << 30,
                    }],
                )
            },
        )
        .unwrap(),
    );
    let made = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(directory.path().join("nobody.sock"), local.clone()),
        memory: Arc::new(FakeMemory::default()),
        processes: Arc::new(FakeProcesses::default()),
        paths: Paths {
            vmm: "virtax-vmm".into(),
            vmms: directory.path().join("vmm"),
            blocks: directory.path().join("blocks.sock"),
            held: directory.path().join("held.json"),
            taps: "vx".into(),
        },
        spare: 0,
        sockets: Sockets::default(),
        maker: Some(Arc::new(CountingMaker(made.clone()))),
        network: None,
    })
    .unwrap();
    let layer = local
        .change(|state| {
            state.make(
                "dsk_a".into(),
                Source::Image {
                    image: "alpine".into(),
                    size: 0,
                    credentials: None,
                },
                "worker-0".into(),
            )
        })
        .unwrap()
        .unwrap();
    let listed = local.state();
    worker.make_disks(&listed);
    tokio::time::timeout(Duration::from_secs(5), async {
        while local
            .state()
            .making
            .contains_key(&VolumeName::from("dsk_a"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the disk is reported ready");
    let mut still = listed.clone();
    if let Some(making) = still.making.get_mut(&VolumeName::from("dsk_a")) {
        making.before = Before::Half;
    }
    still
        .layers
        .get_mut(&layer)
        .expect("the layer")
        .segments
        .push(crate::state::Placed {
            on: "pool".into(),
            at: 0,
            by: "worker-0".into(),
        });
    worker.make_disks(&still);
    worker.make_disks(&still);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 1);
    let state = local.state();
    assert!(state.failed.is_empty());
    assert!(state.volumes.contains_key(&VolumeName::from("dsk_a")));

    local
        .change(|state| {
            state.making.insert(
                "dsk_b".into(),
                crate::state::Making {
                    source: Source::Image {
                        image: "alpine".into(),
                        size: 0,
                        credentials: None,
                    },
                    on: "worker-0".into(),
                    layer: layer.clone(),
                    before: Before::Unknown,
                },
            )
        })
        .unwrap();
    worker.make_disks(&local.state());
    let state = local.state();
    assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(state.failed.is_empty());
    assert_eq!(
        state.volumes[&VolumeName::from("dsk_b")].frozen,
        vec![layer.clone()]
    );
    assert_eq!(state.volumes[&VolumeName::from("dsk_b")].size, 1 << 30);
}
