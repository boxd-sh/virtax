use super::*;

fn did_of(processes: &FakeProcesses, id: &str) -> Vec<Did> {
    processes
        .running
        .lock()
        .unwrap()
        .values()
        .find_map(|(_, vmm)| {
            let held = vmm.0.lock().unwrap();
            held.holding
                .as_ref()
                .filter(|(machine, _)| machine.id == id)
                .map(|_| held.did.clone())
        })
        .unwrap_or_default()
}

async fn until_did(processes: &FakeProcesses, id: &str, done: impl Fn(&[Did]) -> bool) -> Vec<Did> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let did = did_of(processes, id);
            if done(&did) {
                return did;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the vmm of {id} did not get there: {:?}",
            did_of(processes, id)
        )
    })
}

fn began(nets: &[&str], mounts: &[&str]) -> Did {
    Did::Began {
        nets: nets.iter().map(|net| (*net).to_owned()).collect(),
        mounts: mounts.iter().map(|mount| (*mount).to_owned()).collect(),
    }
}

fn after(did: &[Did], first: &Did, then: &Did) -> bool {
    did.iter()
        .position(|one| one == first)
        .is_some_and(|at| did[at + 1..].contains(then))
}

fn begin_mounting(machine: &str, blocks: &[&str]) -> Vec<u8> {
    let mut begin = init::BeginRequest::decode(begin_of(machine, &[]).as_slice()).unwrap();
    begin.mounts = blocks
        .iter()
        .map(|block| init::Mount {
            block: (*block).to_owned(),
            at: format!("/{block}"),
        })
        .collect();
    begin.encode_to_vec()
}

struct Trial {
    directory: tempfile::TempDir,
    local: Arc<Local>,
    stop: CancellationToken,
    here: Arc<Mutex<Here>>,
    processes: Arc<FakeProcesses>,
    serving: tokio::task::JoinHandle<Result<(), virtax_program::Error>>,
    working: tokio::task::JoinHandle<anyhow::Result<()>>,
}

fn change_machine(local: &Local, change: &dyn Fn(&mut Machine)) {
    change_named(local, "m", change);
}

/// Changes machine `name` in the state, as the cluster does.
fn change_named(local: &Local, name: &str, change: &dyn Fn(&mut Machine)) {
    local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from(name)) {
                change(m);
            }
        })
        .unwrap();
}

impl Trial {
    async fn end(self) {
        self.stop.cancel();
        self.working.await.unwrap().unwrap();
        let _ = self.serving.await;
    }
}

async fn running(most: Option<crate::state::Most>) -> Trial {
    running_named("m", most).await
}

/// A worker running machine `name` on the fake storage server: a name of
/// its own for each test, since what holds a machine back is one map for
/// the whole process, by machine.
async fn running_named(name: &str, most: Option<crate::state::Most>) -> Trial {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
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
    let processes = Arc::new(FakeProcesses::default());
    for volume in [format!("{name}.root"), format!("{name}.data")] {
        want(
            &local,
            Want::Volume {
                volume: volume.as_str().into(),
                size: 64 * MIB,
                over: Vec::new(),
            },
        )
        .await;
    }
    want(
        &local,
        Want::Create {
            machine: name.into(),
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
                volume: format!("{name}.root").as_str().into(),
            }],
            begin: None,
        },
    )
    .await;
    change_named(&local, name, &|m| {
        m.begin = Some(begin_mounting(name, &[]));
        m.most = most;
    });
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(link_at, local.clone()),
        memory: Arc::new(FakeMemory::default()),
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
    Trial {
        directory,
        local,
        stop,
        here,
        processes,
        serving,
        working,
    }
}

#[tokio::test]
async fn blocks_and_nets_come_and_go_while_the_machine_runs_and_init_lets_go_of_a_block_first() {
    let trial = running(None).await;
    let (directory, local, here, processes) = (
        trial.directory.path().to_owned(),
        trial.local.clone(),
        trial.here.clone(),
        trial.processes.clone(),
    );
    let change = |change: &dyn Fn(&mut Machine)| change_machine(&local, change);
    until_did(&processes, "m", |did| did.contains(&began(&["eth0"], &[]))).await;

    change(&|m| {
        m.disks.push(Disk {
            name: "data".into(),
            volume: "m.data".into(),
        });
        m.begin = Some(begin_mounting("m", &["data"]));
    });
    let plugged = Did::Plugged("data".into());
    let mounted = began(&["eth0"], &["data"]);
    until_did(&processes, "m", |did| after(did, &plugged, &mounted)).await;

    local
        .change(|state| {
            if let Some(volume) = state.volumes.get_mut(&VolumeName::from("m.data")) {
                volume.size = 128 * MIB;
            }
        })
        .unwrap();
    let grown = ("m.data".to_owned(), 128 * MIB);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !here.lock().unwrap().grown.contains(&grown) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the grown volume is ordered served at its new size");
    change(&|_| {});
    tokio::time::sleep(Duration::from_millis(200)).await;
    let orders = here.lock().unwrap().grown.clone();
    assert_eq!(
        orders.iter().filter(|order| **order == grown).count(),
        1,
        "{orders:?}"
    );

    change(&|m| {
        m.shape.nets.push(Net {
            name: "eth1".into(),
            address: "10.64.1.3".into(),
            scope: None,
            routes: Vec::new(),
        });
    });
    let plugged = Did::Plugged("eth1".into());
    let set = began(&["eth0", "eth1"], &["data"]);
    until_did(&processes, "m", |did| after(did, &plugged, &set)).await;
    let held: HeldMachine = serde_json::from_slice::<BTreeMap<String, HeldMachine>>(
        &std::fs::read(directory.join("held.json")).unwrap(),
    )
    .unwrap()["m"]
        .clone();
    assert_eq!(held.taps.len(), 2);
    assert_eq!(
        held.volumes,
        vec![VolumeName::from("m.root"), "m.data".into()]
    );

    processes
        .silent
        .store(true, std::sync::atomic::Ordering::Release);
    change(&|m| {
        m.disks.retain(|disk| disk.name != BlockName::from("data"));
        m.begin = Some(begin_mounting("m", &[]));
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    change(&|_| {});
    tokio::time::sleep(Duration::from_millis(500)).await;
    let unplugged = Did::Unplugged("data".into());
    assert!(!did_of(&processes, "m").contains(&unplugged));
    assert!(!here.lock().unwrap().dropped.contains(&"m.data".to_owned()));
    processes
        .silent
        .store(false, std::sync::atomic::Ordering::Release);
    let let_go = began(&["eth0", "eth1"], &[]);
    until_did(&processes, "m", |did| did.contains(&let_go)).await;
    change(&|_| {});
    until_did(&processes, "m", |did| after(did, &let_go, &unplugged)).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !here.lock().unwrap().dropped.contains(&"m.data".to_owned()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the volume of the block that left is dropped");

    change(&|m| m.shape.nets.retain(|net| net.name != NetName::from("eth1")));
    let unplugged = Did::Unplugged("eth1".into());
    let unset = began(&["eth0"], &[]);
    until_did(&processes, "m", |did| after(did, &unplugged, &unset)).await;
    change(&|_| {});
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let held: BTreeMap<String, HeldMachine> =
                serde_json::from_slice(&std::fs::read(directory.join("held.json")).unwrap())
                    .unwrap();
            if held["m"].taps.len() == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the tap of the net that left is taken away");

    want(
        &local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Paused,
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Paused)).await;
    change(&|m| {
        m.shape.nets.push(Net {
            name: "eth2".into(),
            address: "10.64.2.3".into(),
            scope: None,
            routes: Vec::new(),
        });
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let plugged = Did::Plugged("eth2".into());
    assert!(!did_of(&processes, "m").contains(&plugged));
    want(
        &local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Running,
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Running)).await;
    let set = began(&["eth0", "eth2"], &[]);
    until_did(&processes, "m", |did| after(did, &plugged, &set)).await;

    trial.end().await;
}

/// A net plugged into a running machine is told to init after the nets the
/// machine has, even when the cluster lists it first: a new init takes the
/// first net it is told of as the one it sends through.
#[tokio::test]
async fn a_net_plugged_into_a_running_machine_is_told_after_its_first_net() {
    let trial = running_named("plugged", None).await;
    change_named(&trial.local, "plugged", &|m| {
        m.shape.nets.insert(
            0,
            Net {
                name: "eth1".into(),
                address: "10.64.1.3".into(),
                scope: Some(10042),
                routes: vec!["10.200.0.0/16".into()],
            },
        );
    });
    let plugged = Did::Plugged("eth1".into());
    let told = began(&["eth0", "eth1"], &[]);
    let did = until_did(&trial.processes, "plugged", |did| {
        after(did, &plugged, &told)
    })
    .await;
    assert!(
        !did.contains(&began(&["eth1", "eth0"], &[])),
        "the plugged net was told first: {did:?}"
    );
    trial.end().await;
}

#[tokio::test]
async fn a_running_machine_is_resized_up_and_down_within_its_most_once_for_each_size() {
    let most = crate::state::Most {
        cpus: 4,
        memory: 256 * MIB,
    };
    let trial = running(Some(most)).await;
    let regions = trial.local.state().machines[&MachineId::from("m")]
        .regions
        .clone();
    assert_eq!(
        regions.iter().map(|region| region.size).sum::<u64>(),
        256 * MIB
    );

    change_machine(&trial.local, &|m| {
        m.shape.cpus = 3;
        m.shape.memory = 192 * MIB;
    });
    let up = Did::Resized {
        cpus: 3,
        memory: 192 * MIB,
    };
    until_did(&trial.processes, "m", |did| did.contains(&up)).await;

    change_machine(&trial.local, &|m| {
        m.shape.cpus = 1;
        m.shape.memory = 128 * MIB;
    });
    let down = Did::Resized {
        cpus: 1,
        memory: 128 * MIB,
    };
    until_did(&trial.processes, "m", |did| did.contains(&down)).await;

    change_machine(&trial.local, &|m| m.shape.cpus = 8);
    let id = MachineId::from("m");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !crate::waiting::holds(&id, crate::waiting::Source::Resize) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("why the machine is not resized is said");
    let resized = did_of(&trial.processes, "m")
        .into_iter()
        .filter(|did| matches!(did, Did::Resized { .. }))
        .count();
    assert_eq!(resized, 2);

    change_machine(&trial.local, &|m| m.shape.cpus = 1);
    tokio::time::timeout(Duration::from_secs(10), async {
        while crate::waiting::holds(&id, crate::waiting::Source::Resize) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the wait is said to be over");
    trial.end().await;
}

/// A machine whose guest keeps more memory than a resize asked says so in its
/// waiting words, with how much its guest keeps of what was asked, on every
/// pass after the answer; the words go once it is asked for a size it
/// reaches.
#[tokio::test]
async fn a_machine_whose_guest_keeps_more_memory_than_asked_says_how_much_until_a_size_is_reached()
{
    let most = crate::state::Most {
        cpus: 1,
        memory: 256 * MIB,
    };
    let trial = running_named("m-kept", Some(most)).await;
    let id = MachineId::from("m-kept");
    change_named(&trial.local, "m-kept", &|m| m.shape.memory = 256 * MIB);
    until_did(&trial.processes, "m-kept", |did| {
        did.contains(&Did::Resized {
            cpus: 1,
            memory: 256 * MIB,
        })
    })
    .await;
    trial
        .processes
        .running
        .lock()
        .unwrap()
        .values()
        .for_each(|(_, vmm)| vmm.0.lock().unwrap().keeps_memory = Some(192 * MIB));
    change_named(&trial.local, "m-kept", &|m| m.shape.memory = 128 * MIB);
    let words = "its size cannot be changed yet: its guest keeps 192 MiB where 128 MiB were asked";
    tokio::time::timeout(Duration::from_secs(10), async {
        while crate::waiting::reason(&id, crate::waiting::Source::Resize).as_deref() != Some(words)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the machine says how much its guest keeps of what was asked");
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(
        crate::waiting::reason(&id, crate::waiting::Source::Resize).as_deref(),
        Some(words),
        "still, on the passes after the answer"
    );
    let asked = did_of(&trial.processes, "m-kept")
        .into_iter()
        .filter(|did| {
            *did == Did::Resized {
                cpus: 1,
                memory: 128 * MIB,
            }
        })
        .count();
    assert_eq!(asked, 1, "the size is asked once");
    change_named(&trial.local, "m-kept", &|m| m.shape.memory = 192 * MIB);
    tokio::time::timeout(Duration::from_secs(10), async {
        while crate::waiting::holds(&id, crate::waiting::Source::Resize) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("asked for a size it reaches, it says nothing of it");
    trial.end().await;
}

/// A volume served at a new size, and the storage server started again:
/// the size is given again on the new conversation, since the server may
/// have ended before it took it.
#[tokio::test]
async fn a_size_given_before_a_storage_restart_is_given_again() {
    let trial = running_named("m-grown", None).await;
    let (local, here) = (trial.local.clone(), trial.here.clone());
    local
        .change(|state| {
            if let Some(volume) = state.volumes.get_mut(&VolumeName::from("m-grown.root")) {
                volume.size = 128 * MIB;
            }
        })
        .unwrap();
    let grown = ("m-grown.root".to_owned(), 128 * MIB);
    let count = || {
        here.lock()
            .unwrap()
            .grown
            .iter()
            .filter(|order| **order == grown)
            .count()
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while count() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the grown volume is ordered served at its new size");
    restart_storage(&here);
    tokio::time::timeout(Duration::from_secs(10), async {
        while count() < 2 {
            change_named(&local, "m-grown", &|_| {});
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the size is given again to the storage server started again");
    trial.end().await;
}

/// A machine stopped while init refused a change for now says nothing of
/// that refusal once stopped: init's words go with its telling, and another
/// reason it still has is told alone (here a resize's, which a stop does not
/// end), not joined to them.
#[tokio::test]
async fn a_machine_stopped_while_init_refuses_a_change_no_longer_says_init_s_words() {
    let name = "m-refused-stopped";
    let words = "the machine has no interface for the net eth1 yet";
    let other = "another reason";
    let trial = running_named(name, None).await;
    let (local, processes) = (trial.local.clone(), trial.processes.clone());
    until_did(&processes, name, |did| did.contains(&began(&["eth0"], &[]))).await;
    processes
        .running
        .lock()
        .unwrap()
        .values()
        .for_each(|(_, vmm)| vmm.0.lock().unwrap().refuses_begin = Some(words.to_owned()));
    change_named(&local, name, &|m| {
        m.shape.nets.push(Net {
            name: "eth1".into(),
            address: "10.64.1.3".into(),
            scope: None,
            routes: Vec::new(),
        });
    });
    let id = MachineId::from(name);
    tokio::time::timeout(Duration::from_secs(20), async {
        while crate::waiting::reason(&id, crate::waiting::Source::Begin).as_deref() != Some(words) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the refused change holds the machine back in init's words");
    crate::waiting::says(&id, crate::waiting::Source::Resize, other);
    change_named(&local, name, &|m| m.wanted = Phase::Stopped);
    want(&local, phase_of(name, Phase::Stopped)).await;
    let told = crate::waiting::told(&id);
    let joined = told
        .iter()
        .position(|said| {
            said.as_deref()
                .is_some_and(|said| said.contains(words) && said.contains(other))
        })
        .expect("both reasons were told together while it ran");
    assert!(
        told[joined..]
            .iter()
            .any(|said| said.as_deref() == Some(other)),
        "once stopped, the other reason is told without init's words: {told:?}"
    );
    crate::waiting::over(&id, crate::waiting::Source::Resize);
    trial.end().await;
}

/// A vmm that will not plug a device into its running machine (an arm64 one,
/// NoPlugThere): the disk is not plugged, nothing else is done to the
/// machine, and its words are what holds the machine back, as the worker says
/// them to the cluster.
#[tokio::test]
async fn a_disk_an_arm64_vmm_will_not_plug_while_its_machine_runs_holds_the_machine_back_in_its_words()
 {
    let trial = running_named("m-arm", None).await;
    let (local, processes) = (trial.local.clone(), trial.processes.clone());
    until_did(&processes, "m-arm", |did| {
        did.contains(&began(&["eth0"], &[]))
    })
    .await;
    processes
        .running
        .lock()
        .unwrap()
        .values()
        .for_each(|(_, vmm)| vmm.0.lock().unwrap().refuses_plugs = true);
    change_named(&local, "m-arm", &|m| {
        m.disks.push(Disk {
            name: "data".into(),
            volume: "m-arm.data".into(),
        });
        m.begin = Some(begin_mounting("m-arm", &["data"]));
    });
    let id = MachineId::from("m-arm");
    let said = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let told = crate::waiting::told(&id);
            if let Some(said) = told
                .into_iter()
                .flatten()
                .find(|said| said.contains("disk data cannot be added"))
            {
                return said;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the machine is not held back: told {:?}, did {:?}",
            crate::waiting::told(&id),
            did_of(&processes, "m-arm")
        )
    });
    assert!(
        said.contains("disk data cannot be added")
            && said.contains(
                "a device is not plugged into or taken from an arm64 machine while it runs yet"
            ),
        "{said}"
    );
    assert!(
        !did_of(&processes, "m-arm").contains(&Did::Plugged("data".into())),
        "the disk is not plugged"
    );
}

/// A disk taken away from a running machine that lets it go late (an arm64
/// machine whose guest is slow): its vmm answers the unplug NotGivenUp and the
/// machine lets the disk go after. The worker's next look finds it gone and
/// lets the disk go as for any unplug: no unplug of it is ever done twice, a
/// later ask finding no such device is no failure, and nothing holds the
/// machine back once it is gone.
#[tokio::test]
async fn a_disk_its_machine_lets_go_of_late_is_let_go_once_the_worker_sees_it_gone() {
    let trial = running_named("m-late", None).await;
    let (local, here, processes) = (
        trial.local.clone(),
        trial.here.clone(),
        trial.processes.clone(),
    );
    until_did(&processes, "m-late", |did| {
        did.contains(&began(&["eth0"], &[]))
    })
    .await;
    change_named(&local, "m-late", &|m| {
        m.disks.push(Disk {
            name: "data".into(),
            volume: "m-late.data".into(),
        });
        m.begin = Some(begin_mounting("m-late", &["data"]));
    });
    let plugged = Did::Plugged("data".into());
    let mounted = began(&["eth0"], &["data"]);
    until_did(&processes, "m-late", |did| after(did, &plugged, &mounted)).await;

    processes
        .running
        .lock()
        .unwrap()
        .values()
        .for_each(|(_, vmm)| vmm.0.lock().unwrap().lets_go_late = true);
    change_named(&local, "m-late", &|m| {
        m.disks.retain(|disk| disk.name != BlockName::from("data"));
        m.begin = Some(begin_mounting("m-late", &[]));
    });
    until_did(&processes, "m-late", |did| {
        did.contains(&Did::LetGoLate("data".into()))
    })
    .await;
    change_named(&local, "m-late", &|_| {});
    tokio::time::timeout(Duration::from_secs(20), async {
        while !here
            .lock()
            .unwrap()
            .dropped
            .contains(&"m-late.data".to_owned())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the disk the machine let go of late is let go");
    let id = MachineId::from("m-late");
    // What the machine was told, in order: the vmm's NotGivenUp while it kept
    // the disk, and then nothing holding it back.
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let told = crate::waiting::told(&id);
            let said = told.iter().rposition(|said| {
                said.as_deref().is_some_and(|said| {
                    said.contains("the machine did not give the device up in time")
                })
            });
            if said.is_some_and(|at| at < told.len() - 1) && told.last() == Some(&None) {
                return;
            }
            change_named(&local, "m-late", &|_| {});
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the machine is still held back: {:?}",
            crate::waiting::told(&id)
        )
    });
    assert!(
        !did_of(&processes, "m-late").contains(&Did::Unplugged("data".into())),
        "the disk is never unplugged twice"
    );
}
