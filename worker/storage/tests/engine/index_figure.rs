use super::*;

/// The runs of a layer as worker/vmm's local test of issue 2929 writes them
/// (`first+pages` a run, a line a layer, oldest first), in bytes.
fn layers_of(text: &str) -> Vec<Vec<Pages>> {
    text.lines()
        .map(|line| {
            line.split_whitespace()
                .map(|run| {
                    let (from, count) = run.split_once('+').expect("first+pages");
                    Pages {
                        from: Bytes(from.parse::<u64>().unwrap() * 4096),
                        size: Bytes(count.parse::<u64>().unwrap() * 4096),
                    }
                })
                .collect()
        })
        .collect()
}

/// The bytes `runs` hold.
fn bytes(runs: &[Pages]) -> u64 {
    runs.iter().map(|run| run.size.0).sum()
}

/// The bytes of the union of `chain`'s runs.
fn union(chain: &[Vec<Pages>]) -> u64 {
    let mut spans: Vec<(u64, u64)> = chain
        .iter()
        .flatten()
        .map(|run| (run.from.0, run.from.0 + run.size.0))
        .collect();
    spans.sort_unstable();
    let mut total = 0;
    let mut end = 0;
    for (from, to) in spans {
        if to > end {
            total += to - from.max(end);
            end = to;
        }
    }
    total
}

/// Issue 2929's figure from the pool's side: the layers of a point taken
/// again and again (VIRTAX_TRY_LAYERS, as worker/vmm's local test writes
/// them) saved into a pool, their runs read back from the indexes alone
/// (memory_layer_runs), and for each depth what a first copy brings today
/// against what it brings of each page once.
#[test]
#[ignore = "reads the layers that VIRTAX_TRY_LAYERS names: a local measure, not a test"]
fn a_point_s_chain_read_from_its_indexes_is_held_how_much_twice() {
    let path = std::env::var("VIRTAX_TRY_LAYERS").expect("VIRTAX_TRY_LAYERS");
    let saved_runs = layers_of(&std::fs::read_to_string(path).unwrap());
    let size = saved_runs
        .iter()
        .flatten()
        .map(|run| run.from.0 + run.size.0)
        .max()
        .unwrap();
    let place = Place::new(4096 * MIB, 4 * MIB, 2 * MIB);
    let saver = place.worker_with("worker-0", place.base(), 4);
    let memory = pattern(29, usize::try_from(size).unwrap());
    let mut read: Vec<Vec<Pages>> = Vec::new();
    for (at, runs) in saved_runs.iter().enumerate() {
        let layer = MemoryLayerName::try_from(format!("point-{at}").as_str()).expect("a name");
        let source = Source {
            pages: runs.clone(),
            memory: memory.clone(),
            fail_after: None,
            reads: AtomicU64::new(0),
        };
        saver.save_memory(&layer, &source).expect("saved");
        let segments = place
            .record
            .view("tool")
            .layer(&layer)
            .expect("its segments");
        let runs_read = virtax_storage::engine::memory_layer_runs(
            NodeName::from("tool"),
            place.segment,
            HashMap::from([(PoolName::from("pool-a"), place.base())]),
            &layer,
            &segments,
        )
        .expect("its runs");
        assert_eq!(
            bytes(&runs_read),
            bytes(runs),
            "the index holds what was saved"
        );
        read.push(runs_read);
    }
    for depth in 2..=read.len() {
        let held: u64 = read[..depth].iter().map(|runs| bytes(runs)).sum();
        let newest = union(&read[..depth]);
        println!(
            "\nvirtax-try: from the indexes, {depth} layers: a first copy brings {} MiB today, {} MiB of each page once: {:.0}% fewer",
            held / MIB,
            newest / MIB,
            100.0 * (1.0 - newest as f64 / held as f64)
        );
    }
}
