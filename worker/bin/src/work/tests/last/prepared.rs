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
            machine: "m".into(),
            from: "worker-0".into(),
        })
        .await
        .expect("a move called off is forgotten");
    assert!(vmms(&coming.processes).is_empty(), "the vmm is ended");
    assert!(coming.memory.0.lock().unwrap().regions.is_empty());
    coming.end().await;
}
