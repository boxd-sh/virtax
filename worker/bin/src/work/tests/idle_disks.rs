//! A machine's disk that is not written to between its captures, as the
//! rules before the tenth have it: each capture freezes every disk, so the
//! idle disk's chain grows by a layer that holds nothing each time.

use super::*;

/// Makes `machine`, running on its root disk with a second disk `data` that
/// nothing writes to.
async fn create_with_idle_disk(bench: &Bench, machine: &str, address: &str) {
    for name in ["root", "data"] {
        want(
            &bench.local,
            Want::Volume {
                volume: format!("{machine}.{name}").as_str().into(),
                size: 64 * MIB,
                over: Vec::new(),
            },
        )
        .await;
    }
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
            disks: ["root", "data"]
                .into_iter()
                .map(|name| Disk {
                    name: name.into(),
                    volume: format!("{machine}.{name}").as_str().into(),
                })
                .collect(),
            begin: None,
        },
    )
    .await;
    want(&bench.local, phase_of(machine, Phase::Running)).await;
}

/// Captures `machine` into `point` and waits until the point is ready.
async fn captured(bench: &Bench, machine: &str, point: &str) {
    want(
        &bench.local,
        Want::Capture {
            machine: machine.into(),
            point: point.into(),
        },
    )
    .await;
    want(
        &bench.local,
        until(Awaited::Ready {
            point: point.into(),
        }),
    )
    .await;
}

fn frozen(bench: &Bench, volume: &str) -> usize {
    bench.local.state().volumes[&VolumeName::from(volume)]
        .frozen
        .len()
}

/// Before the tenth rules, a machine captured a hundred times has a hundred
/// frozen layers more on each of its disks, the idle one too.
#[tokio::test]
async fn before_the_tenth_rules_a_machine_captured_a_hundred_times_freezes_its_idle_disk_each_time()
{
    let bench = Bench::new().await;
    create_with_idle_disk(&bench, "m-idle", "10.64.0.3").await;
    let (root, data) = (frozen(&bench, "m-idle.root"), frozen(&bench, "m-idle.data"));
    for round in 0..100 {
        captured(&bench, "m-idle", &format!("p-idle-{round}")).await;
    }
    assert_eq!(frozen(&bench, "m-idle.root"), root + 100);
    assert_eq!(
        frozen(&bench, "m-idle.data"),
        data + 100,
        "the idle disk is frozen at every capture, as before the tenth rules"
    );
    bench.end().await;
}
