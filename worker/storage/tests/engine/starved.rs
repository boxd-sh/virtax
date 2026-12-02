use super::*;

/// A pool with no free segment holds back only the push: the guest's writes
/// go on to this worker's disk without waiting out the bound's longest
/// wait, and the push goes on as soon as a segment is free.
#[test]
fn writes_to_a_pool_with_no_free_segment_wait_for_no_bound_and_are_pushed_once_one_is_freed() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pool =
        Arc::new(FilePool::create(&dir.path().join("pool"), 512 * MIB, 512).expect("a pool"));
    let record = Record::range("pool-a", 0, 0, 4 * MIB);
    let size = 16 * MIB;
    record.put("v", size, &[], Some("v-0"), None);
    let engine = Engine::new(EngineConfig {
        node: NodeName::from("worker-0"),
        local: dir.path().join("worker-0"),
        pools: HashMap::from([(PoolName::from("pool-a"), pool as Arc<dyn PoolIo>)]),
        chunk: 2 * MIB,
        segment: 4 * MIB,
        cluster: record.view("worker-0"),
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine");
    let volume = VolumeName::from("v");
    let disk = engine.warm(&volume).expect("warm");
    let mut model = Model::new(size);
    let started = Instant::now();
    let mut state = 5u64;
    for _ in 0..256 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let at = (state >> 33) % (size / (256 << 10)) * (256 << 10);
        model.write(&disk, at, &pattern(state, 256 << 10));
    }
    disk.flush().expect("a flush");
    let took = started.elapsed();
    let written = stats(&engine, "v-0");
    assert!(
        written.end - written.pushed.min(written.end) >= 4 * size,
        "the writes, four times the volume over, wait in the unpushed log: {written:?}"
    );
    assert_eq!(
        written.escapes, 0,
        "no write waited the bound's longest wait"
    );
    assert!(
        took < Duration::from_secs(5),
        "64 MiB written to a pool with no free segment took {took:?}"
    );

    record.free("pool-a", 0, 512 * MIB, 4 * MIB);
    settle(&engine);
    let pushed = stats(&engine, "v-0");
    assert!(
        pushed.pushed >= pushed.end,
        "the push went on once segments were free: {pushed:?}"
    );
    model.check(&disk);
}
