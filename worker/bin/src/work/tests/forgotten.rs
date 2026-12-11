use super::overtaken::{eventually, holders, in_use_while_held};
use super::*;

fn holds(processes: &FakeProcesses, socket: &Path, machine: &str) {
    processes.running.lock().unwrap()[socket]
        .1
        .0
        .lock()
        .unwrap()
        .holding = Some((
        machine::Machine {
            id: machine.to_owned(),
            ..Default::default()
        },
        machine::Phase::Running.into(),
    ));
}

#[tokio::test]
async fn a_vmm_the_worker_forgot_is_ended_for_the_memory_it_holds_and_one_of_another_machine_is_left()
 {
    crate::probe_log();
    let bench = Bench::new().await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let vmms = bench._directory.path().join("vmm");
    let forgotten = vmms.join("forgotten.sock");
    let another = vmms.join("another.sock");
    bench.processes.spawn(&forgotten).unwrap();
    bench.processes.spawn(&another).unwrap();
    holds(&bench.processes, &forgotten, "m");
    holds(&bench.processes, &another, "n");
    eventually("both vmms listen", || {
        forgotten.exists() && another.exists()
    })
    .await;
    in_use_while_held(&bench, "m");
    want(
        &bench.local,
        Want::Want {
            machine: "m".into(),
            phase: Phase::Stopped,
        },
    )
    .await;
    eventually(
        "the forgotten vmm is ended and the machine's memory given up",
        || holders(&bench.processes, "m") == 0 && bench.regions() == 0,
    )
    .await;
    assert!(
        !bench
            .processes
            .running
            .lock()
            .unwrap()
            .contains_key(&forgotten),
        "the vmm that held the stopped machine is ended"
    );
    assert!(
        bench
            .processes
            .running
            .lock()
            .unwrap()
            .contains_key(&another),
        "the vmm that holds another machine is left"
    );
    assert_eq!(holders(&bench.processes, "n"), 1);
    bench.end().await;
}
