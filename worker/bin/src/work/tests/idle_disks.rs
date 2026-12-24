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

/// Has the storage server say `machine`'s disks were written, as a guest
/// writing them would make it.
fn written(bench: &Bench, machine: &str) {
    let mut here = bench.here.lock().unwrap();
    for name in ["root", "data"] {
        here.written.insert(format!("{machine}.{name}"));
    }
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

fn chain(bench: &Bench, volume: &str) -> Vec<LayerName> {
    bench.local.state().volumes[&VolumeName::from(volume)]
        .frozen
        .clone()
}

/// From the tenth rules a disk not written since it was last frozen is not
/// frozen again: a machine captured a hundred times whose root disk is
/// written before each capture and whose second disk never is freezes the
/// root at every capture, and the second disk never, whether or not it has
/// a frozen layer; the newest point's disks name the disks' chains as they
/// are.
#[tokio::test]
async fn from_the_tenth_rules_a_machine_captured_a_hundred_times_freezes_an_unwritten_disk_at_most_once()
 {
    let bench = Bench::new().await;
    bench.local.at_the_tenth_rules();
    create_with_idle_disk(&bench, "m-ten", "10.64.0.4").await;
    let (root, data) = (frozen(&bench, "m-ten.root"), frozen(&bench, "m-ten.data"));
    for round in 0..100 {
        bench
            .here
            .lock()
            .unwrap()
            .written
            .insert(String::from("m-ten.root"));
        captured(&bench, "m-ten", &format!("p-ten-{round}")).await;
    }
    assert_eq!(
        frozen(&bench, "m-ten.root"),
        root + 100,
        "the disk written before each capture is frozen at each"
    );
    assert_eq!(
        frozen(&bench, "m-ten.data"),
        data,
        "the idle disk is never frozen, frozen layers or none"
    );
    let newest = bench.local.state().points[&PointId::from("p-ten-99")].clone();
    let taken = newest.taken.expect("the newest point is taken");
    assert_eq!(taken.disks.len(), 2, "the newest point has both disks");
    for disk in &taken.disks {
        let source = format!("m-ten.{}", disk.name);
        assert_eq!(
            chain(&bench, disk.volume.0.as_str()),
            chain(&bench, &source),
            "the newest point's disk {} names its disk's chain as it is",
            disk.name
        );
    }
    bench.end().await;
}

/// Hibernates `machine` and wakes it again, waiting for each.
async fn hibernated_and_woken(bench: &Bench, machine: &str) {
    for wanted in [Phase::Hibernated, Phase::Running] {
        want(
            &bench.local,
            Want::Want {
                machine: machine.into(),
                phase: wanted,
            },
        )
        .await;
        want(&bench.local, phase_of(machine, wanted)).await;
    }
}

/// From the tenth rules a hibernation and its wake freeze no disk that was
/// not written since it was last frozen; before them each hibernation
/// freezes every disk.
#[tokio::test]
async fn a_hibernation_freezes_an_unwritten_disk_before_the_tenth_rules_and_not_from_them() {
    for tenth in [false, true] {
        let bench = Bench::new().await;
        if tenth {
            bench.local.at_the_tenth_rules();
        }
        let machine = if tenth { "m-sleep-10" } else { "m-sleep-9" };
        create_with_idle_disk(&bench, machine, "10.64.0.5").await;
        written(&bench, machine);
        captured(&bench, machine, &format!("{machine}-first")).await;
        let before: Vec<usize> = ["root", "data"]
            .map(|name| frozen(&bench, &format!("{machine}.{name}")))
            .to_vec();
        hibernated_and_woken(&bench, machine).await;
        let after: Vec<usize> = ["root", "data"]
            .map(|name| frozen(&bench, &format!("{machine}.{name}")))
            .to_vec();
        match tenth {
            true => assert_eq!(
                after, before,
                "nothing is frozen again from the tenth rules"
            ),
            false => assert_eq!(
                after,
                before.iter().map(|n| n + 1).collect::<Vec<_>>(),
                "every disk is frozen at a hibernation before the tenth rules"
            ),
        }
        bench.end().await;
    }
}

/// From the tenth rules, a frozen layer the record takes out of the chain
/// of a disk open here (one that holds nothing) is taken out of that chain
/// by this worker's storage server too; before them nothing is ordered.
#[tokio::test]
async fn a_layer_the_record_takes_out_of_a_chain_here_is_unchained_from_the_tenth_rules() {
    for tenth in [false, true] {
        let bench = Bench::new().await;
        if tenth {
            bench.local.at_the_tenth_rules();
        }
        let machine = if tenth { "m-out-10" } else { "m-out-9" };
        create_with_idle_disk(&bench, machine, "10.64.0.6").await;
        written(&bench, machine);
        captured(&bench, machine, &format!("{machine}-first")).await;
        let volume = VolumeName::from(format!("{machine}.data").as_str());
        let empty = chain(&bench, &volume.0)
            .first()
            .cloned()
            .expect("the disk has a frozen layer");
        tokio::time::sleep(Duration::from_millis(300)).await;
        bench
            .local
            .change(|state| {
                if let Some(found) = state.volumes.get_mut(&volume) {
                    found.frozen.retain(|layer| *layer != empty);
                }
            })
            .unwrap();
        let ordered =
            || -> Vec<(String, Vec<String>)> { bench.here.lock().unwrap().unchained.clone() };
        let since = std::time::Instant::now();
        while ordered().is_empty() && since.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        match tenth {
            true => assert_eq!(
                ordered(),
                [(volume.0.clone(), vec![empty.0.clone()])],
                "the layer the record took out is taken out here"
            ),
            false => assert!(
                ordered().is_empty(),
                "nothing is unchained before the tenth rules"
            ),
        }
        bench.end().await;
    }
}

/// From the tenth rules a worker that starts again does not keep open a
/// layer the record took out of a chain before it started: the storage
/// server still keeps it, no chain of the record names it, and the worker
/// has it taken out of the chain of each volume it first sees here.
/// Before them nothing is ordered.
#[tokio::test]
async fn a_layer_the_record_took_out_before_this_worker_started_is_unchained_at_its_first_sight() {
    for tenth in [false, true] {
        let bench = Bench::new().await;
        if tenth {
            bench.local.at_the_tenth_rules();
        }
        let orphan = "dsk-taken-out-before";
        bench.here.lock().unwrap().local.push(wire::AnyLayer {
            kind: Some(wire::any_layer::Kind::Disk(orphan.to_owned())),
        });
        let machine = if tenth { "m-start-10" } else { "m-start-9" };
        create_with_idle_disk(&bench, machine, "10.64.0.7").await;
        let ordered =
            || -> Vec<(String, Vec<String>)> { bench.here.lock().unwrap().unchained.clone() };
        let since = std::time::Instant::now();
        while ordered().len() < 2 && since.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut said = ordered();
        said.sort();
        match tenth {
            true => assert_eq!(
                said,
                ["data", "root"]
                    .map(|name| (format!("{machine}.{name}"), vec![orphan.to_owned()]))
                    .to_vec(),
                "each volume first seen here has the orphan taken out of its chain"
            ),
            false => assert!(
                said.is_empty(),
                "nothing is unchained before the tenth rules"
            ),
        }
        bench.end().await;
    }
}

/// A worker at the tenth rules whose storage server is of a build before
/// them, which reads no freeze's if_written, freezes the idle disk at each
/// capture as before them: the server answers frozen, the point names the
/// layer frozen as its disk's top, and nothing is refused. Once the server is
/// of this build, the idle disk is frozen no more.
#[tokio::test]
async fn at_the_tenth_rules_a_storage_server_of_an_older_build_freezes_as_before_and_nothing_is_refused()
 {
    let bench = Bench::new().await;
    bench.local.at_the_tenth_rules();
    create_with_idle_disk(&bench, "m-old", "10.64.0.6").await;
    bench.here.lock().unwrap().freezes_whatever = true;
    let data = frozen(&bench, "m-old.data");
    for round in 0..3 {
        captured(&bench, "m-old", &format!("p-old-{round}")).await;
    }
    assert_eq!(
        frozen(&bench, "m-old.data"),
        data + 3,
        "an older server freezes the idle disk at each capture"
    );
    let newest = bench.local.state().points[&PointId::from("p-old-2")].clone();
    let taken = newest.taken.expect("the newest point is taken");
    assert_eq!(taken.disks.len(), 2, "the newest point has both disks");
    for disk in &taken.disks {
        let source = format!("m-old.{}", disk.name);
        let named = chain(&bench, disk.volume.0.as_str());
        assert_eq!(
            named,
            chain(&bench, &source),
            "the newest point's disk {} names its disk's chain, the layer just frozen at its top",
            disk.name
        );
        if disk.name.0 == "data" {
            assert_eq!(
                named.len(),
                data + 3,
                "the point's data disk ends at the layer the older server froze last"
            );
        }
    }
    bench.here.lock().unwrap().freezes_whatever = false;
    for round in 3..6 {
        captured(&bench, "m-old", &format!("p-old-{round}")).await;
    }
    assert_eq!(
        frozen(&bench, "m-old.data"),
        data + 3,
        "a server of this build leaves the idle disk as it is"
    );
    bench.end().await;
}

/// From the tenth rules a capture held while this worker's view is behind
/// its storage server (the record applied a freeze the view has not yet) is
/// not asked whether the disk was written: answered from the view, a disk
/// left as it is would be named under a top that lacks that freeze's layer,
/// and the point would hold the disk as it was before the capture before.
/// It is frozen as before, and the point's disk has every layer.
#[tokio::test]
async fn from_the_tenth_rules_a_capture_held_with_the_view_behind_keeps_the_freeze_before_it() {
    let bench = Bench::new().await;
    bench.local.at_the_tenth_rules();
    create_with_idle_disk(&bench, "m-lag", "10.64.0.8").await;
    let root = VolumeName::from("m-lag.root");
    for point in ["p-lag-0", "p-lag-1"] {
        bench.here.lock().unwrap().written.insert(root.0.clone());
        captured(&bench, "m-lag", point).await;
    }
    let after_p1 = chain(&bench, &root.0);
    let freeze_of_p1 = after_p1
        .last()
        .cloned()
        .expect("the capture before froze the written disk");
    // The view as it was before p-lag-1's freeze: that freeze is in the
    // record, and not yet in this worker's view.
    let (before_p1, live_before) = (
        after_p1[..after_p1.len() - 1].to_vec(),
        Some(freeze_of_p1.clone()),
    );
    assert!(
        !before_p1.is_empty(),
        "the view behind still has a frozen layer"
    );
    bench
        .local
        .view_behind(root.clone(), before_p1, live_before);
    captured(&bench, "m-lag", "p-lag-2").await;
    bench.local.caught_up();
    let point = bench.local.state().points[&PointId::from("p-lag-2")].clone();
    let taken = point.taken.expect("the point is taken");
    let disk = taken
        .disks
        .iter()
        .find(|disk| disk.name.0 == "root")
        .expect("the point has the root disk");
    assert!(
        chain(&bench, &disk.volume.0).contains(&freeze_of_p1),
        "the point's disk has the layer the capture before froze, {freeze_of_p1}: {:?}",
        chain(&bench, &disk.volume.0)
    );
    bench.end().await;
}
