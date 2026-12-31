//! Issue 2929: a first copy brings of each layer under a point only what no
//! layer above it holds; a start that needs a layer without the layers that
//! hold the rest fills it first.

use super::*;

/// A worker on its own, whose storage server stand-in says it brings a
/// layer in part when `brings_runs`, and whose record has `layers` whole in
/// the pool and none of them here.
async fn worker_with(
    layers: &[&str],
    brings_runs: bool,
) -> (
    Hand<Local, FakeProcesses>,
    FakeMemory,
    Arc<Mutex<Here>>,
    CancellationToken,
    tempfile::TempDir,
) {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap(),
    );
    local
        .change(|state| {
            for layer in layers {
                state.memory.insert(
                    MemoryLayerName::from(*layer),
                    crate::state::MemoryLayer {
                        size: 64 * MIB,
                        segments: Vec::new(),
                        whole: true,
                        here: BTreeSet::new(),
                    },
                );
            }
        })
        .unwrap();
    let stop = CancellationToken::new();
    let link_at = directory.path().join("link.sock");
    let here: Arc<Mutex<Here>> = Arc::default();
    here.lock().unwrap().brings_runs = brings_runs;
    let storage = FakeStorage {
        cluster: local.clone(),
        kept: Arc::default(),
        here: here.clone(),
        lives: Arc::default(),
    };
    let (at, serving_stop) = (link_at.clone(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
            &at,
            serving_stop,
        )
        .await
    });
    let memory = FakeMemory::default();
    memory.0.lock().unwrap().told_by = Some(here.clone());
    let worker = Worker::new(Parts {
        cluster: local.clone(),
        link: Link::open(link_at, local.clone()),
        memory: Arc::new(memory.clone()),
        processes: Arc::new(FakeProcesses::default()),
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
    let hand = Hand {
        shared: Arc::clone(&worker.shared),
        running: None,
        using: Vec::new(),
        stopping: CancellationToken::new(),
        at: 0,
        triggered: None,
        still: None,
        attempt: String::new(),
        again: 0,
        slowed: None,
        stalls: 0,
        fresh: 0,
        why_ended: None,
        faulted: false,
        ended: None,
        forget_again: None,
    };
    // The storage server's sizes are heard before anything is ordered.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !hand.shared.parts.link.heard.read(|heard| heard.sized) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the storage server tells its sizes");
    (hand, memory, here, stop, directory)
}

fn names(layers: &[&str]) -> Vec<MemoryLayerName> {
    layers
        .iter()
        .map(|layer| MemoryLayerName::from(*layer))
        .collect()
}

/// The chain of a point two layers deep, bottom to top.
const CHAIN: [&str; 3] = ["base.01", "app.02", "copy.03"];

fn brought_of(here: &Arc<Mutex<Here>>) -> Vec<(String, Vec<String>)> {
    here.lock().unwrap().brought_of.clone()
}

fn brought_whole(here: &Arc<Mutex<Here>>) -> Vec<String> {
    here.lock().unwrap().brings.clone()
}

fn strings(layers: &[&str]) -> Vec<String> {
    layers.iter().map(|layer| (*layer).to_owned()).collect()
}

/// A first copy of a point: its newest layer comes whole, and each layer
/// under it covered by the layers above it, which hold the rest; a region
/// is then made over the chain as it is.
#[tokio::test]
async fn a_first_copy_brings_the_newest_layer_whole_and_each_under_it_covered_by_those_above() {
    let (mut hand, memory, here, stop, _directory) = worker_with(&CHAIN, true).await;
    let chain = names(&CHAIN);
    let above = above_in(std::slice::from_ref(&chain), &chain);
    hand.bring(None, &chain, &above)
        .await
        .expect("the chain is brought");
    assert_eq!(
        brought_whole(&here),
        strings(&["copy.03"]),
        "the newest layer whole"
    );
    assert_eq!(
        brought_of(&here),
        vec![
            ("base.01".to_owned(), strings(&["app.02", "copy.03"])),
            ("app.02".to_owned(), strings(&["copy.03"])),
        ],
        "each layer under it covered by the layers above it"
    );
    memory
        .create(64 * MIB, &chain, &MemoryLayerName::from("first.04"))
        .expect("a region is made over the chain as it is");
    stop.cancel();
}

/// A storage server of a build before does not say it brings a layer in
/// part: every layer is ordered whole, as before, and comes whole.
#[tokio::test]
async fn a_storage_server_of_a_build_before_is_ordered_every_layer_whole() {
    let (mut hand, memory, here, stop, _directory) = worker_with(&CHAIN, false).await;
    let chain = names(&CHAIN);
    let above = above_in(std::slice::from_ref(&chain), &chain);
    hand.bring(None, &chain, &above)
        .await
        .expect("the chain is brought");
    let mut whole = brought_whole(&here);
    whole.sort();
    let mut all = strings(&CHAIN);
    all.sort();
    assert_eq!(whole, all, "every layer whole");
    assert!(brought_of(&here).is_empty(), "none in part");
    memory
        .create(64 * MIB, &chain, &MemoryLayerName::from("first.04"))
        .expect("a region is made over the chain");
    stop.cancel();
}

/// After a first copy of the deeper point, a start from a lower point of the
/// same line needs its layers without the newer one: each layer held in part
/// whose layers that hold the rest are not all above it there is filled,
/// brought whole, before the region is made.
#[tokio::test]
async fn a_start_from_a_lower_point_fills_the_layers_held_in_part_it_needs_whole() {
    let (mut hand, memory, here, stop, _directory) = worker_with(&CHAIN, true).await;
    let chain = names(&CHAIN);
    hand.bring(
        None,
        &chain,
        &above_in(std::slice::from_ref(&chain), &chain),
    )
    .await
    .expect("the deeper point's chain is brought");
    let lower = names(&CHAIN[..2]);
    assert!(
        memory
            .create(64 * MIB, &lower, &MemoryLayerName::from("lower.04"))
            .is_err(),
        "the lower point's chain lacks what the newer layer holds"
    );
    hand.bring(
        None,
        &lower,
        &above_in(std::slice::from_ref(&lower), &lower),
    )
    .await
    .expect("the lower point's chain is brought");
    let whole = brought_whole(&here);
    assert!(
        whole.contains(&"base.01".to_owned()) && whole.contains(&"app.02".to_owned()),
        "both layers held in part are filled whole: {whole:?}"
    );
    assert!(
        here.lock().unwrap().in_part.is_empty(),
        "nothing is held in part"
    );
    memory
        .create(64 * MIB, &lower, &MemoryLayerName::from("lower.04"))
        .expect("a region is made over the lower point's chain");
    stop.cancel();
}

/// A machine of the record started from a point whose layers the pool has
/// and this worker lacks, by the worker's own start, as a first copy is.
fn copy_of_a_point(state: &mut State, layers: &[&str]) {
    for layer in layers {
        state.memory.insert(
            MemoryLayerName::from(*layer),
            crate::state::MemoryLayer {
                size: 64 * MIB,
                segments: Vec::new(),
                whole: true,
                here: BTreeSet::new(),
            },
        );
    }
    let shape = Shape {
        cpus: 1,
        memory: 64 * MIB,
        boot: "root".into(),
        nets: Vec::new(),
    };
    let boot = Boot::Firmware {
        firmware: "/firmware.fd".into(),
    };
    state.points.insert(
        PointId::from("p-deep"),
        Point {
            of: MachineId::from("m"),
            kept: Kept::ForTheMachineAlone,
            shape: shape.clone(),
            boot: boot.clone(),
            taken: Some(crate::state::Taken {
                of: None,
                on: "worker-0".into(),
                state: Saved(Vec::new()),
                memory: vec![Region {
                    at: 0,
                    size: 64 * MIB,
                    layers: layers
                        .iter()
                        .map(|layer| MemoryLayerName::from(*layer))
                        .collect(),
                }],
                disks: Vec::new(),
                tops: std::collections::BTreeMap::new(),
            }),
            kept_in_pool: true,
            blocks: Vec::new(),
            segments: Vec::new(),
            disks: Vec::new(),
            ready: true,
            failed: false,
        },
    );
    state.machines.insert(
        MachineId::from("c"),
        Machine {
            interrupt_controller: crate::state::InterruptController::GicV3,
            most: None,
            shape,
            boot,
            disks: Vec::new(),
            on: Some("worker-0".into()),
            phase: Phase::Stopped,
            wanted: Phase::Running,
            from: Some(PointId::from("p-deep")),
            regions: Vec::new(),
            begin: None,
            moving: None,
            gently: None,
            held_still_at_most: None,
            ended: None,
            arriving: None,
        },
    );
}

/// The first path: the worker starts a machine from a point two layers deep
/// whose layers it lacks. Its newest layer comes whole, each under it covered
/// by those above, and the machine runs on a region over the point's chain.
#[tokio::test]
async fn a_machine_started_here_from_a_deep_point_it_lacks_brings_each_layer_covered_by_those_above()
 {
    let bench = Bench::prepared(Silences::default(), |_, _, here| {
        here.lock().unwrap().brings_runs = true;
    })
    .await;
    bench
        .local
        .change(|state| copy_of_a_point(state, &["m.01", "m.02", "m.03"]))
        .unwrap();
    want(&bench.local, phase_of("c", Phase::Running)).await;
    assert_eq!(
        brought_whole(&bench.here),
        strings(&["m.03"]),
        "the newest layer whole"
    );
    assert_eq!(
        brought_of(&bench.here),
        vec![
            ("m.01".to_owned(), strings(&["m.02", "m.03"])),
            ("m.02".to_owned(), strings(&["m.03"])),
        ],
        "each layer under it covered by the layers above it"
    );
    let chains: Vec<Vec<MemoryLayerName>> = bench
        .memory
        .0
        .lock()
        .unwrap()
        .regions
        .values()
        .map(|(under, _)| under.clone())
        .collect();
    assert_eq!(
        chains,
        vec![names(&["m.01", "m.02", "m.03"])],
        "the machine runs on a region over the point's chain"
    );
    bench.end().await;
}

/// Nothing is saved from a copy not whole: a layer the host module holds in
/// part is never ordered saved, even where the record says the pool lacks
/// it.
#[tokio::test]
async fn a_layer_held_here_in_part_is_never_ordered_saved() {
    let (mut hand, _memory, here, stop, _directory) = worker_with(&CHAIN, true).await;
    let chain = names(&CHAIN);
    hand.bring(
        None,
        &chain,
        &above_in(std::slice::from_ref(&chain), &chain),
    )
    .await
    .expect("the chain is brought");
    let base = MemoryLayerName::from("base.01");
    hand.shared
        .parts
        .cluster
        .change(|state| {
            if let Some(found) = state.memory.get_mut(&base) {
                found.whole = false;
            }
        })
        .unwrap();
    let saves = here.lock().unwrap().saves;
    hand.shared.order_save(&base);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(here.lock().unwrap().saves, saves, "no save is ordered");
    assert!(
        !lock(&hand.shared.saving).contains(&base),
        "nor is it among those being saved"
    );
    stop.cancel();
}
