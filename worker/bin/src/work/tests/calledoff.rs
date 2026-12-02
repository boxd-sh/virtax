use super::handover::Peered;
use super::*;

/// A worker with machine `name` running on one disk, whose moves go to a
/// worker-1 that never takes the hand-over, so that every move is called off
/// after its disks were let go.
struct CalledOff {
    name: &'static str,
    local: Arc<Local>,
    here: Arc<Mutex<Here>>,
    processes: Arc<FakeProcesses>,
    stop: CancellationToken,
    working: tokio::task::JoinHandle<anyhow::Result<()>>,
    serving: Vec<tokio::task::JoinHandle<Result<(), virtax_program::Error>>>,
    answering: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

impl CalledOff {
    async fn running(name: &'static str) -> Self {
        let volume = format!("{name}.root");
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
        let here: Arc<Mutex<Here>> = Arc::default();
        let link_at = directory.path().join("link.sock");
        let storage = {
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
                    tonic::transport::Server::builder()
                        .add_service(StorageLinkServer::new(storage)),
                    &at,
                    stop,
                )
                .await
            })
        };
        let peer_at = directory.path().join("worker-1.sock");
        let (peers, mut asked) = crate::peers::peers();
        let peer = {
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
        let answering = tokio::spawn(async move {
            let mut never = Vec::new();
            while let Some(asking) = asked.recv().await {
                match &asking.asked {
                    crate::peers::Asked::Bring(coming) if coming.handed_over => {
                        never.push(asking);
                    }
                    _ => {
                        let _ = asking.answer.send(Ok(()));
                    }
                }
            }
        });
        let processes = Arc::new(FakeProcesses::default());
        let memory = FakeMemory::default();
        memory.0.lock().unwrap().written = vec![1 << 20];
        want(
            &local,
            Want::Volume {
                volume: volume.clone().into(),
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
                    nets: Vec::new(),
                },
                boot: Boot::Kernel {
                    kernel: "/kernel".into(),
                    command_line: String::new(),
                    assets: None,
                },
                disks: vec![Disk {
                    name: "root".into(),
                    volume: volume.clone().into(),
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
            memory: Arc::new(memory),
            processes: processes.clone(),
            paths: Paths {
                vmm: "virtax-vmm".into(),
                vmms: directory.path().join("vmm"),
                blocks: directory.path().join("blocks.sock"),
                held: directory.path().join("held.json"),
                taps: "vx".into(),
            },
            spare: 1,
            sockets: Sockets::default(),
            maker: None,
            network: None,
            nets: nets(),
        })
        .unwrap();
        let working = tokio::spawn(worker.work(stop.clone()));
        want(&local, phase_of(name, Phase::Running)).await;
        Self {
            name,
            local,
            here,
            processes,
            stop,
            working,
            serving: vec![storage, peer],
            answering,
            _directory: directory,
        }
    }

    fn move_it(&self) {
        self.local
            .change(|state| {
                if let Some(m) = state.machines.get_mut(&MachineId::from(self.name)) {
                    m.moving = Some("worker-1".into());
                }
            })
            .unwrap();
    }

    fn machine(&self) -> crate::state::Machine {
        self.local.state().machines[&MachineId::from(self.name)].clone()
    }

    /// The phase of the vmm that holds the machine.
    fn vmm(&self) -> Option<machine::Phase> {
        self.processes
            .running
            .lock()
            .unwrap()
            .values()
            .find_map(|(_, vmm)| {
                vmm.0
                    .lock()
                    .unwrap()
                    .holding
                    .as_ref()
                    .filter(|(held, _)| held.id == self.name)
                    .and_then(|(_, phase)| machine::Phase::try_from(*phase).ok())
            })
    }

    fn dropped(&self) -> bool {
        self.here
            .lock()
            .unwrap()
            .dropped
            .iter()
            .any(|volume| *volume == format!("{}.root", self.name))
    }

    async fn until(&self, what: &str, within: Duration, done: impl Fn(&Self) -> bool) {
        tokio::time::timeout(within, async {
            while !done(self) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    }

    async fn end(self) {
        self.stop.cancel();
        self.working.await.unwrap().unwrap();
        for serving in self.serving {
            let _ = serving.await;
        }
        self.answering.abort();
    }
}

#[tokio::test]
async fn a_move_called_off_after_its_disks_were_let_go_runs_on_only_once_its_disks_are_warm_again()
{
    let bench = CalledOff::running("warm-again").await;
    bench
        .until("the machine runs", Duration::from_secs(10), |bench| {
            bench.vmm() == Some(machine::Phase::Running)
        })
        .await;
    bench
        .here
        .lock()
        .unwrap()
        .warming_slowly
        .insert("warm-again.root".into());

    bench.move_it();
    bench
        .until(
            "the moving machine's disks are let go and the machine is held still",
            Duration::from_secs(30),
            |bench| bench.dropped() && bench.vmm() == Some(machine::Phase::Paused),
        )
        .await;
    tokio::time::sleep(STILL_AFTER + Duration::from_secs(3)).await;
    assert_eq!(
        bench.vmm(),
        Some(machine::Phase::Paused),
        "a machine whose disks were let go does not run on before they are warm again"
    );

    bench.here.lock().unwrap().warming_slowly.clear();
    bench
        .until(
            "the machine runs on here once its disks are warm again",
            Duration::from_secs(20),
            |bench| {
                let m = bench.machine();
                m.moving.is_none()
                    && m.on == Some("worker-0".into())
                    && m.phase == Phase::Running
                    && bench.vmm() == Some(machine::Phase::Running)
            },
        )
        .await;
    bench.end().await;
}

#[tokio::test]
async fn a_called_off_machine_the_vmm_cannot_resume_stays_paused_says_why_and_is_tried_again() {
    let bench = CalledOff::running("cannot-resume").await;
    bench
        .until("the machine runs", Duration::from_secs(10), |bench| {
            bench.vmm() == Some(machine::Phase::Running)
        })
        .await;
    bench.move_it();
    bench
        .until(
            "the moving machine's disks are let go and the machine is held still",
            Duration::from_secs(30),
            |bench| bench.dropped() && bench.vmm() == Some(machine::Phase::Paused),
        )
        .await;
    bench
        .processes
        .starts
        .refusing_resume
        .store(true, Ordering::SeqCst);
    bench
        .until(
            "the move is called off and the machine is paused, as it is",
            STILL_AFTER + Duration::from_secs(30),
            |bench| {
                let m = bench.machine();
                bench.dropped() && m.moving.is_none() && m.phase == Phase::Paused
            },
        )
        .await;
    assert_eq!(
        bench.vmm(),
        Some(machine::Phase::Paused),
        "a machine its vmm cannot resume is never shown running"
    );
    let why = crate::waiting::reason(&MachineId::from(bench.name), crate::waiting::Source::Worker)
        .expect("the machine says why it does not run");
    assert!(why.contains("block boot cannot be had back"), "{why}");

    bench
        .processes
        .starts
        .refusing_resume
        .store(false, Ordering::SeqCst);
    bench
        .until(
            "the machine is resumed once it can be",
            Duration::from_secs(60),
            |bench| {
                bench.machine().phase == Phase::Running
                    && bench.vmm() == Some(machine::Phase::Running)
            },
        )
        .await;
    assert_eq!(
        crate::waiting::reason(&MachineId::from(bench.name), crate::waiting::Source::Worker),
        None,
        "it no longer says it waits"
    );
    bench.end().await;
}
