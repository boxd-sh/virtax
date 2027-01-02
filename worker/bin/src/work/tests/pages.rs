use super::*;

fn chunk(at: u64, data: Vec<u8>, zeros: u64) -> crate::proto::PageChunk {
    crate::proto::PageChunk {
        machine: "m".into(),
        round: 0,
        at,
        data: data.into(),
        zeros,
        over: String::new(),
        runs: Vec::new(),
        attempt: String::new(),
        again: 0,
    }
}

/// A machine's pages that come straight from the worker it moves from are
/// written into regions made here over the layers the pool brought, as each
/// region's own layer, several senders at once; a move called off lets them
/// go.
#[tokio::test]
async fn a_coming_machines_pages_are_written_into_its_regions_here_and_let_go_if_it_does_not_come()
{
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
            begin: None,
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
    let tap = crate::taps::first("vx", "m", "eth0");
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
            position: 0,
            regions: Vec::new(),
            assets: false,
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
            built: None,
        })
        .await
        .expect("a machine moving here is expected");
    let (mut one, mut other) = (client.clone(), client.clone());
    let (written, zeroed) = tokio::join!(
        one.pages(tokio_stream::iter(vec![chunk(0, vec![0xab; 4096], 0)])),
        other.pages(tokio_stream::iter(vec![chunk(8192, Vec::new(), 4096)])),
    );
    assert_eq!(
        written.expect("the pages are held").into_inner().bytes,
        4096
    );
    assert_eq!(zeroed.expect("the zeros are held").into_inner().bytes, 4096);
    {
        let module = memory.0.lock().unwrap();
        assert_eq!(
            module.regions.len(),
            1,
            "one region is made, however many send"
        );
        let (under, _) = module.regions.values().next().unwrap();
        assert_eq!(under, &vec![MemoryLayerName::from("m.base")]);
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 0)),
            Some(&vec![0xab; 4096]),
            "the pages are written at their place in the machine's memory"
        );
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 8192)),
            Some(&vec![0; 4096]),
            "zeros named are written as zeros"
        );
    }
    client
        .forget(crate::proto::ForgetRequest {
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
        })
        .await
        .expect("a move called off is forgotten");
    {
        let module = memory.0.lock().unwrap();
        assert!(module.regions.is_empty(), "the region is let go");
        assert_eq!(module.unmapped, vec!["virtax-m".to_owned()]);
    }
    let _ = &tap;
    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
    let _ = workers_serving.await;
}

#[tokio::test]
async fn the_pages_sent_straight_stand_in_place_of_the_layer_they_were_sent_from_and_it_is_not_brought()
 {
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
            begin: None,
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
    let tap = crate::taps::first("vx", "m", "eth0");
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
            position: 0,
            regions: Vec::new(),
            assets: false,
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
            built: None,
        })
        .await
        .expect("a machine moving here is expected");
    let (mut one, mut other) = (client.clone(), client.clone());
    let (written, zeroed) = tokio::join!(
        one.pages(tokio_stream::iter(vec![crate::proto::PageChunk {
            over: "m.l0".into(),
            ..chunk(0, vec![0xab; 4096], 0)
        }])),
        other.pages(tokio_stream::iter(vec![chunk(8192, Vec::new(), 4096)])),
    );
    assert_eq!(
        written.expect("the pages are held").into_inner().bytes,
        4096
    );
    assert_eq!(zeroed.expect("the zeros are held").into_inner().bytes, 4096);
    {
        let module = memory.0.lock().unwrap();
        assert_eq!(
            module.regions.len(),
            1,
            "one region is made, however many send"
        );
        let (under, _) = module.regions.values().next().unwrap();
        assert_eq!(under, &vec![MemoryLayerName::from("m.base")]);
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 0)),
            Some(&vec![0xab; 4096]),
            "the pages are written at their place in the machine's memory"
        );
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 8192)),
            Some(&vec![0; 4096]),
            "zeros named are written as zeros"
        );
    }
    local
        .change(|state| {
            for layer in ["m.base", "m.l0", "m.last"] {
                state.memory.insert(
                    MemoryLayerName::from(layer),
                    crate::state::MemoryLayer {
                        size: 64 * MIB,
                        segments: Vec::new(),
                        whole: true,
                        here: BTreeSet::new(),
                    },
                );
            }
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
                        of: None,
                        on: "worker-0".into(),
                        state: Saved(Vec::new()),
                        memory: vec![Region {
                            at: 0,
                            size: 64 * MIB,
                            layers: vec!["m.base".into(), "m.l0".into(), "m.last".into()],
                        }],
                        disks: Vec::new(),
                        tops: std::collections::BTreeMap::new(),
                    }),
                    kept_in_pool: true,
                    blocks: Vec::new(),
                    segments: Vec::new(),
                    disks: Vec::new(),
                    ready: true,
                    failed: false,
                },
            );
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.on = Some("worker-1".into());
                m.moving = None;
                m.from = Some(PointId::from("m.moved"));
                m.phase = Phase::Stopped;
                m.wanted = Phase::Running;
            }
        })
        .unwrap();
    want(&local, phase_of("m", Phase::Running)).await;
    {
        let module = memory.0.lock().unwrap();
        let chains: Vec<Vec<MemoryLayerName>> = module
            .regions
            .values()
            .map(|(under, _)| under.clone())
            .collect();
        assert_eq!(chains.len(), 1, "the machine runs on one region");
        let chain = &chains[0];
        assert_eq!(chain.len(), 3, "{chain:?}");
        assert_eq!(chain[0], MemoryLayerName::from("m.base"));
        assert_ne!(chain[1], MemoryLayerName::from("m.l0"), "{chain:?}");
        assert_eq!(chain[2], MemoryLayerName::from("m.last"));
        assert_eq!(
            module.unmapped,
            vec!["virtax-m".to_owned()],
            "this worker's own mapping is let go before the vmm takes the memory"
        );
    }
    assert!(
        !here.lock().unwrap().brings.contains(&"m.l0".to_owned()),
        "the layer the pages were sent from is not brought from the pool: {:?}",
        here.lock().unwrap().brings
    );
    assert!(here.lock().unwrap().brings.contains(&"m.last".to_owned()));
    let _ = &tap;
    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
    let _ = workers_serving.await;
}

/// A worker that machine `m`, on worker-0, moves to; its vmms as `set` has
/// them.
struct Coming {
    _directory: tempfile::TempDir,
    client: crate::proto::workers_client::WorkersClient<tonic::transport::Channel>,
    processes: Arc<FakeProcesses>,
    memory: FakeMemory,
    stop: CancellationToken,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl Coming {
    async fn up(set: impl FnOnce(&StartsOf)) -> Self {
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
                begin: None,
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
        let serving = {
            let storage = FakeStorage {
                cluster: local.clone(),
                kept: Arc::default(),
                here: Arc::default(),
                lives: Arc::default(),
            };
            let (at, stop) = (directory.path().join("link.sock"), stop.clone());
            tokio::spawn(async move {
                virtax_program::serve_unix(
                    tonic::transport::Server::builder()
                        .add_service(StorageLinkServer::new(storage)),
                    &at,
                    stop,
                )
                .await
            })
        };
        let processes = Arc::new(FakeProcesses::default());
        set(&processes.starts);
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

        let client = crate::proto::workers_client::WorkersClient::new(
            virtax_program::unix_channel(workers_at.clone()),
        );
        let handles = vec![
            tokio::spawn(async move {
                let _ = working.await;
            }),
            tokio::spawn(async move {
                let _ = serving.await;
            }),
            tokio::spawn(async move {
                let _ = workers_serving.await;
            }),
        ];
        Self {
            _directory: directory,
            client,
            processes,
            memory,
            stop,
            handles,
        }
    }

    /// The expect of `m` from worker-0, built as a vmm there says.
    async fn expect(&mut self) -> Result<(), tonic::Status> {
        self.client
            .expect(crate::proto::ExpectRequest {
                position: 0,
                regions: Vec::new(),
                assets: false,
                attempt: String::new(),
                machine: "m".into(),
                from: "worker-0".into(),
                built: Some(vmm::AsBuilt {
                    memory: 64 * MIB,
                    shown: String::from("what its processors are shown"),
                    ..Default::default()
                }),
            })
            .await
            .map(drop)
    }

    async fn end(self) {
        self.stop.cancel();
        for handle in self.handles {
            let _ = handle.await;
        }
    }
}

/// A machine whose vmm here refuses it ahead as one this worker can never
/// run, where the expect could not tell (a vmm of a build with no Shows):
/// every call of a round from then on is refused before anything of it is
/// laid, as a worker that can never run it refuses an expect.
#[tokio::test]
async fn a_round_after_the_vmm_refused_the_machine_ahead_is_refused_before_anything_is_laid() {
    let mut coming = Coming::up(|starts| {
        starts
            .old_shows
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *starts.cannot_show_ahead.lock().unwrap() =
            Some(vec![String::from("leaf 0x7.0 Ecx 0x40 (bit 6)")]);
    })
    .await;
    coming
        .expect()
        .await
        .expect("expected: its vmm says nothing of what it shows at the expect");
    let client = &mut coming.client;
    client
        .pages(tokio_stream::iter(vec![chunk(0, vec![0xab; 4096], 0)]))
        .await
        .expect("round 0 is held: it makes what the machine is received in");
    let refused = tokio::time::timeout(Duration::from_secs(10), async {
        let mut at = 4096;
        loop {
            let mut round = chunk(at, vec![0xcd; 4096], 0);
            round.round = 1;
            match client.pages(tokio_stream::iter(vec![round])).await {
                Ok(_) => at += 4096,
                Err(status) => return (at, status),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a round is refused once the vmm built ahead refused the machine");
    let (at, status) = refused;
    assert_eq!(
        crate::work::cannot_run_there(&status).as_deref(),
        Some(
            "its processors lack what the machine's processors were shown: leaf 0x7.0 Ecx 0x40 (bit 6)"
        )
    );
    assert!(
        coming
            .processes
            .starts
            .ahead_asked
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1,
        "its vmm was asked to build it ahead"
    );
    assert_eq!(
        coming
            .memory
            .0
            .lock()
            .unwrap()
            .pages
            .get(&("virtax-m".to_owned(), at)),
        None,
        "nothing of the refused call is laid"
    );
    coming.end().await;
}

/// A spare vmm that never answers whether this host can show the machine
/// what it is shown does not hold the expect: it is answered, as with no
/// answer, once the ask's bound has passed.
#[tokio::test]
async fn a_spare_that_never_answers_at_the_expect_is_no_answer_within_its_bound() {
    let mut coming = Coming::up(|starts| {
        starts
            .shows_hang
            .store(true, std::sync::atomic::Ordering::SeqCst);
    })
    .await;
    let asked = Instant::now();
    tokio::time::timeout(Duration::from_secs(10), coming.expect())
        .await
        .expect("the expect is answered")
        .expect("expected: the spare said nothing in time");
    let took = asked.elapsed();
    assert!(
        took >= crate::work::ASKING && took < crate::work::ASKING + Duration::from_secs(3),
        "answered once the bound passed: {took:?}"
    );
    coming.end().await;
}

/// No spare vmm to be had to ask at the expect is no answer, not a refusal
/// of the move: the expect goes on, and the prepare compares it.
#[tokio::test]
async fn no_spare_to_be_had_at_the_expect_is_no_refusal() {
    let mut coming = Coming::up(|starts| {
        starts
            .spawns_refused
            .store(1, std::sync::atomic::Ordering::SeqCst);
    })
    .await;
    coming
        .expect()
        .await
        .expect("expected: no spare to ask is no answer");
    assert_eq!(
        coming
            .processes
            .starts
            .shows_asked
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    coming.end().await;
}

/// A call whose chunks are being laid as the vmm built ahead refuses the
/// machine as one this worker can never run is refused once laid, as a call
/// that begins after it is: the worker it moves from is never told the
/// machine may switch. What the call carried is laid, and let go with the
/// move called off.
#[tokio::test]
async fn a_call_laid_while_the_vmm_refuses_the_machine_ahead_is_refused_once_laid() {
    let mut coming = Coming::up(|starts| {
        starts
            .old_shows
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *starts.cannot_show_ahead.lock().unwrap() =
            Some(vec![String::from("leaf 0x7.0 Ecx 0x40 (bit 6)")]);
    })
    .await;
    coming
        .expect()
        .await
        .expect("expected: its vmm says nothing of what it shows at the expect");
    let (sending, chunks) = tokio::sync::mpsc::channel(2);
    sending
        .send(chunk(0, vec![0xab; 4096], 0))
        .await
        .expect("the first chunk is sent");
    let mut client = coming.client.clone();
    let call = tokio::spawn(async move {
        client
            .pages(tokio_stream::wrappers::ReceiverStream::new(chunks))
            .await
    });
    let starts = &coming.processes.starts;
    tokio::time::timeout(Duration::from_secs(10), async {
        while starts.ahead_asked.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the vmm is asked to build it ahead once its regions are made");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut second = chunk(4096, vec![0xcd; 4096], 0);
    second.machine = String::new();
    sending
        .send(second)
        .await
        .expect("the second chunk is sent");
    drop(sending);
    let refused = call
        .await
        .expect("the call ends")
        .expect_err("refused: the vmm built ahead refused the machine meanwhile");
    assert_eq!(
        crate::work::cannot_run_there(&refused).as_deref(),
        Some(
            "its processors lack what the machine's processors were shown: leaf 0x7.0 Ecx 0x40 (bit 6)"
        )
    );
    {
        let module = coming.memory.0.lock().unwrap();
        assert_eq!(
            (
                module.pages.contains_key(&("virtax-m".to_owned(), 0)),
                module.pages.contains_key(&("virtax-m".to_owned(), 4096)),
            ),
            (true, true),
            "what the call carried is laid: both its chunks"
        );
    }
    coming.end().await;
}
