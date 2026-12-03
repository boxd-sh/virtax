use super::handover::Peered;
use super::overtaken::{Step, eventually, holders};
use super::*;
use crate::work::stopping::Gate;

/// A worker whose program can be stopped and started again over the same
/// storage server, vmms, memory and cluster, as `systemctl restart` does with
/// a worker's program alone. Worker-1 answers at `worker-1.sock` only while a
/// test serves it there.
struct Restartable {
    directory: tempfile::TempDir,
    local: Arc<Local>,
    processes: Arc<FakeProcesses>,
    memory: FakeMemory,
    serving: CancellationToken,
    stop: CancellationToken,
    working: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

impl Restartable {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let local = Arc::new(
            Local::open(
                "worker-0".into(),
                directory.path().join("record.json"),
                || State::new(64 * MIB, Vec::new()),
            )
            .unwrap(),
        );
        let serving = CancellationToken::new();
        let storage = FakeStorage {
            cluster: local.clone(),
            kept: Arc::default(),
            here: Arc::default(),
            lives: Arc::default(),
        };
        let (at, stop) = (directory.path().join("link.sock"), serving.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
                &at,
                stop,
            )
            .await
        });
        let mut restartable = Self {
            directory,
            local,
            processes: Arc::new(FakeProcesses::default()),
            memory: FakeMemory::default(),
            serving,
            stop: CancellationToken::new(),
            working: None,
        };
        restartable.start();
        restartable
    }

    fn start(&mut self) {
        let path = self.directory.path();
        let worker = Worker::new(Parts {
            cluster: Arc::new(Peered {
                local: self.local.clone(),
                peer: path.join("worker-1.sock"),
            }),
            link: Link::open(path.join("link.sock"), self.local.clone()),
            memory: Arc::new(self.memory.clone()),
            processes: self.processes.clone(),
            paths: Paths {
                vmm: "virtax-vmm".into(),
                vmms: path.join("vmm"),
                blocks: path.join("blocks.sock"),
                held: path.join("held.json"),
                taps: "vx".into(),
            },
            spare: 1,
            sockets: Sockets::default(),
            maker: None,
            network: None,
            nets: nets(),
        })
        .unwrap();
        self.stop = CancellationToken::new();
        self.working = Some(tokio::spawn(worker.work(self.stop.clone())));
    }

    /// Stops the worker's program; its vmms and storage server run on.
    async fn stop(&mut self) {
        self.stop.cancel();
        if let Some(working) = self.working.take() {
            tokio::time::timeout(Duration::from_secs(30), working)
                .await
                .expect("the worker's program stops")
                .unwrap()
                .unwrap();
        }
    }

    /// Serves a worker-1 that says it runs every machine it is told to run.
    fn serve_worker_1(&self) -> CancellationToken {
        let (peers, _) = crate::peers::peers();
        let stop = CancellationToken::new();
        let (at, serving) = (self.directory.path().join("worker-1.sock"), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(TakesPages(
                        peers,
                        Arc::default(),
                    )),
                ),
                &at,
                serving,
            )
            .await
        });
        stop
    }

    async fn create(&self, machine: &str) {
        let volume = format!("{machine}.root");
        want(
            &self.local,
            Want::Volume {
                volume: volume.as_str().into(),
                size: 64 * MIB,
                over: Vec::new(),
            },
        )
        .await;
        want(
            &self.local,
            Want::Create {
                machine: machine.into(),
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
                    volume: volume.as_str().into(),
                }],
            },
        )
        .await;
        want(&self.local, phase_of(machine, Phase::Running)).await;
        eventually("the machine runs in a vmm", || {
            holders(&self.processes, machine) == 1
        })
        .await;
    }

    /// A change of the cluster that the work of every machine here looks at.
    async fn nudge(&self, name: &str) {
        want(
            &self.local,
            Want::Volume {
                volume: name.into(),
                size: 64 * MIB,
                over: Vec::new(),
            },
        )
        .await;
    }

    /// The phase `machine` is in as its vmm says.
    fn in_vmm(&self, machine: &str) -> Option<i32> {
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
                    .filter(|(held, _)| held.id == machine)
                    .map(|(_, phase)| *phase)
            })
    }

    async fn end(mut self) {
        self.stop().await;
        self.serving.cancel();
    }
}

/// The program of a worker is stopped while the work of a running machine
/// waits on its vmm's answer, and the answer then comes as a broken channel
/// would give it: the stopping worker ends no vmm, the machine runs on in its
/// vmm, and the worker started again finds it there.
#[tokio::test]
async fn a_worker_stopped_while_a_machines_work_waits_on_its_vmm_ends_no_vmm() {
    let mut worker = Restartable::new().await;
    worker.create("stop-look").await;
    let processes = Arc::clone(&worker.processes);
    let gate = &processes.starts.gate;
    *gate.at.lock().unwrap() = Some(Step::Holding);
    worker.nudge("stop-look-nudge").await;
    tokio::time::timeout(Duration::from_secs(20), gate.reached.cancelled())
        .await
        .expect("the machine's work asks its vmm what it holds");
    worker.stop().await;
    worker
        .processes
        .starts
        .holding_fails
        .store(1, Ordering::SeqCst);
    gate.released.cancel();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        holders(&worker.processes, "stop-look"),
        1,
        "the stopping worker ends no vmm"
    );
    worker
        .processes
        .starts
        .holding_fails
        .store(0, Ordering::SeqCst);
    worker.start();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(holders(&worker.processes, "stop-look"), 1);
    assert_eq!(
        worker.in_vmm("stop-look"),
        Some(i32::from(machine::Phase::Running)),
        "the machine runs on in its vmm"
    );
    assert_eq!(
        worker.local.state().machines[&MachineId::from("stop-look")].phase,
        Phase::Running
    );
    worker.end().await;
}

/// A vmm that is there but answers a look as a broken channel would is not
/// taken for gone: the machine keeps its vmm and its phase, and is looked at
/// again.
#[tokio::test]
async fn a_look_that_fails_while_the_vmm_lives_leaves_the_machine_running_and_is_tried_again() {
    let worker = Restartable::new().await;
    worker.create("look-fails").await;
    let starts = &worker.processes.starts;
    let before = starts.holdings.load(Ordering::SeqCst);
    starts.holding_fails.store(1, Ordering::SeqCst);
    worker.nudge("look-fails-nudge").await;
    eventually("the look fails, and the machine is looked at again", || {
        starts.holding_fails.load(Ordering::SeqCst) == 0
            && starts.holdings.load(Ordering::SeqCst) >= before + 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        holders(&worker.processes, "look-fails"),
        1,
        "the vmm is not ended"
    );
    assert_eq!(
        worker.in_vmm("look-fails"),
        Some(i32::from(machine::Phase::Running))
    );
    assert_eq!(
        worker.local.state().machines[&MachineId::from("look-fails")].phase,
        Phase::Running
    );
    worker.end().await;
}

/// A vmm that does not answer the inventory of a worker started again keeps
/// its socket and is looked at again; the machine it holds is not started a
/// second time meanwhile.
#[tokio::test]
async fn a_vmm_that_does_not_answer_the_inventory_keeps_its_socket_and_its_machine() {
    let mut worker = Restartable::new().await;
    worker.create("unanswered").await;
    worker.stop().await;
    worker
        .processes
        .starts
        .holding_fails
        .store(1, Ordering::SeqCst);
    worker.start();
    eventually("the inventory asked the vmm", || {
        worker.processes.starts.holding_fails.load(Ordering::SeqCst) == 0
    })
    .await;
    worker.nudge("unanswered-nudge").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        holders(&worker.processes, "unanswered"),
        1,
        "the machine is not started in a second vmm"
    );
    let sockets = worker
        .processes
        .running
        .lock()
        .unwrap()
        .keys()
        .filter(|socket| socket.exists())
        .count();
    assert_eq!(
        sockets,
        worker.processes.count(),
        "every vmm keeps its socket"
    );
    assert_eq!(
        worker.in_vmm("unanswered"),
        Some(i32::from(machine::Phase::Running))
    );
    worker.end().await;
}

/// Leaves `machine` paused in its vmm on worker-0 while the cluster has it
/// running on worker-1, as a move whose switch was agreed does when the
/// program of worker-0 is stopped before the move's last step; then starts
/// worker-0's program again.
async fn a_still_copy(worker: &mut Restartable, machine: &str) {
    worker.create(machine).await;
    want(
        &worker.local,
        Want::Want {
            machine: machine.into(),
            phase: Phase::Paused,
        },
    )
    .await;
    want(&worker.local, phase_of(machine, Phase::Paused)).await;
    eventually("the machine is paused in its vmm", || {
        worker.in_vmm(machine) == Some(i32::from(machine::Phase::Paused))
    })
    .await;
    worker.stop().await;
    worker
        .local
        .change(|state| {
            let moved = state.machines.get_mut(&MachineId::from(machine)).unwrap();
            moved.on = Some("worker-1".into());
            moved.wanted = Phase::Running;
            moved.phase = Phase::Running;
        })
        .unwrap();
    worker.start();
}

/// The still copy a move left is kept paused, and nothing resumes it, while
/// the worker the machine moved to does not say the machine runs there.
#[tokio::test]
async fn a_still_copy_is_never_resumed_while_the_worker_it_moved_to_does_not_say_it_runs() {
    let mut worker = Restartable::new().await;
    a_still_copy(&mut worker, "copy-kept").await;
    for n in 0..3 {
        worker.nudge(&format!("copy-kept-nudge-{n}")).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(
        holders(&worker.processes, "copy-kept"),
        1,
        "the copy is kept"
    );
    assert_eq!(
        worker.in_vmm("copy-kept"),
        Some(i32::from(machine::Phase::Paused)),
        "the copy is never resumed"
    );
    worker.end().await;
}

/// The still copy a move left is ended once the worker the machine moved to
/// says the machine runs there; it is never resumed before.
#[tokio::test]
async fn a_still_copy_is_ended_once_the_worker_it_moved_to_says_it_runs() {
    let mut worker = Restartable::new().await;
    let worker_1 = worker.serve_worker_1();
    a_still_copy(&mut worker, "copy-ended").await;
    for n in 0..20 {
        if holders(&worker.processes, "copy-ended") == 0 {
            break;
        }
        assert_eq!(
            worker.in_vmm("copy-ended"),
            Some(i32::from(machine::Phase::Paused)),
            "the copy is never resumed"
        );
        worker.nudge(&format!("copy-ended-nudge-{n}")).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(
        holders(&worker.processes, "copy-ended"),
        0,
        "the copy is ended once worker-1 says the machine runs there"
    );
    worker_1.cancel();
    worker.end().await;
}

/// The stop's gate: once it is closed nothing is held still anew and no vmm
/// is ended, but by the work of a move whose machine runs where it moved;
/// the stop waits for the work that holds a machine still, and only for it.
#[tokio::test]
async fn a_closed_gate_holds_nothing_still_anew_and_lets_only_a_move_that_ran_there_end_its_vmm() {
    let gate = Arc::new(Gate::default());
    let mut moving = gate.hold(&MachineId::from("moving")).unwrap();
    let hibernating = gate.hold(&MachineId::from("hibernating")).unwrap();
    assert!(gate.may_end().is_ok() && moving.may_end().is_ok());
    let mut still = gate.close();
    still.sort();
    assert_eq!(
        still,
        vec![MachineId::from("hibernating"), MachineId::from("moving")]
    );
    assert!(gate.hold(&MachineId::from("other")).is_err());
    assert!(
        gate.may_end().is_err(),
        "no vmm is ended once the stop began"
    );
    assert!(moving.may_end().is_err() && hibernating.may_end().is_err());
    moving.ran_there();
    assert!(
        moving.may_end().is_ok(),
        "a move that runs where it moved ends its vmm here as its last step"
    );
    assert!(
        !gate
            .released_by(tokio::time::Instant::now() + Duration::from_millis(100))
            .await
    );
    let waiting = tokio::spawn({
        let gate = Arc::clone(&gate);
        async move {
            gate.released_by(tokio::time::Instant::now() + Duration::from_secs(10))
                .await
        }
    });
    drop(moving);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !waiting.is_finished(),
        "the stop waits for every held machine"
    );
    drop(hibernating);
    assert!(waiting.await.unwrap());
}

impl Restartable {
    /// Serves a worker-1 that takes every machine moved to it and says it
    /// runs it.
    fn serve_worker_1_taking(&self) -> CancellationToken {
        let (peers, mut asked) = crate::peers::peers();
        tokio::spawn(async move {
            while let Some(asking) = asked.recv().await {
                let _ = asking.answer.send(Ok(()));
            }
        });
        let stop = CancellationToken::new();
        let (at, serving) = (self.directory.path().join("worker-1.sock"), stop.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(
                    crate::proto::workers_server::WorkersServer::new(TakesPages(
                        peers,
                        Arc::default(),
                    )),
                ),
                &at,
                serving,
            )
            .await
        });
        stop
    }
}

/// The program of the worker a machine leaves is stopped while the move holds
/// the machine still, the move agreed and the other worker told to run it:
/// the stop waits, and once the other worker reports the machine running
/// there the move's last step ends the vmm here, though the stop has begun.
#[tokio::test]
async fn a_stop_during_a_moves_last_step_waits_for_it_and_the_move_ends_its_vmm_here() {
    let mut worker = Restartable::new().await;
    let worker_1 = worker.serve_worker_1_taking();
    worker.create("stopped-move").await;
    let (told, released) = (CancellationToken::new(), CancellationToken::new());
    RUN_HELD
        .lock()
        .unwrap()
        .insert("stopped-move".into(), (told.clone(), released.clone()));
    worker
        .local
        .change(|state| {
            if let Some(moving) = state.machines.get_mut(&MachineId::from("stopped-move")) {
                moving.moving = Some("worker-1".into());
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), told.cancelled())
        .await
        .expect("worker-1 is told to run the machine once the move is agreed");
    worker.stop.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let working = worker.working.take().unwrap();
    assert!(
        !working.is_finished(),
        "the stop waits for the move that holds the machine still"
    );
    released.cancel();
    worker
        .local
        .change(|state| {
            if let Some(moved) = state.machines.get_mut(&MachineId::from("stopped-move")) {
                moved.phase = Phase::Running;
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), working)
        .await
        .expect("the stop ends once the move's last step is done")
        .unwrap()
        .unwrap();
    assert_eq!(
        holders(&worker.processes, "stopped-move"),
        0,
        "the move's last step ends the vmm here"
    );
    assert_eq!(
        worker.local.state().machines[&MachineId::from("stopped-move")].on,
        Some("worker-1".into())
    );
    worker_1.cancel();
    worker.end().await;
}
