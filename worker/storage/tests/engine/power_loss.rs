//! A worker whose host loses its power, not only its program: what it had on
//! its own disk and had not made safe there is gone (see
//! `virtax_storage::durable`). The pool loses nothing.

use super::*;
use virtax_storage::durable::{PowerLoss, watch};

const SIZE: u64 = 32 * MIB;

/// The worker's own disk in `place`, watched for what is made safe on it
/// from now on: before the worker first starts.
fn watched(place: &Place, node: &str) -> std::path::PathBuf {
    let root = place.dir.path().join(node);
    std::fs::create_dir_all(&root).expect("the worker's disk");
    watch(&root);
    root
}

/// The power of the worker with `engine`, whose disk is `root`, goes now;
/// its program ends with it, and it comes back with what was made safe.
fn power_lost(root: &std::path::Path, engine: Arc<Engine>) -> usize {
    let loss = PowerLoss::cut(root);
    let _ = engine.stop();
    drop(engine);
    comes_back(loss)
}

/// What the power loss took: with VIRTAX_TEST_NO_POWER_LOSS, nothing (a
/// control: the program ended, the kernel kept its cache).
fn comes_back(loss: PowerLoss) -> usize {
    match std::env::var_os("VIRTAX_TEST_NO_POWER_LOSS") {
        Some(_) => 1,
        None => loss.come_back().expect("the worker's disk comes back"),
    }
}

/// How many 4 KiB blocks of `disk` read otherwise than the model says.
fn differing(model: &Model, disk: &Disk) -> usize {
    let mut read = vec![0; model.bytes.len()];
    disk.read(0, &mut read).expect("a read");
    read.chunks(4096)
        .zip(model.bytes.chunks(4096))
        .filter(|(read, model)| read != model)
        .count()
}

fn until_whole(place: &Place, layer: &str) {
    let since = Instant::now();
    while !place.record.whole(&AnyLayer::Disk(LayerName::from(layer))) {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "{layer} is told whole"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Claim 1 of the issue: a frozen layer told whole, read on the worker that
/// wrote it after its power came back, reads as the pool has it.
#[test]
fn a_layer_whole_in_the_pool_reads_as_written_on_its_writer_after_a_power_loss() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(SIZE);
    // Less than a segment of log: no checkpoint is due, as a machine that
    // wrote a file and was captured soon after.
    scribble(&mut model, &disk, 31, 12);
    disk.flush().expect("a flush");
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("a freeze");
    until_whole(&place, "v-0");
    drop(disk);
    let lost = power_lost(&root, engine);
    assert!(lost > 0, "the power loss took something");
    // A disk of the whole layer, on the other worker and on this one.
    place
        .record
        .put("elsewhere", SIZE, &["v-0"], Some("e-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    let elsewhere = other.warm(&VolumeName::from("elsewhere")).expect("warm");
    assert_eq!(
        differing(&model, &elsewhere),
        0,
        "the other worker reads the layer as written"
    );
    place
        .record
        .put("here", SIZE, &["v-0"], Some("h-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let here = engine.warm(&VolumeName::from("here")).expect("warm");
    assert_eq!(
        differing(&model, &here),
        0,
        "its writer reads the layer as written"
    );
    let _ = engine.stop();
    let _ = other.stop();
}

/// Writes to a live layer, all of them in the pool, with too little log for
/// a checkpoint, as a machine that flushed a line a second: the worker's own
/// copy of them is not made safe yet.
fn written_and_pushed(place: &Place, engine: &Engine, model: &mut Model) {
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    scribble(model, &disk, 41, 12);
    disk.flush().expect("a flush");
    settle(engine);
    let now = stats(engine, "v-0");
    assert!(
        now.pushed >= now.end,
        "all of the log is in the pool: {now:?}"
    );
    let _ = place;
}

/// Claim 2 of the issue: a live layer whose writes are in the pool is
/// carried on, after its worker's power came back, with all of them.
#[test]
fn a_live_layer_is_carried_on_with_what_the_pool_has_after_a_power_loss() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let mut model = Model::new(SIZE);
    written_and_pushed(&place, &engine, &mut model);
    assert!(
        power_lost(&root, engine) > 0,
        "the power loss took something"
    );
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    assert_eq!(differing(&model, &disk), 0, "the disk reads as written");
    drop(disk);
    let _ = engine.stop();
}

/// Claim 2, for a layer frozen and not yet told whole when the power went:
/// told whole after, it has every write the pool had, on every worker.
#[test]
fn a_layer_frozen_before_a_power_loss_is_told_whole_with_every_write_in_the_pool() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let gated = Arc::new(WritesHeld::new(place.base()));
    gated.let_go();
    let engine = place.worker_on("worker-0", Arc::clone(&gated) as Arc<dyn PoolIo>);
    let mut model = Model::new(SIZE);
    written_and_pushed(&place, &engine, &mut model);
    // The pool takes nothing more: the frozen layer's map does not reach it
    // before the power goes.
    gated.hold();
    let freezing = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || {
            let _ = engine.freeze(&VolumeName::from("v"), LayerName::from("v-1"));
        })
    };
    let since = Instant::now();
    while !place
        .record
        .told()
        .iter()
        .any(|told| matches!(told, Told::Frozen { volume, .. } if volume.as_str() == "v"))
    {
        assert!(since.elapsed() < Duration::from_secs(30), "v is frozen");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))));
    // The cluster agrees the freeze it was told.
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-0"));
    let loss = PowerLoss::cut(&root);
    gated.fail();
    let _ = engine.stop();
    drop(engine);
    freezing.join().expect("the freeze");
    assert!(comes_back(loss) > 0, "the power loss took something");
    let engine = place.worker("worker-0");
    let _ = engine.warm(&VolumeName::from("v")).expect("warm");
    until_whole(&place, "v-0");
    place
        .record
        .put("elsewhere", SIZE, &["v-0"], Some("e-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    let elsewhere = other.warm(&VolumeName::from("elsewhere")).expect("warm");
    assert_eq!(
        differing(&model, &elsewhere),
        0,
        "the layer told whole has every write the pool had"
    );
    let _ = engine.stop();
    let _ = other.stop();
}

/// Claim 3 of the issue: a volume whose worker's power came back is let go
/// for a switch at the furthest the pool has of its live layer, and another
/// worker reads it up to there.
#[test]
fn a_volume_let_go_after_a_power_loss_is_read_by_another_worker_up_to_where_it_was_let_go() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let mut model = Model::new(SIZE);
    written_and_pushed(&place, &engine, &mut model);
    assert!(
        power_lost(&root, engine) > 0,
        "the power loss took something"
    );
    let source = place.worker("worker-0");
    let _ = source.warm(&volume).expect("warm");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    let handed = destination
        .follow(&volume, Some(released.tail.end))
        .expect("read up to where it was let go");
    // As the worker asks of a switch: read exactly to the batch let go at.
    assert_eq!(
        handed.seq, released.tail.seq,
        "the other worker reads the live layer to the batch it was let go at"
    );
    assert!(
        released.tail.seq >= 12,
        "it was let go with every batch the pool has ({})",
        released.tail.seq
    );
    let _ = source.stop();
    let _ = destination.stop();
}

/// The case the issue left: a layer frozen while nothing of its log had
/// reached the pool, and the power gone after the freeze was told. Where it
/// ends was recorded safe before the freeze was told, so it is never told
/// whole short of it: whole with every write, or never whole.
#[test]
fn a_layer_frozen_with_nothing_pushed_is_never_told_whole_short_after_a_power_loss() {
    let (place, model, engine) = frozen_with_nothing_pushed(true);
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(5)
        && !place.record.whole(&AnyLayer::Disk(LayerName::from("v-0")))
    {
        thread::sleep(Duration::from_millis(20));
    }
    if place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))) {
        place
            .record
            .put("elsewhere", SIZE, &["v-0"], Some("e-0"), Some("worker-1"));
        let other = place.worker("worker-1");
        let elsewhere = other.warm(&VolumeName::from("elsewhere")).expect("warm");
        assert_eq!(
            differing(&model, &elsewhere),
            0,
            "told whole, the layer has every write"
        );
        let _ = other.stop();
    }
    let _ = engine.stop();
}

/// A layer frozen with nothing of its log in the pool, whose copy the power
/// loss took whole (none of it synced yet): neither the copy nor the pool
/// reaches where the freeze recorded it ends, and it is never told whole.
#[test]
fn a_layer_whose_recorded_end_nothing_reaches_is_never_told_whole() {
    let (place, _, engine) = frozen_with_nothing_pushed(false);
    thread::sleep(Duration::from_secs(3));
    assert!(
        !place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))),
        "the layer is not told whole"
    );
    let _ = engine.stop();
}

/// v-0 written with the pool holding every push back, frozen, and the power
/// lost; then worker-0 back with the pool whole, v warmed again. With
/// `as_modelled`, the power loss takes what was not made safe; otherwise it
/// takes the copy's log whole, though the record of where it ends stays.
fn frozen_with_nothing_pushed(as_modelled: bool) -> (Place, Model, Arc<Engine>) {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let gated = Arc::new(WritesHeld::new(place.base()));
    let engine = place.worker_on("worker-0", Arc::clone(&gated) as Arc<dyn PoolIo>);
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(SIZE);
    scribble(&mut model, &disk, 51, 12);
    disk.flush().expect("a flush");
    let now = stats(&engine, "v-0");
    assert!(
        now.pushed < now.end,
        "the pool has not all of the log: {now:?}"
    );
    drop(disk);
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("a freeze");
    assert!(!place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))));
    // The cluster agrees the freeze it was told.
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-0"));
    let loss = PowerLoss::cut(&root);
    gated.fail();
    let _ = engine.stop();
    drop(engine);
    comes_back(loss);
    if !as_modelled {
        let copy = root.join("layers").join("v-0");
        for entry in std::fs::read_dir(&copy).expect("the copy") {
            let entry = entry.expect("an entry");
            if entry.file_name().to_string_lossy().parse::<u32>().is_ok() {
                let len = entry.metadata().expect("its length").len();
                std::fs::write(entry.path(), vec![0; len as usize]).expect("taken");
            }
        }
    }
    let engine = place.worker("worker-0");
    let _ = engine.warm(&VolumeName::from("v")).expect("warm");
    (place, model, engine)
}

/// A copy that holds more of a live layer than the pool (written out at a
/// clean stop, with the push behind) is still the one the layer is carried
/// on from: the pool is read in its place only where it has more.
#[test]
fn a_copy_written_out_past_the_pool_is_kept_at_a_restart() {
    let place = Place::small();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let gated = Arc::new(WritesHeld::new(place.base()));
    let engine = place.worker_on("worker-0", Arc::clone(&gated) as Arc<dyn PoolIo>);
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(SIZE);
    scribble(&mut model, &disk, 61, 12);
    disk.flush().expect("a flush");
    let now = stats(&engine, "v-0");
    assert!(
        now.pushed < now.end,
        "the pool has not all of the log: {now:?}"
    );
    drop(disk);
    engine.write_out();
    gated.fail();
    let _ = engine.stop();
    drop(engine);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    assert_eq!(differing(&model, &disk), 0, "the disk reads as written");
    drop(disk);
    let _ = engine.stop();
}

/// A copy held aside by an open that the power loss cut short is put back as
/// the engine starts: it is no safer than any copy, and the layer is carried
/// on from the pool where the pool has more.
#[test]
fn a_copy_held_aside_when_the_power_went_is_not_read_past_what_the_pool_has() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let mut model = Model::new(SIZE);
    written_and_pushed(&place, &engine, &mut model);
    assert!(
        power_lost(&root, engine) > 0,
        "the power loss took something"
    );
    let layers = root.join("layers");
    std::fs::create_dir_all(layers.join("%held")).expect("the holding");
    std::fs::rename(layers.join("v-0"), layers.join("%held").join("v-0"))
        .expect("the copy held aside");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    assert_eq!(differing(&model, &disk), 0, "the disk reads as written");
    drop(disk);
    let _ = engine.stop();
}

/// A copy read back after a crash of the program alone (the kernel's cache
/// kept, nothing of it made safe yet) is made safe before its layer is told
/// whole: a power loss after that leaves the layer reading as written on
/// this worker too.
#[test]
fn a_copy_read_back_after_a_crash_is_made_safe_before_its_layer_is_told_whole() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let mut model = Model::new(SIZE);
    written_and_pushed(&place, &engine, &mut model);
    // The program ends; the host keeps its power.
    let _ = engine.stop();
    drop(engine);
    let engine = place.worker("worker-0");
    let _ = engine.warm(&VolumeName::from("v")).expect("warm");
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("a freeze");
    until_whole(&place, "v-0");
    power_lost(&root, engine);
    place
        .record
        .put("here", SIZE, &["v-0"], Some("h-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let here = engine.warm(&VolumeName::from("here")).expect("warm");
    assert_eq!(
        differing(&model, &here),
        0,
        "its writer reads the layer as written"
    );
    drop(here);
    let _ = engine.stop();
}

/// The median of `runs`, in milliseconds.
fn median(mut runs: Vec<Duration>) -> f64 {
    runs.sort();
    runs[runs.len() / 2].as_secs_f64() * 1000.0
}

/// A bench, run by hand, for what making a frozen layer's end safe costs:
/// a capture's hold (the freeze, up to Frozen told), a point's readiness (up
/// to Whole told), and a disk's write throughput with a freeze every 2 s. The
/// segments and chunks are the storage server's own.
#[test]
#[ignore = "a bench, run by hand"]
fn the_costs_of_a_frozen_layers_end_made_safe() {
    let place = Place::new(
        16 << 30,
        virtax_storage::engine::SEGMENT,
        virtax_storage::engine::CHUNK,
    );
    // With VIRTAX_TEST_FILE_MS, each command of the file pool takes that
    // long: a pool the push falls behind on.
    if let Some(ms) = std::env::var("VIRTAX_TEST_FILE_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
    {
        place.pool.set_delay(Duration::from_millis(ms));
    }
    let disk_size: u64 = 1 << 30;
    place
        .record
        .put("v", disk_size, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut frozen: Vec<String> = Vec::new();
    let mut next = 0u32;
    let freeze = |frozen: &mut Vec<String>, next: &mut u32| -> (Duration, String) {
        let old = format!("v-{next}");
        *next += 1;
        let live = format!("v-{next}");
        let started = Instant::now();
        engine
            .freeze(&VolumeName::from("v"), LayerName::from(live.as_str()))
            .expect("a freeze");
        let took = started.elapsed();
        frozen.push(old.clone());
        let chain: Vec<&str> = frozen.iter().map(String::as_str).collect();
        place
            .record
            .put("v", disk_size, &chain, Some(&live), Some("worker-0"));
        (took, old)
    };
    let write_mb = |disk: &Disk, mb: u64, seed: u64| {
        for at in 0..mb {
            disk.write((at * MIB) % disk_size, &pattern(seed + at, MIB as usize))
                .expect("a write");
        }
    };
    let mut table = Vec::new();
    // (a) the hold, the disk idle and all of it pushed.
    let mut held = Vec::new();
    for round in 0..5 {
        write_mb(&disk, 4, 100 + round);
        settle(&engine);
        held.push(freeze(&mut frozen, &mut next).0);
    }
    table.push(("hold, idle", median(held)));
    // (a) the hold under a writer as fast as it can, the push behind.
    let mut held = Vec::new();
    for round in 0..5 {
        let stop = Arc::new(AtomicBool::new(false));
        let writing = {
            let disk = Arc::clone(&disk);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut at = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let _ = disk.write((at * MIB) % disk_size, &pattern(at + round, MIB as usize));
                    at += 1;
                }
            })
        };
        thread::sleep(Duration::from_secs(2));
        held.push(freeze(&mut frozen, &mut next).0);
        stop.store(true, Ordering::Relaxed);
        writing.join().expect("the writer");
        settle(&engine);
    }
    table.push(("hold, a fast writer", median(held)));
    // (b) the readiness, after 0, 20 and 200 MB written just before.
    for mb in [0u64, 20, 200] {
        let mut ready = Vec::new();
        for round in 0..5 {
            settle(&engine);
            write_mb(&disk, mb, 1000 + round);
            let started = Instant::now();
            let (_, old) = freeze(&mut frozen, &mut next);
            until_whole(&place, &old);
            ready.push(started.elapsed());
        }
        table.push((
            match mb {
                0 => "ready, 0 MB",
                20 => "ready, 20 MB",
                _ => "ready, 200 MB",
            },
            median(ready),
        ));
    }
    // (c) throughput, a freeze every 2 s for 20 s.
    let written = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let writing = {
        let disk = Arc::clone(&disk);
        let stop = Arc::clone(&stop);
        let written = Arc::clone(&written);
        thread::spawn(move || {
            let mut at = 0u64;
            while !stop.load(Ordering::Relaxed) {
                if disk
                    .write((at * MIB) % disk_size, &pattern(at, MIB as usize))
                    .is_ok()
                {
                    written.fetch_add(1, Ordering::Relaxed);
                }
                at += 1;
            }
        })
    };
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_secs(2));
        freeze(&mut frozen, &mut next);
    }
    stop.store(true, Ordering::Relaxed);
    writing.join().expect("the writer");
    let mbps = written.load(Ordering::Relaxed) as f64 / started.elapsed().as_secs_f64();
    for (what, ms) in &table {
        eprintln!("BENCH {what}: {ms:.1} ms");
    }
    eprintln!("BENCH throughput, a freeze every 2 s: {mbps:.0} MB/s");
    drop(disk);
    let _ = engine.stop();
}

/// A whole layer's copy that an older build left, never recorded made safe,
/// is not read past what it fetched: after a power loss took it, the layer
/// reads on its writer as the pool has it.
#[test]
fn a_whole_copy_an_older_build_left_is_read_from_the_pool_after_a_power_loss() {
    let place = Place::small();
    let root = watched(&place, "worker-0");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(SIZE);
    scribble(&mut model, &disk, 71, 12);
    drop(disk);
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("a freeze");
    until_whole(&place, "v-0");
    let _ = engine.stop();
    drop(engine);
    // As an older build left it: no record that the copy was made safe, and
    // nothing of its log made safe either.
    let copy = root.join("layers").join("v-0");
    std::fs::remove_file(copy.join("safe")).expect("the record of the copy made safe");
    std::fs::write(copy.join("0"), vec![0; 4 * MIB as usize]).expect("the copy taken");
    place
        .record
        .put("here", SIZE, &["v-0"], Some("h-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let here = engine.warm(&VolumeName::from("here")).expect("warm");
    assert_eq!(
        differing(&model, &here),
        0,
        "its writer reads the layer as written"
    );
    drop(here);
    let _ = engine.stop();
}

/// A bench, run by hand, for what the healing of copies an older build left
/// costs: a worker with `LAYERS` frozen layers it wrote, each whole, kept on
/// its disk; its first and second read of each, after the upgrade, of copies
/// recorded made safe and of copies an older build left unrecorded.
#[test]
#[ignore = "a bench, run by hand"]
fn the_costs_of_healing_copies_an_older_build_left() {
    const LAYERS: usize = 20;
    const WRITTEN: u64 = 32 * MIB;
    for older in [false, true] {
        let place = Place::new(
            16 << 30,
            virtax_storage::engine::SEGMENT,
            virtax_storage::engine::CHUNK,
        );
        let root = place.dir.path().join("worker-0");
        let engine = place.worker("worker-0");
        for index in 0..LAYERS {
            let volume = format!("v{index}");
            let live = format!("v{index}-0");
            place
                .record
                .put(&volume, WRITTEN, &[], Some(&live), Some("worker-0"));
            let disk = engine
                .warm(&VolumeName::from(volume.as_str()))
                .expect("warm");
            for at in 0..WRITTEN / MIB {
                disk.write(at * MIB, &pattern(at + index as u64, MIB as usize))
                    .expect("a write");
            }
            drop(disk);
            let next = format!("v{index}-1");
            engine
                .freeze(
                    &VolumeName::from(volume.as_str()),
                    LayerName::from(next.as_str()),
                )
                .expect("a freeze");
            place.record.put(
                &volume,
                WRITTEN,
                &[live.as_str()],
                Some(&next),
                Some("worker-0"),
            );
            until_whole(&place, &live);
        }
        let _ = engine.stop();
        drop(engine);
        if older {
            for index in 0..LAYERS {
                let safe = root.join("layers").join(format!("v{index}-0")).join("safe");
                std::fs::remove_file(safe).expect("the record of the copy made safe");
            }
        }
        let engine = place.worker("worker-0");
        let mut first = Duration::ZERO;
        let mut second = Duration::ZERO;
        let mut from_pool = 0u64;
        for index in 0..LAYERS {
            let volume = format!("r{index}");
            place.record.put(
                &volume,
                WRITTEN,
                &[format!("v{index}-0").as_str()],
                None,
                Some("worker-0"),
            );
            let disk = engine
                .warm(&VolumeName::from(volume.as_str()))
                .expect("warm");
            let mut read = vec![0; WRITTEN as usize];
            let started = Instant::now();
            disk.read(0, &mut read).expect("a read");
            first += started.elapsed();
            let started = Instant::now();
            disk.read(0, &mut read).expect("a read");
            second += started.elapsed();
            from_pool += disk
                .chunks()
                .iter()
                .map(|chunks| chunks.pool_bytes)
                .sum::<u64>();
        }
        eprintln!(
            "BENCH heal, {LAYERS} layers of {} MB kept, {}: first reads {:.0} ms, second {:.0} ms, {} MB read from the pool",
            WRITTEN / MIB,
            match older {
                true => "an older build's copies",
                false => "copies recorded safe",
            },
            first.as_secs_f64() * 1000.0,
            second.as_secs_f64() * 1000.0,
            from_pool / MIB,
        );
        let _ = engine.stop();
    }
}
