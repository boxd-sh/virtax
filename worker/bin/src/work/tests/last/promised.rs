use super::*;
use crate::work::runs::{self, Answer};

fn built() -> vmm::AsBuilt {
    vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        reporting: true,
        ..Default::default()
    }
}

/// A worker a machine is on its way to, holding only its first round and a
/// vmm built ahead for it, says it does not run it, and keeps to that: it
/// takes no more pages, no last and no call to run it (refused as such, never
/// as lost, so nothing is sent again), and once the cluster brings the machine
/// back it never starts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_that_said_it_does_not_run_a_coming_machine_takes_nothing_more_and_never_runs_it()
{
    crate::probe_log();
    let coming = coming_built(Some(built())).await;
    let mut client = coming.client.clone();
    client
        .pages(tokio_stream::iter(vec![page(0, 0x11)]))
        .await
        .expect("round 0 is held");
    let id = MachineId::from("m");
    assert_eq!(
        runs::answer(&coming.shared.runs, &id, None, false),
        Answer::DoesNot
    );
    client
        .pages(tokio_stream::iter(vec![page(1, 0x22)]))
        .await
        .expect_err("no more pages are taken");
    client
        .last(tokio_stream::iter(last(&[1, 2], 4096, 0x33)))
        .await
        .expect_err("no last is taken");
    let run = client
        .run(crate::proto::RunRequest {
            machine: "m".into(),
            at: coming.local.position(),
            sends_again: true,
        })
        .await
        .expect_err("it is not run");
    assert_eq!(
        run.code(),
        tonic::Code::FailedPrecondition,
        "{}",
        run.message()
    );
    coming
        .local
        .change(|state| {
            if let Some(m) = state.machines.get_mut(&id) {
                m.on = Some("worker-0".into());
                m.moving = None;
            }
        })
        .unwrap();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            coming.processes.ran(),
            0,
            "the machine brought back is never run here"
        );
    }
    coming.end().await;
}

/// A worker held up, which cannot follow the cluster, takes no move's last:
/// the move is called off where the machine runs, and is not left held still
/// for a switch whose machine this worker could not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_worker_takes_no_moves_last() {
    crate::probe_log();
    let coming = coming_built(Some(built())).await;
    let mut client = coming.client.clone();
    client
        .pages(tokio_stream::iter(vec![page(0, 0x11)]))
        .await
        .expect("round 0 is held");
    coming
        .local
        .hold(Some("its build cannot apply what the cluster agreed"));
    let refused = client
        .last(tokio_stream::iter(last(&[1, 2], 4096, 0x33)))
        .await
        .expect_err("a held worker takes no last");
    assert!(
        refused.message().contains("cannot follow the cluster"),
        "{}",
        refused.message()
    );
    coming.local.hold(None);
    coming.end().await;
}
