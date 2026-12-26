//! A machine whose environment names a secret or a store that is gone: from
//! rules 11 its start does not go ahead, and its waiting says which; it
//! starts once there is one again. Before rules 11, and for a machine that
//! already runs, nothing changes: only its next start waits.

use super::*;

const WHY: &str =
    "it is not started: its environment names the secret token of the store sto_a, which is gone";

/// Makes oci machine `machine`, wanted running, its environment naming
/// what is gone in the worker's view.
async fn wanted_with_gone(bench: &Bench, machine: &str, address: &str) {
    bench
        .local
        .change(|state| {
            state
                .unfilled
                .insert(MachineId::from(machine), WHY.to_owned());
        })
        .unwrap();
    let volume = format!("{machine}.root");
    want(
        &bench.local,
        Want::Volume {
            volume: volume.as_str().into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &bench.local,
        Want::Create {
            machine: machine.into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: eth0(address),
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
            begin: Some(begin_of(machine, &[])),
        },
    )
    .await;
}

fn phase(bench: &Bench, machine: &str) -> Phase {
    bench.local.state().machines[&MachineId::from(machine)].phase
}

async fn runs_within(bench: &Bench, machine: &str, within: Duration) -> bool {
    tokio::time::timeout(within, async {
        while phase(bench, machine) != Phase::Running {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn from_the_eleventh_rules_a_machine_whose_environment_names_what_is_gone_is_not_started_and_says_which()
 {
    let bench = Bench::new().await;
    bench.local.at_the_eleventh_rules();
    let id = MachineId::from("m-gone");
    wanted_with_gone(&bench, "m-gone", "10.64.9.2").await;
    assert!(
        !runs_within(&bench, "m-gone", Duration::from_secs(2)).await,
        "it is not started"
    );
    assert_eq!(phase(&bench, "m-gone"), Phase::Stopped);
    assert_eq!(
        waiting::reason(&id, waiting::Source::Gone).as_deref(),
        Some(WHY)
    );
    bench
        .local
        .change(|state| {
            state.unfilled.remove(&id);
        })
        .unwrap();
    assert!(
        runs_within(&bench, "m-gone", Duration::from_secs(10)).await,
        "it starts once what it names is there again"
    );
    assert_eq!(waiting::reason(&id, waiting::Source::Gone), None);
}

#[tokio::test]
async fn before_the_eleventh_rules_such_a_machine_starts_without_it_as_before() {
    let bench = Bench::new().await;
    bench.local.at_the_tenth_rules();
    wanted_with_gone(&bench, "m-gone-ten", "10.64.9.3").await;
    assert!(runs_within(&bench, "m-gone-ten", Duration::from_secs(10)).await);
    assert_eq!(
        waiting::reason(&MachineId::from("m-gone-ten"), waiting::Source::Gone),
        None
    );
}

#[tokio::test]
async fn a_machine_that_runs_is_never_stopped_for_what_its_environment_names_being_gone() {
    let bench = Bench::new().await;
    bench.local.at_the_eleventh_rules();
    let id = MachineId::from("m-gone-runs");
    wanted_with_gone(&bench, "m-gone-runs", "10.64.9.4").await;
    bench
        .local
        .change(|state| {
            state.unfilled.remove(&id);
        })
        .unwrap();
    assert!(runs_within(&bench, "m-gone-runs", Duration::from_secs(10)).await);
    bench
        .local
        .change(|state| {
            state.unfilled.insert(id.clone(), WHY.to_owned());
        })
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(phase(&bench, "m-gone-runs"), Phase::Running);
    assert_eq!(waiting::reason(&id, waiting::Source::Gone), None);
}
