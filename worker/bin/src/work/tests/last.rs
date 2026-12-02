use super::*;

mod prepared;
mod unfrozen;

/// A worker a machine is moving to, with the machine expected and its regions
/// known: what each test of a move's last starts from.
struct Coming {
    _directory: tempfile::TempDir,
    local: Arc<Local>,
    memory: FakeMemory,
    here: Arc<Mutex<Here>>,
    processes: Arc<FakeProcesses>,
    client: crate::proto::workers_client::WorkersClient<tonic::transport::Channel>,
    stop: CancellationToken,
    working: tokio::task::JoinHandle<anyhow::Result<()>>,
}

async fn coming() -> Coming {
    coming_built(None).await
}

/// As [`coming`], with the worker it moves from telling how the machine is
/// built there.
async fn coming_built(built: Option<vmm::AsBuilt>) -> Coming {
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
    let here: Arc<Mutex<Here>> = Arc::default();
    let kept: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
    kept.lock()
        .unwrap()
        .insert(String::from("m.moved"), vec![4, 2]);
    let serving = {
        let storage = FakeStorage {
            cluster: local.clone(),
            kept: kept.clone(),
            here: here.clone(),
            lives: Arc::default(),
        };
        let (at, stop) = (directory.path().join("link.sock"), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        })
    };
    let processes = Arc::new(FakeProcesses::default());
    let memory = FakeMemory::default();
    memory
        .0
        .lock()
        .unwrap()
        .layers
        .insert(MemoryLayerName::from("m.base"));
    let (peers, asked) = crate::peers::peers();
    let workers_at = directory.path().join("workers.sock");
    let workers_serving = {
        let (at, stop) = (workers_at.clone(), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder()
                    .add_service(crate::proto::workers_server::WorkersServer::new(peers)),
                &at,
                stop,
            )
            .await
        })
    };
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(directory.path().join("link.sock"), local.clone()),
        memory: Arc::new(memory.clone()),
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
    let working = tokio::spawn(worker.work(stop.clone()));
    let tap = crate::vmm::tap_name("vx", "m", "eth0");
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
    let mut client = crate::proto::workers_client::WorkersClient::new(
        virtax_program::unix_channel(workers_at.clone()),
    );
    client
        .expect(crate::proto::ExpectRequest {
            machine: "m".into(),
            from: "worker-0".into(),
            built,
        })
        .await
        .expect("a machine moving here is expected");
    let _ = (&tap, serving, workers_serving);
    Coming {
        _directory: directory,
        local,
        memory,
        here,
        processes,
        client,
        stop,
        working,
    }
}

fn page(at: u64, byte: u8) -> crate::proto::PageChunk {
    crate::proto::PageChunk {
        machine: "m".into(),
        round: 0,
        at,
        data: vec![byte; 4096],
        zeros: 0,
        over: String::new(),
    }
}

fn last(state: &[u8], at: u64, byte: u8) -> Vec<crate::proto::LastChunk> {
    vec![
        crate::proto::LastChunk {
            machine: "m".into(),
            state: state.to_vec(),
            at: 0,
            data: Vec::new(),
            zeros: 0,
        },
        crate::proto::LastChunk {
            machine: "m".into(),
            state: Vec::new(),
            at,
            data: vec![byte; 4096],
            zeros: 0,
        },
    ]
}

impl Coming {
    /// Round 0 and the last: the pages at 0, the last page at 4096, the state.
    async fn sent(&mut self) -> u64 {
        self.client
            .pages(tokio_stream::iter(vec![page(0, 0xab)]))
            .await
            .expect("the pages are held");
        self.client
            .last(tokio_stream::iter(last(&[9, 9], 4096, 0xcd)))
            .await
            .expect("the last is taken")
            .into_inner()
            .ready_us
    }

    /// The move is agreed: the machine is on this worker, to be carried on
    /// from its point, wanted `wanted`.
    fn agreed(&self, wanted: Phase) {
        self.local
            .change(|state| {
                let shape = state.machines[&MachineId::from("m")].shape.clone();
                let boot = state.machines[&MachineId::from("m")].boot.clone();
                state.points.insert(
                    PointId::from("m.moved"),
                    Point {
                        of: MachineId::from("m"),
                        kept: Kept::ForTheMachineAlone,
                        shape,
                        boot,
                        taken: Some(crate::state::Taken {
                            on: "worker-0".into(),
                            state: Saved(Vec::new()),
                            memory: vec![Region {
                                at: 0,
                                size: 64 * MIB,
                                layers: vec!["m.base".into(), "m.last".into()],
                            }],
                            disks: Vec::new(),
                        }),
                        kept_in_pool: false,
                        segments: Vec::new(),
                        disks: Vec::new(),
                        ready: false,
                    },
                );
                if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                    m.on = Some("worker-1".into());
                    m.moving = None;
                    m.from = Some(PointId::from("m.moved"));
                    m.phase = Phase::Stopped;
                    m.wanted = wanted;
                }
            })
            .unwrap();
    }

    /// The machine runs on the region made for its pages, with its pages and
    /// the state its last carried, and nothing of it came from the pool.
    fn ran_from_its_last(&self) {
        let module = self.memory.0.lock().unwrap();
        assert_eq!(
            module.regions.len(),
            1,
            "the region made for its pages is its own"
        );
        let (under, _) = module.regions.values().next().unwrap();
        assert_eq!(under, &vec![MemoryLayerName::from("m.base")]);
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 0)),
            Some(&vec![0xab; 4096])
        );
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 4096)),
            Some(&vec![0xcd; 4096])
        );
        assert_eq!(module.unmapped, vec!["virtax-m".to_owned()]);
        drop(module);
        assert_eq!(
            self.processes.taken_states(),
            vec![vec![9, 9]],
            "taken from the state its last carried"
        );
        let here = self.here.lock().unwrap();
        assert!(
            here.fetches.is_empty(),
            "no state is fetched: {:?}",
            here.fetches
        );
        assert!(
            here.brings.is_empty(),
            "nothing is brought: {:?}",
            here.brings
        );
    }

    async fn end(self) {
        self.stop.cancel();
        self.working.await.unwrap().unwrap();
    }
}

/// The last, then the run: the machine runs at once on what was sent.
#[tokio::test]
async fn a_machine_whose_last_came_runs_on_being_told_with_the_memory_and_state_sent() {
    let mut coming = coming().await;
    coming.sent().await;
    coming.agreed(Phase::Running);
    let ran = coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
        })
        .await
        .expect("it runs")
        .into_inner();
    assert_eq!(ran.machine, "m");
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Running
    );
    coming.ran_from_its_last();
    coming.end().await;
}

/// The last, and no run told: the machine runs once this worker sees the
/// move agreed.
#[tokio::test]
async fn a_machine_whose_last_came_runs_when_the_move_is_seen_agreed_without_being_told() {
    let mut coming = coming().await;
    coming.sent().await;
    coming.agreed(Phase::Running);
    want(&coming.local, phase_of("m", Phase::Running)).await;
    coming.ran_from_its_last();
    coming.end().await;
}

/// The last, then the move called off: nothing is left of it here.
#[tokio::test]
async fn a_move_called_off_after_its_last_leaves_nothing_here() {
    let mut coming = coming().await;
    coming.sent().await;
    coming
        .client
        .forget(crate::proto::ForgetRequest {
            machine: "m".into(),
            from: "worker-0".into(),
        })
        .await
        .expect("a move called off is forgotten");
    {
        let module = coming.memory.0.lock().unwrap();
        assert!(
            module.regions.is_empty(),
            "the region made for its pages is let go"
        );
        assert_eq!(module.unmapped, vec!["virtax-m".to_owned()]);
    }
    assert!(coming.processes.taken_states().is_empty(), "no vmm took it");
    coming.end().await;
}

/// A paused machine that moved is paused here, not run, once told.
#[tokio::test]
async fn a_paused_machine_whose_last_came_stays_paused_when_it_is_told_to_run() {
    let mut coming = coming().await;
    coming.sent().await;
    coming.agreed(Phase::Paused);
    coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
        })
        .await
        .expect("it is carried on");
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Paused
    );
    coming.ran_from_its_last();
    coming.end().await;
}
