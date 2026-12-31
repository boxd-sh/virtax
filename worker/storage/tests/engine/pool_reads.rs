//! A read of the pool that fails is a failure, never an answer that nothing
//! is there: a disk is opened only from what the pool really holds, and a
//! later try opens it.

use super::*;

const SIZE: u64 = 32 * MIB;

/// A pool whose next `failing` reads past a segment's header fail, and
/// that answers every read again after them.
struct NextReadsFail {
    pool: Arc<dyn PoolIo>,
    segment: u64,
    failing: AtomicU64,
}

impl NextReadsFail {
    fn fails(&self, at: u64) -> bool {
        !at.is_multiple_of(self.segment)
            && self
                .failing
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
    }
}

impl through::Through for NextReadsFail {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        match self.fails(at) {
            true => Err(PoolFailure(String::from("a read the pool did not answer"))),
            false => self.pool.read(at, into),
        }
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        match self.fails(at) {
            true => done(Err(PoolFailure(String::from(
                "a read the pool did not answer",
            )))),
            false => self.pool.read_then(at, len, done),
        }
    }
}

through!(NextReadsFail);

/// worker-0 writes the disk through checkpoints, everything flushed and in
/// the pool, and its storage server ends with the disk open. worker-1 opens
/// it while its next `failing` reads past a header fail: the open is
/// refused, and once the pool answers it is tried again and the disk reads
/// as written.
fn opened_while_reads_fail(failing: u64) {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    let mut model = Model::new(SIZE);
    written_through_checkpoints(&first, &mut model, &disk, 3, 40);
    drop(disk);
    assert!(first.stop(), "the server ended");
    drop(first);
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-1"));
    let pool = Arc::new(NextReadsFail {
        pool: place.base(),
        segment: place.segment,
        failing: AtomicU64::new(failing),
    });
    let second = place.worker_on("worker-1", Arc::clone(&pool) as Arc<dyn PoolIo>);
    let disk = match second.warm(&volume) {
        Ok(disk) => {
            assert_eq!(
                failing, 0,
                "no open while the pool fails a read of what it holds"
            );
            disk
        }
        Err(refused) => {
            pool.failing.store(0, Ordering::SeqCst);
            tracing::info!(%refused, "the open was refused while the pool failed reads");
            second
                .warm(&volume)
                .expect("the open tried again once the pool answers")
        }
    };
    model.check(&disk);
    drop(disk);
    let _ = second.stop();
}

#[test]
fn a_disk_opened_while_both_checkpoint_reads_fail_is_refused_and_opens_once_the_pool_answers() {
    opened_while_reads_fail(2);
}

#[test]
fn a_disk_opened_while_every_read_fails_is_refused_and_opens_once_the_pool_answers() {
    opened_while_reads_fail(u64::MAX);
}

#[test]
fn a_disk_opened_while_the_pool_answers_reads_as_written() {
    opened_while_reads_fail(0);
}

/// A pool whose next `failing` reads inside the segments at `places`, past
/// their headers, fail; every other read is answered.
struct PlaceReadsFail {
    pool: Arc<dyn PoolIo>,
    places: Mutex<Vec<u64>>,
    segment: u64,
    failing: AtomicU64,
}

impl PlaceReadsFail {
    fn fails(&self, at: u64) -> bool {
        let inside = self
            .places
            .lock()
            .expect("places")
            .iter()
            .any(|place| at > *place && at < place + self.segment);
        inside
            && self
                .failing
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
    }
}

impl through::Through for PlaceReadsFail {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        match self.fails(at) {
            true => Err(PoolFailure(String::from("a read the pool did not answer"))),
            false => self.pool.read(at, into),
        }
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        match self.fails(at) {
            true => done(Err(PoolFailure(String::from(
                "a read the pool did not answer",
            )))),
            false => self.pool.read_then(at, len, done),
        }
    }
}

through!(PlaceReadsFail);

/// A checkpoint slot with two places (a released build's), the newer
/// checkpoint in the second, whose read fails once as its writer opens the
/// layer: the open is refused and nothing is given back. Once the pool
/// answers, the writer settles the slot on the newer, gives the older back,
/// and the disk reads as written.
#[test]
fn a_slot_of_two_places_whose_read_fails_is_refused_and_settled_once_the_pool_answers() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(8 * MIB);
    let (had, second) = {
        let engine = place.worker("worker-0");
        let disk = engine.warm(&volume).expect("warm");
        written_through_checkpoints(&engine, &mut model, &disk, 2, 10);
        let places = engine
            .checkpoint_slot_twice(&volume, virtax_storage::engine::Twice::Newer)
            .expect("a second place");
        written_through_checkpoints(&engine, &mut model, &disk, 1, 40);
        settle(&engine);
        let _ = engine.stop();
        places
    };
    let told = place.record.told().len();
    let pool = Arc::new(PlaceReadsFail {
        pool: place.base(),
        places: Mutex::new(vec![second.1]),
        segment: place.segment,
        failing: AtomicU64::new(1),
    });
    let engine = place.worker_on("worker-0", Arc::clone(&pool) as Arc<dyn PoolIo>);
    let Err(refused) = engine.warm(&volume) else {
        panic!("no slot is settled while a way of it cannot be read");
    };
    tracing::info!(%refused, "refused while a way of the slot could not be read");
    assert_eq!(
        given_back_since(&place, told),
        Vec::new(),
        "nothing is given back while a way could not be read"
    );
    let disk = engine.warm(&volume).expect("opened once the pool answers");
    model.check(&disk);
    let given = given_back_since(&place, told);
    assert!(given.contains(&had), "the older is given back: {given:?}");
    assert!(!given.contains(&second), "the newer is kept: {given:?}");
    drop(disk);
    let _ = engine.stop();
}

/// A follower left behind by segments given back, whose reads of the
/// newest checkpoint fail at one follow: that follow fails, and the next,
/// with the pool answering, reads on from the checkpoint; the take-over then
/// has the disk as written.
#[test]
fn a_follow_whose_checkpoint_read_fails_fails_and_the_next_follow_reads_on() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 1, 100);
    disk.flush().expect("a flush");
    let pool = Arc::new(PlaceReadsFail {
        pool: place.base(),
        places: Mutex::new(Vec::new()),
        segment: place.segment,
        failing: AtomicU64::new(0),
    });
    let destination = place.worker_on("worker-1", Arc::clone(&pool) as Arc<dyn PoolIo>);
    destination
        .follow(&volume, Some(pushed_through(&place, "v-0")))
        .expect("a follow");
    for round in 0..40 {
        overwrite(&mut model, &disk, 2, 2 * MIB);
        if round % 10 == 9 {
            disk.flush().expect("a flush");
        }
    }
    disk.flush().expect("a flush");
    settle(&source);
    assert!(
        !stats(&source, "v-0").given_back.is_empty(),
        "the writer gave back segments the follower had not read past"
    );
    *pool.places.lock().expect("places") = checkpoint_places(&place, "v-0");
    pool.failing.store(u64::MAX, Ordering::SeqCst);
    let failed = destination
        .follow(&volume, Some(pushed_through(&place, "v-0")))
        .expect_err("no follow on while the pool cannot be read");
    assert!(
        failed.to_string().contains("checkpoints of layer v-0"),
        "the follow says its checkpoints could not be read: {failed}"
    );
    pool.failing.store(0, Ordering::SeqCst);
    destination
        .follow(&volume, Some(pushed_through(&place, "v-0")))
        .expect("the next follow reads on");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    {
        let mut state = place.record.state.lock().expect("record");
        let layer = AnyLayer::Disk(LayerName::from("v-0"));
        for segment in &mut state.segments {
            if let Use::Held { by, layer: held } = &mut segment.usage
                && by.as_str() == "worker-0"
                && *held == layer
            {
                *by = NodeName::from("worker-1");
            }
        }
        if let Some(volume) = state.volumes.get_mut(&VolumeName::from("v")) {
            volume.open = Some(NodeName::from("worker-1"));
        }
    }
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over after reading from the newest checkpoint");
    model.check(&taken);
}

/// How far `layer` is in the pool, as its writer last told.
fn pushed_through(place: &Place, layer: &str) -> u64 {
    place
        .record
        .told()
        .iter()
        .filter_map(|told| match told {
            Told::Pushed {
                layer: pushed,
                through,
                ..
            } if pushed.as_str() == layer => Some(*through),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// The places in the pool whose segment header says they hold a checkpoint
/// of `layer`.
fn checkpoint_places(place: &Place, layer: &str) -> Vec<u64> {
    let segments: Vec<u64> = {
        let state = place.record.state.lock().expect("record");
        let layer = AnyLayer::Disk(LayerName::from(layer));
        state
            .segments
            .iter()
            .filter(|segment| segment.layer() == Some(&layer))
            .map(|segment| segment.at)
            .collect()
    };
    segments
        .into_iter()
        .filter(|at| {
            let mut block = vec![0; virtax_storage::engine::BLOCK];
            place.base().read(*at, &mut block).is_ok()
                && virtax_storage::engine::SegmentHeader::decode(&block).is_ok_and(|header| {
                    header.kind == virtax_storage::engine::SegmentKind::Checkpoint
                })
        })
        .collect()
}

/// A pool whose reads, once `armed`, are held until `fail_held` answers
/// each of them as failed.
#[derive(Default)]
struct HeldThenFailed {
    armed: AtomicBool,
    /// Each read held, with its length.
    held: Mutex<Vec<(usize, ReadDone)>>,
}

struct HoldsReads {
    pool: Arc<dyn PoolIo>,
    reads: Arc<HeldThenFailed>,
}

impl through::Through for HoldsReads {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        match self.reads.armed.load(Ordering::SeqCst) {
            true => self.reads.held.lock().expect("held").push((len, done)),
            false => self.pool.read_then(at, len, done),
        }
    }
}

through!(HoldsReads);

impl HeldThenFailed {
    /// The bytes of the reads it holds.
    fn held_bytes(&self) -> u64 {
        self.held
            .lock()
            .expect("held")
            .iter()
            .map(|(len, _)| *len as u64)
            .sum()
    }

    fn fail_held(&self) {
        self.armed.store(false, Ordering::SeqCst);
        let held = std::mem::take(&mut *self.held.lock().expect("held"));
        for (_, done) in held {
            done(Err(PoolFailure(String::from(
                "a read the pool did not answer",
            ))));
        }
    }
}

/// Two reads of one chunk the pool has and this worker does not: the first
/// begins its fetch, the second joins it for a part the fetch reads in a
/// later, longer piece. The pool fails every piece: both reads fail, and
/// neither waits for ever; once the pool answers, the disk reads as written.
#[test]
fn a_read_that_joins_a_fetch_whose_pool_read_fails_fails_too() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    let mut model = Model::new(SIZE);
    model.write(&disk, 0, &pattern(51, (2 * MIB) as usize));
    disk.flush().expect("a flush");
    first
        .freeze(&volume, LayerName::from("v-1"))
        .expect("a freeze");
    settle(&first);
    drop(disk);
    assert!(first.stop(), "the server ended");
    drop(first);
    // A disk made of v-0, whole in the pool, on a worker that has none of it.
    place
        .record
        .put("copy", SIZE, &["v-0"], Some("copy-0"), Some("worker-1"));
    let reads = Arc::new(HeldThenFailed::default());
    let pool = Arc::new(HoldsReads {
        pool: place.base(),
        reads: Arc::clone(&reads),
    });
    let second = place.worker_on("worker-1", pool as Arc<dyn PoolIo>);
    let disk = second
        .warm(&VolumeName::from("copy"))
        .expect("opened from the pool");
    reads.armed.store(true, Ordering::SeqCst);
    let read_at = |at: u64| {
        let disk = Arc::clone(&disk);
        thread::spawn(move || {
            let mut into = vec![0; 4096];
            disk.read(at, &mut into)
        })
    };
    let beginning = read_at(0);
    // Every part of the chunk on its way and held: the pool takes the
    // fetch's parts one after another, and one it took after the failure
    // would answer the read that joined.
    let since = Instant::now();
    while reads.held_bytes() < place.chunk {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "every part of the fetch held, within a minute: {} of {} bytes",
            reads.held_bytes(),
            place.chunk
        );
        thread::sleep(Duration::from_millis(5));
    }
    let joined = disk.fetches_joined();
    let joining = read_at(512 << 10);
    let since = Instant::now();
    while disk.fetches_joined() == joined {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the second read joins the fetch, within a minute"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!joining.is_finished(), "the second read waits on the fetch");
    reads.fail_held();
    let since = Instant::now();
    while !(beginning.is_finished() && joining.is_finished()) {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "every read of a fetch whose pool read failed ends: the first {}, the one that joined {}",
            beginning.is_finished(),
            joining.is_finished()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        beginning.join().expect("a reader").is_err(),
        "the first read fails"
    );
    assert!(
        joining.join().expect("a reader").is_err(),
        "the read that joined fails"
    );
    model.check(&disk);
    drop(disk);
    let _ = second.stop();
}
