use super::*;
use virtax_storage::engine::SeenFile;

/// A pool whose reads fail once it is gone.
struct Going {
    pool: Arc<FilePool>,
    gone: AtomicBool,
    reads: AtomicU64,
}

impl Going {
    fn new(pool: Arc<FilePool>) -> Arc<Self> {
        Arc::new(Self {
            pool,
            gone: AtomicBool::new(false),
            reads: AtomicU64::new(0),
        })
    }

    fn failure(&self) -> Option<PoolFailure> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.gone
            .load(Ordering::SeqCst)
            .then(|| PoolFailure("the pool is gone".to_owned()))
    }
}

impl PoolIo for Going {
    fn size(&self) -> u64 {
        self.pool.size()
    }

    fn block(&self) -> u32 {
        self.pool.block()
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        match self.failure() {
            Some(failure) => Err(failure),
            None => self.pool.read(at, into),
        }
    }

    fn write(&self, at: u64, data: &[u8]) -> Result<(), PoolFailure> {
        self.pool.write(at, data)
    }

    fn write_zeroes(&self, at: u64, len: u64) -> Result<(), PoolFailure> {
        self.pool.write_zeroes(at, len)
    }

    fn flush(&self) -> Result<(), PoolFailure> {
        self.pool.flush()
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        match self.failure() {
            Some(failure) => done(Err(failure)),
            None => self.pool.read_then(at, len, done),
        }
    }

    fn write_then(&self, at: u64, data: Arc<[u8]>, done: WriteDone) {
        self.pool.write_then(at, data, done);
    }
}

const SIZE: u64 = 16 * MIB;

/// Volume `v` written on worker-0 into layer `v-0`, frozen and whole in the
/// pool, and the volume dropped there: what it holds is in the model.
fn written_and_whole(place: &Place) -> Model {
    let volume = VolumeName::from("v");
    place.record.put("v", SIZE, &[], Some("v-0"), None);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume).expect("warm");
    let mut model = Model::new(SIZE);
    scribble(&mut model, &disk, 61, 300);
    disk.flush().expect("a flush");
    engine
        .freeze(&volume, LayerName::from("v-1"))
        .expect("freeze");
    place.record.put("v", SIZE, &["v-0"], Some("v-1"), None);
    settle(&engine);
    drop(disk);
    engine.drop_volume(&volume).expect("drop");
    engine.stop();
    assert!(
        place.record.whole(&v0()),
        "the frozen layer is whole in the pool"
    );
    model
}

fn v0() -> AnyLayer {
    AnyLayer::Disk(LayerName::from("v-0"))
}

/// What the record was told of pin `of`, in order: whole, and what it lacks.
fn pinned(place: &Place, of: &AnyLayer) -> Vec<(bool, u64)> {
    place
        .record
        .told()
        .into_iter()
        .filter_map(|told| match told {
            Told::Pinned {
                of: pinned,
                whole,
                lacks,
            } if pinned == *of => Some((whole, lacks)),
            _ => None,
        })
        .collect()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn layer_dir(place: &Place, node: &str) -> std::path::PathBuf {
    place.dir.path().join(node).join("layers").join("v-0")
}

#[test]
fn a_pinned_layer_comes_whole_to_a_worker_that_never_read_it_and_reads_from_there_with_the_pool_gone()
 {
    let place = Place::small();
    let model = written_and_whole(&place);
    let pool = Going::new(Arc::clone(&place.pool));
    let engine = place.worker_on("worker-1", Arc::clone(&pool) as Arc<dyn PoolIo>);

    engine.pin(&[v0()]);
    until("the pinned layer is told whole", || {
        pinned(&place, &v0()).last() == Some(&(true, 0))
    });
    assert!(
        on_disk(&layer_dir(&place, "worker-1")) >= SIZE / 2,
        "the layer's bytes are on the worker's own disk"
    );

    let total = 1 << 40;
    engine.room_seen(0, 0, total);
    engine.make_room(u64::MAX);
    assert_eq!(
        engine
            .forget(&[LocalLayer::Disk(LayerName::from("v-0"))])
            .expect("a forget"),
        vec![Refused {
            layer: LocalLayer::Disk(LayerName::from("v-0")),
            by: InUse::Pinned,
        }],
        "a pinned layer is not forgotten"
    );
    pool.gone.store(true, Ordering::SeqCst);
    let reads = pool.reads.load(Ordering::SeqCst);
    place
        .record
        .put("v", SIZE, &["v-0"], None, Some("worker-1"));
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    model.check(&disk);
    assert_eq!(
        pool.reads.load(Ordering::SeqCst),
        reads,
        "nothing is read from the pool"
    );
}

#[test]
fn an_unpinned_layer_is_let_go_of_for_room_again() {
    let place = Place::small();
    written_and_whole(&place);
    let engine = place.worker("worker-1");
    engine.pin(&[v0()]);
    until("the pinned layer is told whole", || {
        pinned(&place, &v0()).last() == Some(&(true, 0))
    });
    let dir = layer_dir(&place, "worker-1");
    let kept = on_disk(&dir);
    assert_eq!(engine.make_room(u64::MAX), 0, "nothing pinned is let go of");
    assert_eq!(on_disk(&dir), kept);
    assert!(
        engine.disk_usage().cached < kept / 2,
        "a pinned layer's bytes are not told as a cache's"
    );

    engine.unpin(&[v0()]);
    assert!(
        engine.disk_usage().cached >= kept,
        "unpinned, they are a cache's again"
    );
    assert!(engine.make_room(u64::MAX) > 0, "unpinned, it is let go of");
    assert!(on_disk(&dir) < kept / 2);
}

#[test]
fn a_pin_on_a_short_disk_says_what_it_lacks_and_comes_whole_once_there_is_room() {
    let place = Place::small();
    written_and_whole(&place);
    let engine = place.worker("worker-1");
    let total = 1 << 40;
    engine.room_seen(0, 0, total);
    engine.pin(&[v0()]);
    until("the pin is told short", || {
        !pinned(&place, &v0()).is_empty()
    });
    let (whole, lacks) = pinned(&place, &v0())[0];
    assert!(!whole);
    assert!(
        lacks >= SIZE / 2,
        "it lacks what the layer holds that is not here: {lacks}"
    );

    engine.room_seen(total, 0, total);
    until("with room, the pinned layer is told whole", || {
        pinned(&place, &v0()).last() == Some(&(true, 0))
    });
}

#[test]
fn a_layer_pinned_again_is_told_again_as_it_is() {
    let place = Place::small();
    written_and_whole(&place);
    let engine = place.worker("worker-1");
    engine.pin(&[v0()]);
    until("the pinned layer is told whole", || {
        pinned(&place, &v0()).last() == Some(&(true, 0))
    });
    let told = pinned(&place, &v0()).len();
    engine.pin(&[v0()]);
    assert_eq!(pinned(&place, &v0()).len(), told + 1);
    assert_eq!(pinned(&place, &v0()).last(), Some(&(true, 0)));
}

#[test]
fn a_layer_of_memory_pinned_is_told_not_whole_lacking_nothing() {
    let place = Place::small();
    let engine = place.worker("worker-1");
    let memory = AnyLayer::Memory(MemoryLayerName::try_from("m-0".to_owned()).expect("a name"));
    engine.pin(std::slice::from_ref(&memory));
    assert_eq!(pinned(&place, &memory), vec![(false, 0)]);
}

const ASSETS: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Point `p-0`'s state kept on worker-0 with the assets it was taken on:
/// the state, and the assets' bytes.
fn state_kept(place: &Place) -> (Vec<u8>, Vec<u8>) {
    let state = pattern(71, 3 * MIB as usize + 5);
    let mut assets = vec![0; 6 * MIB as usize];
    assets[..MIB as usize].copy_from_slice(&pattern(72, MIB as usize));
    assets[5 * MIB as usize..].copy_from_slice(&pattern(73, MIB as usize));
    let file = place.dir.path().join("taken-on.assets");
    std::fs::write(&file, &assets).expect("the assets");
    let engine = place.worker("worker-0");
    engine
        .keep_state_seeing(
            &point(),
            &state,
            Some(&SeenFile {
                assets: ASSETS.to_owned(),
                file,
            }),
        )
        .expect("keep");
    engine.stop();
    (state, assets)
}

fn point() -> PointId {
    PointId::from("p-0")
}

fn pinned_state() -> AnyLayer {
    AnyLayer::State(point())
}

#[test]
fn a_pinned_state_comes_with_its_assets_and_is_fetched_from_here_with_the_pool_gone() {
    let place = Place::small();
    let (state, assets) = state_kept(&place);
    let pool = Going::new(Arc::clone(&place.pool));
    let engine = place.worker_on("worker-1", Arc::clone(&pool) as Arc<dyn PoolIo>);

    engine.pin(&[pinned_state()]);
    until("the pinned state is told whole", || {
        pinned(&place, &pinned_state()).last() == Some(&(true, 0))
    });
    pool.gone.store(true, Ordering::SeqCst);
    let reads = pool.reads.load(Ordering::SeqCst);
    let (fetched, seen) = engine
        .fetch_state_seeing(&point(), true)
        .expect("fetched from here");
    assert_eq!(fetched, state);
    let seen = seen.expect("the assets it was taken on");
    assert_eq!(seen.assets, ASSETS);
    assert!(std::fs::read(&seen.file).expect("the assets here") == assets);
    assert_eq!(
        pool.reads.load(Ordering::SeqCst),
        reads,
        "nothing is read from the pool"
    );

    engine.unpin(&[pinned_state()]);
    assert!(
        engine.fetch_state(&point()).is_err(),
        "unpinned, it is read from the pool again"
    );
}

#[test]
fn a_state_pinned_on_a_short_disk_says_what_it_lacks_and_comes_whole_once_there_is_room() {
    let place = Place::small();
    let (state, assets) = state_kept(&place);
    let engine = place.worker("worker-1");
    let total = 1 << 40;
    engine.room_seen(0, 0, total);
    engine.pin(&[pinned_state()]);
    until("the pin is told short", || {
        !pinned(&place, &pinned_state()).is_empty()
    });
    let (whole, lacks) = pinned(&place, &pinned_state())[0];
    assert!(!whole);
    assert!(
        lacks > state.len() as u64 && lacks < (state.len() + assets.len()) as u64,
        "it lacks the state and its assets as the pool keeps them: {lacks}"
    );

    engine.room_seen(total, 0, total);
    until("with room, the pinned state is told whole", || {
        pinned(&place, &pinned_state()).last() == Some(&(true, 0))
    });
}
