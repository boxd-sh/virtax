//! From rules 17, on a worker that only reads a run of frozen layers merged
//! on another: a copy open there whose chain names the run, or a follow of
//! the volume. The merged layer takes the run's place there when the record
//! has it so: every byte reads the same before, during and after; a read
//! under way ends on the layers it began on, and they are let go of only
//! after it; the swap is told replaced once, and again by a storage server
//! started again that had swapped and not said it; and a worker that never
//! had the run open says so at once.

use super::*;

fn source() -> VolumeName {
    VolumeName::from("v")
}

fn copy() -> VolumeName {
    VolumeName::from("copy")
}

fn name(name: &str) -> LayerName {
    LayerName::from(name)
}

fn run() -> Vec<LayerName> {
    vec![name("v-1"), name("v-2")]
}

const SIZE: u64 = 8 * MIB;

fn replaced(place: &Place, volume: &VolumeName, into: &str) -> usize {
    place
        .record
        .told()
        .iter()
        .filter(|told| {
            matches!(told, Told::Replaced { volume: of, into: merged }
                if of == volume && *merged == name(into))
        })
        .count()
}

fn until_replaced(place: &Place, volume: &VolumeName, into: &str, count: usize) {
    let since = Instant::now();
    while replaced(place, volume, into) < count {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "{volume} told replaced by {into} {count} times"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// The volume `v` on worker-0, opened as `v-0` and frozen three times with
/// writes and zeroes before each: `v-1` and `v-2`, the run, are whole, and
/// merged there into `m-1`, whole in the pool. Answers that engine and what
/// the run's top holds, which a copy made from it reads.
fn merged_on_the_writer(place: &Place) -> (Arc<Engine>, Model) {
    let mut model = Model::new(SIZE);
    open_on(place, "worker-0");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&source()).expect("warm");
    scribble(&mut model, &disk, 61, 120);
    for (live, seed, zeroed) in [("v-1", 62, MIB), ("v-2", 63, 3 * MIB)] {
        engine.freeze(&source(), name(live)).expect("a freeze");
        scribble(&mut model, &disk, seed, 120);
        model.zero(&disk, zeroed, 512 * 1024);
    }
    engine.freeze(&source(), name("v-3")).expect("a freeze");
    let run_top = model.clone();
    disk.flush().expect("a flush");
    settle(&engine);
    engine
        .merge(&source(), &run(), &name("m-1"))
        .expect("the merge");
    (engine, run_top)
}

/// The copy made from the run's top, as the record names it before the
/// merge: its chain the source's frozen layers, its live layer its own.
fn put_copy(place: &Place) {
    place
        .record
        .put("copy", SIZE, &["v-0", "v-1", "v-2"], Some("copy-0"), None);
}

/// A copy on another worker, written there too, reads every byte the same
/// while a reader goes over it again and again before, during and after its
/// chain takes the merged layer; the run's layers are then given up there.
#[test]
fn a_reader_on_another_worker_reads_every_byte_the_same_before_during_and_after_the_swap() {
    let place = Place::small();
    let (writer, run_top) = merged_on_the_writer(&place);
    put_copy(&place);
    let reader = place.worker("worker-1");
    let disk = reader.warm(&copy()).expect("the copy warms");
    let mut model = run_top;
    scribble(&mut model, &disk, 81, 60);
    disk.flush().expect("a flush");
    model.check(&disk);
    let model = Arc::new(model);
    let stop = Arc::new(AtomicBool::new(false));
    let reading = {
        let (disk, model, stop) = (Arc::clone(&disk), Arc::clone(&model), Arc::clone(&stop));
        thread::spawn(move || {
            let mut rounds = 0;
            while !stop.load(Ordering::SeqCst) || rounds < 3 {
                model.check(&disk);
                rounds += 1;
            }
            rounds
        })
    };
    reader
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap");
    until_replaced(&place, &copy(), "m-1", 1);
    assert_eq!(
        reader.chain_names(&copy()),
        Some((Some(name("copy-0")), vec![name("v-0"), name("m-1")])),
        "the merged layer takes the run's place in the copy's chain"
    );
    stop.store(true, Ordering::SeqCst);
    assert!(reading.join().expect("the reader") >= 3);
    model.check(&disk);
    let known = reader.known_layers();
    assert!(
        !known.contains(&name("v-1")) && !known.contains(&name("v-2")),
        "the run's layers are given up on the reader: {known:?}"
    );
    let _ = reader.stop();
    let _ = writer.stop();
}

/// A copy on a worker whose pool reads are held, `m-1` open there already
/// as the swap would open it, and a read of the whole copy held under way
/// in the run: answers the engine, the gate, the disk and the read's end.
fn a_read_held_in_the_run(
    place: &Place,
    run_top: &Model,
) -> (Arc<Engine>, Arc<Gated>, std::sync::mpsc::Receiver<Vec<u8>>) {
    put_copy(place);
    place
        .record
        .put("merged", SIZE, &["v-0", "m-1"], None, None);
    let gate = Arc::new(Gated::new(place.base()));
    let reader = place.worker_on("worker-1", Arc::clone(&gate) as Arc<dyn PoolIo>);
    reader
        .warm(&VolumeName::from("merged"))
        .expect("the merged chain warms, the merged layer open here");
    let disk = reader.warm(&copy()).expect("the copy warms");
    gate.hold_all_but_the_next();
    let (answered, answer) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut whole = vec![0; SIZE as usize];
        disk.read(0, &mut whole).expect("the read under way");
        let _ = answered.send(whole);
    });
    let since = Instant::now();
    while gate.held() == 0 {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "the read is held in the pool"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(run_top.bytes.len(), SIZE as usize);
    (reader, gate, answer)
}

/// A read under way when the swap is heard ends on the layers it began on,
/// reading what the run's top holds; nothing is told replaced, and the
/// run's layers stay open here, until it has ended. An order given again
/// meanwhile is answered by that swap: told replaced once.
#[test]
fn a_read_under_way_at_the_swap_ends_on_the_run_and_the_run_is_let_go_of_only_after_it() {
    let place = Place::small();
    let (writer, run_top) = merged_on_the_writer(&place);
    let (reader, gate, answer) = a_read_held_in_the_run(&place, &run_top);
    reader
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap");
    reader
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap ordered again");
    assert_eq!(
        reader.chain_names(&copy()),
        Some((Some(name("copy-0")), vec![name("v-0"), name("m-1")])),
        "the chain is swapped at once for every read after"
    );
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        replaced(&place, &copy(), "m-1"),
        0,
        "nothing is told replaced while a read holds the run"
    );
    let known = reader.known_layers();
    assert!(
        known.contains(&name("v-1")) && known.contains(&name("v-2")),
        "the run stays open here for the read: {known:?}"
    );
    gate.release();
    let whole = answer
        .recv_timeout(Duration::from_secs(10))
        .expect("the read ends");
    assert!(
        whole == run_top.bytes,
        "the read under way reads what the run's top holds"
    );
    until_replaced(&place, &copy(), "m-1", 1);
    let known = reader.known_layers();
    assert!(
        !known.contains(&name("v-1")) && !known.contains(&name("v-2")),
        "the run is given up here once the read has ended: {known:?}"
    );
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        replaced(&place, &copy(), "m-1"),
        1,
        "told replaced once for the two orders"
    );
    let _ = reader.stop();
    let _ = writer.stop();
}

/// A storage server stopped while its swap waits for a read says nothing;
/// started again, it opens the copy as the record has it, the merged layer
/// in the run's place, and the order given again is told replaced at once.
#[test]
fn a_storage_server_started_again_that_had_swapped_and_not_said_it_tells_replaced() {
    let place = Place::small();
    let (writer, run_top) = merged_on_the_writer(&place);
    let (reader, gate, answer) = a_read_held_in_the_run(&place, &run_top);
    reader
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap");
    let stopping = {
        let reader = Arc::clone(&reader);
        thread::spawn(move || reader.stop())
    };
    thread::sleep(Duration::from_millis(300));
    gate.release();
    let _ = stopping.join().expect("the stop");
    let _ = answer.recv_timeout(Duration::from_secs(10));
    drop(reader);
    assert_eq!(
        replaced(&place, &copy(), "m-1"),
        0,
        "a server stopped while its swap waits tells nothing"
    );
    place
        .record
        .put("copy", SIZE, &["v-0", "m-1"], Some("copy-0"), None);
    let again = place.worker("worker-1");
    let disk = again
        .warm(&copy())
        .expect("the copy warms as the record has it");
    again
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap ordered again");
    until_replaced(&place, &copy(), "m-1", 1);
    run_top.check(&disk);
    let _ = again.stop();
    let _ = writer.stop();
}

/// A worker that never had the run open, the copy open nowhere there, says
/// so at once.
#[test]
fn a_worker_that_never_opened_the_run_says_it_reads_it_no_more_at_once() {
    let place = Place::small();
    let (writer, _) = merged_on_the_writer(&place);
    put_copy(&place);
    let other = place.worker("worker-2");
    other
        .replace(&copy(), &run(), &name("m-1"))
        .expect("the swap");
    until_replaced(&place, &copy(), "m-1", 1);
    assert!(
        !other.known_layers().contains(&name("m-1")),
        "nothing is opened for it"
    );
    let _ = other.stop();
    let _ = writer.stop();
}

/// A follow of the volume on another worker, its chain naming the run, is
/// let go of at the swap, to be made again from the record: told replaced
/// once nothing reads it, the run's layers given up there.
#[test]
fn a_follow_naming_the_run_is_let_go_of_and_told_replaced() {
    let place = Place::small();
    let (writer, _) = merged_on_the_writer(&place);
    // As the writer's worker records its freezes: the run frozen, `v-3` live.
    place.record.put(
        "v",
        SIZE,
        &["v-0", "v-1", "v-2"],
        Some("v-3"),
        Some("worker-0"),
    );
    let follower = place.worker("worker-1");
    follower.follow(&source(), None).expect("the follow");
    assert!(
        follower.known_layers().contains(&name("v-1")),
        "the follow opened the run"
    );
    follower
        .replace(&source(), &run(), &name("m-1"))
        .expect("the swap");
    until_replaced(&place, &source(), "m-1", 1);
    assert_eq!(
        follower.followed_volumes().expect("the follows"),
        Vec::<VolumeName>::new(),
        "the follow naming the run is let go of"
    );
    let known = follower.known_layers();
    assert!(
        !known.contains(&name("v-1")) && !known.contains(&name("v-2")),
        "the run is given up on the follower: {known:?}"
    );
    let _ = follower.stop();
    let _ = writer.stop();
}
