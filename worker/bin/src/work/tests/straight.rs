use super::super::straight::{self, Next, Piece, Run};
use super::handover::Peered;
use super::*;

#[test]
fn the_rounds_end_by_boxds_rule() {
    let still = Duration::from_millis(50);
    let fixed = Duration::from_millis(30);
    assert_eq!(
        straight::next(0, 0, None, 1e9, still, fixed, 30),
        Next::Switch("nothing written")
    );
    assert_eq!(
        straight::next(1, 10 << 20, Some(1 << 30), 1e9, still, fixed, 30),
        Next::Switch("converged"),
        "10 MiB at 1 GB/s takes 10 ms, within the 20 ms the switch leaves"
    );
    assert_eq!(
        straight::next(1, 100 << 20, Some(1 << 30), 1e9, still, fixed, 30),
        Next::Round,
        "100 MiB at 1 GB/s takes 100 ms: another round"
    );
    assert_eq!(
        straight::next(29, 100 << 20, None, 1e9, still, fixed, 30),
        Next::Switch("most rounds")
    );
    assert_eq!(
        straight::next(3, 95 << 20, Some(100 << 20), 1e9, still, fixed, 30),
        Next::Switch("not converging"),
        "from round 3, a round that shrank what is left by less than a tenth"
    );
    assert_eq!(
        straight::next(2, 95 << 20, Some(100 << 20), 1e9, still, fixed, 30),
        Next::Round,
        "before round 3 a round that shrank little is followed by another"
    );
}

#[test]
fn runs_are_merged_and_cut_into_units_of_at_most_two_mebibytes() {
    let units = straight::units(&[
        Run {
            at: 8 << 20,
            len: 4096,
        },
        Run {
            at: 0,
            len: 5 << 20,
        },
        Run {
            at: 5 << 20,
            len: 4096,
        },
        Run {
            at: 9 << 20,
            len: 0,
        },
    ]);
    assert_eq!(
        units,
        vec![
            Run {
                at: 0,
                len: 2 << 20
            },
            Run {
                at: 2 << 20,
                len: 2 << 20
            },
            Run {
                at: 4 << 20,
                len: (1 << 20) + 4096
            },
            Run {
                at: 8 << 20,
                len: 4096
            },
        ]
    );
}

#[test]
fn pages_that_are_all_zeros_are_only_named() {
    let mut bytes = vec![0u8; 4 * 4096];
    bytes[4096] = 1;
    bytes[2 * 4096 + 7] = 2;
    let pieces = straight::pieces(1 << 20, &bytes);
    assert_eq!(pieces.len(), 3);
    assert_eq!(
        pieces[0],
        Piece::Zeros {
            at: 1 << 20,
            len: 4096
        }
    );
    assert!(
        matches!(&pieces[1], Piece::Data { at, data } if *at == (1 << 20) + 4096 && data.len() == 2 * 4096)
    );
    assert_eq!(
        pieces[2],
        Piece::Zeros {
            at: (1 << 20) + 3 * 4096,
            len: 4096
        }
    );
}

#[tokio::test]
async fn a_moving_machines_first_round_names_it_the_round_and_the_layer_its_pages_stand_for() {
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
    let serving = {
        let (at, stop, storage) = (
            link_at.clone(),
            stop.clone(),
            FakeStorage {
                cluster: local.clone(),
                kept: Arc::default(),
                here: Arc::default(),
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
    let sent: Arc<Mutex<Vec<crate::proto::PageChunk>>> = Arc::default();
    let pages = sent.clone();
    let (peers, mut asked) = crate::peers::peers();
    let peer_serving = {
        let (at, stop) = (peer_at.clone(), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(super::TakesPages(
                        peers, pages,
                    )),
                ),
                &at,
                stop,
            )
            .await
        })
    };
    let comings = Arc::new(Mutex::new(Vec::<crate::proto::Coming>::new()));
    let answering = {
        let comings = comings.clone();
        tokio::spawn(async move {
            while let Some(asking) = asked.recv().await {
                if let crate::peers::Asked::Bring(coming) = asking.asked {
                    comings.lock().unwrap().push(coming);
                }
                let _ = asking.answer.send(Ok(()));
            }
        })
    };
    let processes = Arc::new(FakeProcesses::default());
    let memory = FakeMemory::default();
    memory.0.lock().unwrap().written = vec![512 << 20, 1 << 20];
    let sockets = Sockets::default();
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
    want(&local, phase_of("m", Phase::Running)).await;

    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.moving = Some("worker-1".into());
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while local.state().machines[&MachineId::from("m")].on != Some("worker-1".into()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the machine is handed over to worker-1");

    let sent = sent.lock().unwrap().clone();
    let first = sent
        .iter()
        .find(|chunk| !chunk.machine.is_empty())
        .expect("a round of the machine's memory went straight to worker-1");
    assert_eq!(first.machine, "m");
    assert_eq!(first.round, 0, "the first round sent is round 0");
    assert!(
        sent.iter()
            .any(|chunk| chunk.round == u32::MAX && chunk.machine == "m"),
        "the switch sends the last of the machine straight, its state first"
    );
    let state = local.state();
    let point = state.machines[&MachineId::from("m")]
        .from
        .clone()
        .expect("the machine is carried on from its own point");
    let layers: Vec<String> = state.points[&point]
        .taken
        .clone()
        .expect("the point was taken")
        .memory
        .iter()
        .flat_map(|region| region.layers.iter().map(|layer| layer.0.clone()))
        .collect();
    assert!(
        !first.over.is_empty()
            && first
                .over
                .split(',')
                .all(|over| layers.contains(&over.to_owned())),
        "round 0 names the frozen layers its pages stand for, which are in the machine's point: {} in {layers:?}",
        first.over
    );

    stop.cancel();
    working.await.unwrap().unwrap();
    let _ = serving.await;
    let _ = peer_serving.await;
    answering.abort();
}

/// A worker that refuses the first call of a round at once and keeps every
/// other one waiting for ever, as a worker whose round 0 cannot be held does
/// while it waits on its own lock.
struct RefusesOne(crate::peers::Peers, Arc<std::sync::atomic::AtomicUsize>);

#[tonic::async_trait]
impl crate::proto::workers_server::Workers for RefusesOne {
    async fn expect(
        &self,
        request: Request<crate::proto::ExpectRequest>,
    ) -> Result<Response<crate::proto::ExpectAnswer>, Status> {
        self.0.expect(request).await
    }

    async fn bring(
        &self,
        request: Request<crate::proto::Coming>,
    ) -> Result<Response<crate::proto::BringAnswer>, Status> {
        self.0.bring(request).await
    }

    async fn forget(
        &self,
        request: Request<crate::proto::ForgetRequest>,
    ) -> Result<Response<crate::proto::ForgetAnswer>, Status> {
        self.0.forget(request).await
    }

    async fn pages(
        &self,
        _request: Request<Streaming<crate::proto::PageChunk>>,
    ) -> Result<Response<crate::proto::PagesHeld>, Status> {
        if self.1.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Status::failed_precondition(
                "the layers of the machine's memory the pool has are not brought here",
            ));
        }
        std::future::pending().await
    }

    async fn last(
        &self,
        request: Request<Streaming<crate::proto::LastChunk>>,
    ) -> Result<Response<crate::proto::LastReady>, Status> {
        self.0.last(request).await
    }

    async fn run(
        &self,
        request: Request<crate::proto::RunRequest>,
    ) -> Result<Response<crate::proto::RunAnswer>, Status> {
        self.0.run(request).await
    }

    async fn pushed(
        &self,
        request: Request<crate::proto::PushedRequest>,
    ) -> Result<Response<crate::proto::PushedAnswer>, Status> {
        self.0.pushed(request).await
    }
}

#[tokio::test]
async fn a_round_one_call_of_which_is_refused_ends_at_once_and_lets_the_machines_memory_go() {
    let directory = tempfile::tempdir().unwrap();
    let at = directory.path().join("worker-1.sock");
    let stop = CancellationToken::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let (at, stop, calls) = (at.clone(), stop.clone(), calls.clone());
        let (peers, _asked) = crate::peers::peers();
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(RefusesOne(peers, calls)),
                ),
                &at,
                stop,
            )
            .await
        });
    }
    let peer = crate::proto::workers_client::WorkersClient::with_interceptor(
        virtax_program::telemetry::grpc::traced_channel(
            virtax_program::unix_channel(at),
            crate::proto::METHODS,
            virtax_program::telemetry::grpc::always_traced,
        ),
        virtax_cluster::proof::NodeProof::default().carry(),
    );
    let memory: Arc<dyn crate::memory::PagesOut> = Arc::new(crate::memory::Zeros);
    let units = straight::units(&[Run {
        at: 0,
        len: 64 << 20,
    }]);
    let sent = tokio::time::timeout(
        Duration::from_secs(10),
        straight::send_round(&peer, Arc::clone(&memory), units, "m", 0, "m.l0"),
    )
    .await
    .expect("a round with a refused call ends at once, not when the others give up");
    let error = sent.expect_err("the round is not held");
    assert!(
        format!("{error:#}").contains("not brought here"),
        "it says the other worker's own words: {error:#}"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while Arc::strong_count(&memory) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("nothing of the round still holds the machine's memory");
    assert!(
        calls.load(Ordering::SeqCst) > 1,
        "several calls carried the round"
    );
    stop.cancel();
}
