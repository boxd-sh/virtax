use super::*;

fn built() -> vmm::AsBuilt {
    vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        ..Default::default()
    }
}

/// What each vmm of the worker holds: how it was built ahead and with what
/// memory, the state it was restored from, and the taps it held.
type Vmms = Vec<(
    Option<(vmm::AsBuilt, Option<String>)>,
    Option<Vec<u8>>,
    Vec<String>,
)>;

fn vmms(processes: &FakeProcesses) -> Vmms {
    processes
        .running
        .lock()
        .unwrap()
        .values()
        .map(|(_, vmm)| {
            let held = vmm.0.lock().unwrap();
            (
                held.prepared.clone(),
                held.restored.clone(),
                held.held_taps.clone(),
            )
        })
        .collect()
}

async fn prepared(processes: &FakeProcesses) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !vmms(processes)
            .iter()
            .any(|(prepared, _, _)| prepared.is_some())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the vmm kept for the machine is built ahead");
}

impl Coming {
    async fn told_to_run(&mut self) {
        self.client
            .run(crate::proto::RunRequest {
                machine: "m".into(),
                at: 1,
                ..Default::default()
            })
            .await
            .expect("it runs");
    }

    /// The machine's memory here is what was sent, in the region made for
    /// its pages, and nothing of it came from the pool.
    fn memory_as_sent(&self) {
        let module = self.memory.0.lock().unwrap();
        assert_eq!(module.regions.len(), 1, "{:?}", module.regions);
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 0)),
            Some(&vec![0xab; 4096])
        );
        assert_eq!(
            module.pages.get(&("virtax-m".to_owned(), 4096)),
            Some(&vec![0xcd; 4096])
        );
        drop(module);
        let here = self.here.lock().unwrap();
        assert!(here.fetches.is_empty(), "{:?}", here.fetches);
        assert!(here.brings.is_empty(), "{:?}", here.brings);
    }
}

/// Told how the machine is built where it runs, the vmm kept for it is built
/// ahead during the rounds, as that says and with the machine's memory, and
/// the run only restores the state its last carried into it: it is not taken
/// and started.
#[tokio::test]
async fn a_machine_whose_vmm_was_built_ahead_is_restored_into_it_from_its_last_on_being_told_to_run()
 {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    let tap = crate::vmm::tap_name("vx", "m", "eth0");
    assert_eq!(
        vmms(&coming.processes),
        vec![(
            Some((built(), Some("virtax-m".to_owned()))),
            None,
            vec![tap.clone()]
        )],
        "the vmm that holds its taps is built ahead, before the move is agreed, and runs nothing"
    );
    coming.agreed(Phase::Running);
    coming.told_to_run().await;
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Running
    );
    assert_eq!(
        vmms(&coming.processes),
        vec![(
            Some((built(), Some("virtax-m".to_owned()))),
            Some(vec![9, 9]),
            vec![tap]
        )],
        "the same vmm runs it, from the state its last carried"
    );
    assert!(coming.processes.taken_states().is_empty(), "no vmm took it");
    coming.memory_as_sent();
    coming.end().await;
}

/// A machine that was paused where it ran is restored paused.
#[tokio::test]
async fn a_paused_machine_whose_vmm_was_built_ahead_is_restored_paused() {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    coming.agreed(Phase::Paused);
    coming.told_to_run().await;
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Paused
    );
    let held = vmms(&coming.processes);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].1, Some(vec![9, 9]));
    assert!(coming.processes.taken_states().is_empty());
    coming.end().await;
}

/// A vmm of a build that cannot be built ahead: the machine is taken and
/// started at its carry-on, as before.
#[tokio::test]
async fn a_machine_whose_vmm_cannot_be_built_ahead_is_taken_and_started_from_its_last() {
    let processes_old = |coming: &Coming| {
        coming
            .processes
            .starts
            .old
            .store(true, std::sync::atomic::Ordering::SeqCst);
    };
    let mut coming = coming_built(Some(built())).await;
    processes_old(&coming);
    coming.sent().await;
    coming.agreed(Phase::Running);
    coming.told_to_run().await;
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Running
    );
    coming.ran_from_its_last();
    assert!(
        vmms(&coming.processes)
            .iter()
            .all(|(prepared, restored, _)| prepared.is_none() && restored.is_none())
    );
    coming.end().await;
}

/// Not told how the machine is built, nothing is built ahead.
#[tokio::test]
async fn a_machine_expected_without_how_it_is_built_is_not_built_ahead() {
    let mut coming = coming().await;
    coming.sent().await;
    coming.agreed(Phase::Running);
    coming.told_to_run().await;
    coming.ran_from_its_last();
    assert!(
        vmms(&coming.processes)
            .iter()
            .all(|(prepared, _, _)| prepared.is_none())
    );
    coming.end().await;
}

/// A vmm built ahead that refuses the state as one of a machine built
/// otherwise is ended, and another vmm takes and starts the machine from that
/// state, on the memory that was sent.
#[tokio::test]
async fn a_machine_whose_state_does_not_fit_the_vmm_built_ahead_is_taken_and_started_by_another() {
    let mut coming = coming_built(Some(built())).await;
    coming
        .processes
        .starts
        .unfit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coming.sent().await;
    prepared(&coming.processes).await;
    coming.agreed(Phase::Running);
    coming.told_to_run().await;
    assert_eq!(
        coming.local.state().machines[&MachineId::from("m")].phase,
        Phase::Running
    );
    assert_eq!(
        coming.processes.taken_states(),
        vec![vec![9, 9]],
        "another vmm takes it from the state its last carried"
    );
    assert!(
        vmms(&coming.processes)
            .iter()
            .all(|(prepared, _, _)| prepared.is_none()),
        "the vmm built ahead is ended"
    );
    coming.memory_as_sent();
    coming.end().await;
}

/// A move called off after its vmm was built ahead ends that vmm and lets
/// go of the region made for its pages.
#[tokio::test]
async fn a_move_called_off_after_its_vmm_was_built_ahead_ends_that_vmm() {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    coming
        .client
        .forget(crate::proto::ForgetRequest {
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
        })
        .await
        .expect("a move called off is forgotten");
    assert!(vmms(&coming.processes).is_empty(), "the vmm is ended");
    assert!(coming.memory.0.lock().unwrap().regions.is_empty());
    coming.end().await;
}

impl Coming {
    /// The switch is agreed: the machine is on this worker as it was where it
    /// ran, `wanted`, its volume open here, and carried on from no point.
    fn switched(&self, wanted: Phase) {
        self.local
            .change(|state| {
                if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                    m.on = Some("worker-1".into());
                    m.moving = None;
                    m.from = None;
                    m.phase = wanted;
                    m.wanted = wanted;
                }
                if let Some(volume) = state.volumes.get_mut(&VolumeName::from("m.root")) {
                    volume.open = Some("worker-1".into());
                    volume.held = Some("worker-1".into());
                }
            })
            .unwrap();
    }
}

/// A machine switched here with no point, whose state came with its last, is
/// restored into the vmm built ahead for it; the run is answered only once
/// it runs there, although the cluster has it running from the switch on.
#[tokio::test]
async fn a_machine_switched_here_with_no_point_is_restored_from_its_last_and_its_run_waits_for_it()
{
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    coming.switched(Phase::Running);
    coming.told_to_run().await;
    let tap = crate::vmm::tap_name("vx", "m", "eth0");
    assert_eq!(
        vmms(&coming.processes),
        vec![(
            Some((built(), Some("virtax-m".to_owned()))),
            Some(vec![9, 9]),
            vec![tap]
        )],
        "by the time the run is answered, the vmm built ahead runs it from the state its last carried"
    );
    assert!(coming.processes.taken_states().is_empty(), "no vmm took it");
    coming.memory_as_sent();
    coming.end().await;
}

/// A machine switched here whose disk the worker it left handed over is
/// opened from where it was let go: taken over, not warmed.
#[tokio::test]
async fn a_switched_machine_s_disk_handed_over_is_taken_over_and_not_warmed() {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    coming
        .client
        .pushed(crate::proto::PushedRequest {
            machine: "m".into(),
            volume: "m.root".into(),
            through: 0,
            at: 0,
            left: Some(crate::proto::DiskLeft {
                live: "m.root.live".into(),
                sequence: 0,
                newest_slot: None,
                newest_at: None,
                ..Default::default()
            }),
            held: Vec::new(),
        })
        .await
        .expect("the disk is read up to where it was let go");
    let warmed_before = coming.here.lock().unwrap().warmed.len();
    coming.switched(Phase::Running);
    coming.told_to_run().await;
    {
        let here = coming.here.lock().unwrap();
        assert!(
            here.disks.contains(&("take over", String::from("m.root"))),
            "{:?}",
            here.disks
        );
        assert_eq!(
            here.warmed.len(),
            warmed_before,
            "the disk is not warmed: {:?}",
            here.warmed
        );
        let at = |what: &str| {
            here.disks
                .iter()
                .position(|(done, of)| *done == what && of == "m.root")
        };
        assert!(
            matches!((at("take over"), at("resume")), (Some(taken), Some(resumed)) if taken < resumed),
            "taken over held, and resumed once the machine runs here: {:?}",
            here.disks
        );
    }
    coming.end().await;
}

/// A machine expected here has its disks followed from then on, before any
/// of its memory comes.
#[tokio::test]
async fn a_machine_expected_here_has_its_disk_followed_at_once() {
    let coming = coming_built(Some(built())).await;
    let followed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if coming
                .here
                .lock()
                .unwrap()
                .disks
                .contains(&("follow", String::from("m.root")))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(followed.is_ok(), "{:?}", coming.here.lock().unwrap().disks);
    coming.end().await;
}

/// A disk handed over whose live layer this worker cannot read up to where
/// it was let go is refused, and the machine switched here then opens it
/// whole from the pool rather than from where it was followed.
#[tokio::test]
async fn a_disk_not_read_up_to_where_it_was_let_go_is_refused_and_warmed_whole_at_the_run() {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    let refused = coming
        .client
        .pushed(crate::proto::PushedRequest {
            machine: "m".into(),
            volume: "m.root".into(),
            through: 4096,
            at: 0,
            left: Some(crate::proto::DiskLeft {
                live: "m.root.live".into(),
                sequence: 3,
                newest_slot: None,
                newest_at: None,
                ..Default::default()
            }),
            held: Vec::new(),
        })
        .await;
    assert!(
        refused.is_err(),
        "the storage server read up to batch 0, not 3: {refused:?}"
    );
    let warmed_before = coming.here.lock().unwrap().warmed.len();
    coming.switched(Phase::Running);
    coming.told_to_run().await;
    {
        let here = coming.here.lock().unwrap();
        assert!(
            !here.disks.contains(&("take over", String::from("m.root"))),
            "{:?}",
            here.disks
        );
        assert!(here.warmed.len() > warmed_before, "{:?}", here.warmed);
    }
    coming.end().await;
}

/// Where the worker a machine moves from let a disk go comes with the places
/// its log holds there, and the disk is read up to there with them: the
/// storage server here reads them before this worker's view has the grants.
#[tokio::test]
async fn a_disk_let_go_is_read_on_with_the_places_its_writer_named() {
    let mut coming = coming_built(Some(built())).await;
    coming.sent().await;
    prepared(&coming.processes).await;
    coming
        .client
        .pushed(crate::proto::PushedRequest {
            machine: "m".into(),
            volume: "m.root".into(),
            through: 4096,
            at: 0,
            left: Some(crate::proto::DiskLeft {
                live: "m.root.live".into(),
                sequence: 0,
                held: vec![
                    crate::proto::HeldPlace {
                        pool: "storage-1".into(),
                        at: 64 << 20,
                    },
                    crate::proto::HeldPlace {
                        pool: "storage-2".into(),
                        at: 128 << 20,
                    },
                ],
                ..Default::default()
            }),
            held: Vec::new(),
        })
        .await
        .expect("the disk is read up to where it was let go");
    let followed_with = coming.here.lock().unwrap().followed_with.clone();
    assert_eq!(
        followed_with.last(),
        Some(&vec![
            ("storage-1".to_owned(), 64 << 20),
            ("storage-2".to_owned(), 128 << 20)
        ]),
        "read on with the places named: {followed_with:?}"
    );
    coming.end().await;
}

/// A machine switched here whose disk was taken over, and whose start then
/// fails, is brought back to the worker it came from: the disk this worker
/// took over is let go as it was taken (given up, as a released layer is),
/// never dropped, since a drop of a written live layer freezes it while the
/// worker it came from takes the same live layer back.
#[tokio::test]
async fn a_disk_taken_over_for_a_start_that_failed_is_given_up_and_never_dropped() {
    let mut coming = coming_built(Some(built())).await;
    coming
        .processes
        .starts
        .unfit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coming
        .processes
        .starts
        .refusing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coming.sent().await;
    prepared(&coming.processes).await;
    coming
        .client
        .pushed(crate::proto::PushedRequest {
            machine: "m".into(),
            volume: "m.root".into(),
            through: 0,
            at: 0,
            left: Some(crate::proto::DiskLeft {
                live: "m.root.live".into(),
                sequence: 0,
                newest_slot: None,
                newest_at: None,
                ..Default::default()
            }),
            held: Vec::new(),
        })
        .await
        .expect("the disk is read up to where it was let go");
    coming.switched(Phase::Running);
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.arriving = Some("worker-0".into());
            }
        })
        .unwrap();
    let ran = coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
            ..Default::default()
        })
        .await;
    assert!(ran.is_err(), "the start fails here: {ran:?}");
    let volume = String::from("m.root");
    assert!(
        coming
            .here
            .lock()
            .unwrap()
            .disks
            .contains(&("take over", volume.clone())),
        "the disk was taken over for the start"
    );
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.on = Some("worker-0".into());
                m.moving = None;
                m.arriving = None;
            }
            if let Some(disk) = state.volumes.get_mut(&VolumeName::from("m.root")) {
                disk.open = Some("worker-0".into());
                disk.held = Some("worker-0".into());
            }
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !coming
        .here
        .lock()
        .unwrap()
        .disks
        .contains(&("give up", volume.clone()))
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    {
        let here = coming.here.lock().unwrap();
        assert!(
            !here.dropped.contains(&volume),
            "a disk taken over for a start that failed is never dropped: {:?} {:?}",
            here.dropped,
            here.disks
        );
        assert!(
            here.disks.contains(&("give up", volume.clone())),
            "it is given up as it was taken: {:?}",
            here.disks
        );
        assert!(
            !here.disks.contains(&("resume", volume.clone())),
            "it is never taken as this worker's to write: {:?}",
            here.disks
        );
    }
    coming.end().await;
}

/// The same, brought back late (after the worker it came from stopped telling
/// it to run, as #936 now has it bring the machine back): meanwhile the disk
/// is never dropped nor resumed here, however often its start is tried again
/// (a start tried again warms it held, as it can no longer be taken over),
/// and it is given up as it was taken.
#[tokio::test]
async fn a_disk_taken_over_for_a_start_that_failed_stays_as_it_was_taken_until_a_late_back() {
    let mut coming = coming_built(Some(built())).await;
    coming
        .processes
        .starts
        .unfit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coming
        .processes
        .starts
        .refusing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coming.sent().await;
    prepared(&coming.processes).await;
    coming
        .client
        .pushed(crate::proto::PushedRequest {
            machine: "m".into(),
            volume: "m.root".into(),
            through: 0,
            at: 0,
            left: Some(crate::proto::DiskLeft {
                live: "m.root.live".into(),
                sequence: 0,
                newest_slot: None,
                newest_at: None,
                ..Default::default()
            }),
            held: Vec::new(),
        })
        .await
        .expect("the disk is read up to where it was let go");
    coming.switched(Phase::Running);
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.arriving = Some("worker-0".into());
            }
        })
        .unwrap();
    let ran = coming
        .client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: 1,
            ..Default::default()
        })
        .await;
    assert!(ran.is_err(), "the start fails here: {ran:?}");
    let volume = String::from("m.root");
    assert!(
        coming
            .here
            .lock()
            .unwrap()
            .disks
            .contains(&("take over", volume.clone())),
        "the disk was taken over for the start"
    );
    tokio::time::sleep(crate::work::MOVING_ON + Duration::from_secs(1)).await;
    {
        let here = coming.here.lock().unwrap();
        assert!(
            !here.dropped.contains(&volume)
                && !here
                    .disks
                    .iter()
                    .any(|(what, of)| *what == "resume" && *of == volume),
            "neither dropped nor taken as this worker's to write while the machine may still be brought back: {:?} {:?}",
            here.dropped,
            here.disks
        );
        assert!(
            here.warmed.contains(&volume),
            "its start was tried again meanwhile, and warmed the disk held: {:?}",
            here.warmed
        );
    }
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.on = Some("worker-0".into());
                m.moving = None;
                m.arriving = None;
            }
            if let Some(disk) = state.volumes.get_mut(&VolumeName::from("m.root")) {
                disk.open = Some("worker-0".into());
                disk.held = Some("worker-0".into());
            }
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !coming
        .here
        .lock()
        .unwrap()
        .disks
        .contains(&("give up", volume.clone()))
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    {
        let here = coming.here.lock().unwrap();
        assert!(
            !here.dropped.contains(&volume),
            "a disk taken over for a start that failed is never dropped: {:?} {:?}",
            here.dropped,
            here.disks
        );
        assert!(
            here.disks.contains(&("give up", volume.clone())),
            "it is given up as it was taken: {:?}",
            here.disks
        );
        assert!(
            !here.disks.contains(&("resume", volume.clone())),
            "it is never taken as this worker's to write: {:?}",
            here.disks
        );
    }
    coming.end().await;
}

/// Whether a disk belongs to a machine that never ran here is this worker's
/// own record, not what the storage server last said: with nothing told held
/// (as after the storage server started again), a disk of a machine kept as
/// arriving here is given up as it was taken; once the machine is no longer
/// arriving here, it is dropped.
#[tokio::test]
async fn a_disk_of_a_machine_kept_as_arriving_is_given_up_whatever_the_storage_server_last_said() {
    let mut coming = coming_built(Some(built())).await;
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.wanted = Phase::Running;
            }
        })
        .unwrap();
    coming.sent().await;
    coming.switched(Phase::Running);
    let volume = VolumeName::from("m.root");
    lock(&coming.shared.held)
        .0
        .entry(MachineId::from("m"))
        .or_default()
        .volumes = vec![volume.clone()];
    assert!(
        !coming
            .shared
            .parts
            .link
            .heard
            .read(|heard| heard.held.contains(&volume)),
        "the storage server says nothing held of it"
    );
    assert!(
        matches!(coming.shared.letting_go(&volume), Some(Order::GiveUp(given)) if given == volume),
        "kept as arriving here: given up as it was taken"
    );
    coming.shared.arriving(&MachineId::from("m"), false);
    assert!(
        matches!(coming.shared.letting_go(&volume), Some(Order::Drop(dropped)) if dropped == volume),
        "no longer arriving here: dropped"
    );
    coming.end().await;
}

/// A machine stopped while arriving here, with nothing told held of its disk
/// (as after the storage server started again): which order lets its disk
/// go, as the worker's own pass decides it.
#[tokio::test]
async fn probe_a_disk_of_a_machine_stopped_while_arriving_with_nothing_told_held() {
    let mut coming = coming_built(Some(built())).await;
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.wanted = Phase::Running;
            }
        })
        .unwrap();
    coming.sent().await;
    coming.switched(Phase::Running);
    let volume = VolumeName::from("m.root");
    lock(&coming.shared.held)
        .0
        .entry(MachineId::from("m"))
        .or_default()
        .volumes = vec![volume.clone()];
    let before = coming.shared.letting_go(&volume);
    eprintln!("PROBE939d before the stop, letting_go = {before:?}");
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&MachineId::from("m")) {
                m.wanted = Phase::Stopped;
                m.phase = Phase::Stopped;
            }
        })
        .unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let here = coming.here.lock().unwrap();
                if here.dropped.contains(&String::from("m.root")) {
                    return "Drop";
                }
                if here.disks.contains(&("give up", String::from("m.root"))) {
                    return "GiveUp";
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    eprintln!("PROBE939d the stopped machine's disk was let go by: {outcome:?}");
    coming.end().await;
}
