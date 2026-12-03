use super::*;

/// The cluster of worker-0, with worker-1 reached through a fake that writes down what it is asked.
pub(super) struct Peered {
    pub(super) local: Arc<Local>,
    pub(super) peer: PathBuf,
}

impl Cluster for Peered {
    fn node(&self) -> &NodeName {
        self.local.node()
    }

    fn state(&self) -> Arc<State> {
        self.local.state()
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

    async fn switch(
        &self,
        switch: crate::state::Switch,
        by: std::time::Instant,
    ) -> Result<u64, crate::cluster::Unswitched> {
        if switch.machine.0.starts_with("prepared-refused") {
            return Err(crate::cluster::Unswitched::Refused(String::from(
                "the cluster is not as the switch expects it",
            )));
        }
        if switch.machine.0.starts_with("prepared-unproposed") {
            return Err(crate::cluster::Unswitched::NotProposed(String::from(
                "the reports this worker made before it are not decided in time",
            )));
        }
        if switch.machine.0.starts_with("prepared-reproposed") {
            self.local.switch(switch, by).await?;
            return Err(crate::cluster::Unswitched::Refused(String::from(
                "the machine is not on the worker it leaves",
            )));
        }
        self.local.switch(switch, by).await
    }

    async fn grant(
        &self,
        layer: &crate::state::AnyLayer,
    ) -> Result<crate::state::Placed, crate::state::Refused> {
        self.local.grant(layer).await
    }

    async fn usage(&self, usage: virtax_cluster::Usage) {
        self.local.usage(usage).await;
    }

    fn peer(&self, _worker: &NodeName) -> Option<crate::peers::Client> {
        let traced = virtax_program::telemetry::grpc::traced_channel(
            virtax_program::unix_channel(self.peer.clone()),
            crate::proto::METHODS,
            virtax_program::telemetry::grpc::always_traced,
        );
        Some(
            crate::proto::workers_client::WorkersClient::with_interceptor(
                traced,
                virtax_cluster::proof::NodeProof::default().carry(),
            ),
        )
    }
}

/// What worker-1 was asked while machine `m` moved to it from worker-0.
pub(super) struct Handed {
    pub(super) comings: Vec<crate::proto::Coming>,
    /// How each expect said the machine is built.
    pub(super) expected: Vec<Option<vmm::AsBuilt>>,
    /// What worker-0's storage server was ordered and did.
    pub(super) here: Arc<Mutex<Here>>,
    /// The cluster's state once the move ended.
    pub(super) state: Arc<State>,
    /// The phase each of worker-0's vmms says its machine is in, then.
    pub(super) phases: Vec<i32>,
    /// Each time worker-1 was asked to take the machine's packets: the
    /// request, and the phase of worker-0's vmm and how many times it had
    /// saved the machine's state at that moment.
    pub(super) redirects: Vec<(crate::proto::RedirectRequest, Option<i32>, usize)>,
    /// Why each called-off move of the machine stayed, as worker-0 said.
    pub(super) stayed: Vec<String>,
    /// How long the move took, from the cluster asking it to its end.
    pub(super) took: Duration,
}

/// Moves machine `m` from worker-0, whose vmm says it is built as `built`,
/// to a worker-1 that writes down what it is asked.
async fn hand_over(built: Option<vmm::AsBuilt>) -> Handed {
    hand_over_named("m", built).await
}

/// As [`hand_over`], for a machine named `name`: one named `prepared...` is
/// one worker-1 says it has a vmm built ahead for.
pub(super) async fn hand_over_named(name: &str, built: Option<vmm::AsBuilt>) -> Handed {
    hand_over_ending(name, built, "worker-1").await
}

/// As [`hand_over_named`], waiting until the machine is on `ends_on` and no
/// longer moving.
pub(super) async fn hand_over_ending(
    name: &str,
    built: Option<vmm::AsBuilt>,
    ends_on: &str,
) -> Handed {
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
    let here: Arc<Mutex<Here>> = Arc::default();
    let serving = {
        let (at, stop, storage) = (
            link_at.clone(),
            stop.clone(),
            FakeStorage {
                cluster: local.clone(),
                kept: Arc::default(),
                here: here.clone(),
                lives: Arc::default(),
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
    let peer_at = directory.path().join("worker-1.sock");
    let (peers, mut asked) = crate::peers::peers();
    let peer_serving = {
        let (at, stop) = (peer_at.clone(), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(super::TakesPages(
                        peers,
                        Arc::default(),
                    )),
                ),
                &at,
                stop,
            )
            .await
        })
    };
    let comings = Arc::new(Mutex::new(Vec::<crate::proto::Coming>::new()));
    let expected = Arc::new(Mutex::new(Vec::<Option<vmm::AsBuilt>>::new()));
    let redirects = Arc::new(Mutex::new(Vec::new()));
    let processes = Arc::new(FakeProcesses::default());
    let answering = {
        let (comings, expected, redirects, processes) = (
            comings.clone(),
            expected.clone(),
            redirects.clone(),
            processes.clone(),
        );
        tokio::spawn(async move {
            while let Some(asking) = asked.recv().await {
                let mut answer = Ok(());
                match asking.asked {
                    crate::peers::Asked::Bring(coming) => {
                        if coming.handed_over && coming.machine.contains("bring-refused") {
                            answer = Err(String::from("the pool part is refused"));
                        }
                        comings.lock().unwrap().push(coming);
                    }
                    crate::peers::Asked::Expect { built, .. } => {
                        expected.lock().unwrap().push(built);
                    }
                    crate::peers::Asked::Redirect {
                        request,
                        redirected,
                    } => {
                        let (phase, saves) = processes
                            .running
                            .lock()
                            .unwrap()
                            .values()
                            .find_map(|(_, vmm)| {
                                let held = vmm.0.lock().unwrap();
                                held.holding
                                    .as_ref()
                                    .filter(|(machine, _)| machine.id == request.machine)
                                    .map(|(_, phase)| (Some(*phase), held.saves))
                            })
                            .unwrap_or((None, 0));
                        let machine = request.machine.clone();
                        redirects.lock().unwrap().push((request, phase, saves));
                        if machine.contains("redirect-slow") {
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_secs(3)).await;
                                let _ = redirected.send(Ok(5));
                            });
                            let _ = asking.answer.send(Ok(()));
                            continue;
                        }
                        let taken = if machine.contains("redirect-refused") {
                            Err(String::from("no machine is on its way here"))
                        } else if machine.contains("redirect-dropped") {
                            crate::work::redirect::flips::said(format!(
                                "worker-1: {machine} took its packets"
                            ));
                            Err(String::from("the answer was lost on the way"))
                        } else {
                            crate::work::redirect::flips::said(format!(
                                "worker-1: {machine} took its packets"
                            ));
                            Ok(5)
                        };
                        let _ = redirected.send(taken);
                    }
                    crate::peers::Asked::Forget { machine, .. } => {
                        crate::work::redirect::flips::said(format!(
                            "worker-1: {machine} forgotten"
                        ));
                    }
                    _ => {}
                }
                let _ = asking.answer.send(answer);
            }
        })
    };
    let memory = FakeMemory::default();
    memory.0.lock().unwrap().written = vec![512 << 20, 1 << 20];
    let sockets = Sockets::default();
    want(
        &local,
        Want::Volume {
            volume: format!("{name}.root").as_str().into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &local,
        Want::Create {
            machine: name.into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: match name.contains("net") {
                    true => eth0("10.64.0.3"),
                    false => Vec::new(),
                },
            },
            boot: Boot::Kernel {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: format!("{name}.root").as_str().into(),
            }],
        },
    )
    .await;
    let worker = Worker::new(Parts {
        cluster: Arc::new(Peered {
            local: local.clone(),
            peer: peer_at,
        }),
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
        maker: None,
        network: None,
        nets: nets(),
    })
    .unwrap();
    let working = tokio::spawn(worker.work(stop.clone()));
    want(&local, phase_of(name, Phase::Running)).await;
    for (_, vmm) in processes.running.lock().unwrap().values() {
        vmm.0.lock().unwrap().built.clone_from(&built);
    }

    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from(name)) {
                m.moving = Some("worker-1".into());
                if name.starts_with("prepared-late") {
                    m.held_still_at_most = Some(Duration::from_millis(600));
                }
                if name.contains("redirect-slow") {
                    m.held_still_at_most = Some(Duration::from_millis(300));
                }
            }
        })
        .unwrap();
    let asked_to_move = Instant::now();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = local.state();
            let machine = &state.machines[&MachineId::from(name)];
            if machine.on == Some(ends_on.into()) && machine.moving.is_none() {
                break;
            }
            drop(state);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the move ends");
    let took = asked_to_move.elapsed();
    if ends_on != "worker-1" {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            let forgotten = format!("worker-1: {name} forgotten");
            while !crate::work::redirect::flips::of(name).contains(&forgotten) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }
    if ends_on == "worker-1" && name.starts_with("prepared") {
        let volume = format!("{name}.root");
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if here
                    .lock()
                    .unwrap()
                    .disks
                    .iter()
                    .any(|(what, of)| *what == "give up" && *of == volume)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }

    let phases = processes
        .running
        .lock()
        .unwrap()
        .values()
        .filter_map(|(_, vmm)| {
            vmm.0
                .lock()
                .unwrap()
                .holding
                .as_ref()
                .map(|(_, phase)| *phase)
        })
        .collect();
    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
    let _ = peer_serving.await;
    answering.abort();
    let comings = comings.lock().unwrap().clone();
    let expected = expected.lock().unwrap().clone();
    let redirects = redirects.lock().unwrap().clone();
    let stayed = local
        .stayed()
        .into_iter()
        .filter(|(of, _)| *of == MachineId::from(name))
        .map(|(_, why)| why)
        .collect();
    Handed {
        comings,
        expected,
        here,
        state: local.state(),
        phases,
        redirects,
        stayed,
        took,
    }
}

#[tokio::test]
async fn only_the_hand_over_gives_the_machines_address_to_the_worker_it_moves_to() {
    let Handed { comings, .. } = hand_over(None).await;
    let [last] = comings.as_slice() else {
        panic!(
            "worker-1 is told to bring what of the machine is in the pool once, at the hand-over: the rounds send its memory straight; it was told {} times",
            comings.len()
        );
    };
    assert!(
        last.handed_over,
        "the hand-over, once the machine is held still and its disks let go, gives worker-1 its address"
    );
}

/// The worker a machine moves to is told how the machine is built, as its
/// vmm here says, so that it builds the vmm it keeps for it ahead the same.
#[tokio::test]
async fn the_worker_a_machine_moves_to_is_told_how_its_vmm_here_has_it_built() {
    let built = vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 2,
        room_memory: 128 * MIB,
        queues: 2,
        present: vec![0],
        reporting: true,
        blocks: vec![vmm::BlockQueues {
            name: "root".into(),
            queues: 2,
        }],
        assets: Some("the assets the machine sees".into()),
    };
    let Handed { expected, .. } = hand_over(Some(built.clone())).await;
    assert_eq!(
        expected,
        vec![Some(built)],
        "worker-1 is asked once to expect the machine, told how it is built here"
    );
}

/// A vmm that does not say how its machine is built leaves the worker it
/// moves to without it: that worker then takes and starts the machine.
#[tokio::test]
async fn a_vmm_that_does_not_say_how_its_machine_is_built_sends_nothing_ahead() {
    let Handed { expected, .. } = hand_over(None).await;
    assert_eq!(
        expected,
        vec![None],
        "worker-1 is asked once to expect the machine, told nothing of how it is built"
    );
}

/// A cluster that writes down every report its worker makes, then passes it
/// on.
pub(super) struct Recorded {
    pub(super) inner: Peered,
    pub(super) seen: Arc<Mutex<Vec<Change>>>,
}

impl Recorded {
    /// The reports of `machine` that said it stopped.
    pub(super) fn stopped(seen: &Mutex<Vec<Change>>, machine: &str) -> Vec<Change> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|change| {
                matches!(change, Change::Transition { machine: id, to: Phase::Stopped, .. } if id.0 == machine)
            })
            .cloned()
            .collect()
    }
}

impl Cluster for Recorded {
    fn node(&self) -> &NodeName {
        self.inner.node()
    }

    fn state(&self) -> Arc<State> {
        self.inner.state()
    }

    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changes()
    }

    fn position(&self) -> u64 {
        self.inner.position()
    }

    fn register(&self, change: Change) {
        self.seen.lock().unwrap().push(change.clone());
        self.inner.register(change);
    }

    async fn decide(&self, change: Change) -> Result<(), String> {
        self.seen.lock().unwrap().push(change.clone());
        self.inner.decide(change).await
    }

    async fn grant(
        &self,
        layer: &crate::state::AnyLayer,
    ) -> Result<crate::state::Placed, crate::state::Refused> {
        self.inner.grant(layer).await
    }

    async fn usage(&self, usage: virtax_cluster::Usage) {
        self.inner.usage(usage).await;
    }

    fn peer(&self, worker: &NodeName) -> Option<crate::peers::Client> {
        self.inner.peer(worker)
    }
}
