use super::*;
use crate::cluster::{Placement, Unswitched};
use crate::state::{AnyLayer, Change, Placed, Refused, Switch};

/// The cluster as worker-1 sees it, with worker-0 reached at a socket of its
/// own.
struct Sourced {
    local: Arc<Local>,
    source: PathBuf,
}

impl Cluster for Sourced {
    fn node(&self) -> &NodeName {
        self.local.node()
    }

    fn state(&self) -> Arc<State> {
        self.local.state()
    }

    fn held(&self) -> Option<String> {
        self.local.held()
    }

    fn rules(&self) -> u32 {
        self.local.rules()
    }

    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.local.changes()
    }

    fn position(&self) -> u64 {
        self.local.position()
    }

    fn register(&self, change: Change) {
        self.local.register(change);
    }

    async fn decide(&self, change: Change) -> Result<(), String> {
        self.local.decide(change).await
    }

    async fn decide_placing(
        &self,
        change: Change,
        machine: &MachineId,
    ) -> (Result<(), String>, Option<Placement>) {
        self.local.decide_placing(change, machine).await
    }

    async fn switch(&self, switch: Switch, by: std::time::Instant) -> Result<u64, Unswitched> {
        self.local.switch(switch, by).await
    }

    async fn grant(&self, layer: &AnyLayer) -> Result<Placed, Refused> {
        self.local.grant(layer).await
    }

    async fn usage(&self, usage: virtax_cluster::Usage) {
        self.local.usage(usage).await;
    }

    async fn room(&self) -> Result<(), String> {
        self.local.room().await
    }

    async fn give_back(&self, piece: Stretch) -> Result<(), String> {
        self.local.give_back(piece).await
    }

    fn peer(&self, _worker: &NodeName) -> Option<crate::peers::Client> {
        Some(
            crate::proto::workers_client::WorkersClient::with_interceptor(
                virtax_program::telemetry::grpc::traced_channel(
                    virtax_program::unix_channel(self.source.clone()),
                    crate::proto::METHODS,
                    virtax_program::telemetry::grpc::always_traced,
                ),
                virtax_cluster::proof::NodeProof::default().carry(),
            ),
        )
    }
}

/// A worker of the build before: it serves none of what came after it.
struct Before;

#[tonic::async_trait]
impl crate::proto::workers_server::Workers for Before {}

/// What the machine's assets became where it runs: its build's files with a
/// newer library of init added, or with a guest service's files added.
#[derive(Clone, Copy)]
enum Gain {
    Library,
    Service,
}

/// A machine's assets after a gain, as the vmm where it runs keeps them.
struct Gained {
    name: String,
    file: PathBuf,
    _directory: tempfile::TempDir,
}

fn gained(gain: Gain) -> Gained {
    let directory = tempfile::tempdir().unwrap();
    let files = directory.path().join("files");
    std::fs::create_dir_all(files.join("init")).unwrap();
    std::fs::write(files.join("init/root"), b"the root of init").unwrap();
    std::fs::write(
        files.join("init").join("1".repeat(64)),
        b"the library of the build the machine started under",
    )
    .unwrap();
    let cache = directory.path().join("cache");
    let mut shown = virtax_vmm::assets::Assets {
        from: vec![files.clone()],
    }
    .shown(&cache)
    .unwrap();
    let (before, _) = shown.seen(&cache).unwrap();
    match gain {
        Gain::Library => {
            let library = directory.path().join("library");
            std::fs::write(&library, vec![0x5a; 3 << 20]).unwrap();
            shown
                .gain(
                    &library,
                    &format!("init/{}", "2".repeat(64)).parse().unwrap(),
                )
                .unwrap();
        }
        Gain::Service => {
            let part = directory.path().join("part");
            std::fs::create_dir_all(part.join("bin")).unwrap();
            std::fs::write(part.join("bin/fake"), b"a guest service").unwrap();
            shown
                .gain(&part, &"services/fake".parse().unwrap())
                .unwrap();
        }
    }
    let (name, file) = shown.seen(&cache).unwrap();
    assert_ne!(name, before, "a gain makes other assets");
    Gained {
        name: name.to_string(),
        file,
        _directory: directory,
    }
}

/// How worker-0, which the machine moves from, answers for its assets.
enum Source {
    /// It shows the assets from this file.
    Shows(PathBuf),
    /// It says it answers for assets, and has none of that name.
    ShowsNothing,
    /// A worker of the build before.
    Before,
}

/// worker-1, to which a machine that sees `seen` moves, with a vmm cache of
/// its own that never saw them.
struct Arriving {
    _directory: tempfile::TempDir,
    cache: PathBuf,
    processes: Arc<FakeProcesses>,
    client: crate::proto::workers_client::WorkersClient<tonic::transport::Channel>,
    stop: CancellationToken,
    working: tokio::task::JoinHandle<anyhow::Result<()>>,
    shared: Arc<crate::work::Shared<Sourced, FakeProcesses>>,
    _shows: Option<crate::peers::Shows>,
    _asked: Option<mpsc::Receiver<crate::peers::Asking>>,
}

fn built(seen: &str) -> vmm::AsBuilt {
    vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        assets: Some(seen.to_owned()),
        ..Default::default()
    }
}

async fn arriving(seen: &str, source: Source) -> Arriving {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-1".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap(),
    );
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
                nets: eth0("10.64.0.3"),
            },
            boot: Boot::Kernel {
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
    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.on = Some("worker-0".into());
                m.wanted = Phase::Stopped;
            }
        })
        .unwrap();
    let stop = CancellationToken::new();
    let storage = FakeStorage {
        cluster: local.clone(),
        kept: Arc::default(),
        here: Arc::default(),
        lives: Arc::default(),
    };
    let link_at = directory.path().join("link.sock");
    tokio::spawn({
        let (at, stop) = (link_at.clone(), stop.clone());
        async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        }
    });
    let source_at = directory.path().join("worker-0.sock");
    let (shows, says, source_asked) = match source {
        Source::Shows(file) => {
            let (peers, asked) = crate::peers::peers();
            let shows = peers.showing().show(seen, file);
            serve_source(&source_at, peers, &stop);
            (Some(shows), true, Some(asked))
        }
        Source::ShowsNothing => {
            let (peers, asked) = crate::peers::peers();
            serve_source(&source_at, peers, &stop);
            (None, true, Some(asked))
        }
        Source::Before => {
            serve_source(&source_at, Before, &stop);
            (None, false, None)
        }
    };
    let cache = directory.path().join("vmm-assets");
    let processes = Arc::new(FakeProcesses::default());
    *processes.assets.cache.lock().unwrap() = Some(cache.clone());
    let memory = FakeMemory::default();
    memory
        .0
        .lock()
        .unwrap()
        .layers
        .insert(MemoryLayerName::from("m.base"));
    let (peers, asked) = crate::peers::peers();
    let workers_at = directory.path().join("workers.sock");
    tokio::spawn({
        let (at, stop) = (workers_at.clone(), stop.clone());
        async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder()
                    .add_service(crate::proto::workers_server::WorkersServer::new(peers)),
                &at,
                stop,
            )
            .await
        }
    });
    let worker = Worker::new(Parts {
        cluster: Arc::new(Sourced {
            local: local.clone(),
            source: source_at,
        }),
        link: Link::open(link_at, local.clone()),
        memory: Arc::new(memory),
        processes: processes.clone(),
        paths: Paths {
            vmm: "virtax-vmm".into(),
            vmms: directory.path().join("vmm"),
            blocks: directory.path().join("blocks.sock"),
            held: directory.path().join("held.json"),
            taps: "vx".into(),
        },
        spare: 0,
        sockets: Sockets::default(),
        maker: None,
        network: None,
        nets: nets(),
    })
    .unwrap()
    .answering(asked);
    let shared = worker.shared();
    let working = tokio::spawn(worker.work(stop.clone()));
    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.moving = Some("worker-1".into());
                m.regions = vec![Region {
                    at: 0,
                    size: 64 * MIB,
                    layers: vec!["m.base".into(), "m.own".into()],
                }];
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !workers_at.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the workers' socket is bound");
    let mut client =
        crate::proto::workers_client::WorkersClient::new(virtax_program::unix_channel(workers_at));
    client
        .expect(crate::proto::ExpectRequest {
            assets: says,
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
            built: Some(built(seen)),
        })
        .await
        .expect("a machine moving here is expected");
    Arriving {
        _directory: directory,
        cache,
        processes,
        client,
        stop,
        working,
        shared,
        _shows: shows,
        _asked: source_asked,
    }
}

fn serve_source<S: crate::proto::workers_server::Workers>(
    at: &Path,
    source: S,
    stop: &CancellationToken,
) {
    let (at, stop) = (at.to_path_buf(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder()
                .add_service(crate::proto::workers_server::WorkersServer::new(source)),
            &at,
            stop,
        )
        .await
    });
}

impl Arriving {
    /// Round 0 of the machine's pages, then what this worker made of the vmm
    /// kept for it, once that is settled, and what the next round's answer
    /// tells the worker it moves from.
    async fn prepared(&mut self) -> (Prepared, bool) {
        let chunk = |byte: u8| crate::proto::PageChunk {
            machine: "m".into(),
            round: 0,
            at: 0,
            data: vec![byte; 4096].into(),
            ..Default::default()
        };
        self.client
            .pages(tokio_stream::iter(vec![chunk(0xab)]))
            .await
            .expect("the pages are held");
        let prepared = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let told = self
                    .shared
                    .receiving
                    .lock()
                    .await
                    .get(&MachineId::from("m"))
                    .and_then(|receiving| receiving.prepared.borrow().clone());
                if let Some(prepared) = told {
                    return prepared;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("what became of the vmm kept for the machine is settled");
        let told = self
            .client
            .pages(tokio_stream::iter(vec![crate::proto::PageChunk {
                round: 1,
                ..chunk(0xcd)
            }]))
            .await
            .expect("the pages are held")
            .into_inner()
            .prepared;
        (prepared, told)
    }

    fn kept(&self, seen: &str) -> PathBuf {
        self.cache.join("seen").join(format!("{seen}.assets"))
    }

    fn built_ahead(&self) -> bool {
        self.processes
            .running
            .lock()
            .unwrap()
            .values()
            .any(|(_, vmm)| vmm.0.lock().unwrap().prepared.is_some())
    }

    async fn end(self) {
        self.stop.cancel();
        self.working.await.unwrap().unwrap();
    }
}

async fn moves_straight_after(gain: Gain) {
    let gained = gained(gain);
    let mut arriving = arriving(&gained.name, Source::Shows(gained.file.clone())).await;
    assert!(
        !arriving.kept(&gained.name).exists(),
        "this worker never saw the machine's assets"
    );
    let (prepared, told) = arriving.prepared().await;
    assert_eq!(prepared, Prepared::Ready);
    assert!(
        told,
        "the worker it moves from is told the vmm is built ahead"
    );
    assert!(arriving.built_ahead());
    let kept = arriving.kept(&gained.name);
    assert_eq!(
        std::fs::read(&kept).unwrap(),
        std::fs::read(&gained.file).unwrap(),
        "the assets are kept under their name, byte for byte as the vmm where it runs has them"
    );
    let holes = |path: &Path| {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(path).unwrap();
        (metadata.blocks() * 512, metadata.len())
    };
    let (stored, size) = holes(&kept);
    assert!(
        stored < size,
        "the copy keeps the file's holes: {stored} bytes stored of {size}"
    );
    arriving.end().await;
}

/// A machine that was given a newer library of init where it runs moves to
/// a worker that never saw its assets as shortly as any other: that worker
/// asks the worker it moves from for them while it gets ready, keeps them
/// under their name, and builds its vmm ahead over them.
#[tokio::test]
async fn a_machine_that_gained_a_library_moves_by_a_switch_to_a_worker_that_never_saw_its_assets() {
    moves_straight_after(Gain::Library).await;
}

/// The same for a machine that was given a guest service where it runs.
#[tokio::test]
async fn a_machine_that_gained_a_guest_service_moves_by_a_switch_to_a_worker_that_never_saw_its_assets()
 {
    moves_straight_after(Gain::Service).await;
}

async fn goes_the_longer_way(gained: &Gained, source: Source) -> Arriving {
    let mut arriving = arriving(&gained.name, source).await;
    let (prepared, told) = arriving.prepared().await;
    assert!(
        matches!(prepared, Prepared::Failed(_)),
        "no vmm is built ahead: {prepared:?}"
    );
    assert!(
        !told,
        "the worker it moves from is not told the vmm is built ahead, so it switches through a point"
    );
    assert!(!arriving.built_ahead());
    assert!(
        !arriving.kept(&gained.name).exists(),
        "nothing is kept under the assets' name"
    );
    arriving
}

/// A copy of the assets that came out otherwise than its name says is never
/// taken: nothing is kept under that name, no vmm is built ahead, and the
/// machine moves the longer way, through a point.
#[tokio::test]
async fn a_damaged_copy_of_the_assets_is_refused_and_the_move_goes_through_a_point() {
    let gained = gained(Gain::Library);
    let damaged = gained._directory.path().join("damaged.assets");
    let mut bytes = std::fs::read(&gained.file).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 0xff;
    std::fs::write(&damaged, bytes).unwrap();
    let arriving = goes_the_longer_way(&gained, Source::Shows(damaged)).await;
    let leftovers: Vec<_> = std::fs::read_dir(arriving.cache.join("seen"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "nothing of the copy is left: {leftovers:?}"
    );
    arriving.end().await;
}

/// A worker the machine moves from that has no assets of that name refuses
/// to send them, and the machine moves through a point.
#[tokio::test]
async fn assets_the_worker_it_moves_from_does_not_have_send_the_move_through_a_point() {
    let gained = gained(Gain::Library);
    goes_the_longer_way(&gained, Source::ShowsNothing)
        .await
        .end()
        .await;
}

/// A worker of the build before does not say it answers for its machines'
/// assets: it is not asked, and the machine moves through a point, as
/// between two workers of the build before.
#[tokio::test]
async fn a_machine_moving_from_a_worker_of_the_build_before_is_not_asked_for_assets_and_goes_through_a_point()
 {
    let gained = gained(Gain::Library);
    goes_the_longer_way(&gained, Source::Before)
        .await
        .end()
        .await;
}
