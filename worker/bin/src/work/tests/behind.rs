use super::*;

/// A worker a machine moves to, its view with the machine on worker-0 and not
/// moving, answering the workers' calls, and what stops it.
struct Destination {
    local: Arc<Local>,
    peers: Arc<crate::peers::Peers>,
    stop: CancellationToken,
    working: tokio::task::JoinHandle<anyhow::Result<()>>,
    serving: tokio::task::JoinHandle<Result<(), virtax_program::Error>>,
    _directory: tempfile::TempDir,
}

async fn destination() -> Destination {
    destination_as(false, Vec::new()).await
}

/// As [`destination`]; with `restarted`, the machine moved here from
/// worker-0 before this worker's program started again and lost what was
/// sent of it: the cluster has it here, arriving, with no regions (the switch
/// let them go), and this worker keeps it as arriving across its restart.
async fn destination_as(restarted: bool, recorded: Vec<crate::state::Region>) -> Destination {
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
                if restarted {
                    m.on = Some("worker-1".into());
                    m.arriving = Some("worker-0".into());
                    m.wanted = Phase::Running;
                    m.phase = Phase::Running;
                    m.regions.clone_from(&recorded);
                }
            }
        })
        .unwrap();
    if restarted {
        std::fs::write(directory.path().join("arriving.json"), br#"["m"]"#).unwrap();
    }
    let stop = CancellationToken::new();
    let here: Arc<Mutex<Here>> = Arc::default();
    let kept: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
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
    let (peers, asked) = crate::peers::peers();
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(directory.path().join("link.sock"), local.clone()),
        memory: Arc::new(FakeMemory::default()),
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
    let _ = processes;
    Destination {
        local,
        peers: Arc::new(peers),
        stop,
        working,
        serving,
        _directory: directory,
    }
}

impl Destination {
    fn asked(&self, position: u64) -> tonic::Request<crate::proto::ExpectRequest> {
        tonic::Request::new(crate::proto::ExpectRequest {
            position,
            regions: Vec::new(),
            assets: false,
            attempt: String::from("m-1"),
            machine: "m".into(),
            from: "worker-0".into(),
            built: None,
        })
    }

    async fn stopped(self) {
        self.stop.cancel();
        self.working.await.unwrap().unwrap();
        let _ = self.serving.await;
    }
}

/// A worker asked to expect a machine before it has applied the position at
/// which the worker it moves from saw the move waits until it has, and then
/// expects it: being behind is not a refusal.
#[tokio::test]
async fn a_worker_behind_the_move_waits_to_apply_it_and_then_expects_the_machine() {
    use crate::proto::workers_server::Workers;
    let here = destination().await;
    let seen_at = here.local.position() + 1;
    let asking = {
        let (peers, asked) = (Arc::clone(&here.peers), here.asked(seen_at));
        tokio::spawn(async move { peers.expect(asked).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !asking.is_finished(),
        "a worker that has not applied the move does not answer yet"
    );
    here.local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.moving = Some("worker-1".into());
            }
        })
        .unwrap();
    assert_eq!(here.local.position(), seen_at);
    tokio::time::timeout(Duration::from_secs(5), asking)
        .await
        .expect("it answers once it has applied the move")
        .unwrap()
        .expect("the machine is expected, not refused");
    here.stopped().await;
}

/// A worker that has applied the position at which the move was seen, and
/// does not have the machine moving to it, refuses at once.
#[tokio::test]
async fn a_worker_that_applied_the_move_s_position_and_does_not_expect_the_machine_refuses_at_once()
{
    use crate::proto::workers_server::Workers;
    let here = destination().await;
    let asked = here.asked(here.local.position());
    let since = std::time::Instant::now();
    let refused = here
        .peers
        .expect(asked)
        .await
        .expect_err("a machine not moving here is refused");
    assert!(
        refused
            .message()
            .contains("is not being moved to this worker"),
        "{}",
        refused.message()
    );
    assert!(
        since.elapsed() < Duration::from_secs(1),
        "refused at once, not after waiting: {:?}",
        since.elapsed()
    );
    here.stopped().await;
}

/// A worker that never applies the position at which the move was seen
/// answers, after [`CATCHING_UP`], from what it sees: a machine not moving to
/// it is refused in the refusal's own words, which the worker moved from hears.
#[tokio::test]
async fn a_worker_that_never_reaches_the_move_s_position_refuses_after_waiting_in_the_refusal_s_words()
 {
    use crate::proto::workers_server::Workers;
    let here = destination().await;
    let asked = here.asked(here.local.position() + 1);
    let since = std::time::Instant::now();
    let refused = tokio::time::timeout(EXPECTING, here.peers.expect(asked))
        .await
        .expect("it answers within what the worker moved from waits")
        .expect_err("a machine not moving here is refused");
    assert!(
        refused
            .message()
            .contains("is not being moved to this worker"),
        "{}",
        refused.message()
    );
    assert!(
        since.elapsed() >= CATCHING_UP,
        "it waited to catch up first: {:?}",
        since.elapsed()
    );
    here.stopped().await;
}

/// A machine sent again to this worker, which lost what was sent with its
/// restart: the worker it moved from sends the regions the switch let go with
/// the expect, and this worker, the one the machine is on, tells them to the
/// cluster before it makes anything for the machine.
#[tokio::test]
async fn a_machine_sent_again_has_its_regions_told_by_the_worker_it_moved_to() {
    sent_again_with_regions_recorded(Vec::new()).await;
}

/// A record that has other regions for the machine than those it was sent
/// with, as one older than the machine the worker it moved from holds, takes
/// the regions sent: they are told all the same.
#[tokio::test]
async fn a_machine_sent_again_whose_record_has_other_regions_has_the_ones_sent_told() {
    sent_again_with_regions_recorded(vec![crate::state::Region {
        at: 0,
        size: 32 * MIB,
        layers: vec![MemoryLayerName::from("m.0")],
    }])
    .await;
}

async fn sent_again_with_regions_recorded(recorded: Vec<crate::state::Region>) {
    use crate::proto::workers_server::Workers;
    let here = destination_as(true, recorded).await;
    let asked = || {
        tonic::Request::new(crate::proto::ExpectRequest {
            position: 0,
            assets: false,
            attempt: String::from("m-again"),
            machine: "m".into(),
            from: "worker-0".into(),
            built: None,
            regions: vec![crate::proto::SentRegion {
                at: 0,
                size: 64 * MIB,
                layers: vec!["m.1".into()],
            }],
        })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match here.peers.expect(asked()).await {
                Ok(_) => return,
                Err(status) => {
                    assert!(
                        !status.message().contains("are not told to the cluster"),
                        "{}",
                        status.message()
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
    .await
    .expect("the machine sent again is expected");
    let regions = here.local.state().machines[&MachineId::from("m")]
        .regions
        .clone();
    assert_eq!(
        regions,
        vec![crate::state::Region {
            at: 0,
            size: 64 * MIB,
            layers: vec![MemoryLayerName::from("m.1")],
        }],
        "the regions are the cluster's again, told by this worker"
    );
    here.stopped().await;
}
