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
