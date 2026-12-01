use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use virtax_machine::Bytes;
use virtax_storage::engine::{
    AnyLayer, Asking, Chain, Cluster, Disk, DiskError, Engine, EngineConfig, EngineError, FilePool,
    LayerName, MemoryLayerName, NoSuchLayer, NoSuchPoint, NoSuchVolume, NodeName, PageSink,
    PageSource, Pages, PointId, PoolFull, PoolIo, PoolName, Segment, Told, Use, Volume, VolumeName,
};

const MIB: u64 = 1 << 20;

struct State {
    volumes: HashMap<VolumeName, Volume>,
    segments: Vec<Segment>,
    told: Vec<(NodeName, Told)>,
}

#[derive(Clone)]
struct Record {
    state: Arc<Mutex<State>>,
}

impl Record {
    fn new(pool: &str, size: u64, segment: u64) -> Self {
        Self::range(pool, 0, size, segment)
    }

    fn range(pool: &str, from: u64, to: u64, segment: u64) -> Self {
        let segments = (from / segment..to / segment)
            .map(|index| Segment {
                on: PoolName::from(pool),
                at: index * segment,
                usage: Use::Free,
            })
            .collect();
        Self {
            state: Arc::new(Mutex::new(State {
                volumes: HashMap::new(),
                segments,
                told: Vec::new(),
            })),
        }
    }

    fn view(&self, node: &str) -> Arc<View> {
        Arc::new(View {
            node: NodeName::from(node),
            record: self.clone(),
        })
    }

    fn put(&self, name: &str, size: u64, frozen: &[&str], live: Option<&str>, open: Option<&str>) {
        let volume = Volume {
            name: VolumeName::from(name),
            size,
            chain: Chain {
                frozen: frozen.iter().map(|layer| LayerName::from(*layer)).collect(),
                live: live.map(LayerName::from),
            },
            open: open.map(NodeName::from),
        };
        self.state
            .lock()
            .expect("record")
            .volumes
            .insert(volume.name.clone(), volume);
    }

    fn told(&self) -> Vec<Told> {
        let state = self.state.lock().expect("record");
        state.told.iter().map(|(_, told)| told.clone()).collect()
    }

    fn whole(&self, layer: &AnyLayer) -> bool {
        self.told().contains(&Told::Whole(layer.clone()))
    }

    fn sealed(&self, layer: &AnyLayer) -> usize {
        let state = self.state.lock().expect("record");
        state
            .segments
            .iter()
            .filter(
                |segment| matches!(&segment.usage, Use::Sealed { layer: held } if held == layer),
            )
            .count()
    }
}

struct View {
    node: NodeName,
    record: Record,
}

impl Cluster for View {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        let state = self.record.state.lock().expect("record");
        let found = state
            .volumes
            .get(volume)
            .cloned()
            .ok_or(Asking::No(NoSuchVolume {
                volume: volume.clone(),
            }))?;
        let segments = state
            .segments
            .iter()
            .filter(|segment| segment.usage != Use::Free)
            .cloned()
            .collect();
        Ok((found, segments))
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        let mut state = self.record.state.lock().expect("record");
        let free = state
            .segments
            .iter_mut()
            .find(|segment| segment.usage == Use::Free)
            .ok_or(Asking::No(PoolFull))?;
        free.usage = Use::Held {
            by: self.node.clone(),
            layer,
        };
        Ok(free.clone())
    }

    fn layer(&self, layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        let state = self.record.state.lock().expect("record");
        let wanted = AnyLayer::Memory(layer.clone());
        let segments: Vec<Segment> = state
            .segments
            .iter()
            .filter(|segment| segment.layer() == Some(&wanted))
            .cloned()
            .collect();
        if segments.is_empty() {
            return Err(Asking::No(NoSuchLayer {
                layer: layer.clone(),
            }));
        }
        Ok(segments)
    }

    fn state(&self, point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        let state = self.record.state.lock().expect("record");
        let wanted = AnyLayer::State(point.clone());
        Ok(state
            .segments
            .iter()
            .filter(|segment| segment.layer() == Some(&wanted))
            .cloned()
            .collect())
    }

    fn tell(&self, told: Told) {
        let mut state = self.record.state.lock().expect("record");
        let sealing = match &told {
            Told::Whole(layer) => Some(layer.clone()),
            Told::Kept(point) => Some(AnyLayer::State(point.clone())),
            _ => None,
        };
        if let Some(layer) = &sealing {
            for segment in &mut state.segments {
                if segment.layer() == Some(layer) {
                    segment.usage = Use::Sealed {
                        layer: layer.clone(),
                    };
                }
            }
        }
        state.told.push((self.node.clone(), told));
    }
}

struct Place {
    dir: tempfile::TempDir,
    pool: Arc<FilePool>,
    record: Record,
    segment: u64,
    chunk: u64,
}

impl Place {
    fn new(pool_size: u64, segment: u64, chunk: u64) -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let pool = Arc::new(
            FilePool::create(&dir.path().join("pool"), pool_size, 512).expect("a file pool"),
        );
        Self {
            record: Record::new("pool-a", pool_size, segment),
            dir,
            pool,
            segment,
            chunk,
        }
    }

    fn small() -> Self {
        Self::new(512 * MIB, 4 * MIB, 2 * MIB)
    }

    fn worker(&self, node: &str) -> Arc<Engine> {
        let pools: HashMap<PoolName, Arc<dyn PoolIo>> = HashMap::from([(
            PoolName::from("pool-a"),
            Arc::clone(&self.pool) as Arc<dyn PoolIo>,
        )]);
        Engine::new(EngineConfig {
            node: NodeName::from(node),
            local: self.dir.path().join(node),
            pools,
            chunk: self.chunk,
            segment: self.segment,
            cluster: self.record.view(node),
        })
        .expect("an engine")
    }
}

struct Model {
    bytes: Vec<u8>,
}

impl Model {
    fn new(size: u64) -> Self {
        Self {
            bytes: vec![0; size as usize],
        }
    }

    fn write(&mut self, disk: &Disk, at: u64, data: &[u8]) {
        disk.write(at, data).expect("a write");
        self.bytes[at as usize..at as usize + data.len()].copy_from_slice(data);
    }

    fn zero(&mut self, disk: &Disk, at: u64, len: u64) {
        disk.write_zeroes(at, len).expect("write zeroes");
        self.bytes[at as usize..(at + len) as usize].fill(0);
    }

    fn check(&self, disk: &Disk) {
        let mut seed = 99;
        let size = self.bytes.len() as u64;
        let mut whole = vec![0; size as usize];
        disk.read(0, &mut whole).expect("a read of the whole disk");
        assert!(whole == self.bytes, "the whole disk differs from the model");
        for _ in 0..200 {
            seed = next(seed);
            let at = (seed >> 11) % (size / 512) * 512;
            let len = ((seed >> 40) % 64 + 1) * 512;
            let len = len.min(size - at);
            let mut read = vec![0; len as usize];
            disk.read(at, &mut read).expect("a read");
            assert!(
                read[..] == self.bytes[at as usize..(at + len) as usize],
                "{len} bytes at {at} differ"
            );
        }
    }
}

fn next(seed: u64) -> u64 {
    seed.wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407)
}

fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state = next(state);
            (state >> 56) as u8
        })
        .collect()
}

fn scribble(model: &mut Model, disk: &Disk, seed: u64, writes: usize) {
    let size = model.bytes.len() as u64;
    let mut state = seed;
    for index in 0..writes {
        state = next(state);
        let sectors = match index % 4 {
            0 => 1,
            1 => 8,
            2 => 8 * ((state >> 50) % 64 + 1),
            _ => (state >> 30) % 4000 + 1,
        };
        let len = (sectors * 512).min(size);
        let at = (state >> 9) % ((size - len) / 512 + 1) * 512;
        if index % 17 == 16 {
            model.zero(disk, at, len);
        } else {
            model.write(disk, at, &pattern(state, len as usize));
        }
    }
}

fn settle(engine: &Engine) {
    assert!(
        engine.settle(Duration::from_secs(60)),
        "the engine did not settle"
    );
}

#[test]
fn writes_read_back_from_the_live_layer() {
    let place = Place::small();
    place.record.put("v", 64 * MIB, &[], Some("v-0"), None);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    assert!(Arc::ptr_eq(
        &disk,
        &engine.warm(&VolumeName::from("v")).expect("warm again")
    ));
    let mut model = Model::new(64 * MIB);
    scribble(&mut model, &disk, 1, 600);
    model.check(&disk);
    disk.flush().expect("a flush");
    settle(&engine);
    let told = place.record.told();
    assert!(told.iter().any(|told| matches!(told, Told::Pushed { .. })));
    let mut buffer = [0; 100];
    assert!(matches!(
        disk.read(1, &mut buffer),
        Err(DiskError::Unaligned { .. })
    ));
    let mut buffer = [0; 1024];
    assert!(matches!(
        disk.read(64 * MIB - 512, &mut buffer),
        Err(DiskError::OutOfRange { .. })
    ));
}

#[test]
fn a_chain_four_deep_reads_the_same_on_another_worker() {
    let place = Place::small();
    let size = 48 * MIB;
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let first = place.worker("worker-0");
    let disk = first.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(size);
    let mut layers = Vec::new();
    for round in 0..4u64 {
        scribble(&mut model, &disk, 100 + round, 300);
        model.write(
            &disk,
            round * 7 * MIB + 3 * 512,
            &pattern(round, (5 * MIB) as usize),
        );
        let next = format!("v-{}", round + 1);
        first
            .freeze(&VolumeName::from("v"), LayerName::from(next.as_str()))
            .expect("freeze");
        layers.push(format!("v-{round}"));
        model.check(&disk);
    }
    settle(&first);
    for layer in &layers {
        assert!(
            place
                .record
                .whole(&AnyLayer::Disk(LayerName::from(layer.as_str())))
        );
        assert!(
            place
                .record
                .sealed(&AnyLayer::Disk(LayerName::from(layer.as_str())))
                >= 2
        );
    }
    let frozen: Vec<&str> = layers.iter().map(String::as_str).collect();
    place
        .record
        .put("copy", size, &frozen, Some("copy-0"), Some("worker-1"));
    let second = place.worker("worker-1");
    let copy = second
        .warm(&VolumeName::from("copy"))
        .expect("warm the copy");
    let read_before = place.pool.read_bytes();
    model.check(&copy);
    assert!(
        place.pool.read_bytes() > read_before,
        "the copy read nothing from the pool"
    );
    let read_once = place.pool.read_bytes();
    model.check(&copy);
    assert_eq!(
        place.pool.read_bytes(),
        read_once,
        "kept chunks were read from the pool again"
    );
    let mut copy_model = Model {
        bytes: model.bytes.clone(),
    };
    scribble(&mut copy_model, &copy, 555, 200);
    copy_model.check(&copy);
    model.check(&disk);
    place
        .record
        .put("same", size, &frozen, Some("same-0"), None);
    let same = second
        .warm(&VolumeName::from("same"))
        .expect("warm a second copy");
    let read_twice = place.pool.read_bytes();
    model.check(&same);
    assert_eq!(
        place.pool.read_bytes(),
        read_twice,
        "a second volume did not share kept chunks"
    );
    let fetched: u64 = copy.chunks().iter().map(|chunks| chunks.fetched).sum();
    let pool_bytes: u64 = copy.chunks().iter().map(|chunks| chunks.pool_bytes).sum();
    assert!(fetched > 0 && pool_bytes == fetched * place.chunk);
    let shared = same.chunks();
    assert!(
        shared
            .iter()
            .all(|chunks| chunks.fetched == 0 && chunks.pool_bytes == 0)
    );
    assert_eq!(
        shared.iter().map(|chunks| chunks.found).sum::<u64>(),
        fetched,
        "the second volume found every chunk the first fetched"
    );
    same.log_chunks();
}

#[test]
fn a_freeze_while_writing_splits_the_writes_at_the_order() {
    let place = Place::small();
    let blocks = 2048u64;
    let size = blocks * 4096;
    place.record.put("v", size, &[], Some("v-0"), None);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let started = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let threads = 4u64;
    let mut handles = Vec::new();
    for thread_index in 0..threads {
        let disk = Arc::clone(&disk);
        let (started, done, stop) = (Arc::clone(&started), Arc::clone(&done), Arc::clone(&stop));
        handles.push(thread::spawn(move || {
            let mut log = Vec::new();
            let mut stamp = 0u64;
            while !stop.load(Ordering::SeqCst) {
                let block = thread_index + (stamp % (blocks / threads)) * threads;
                let after_done = done.load(Ordering::SeqCst);
                let mut data = vec![0u8; 4096];
                data[..8].copy_from_slice(&(stamp + 1).to_le_bytes());
                data[8..16].copy_from_slice(&block.to_le_bytes());
                disk.write(block * 4096, &data).expect("a write");
                let before_start = !started.load(Ordering::SeqCst);
                log.push((block, stamp, before_start, after_done));
                stamp += 1;
            }
            log
        }));
    }
    thread::sleep(Duration::from_millis(150));
    started.store(true, Ordering::SeqCst);
    let begun = Instant::now();
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("freeze");
    let took = begun.elapsed();
    done.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(150));
    stop.store(true, Ordering::SeqCst);
    let logs: Vec<_> = handles
        .into_iter()
        .flat_map(|handle| handle.join().expect("a writer"))
        .collect();
    assert!(
        took < Duration::from_millis(100),
        "the freeze took {took:?}"
    );
    settle(&engine);
    place.record.put("frozen", size, &["v-0"], None, None);
    let other = place.worker("worker-1");
    let frozen = other
        .warm(&VolumeName::from("frozen"))
        .expect("warm the frozen volume");
    assert!(matches!(
        frozen.write(0, &[0; 512]),
        Err(DiskError::ReadOnly(_))
    ));
    let mut seen_before = 0;
    let mut seen_after = 0;
    for block in 0..blocks {
        let mine: Vec<_> = logs.iter().filter(|entry| entry.0 == block).collect();
        let floor = mine
            .iter()
            .filter(|entry| entry.2)
            .map(|entry| entry.1)
            .max();
        let ceiling = mine
            .iter()
            .filter(|entry| entry.3)
            .map(|entry| entry.1)
            .min();
        let mut data = vec![0; 4096];
        frozen.read(block * 4096, &mut data).expect("a read");
        let stamp = u64::from_le_bytes(data[..8].try_into().expect("8 bytes")).wrapping_sub(1);
        if data.iter().all(|byte| *byte == 0) {
            assert!(
                floor.is_none(),
                "block {block} lost a write made before the freeze"
            );
            continue;
        }
        assert_eq!(
            u64::from_le_bytes(data[8..16].try_into().expect("8 bytes")),
            block
        );
        if let Some(floor) = floor {
            assert!(
                stamp >= floor,
                "block {block}: {stamp} is older than {floor}"
            );
            seen_before += 1;
        }
        if let Some(ceiling) = ceiling {
            assert!(
                stamp < ceiling,
                "block {block}: {stamp} was written after the freeze"
            );
            seen_after += 1;
        }
    }
    assert!(seen_before > 0 && seen_after > 0);
    assert!(place.record.told().contains(&Told::Frozen {
        volume: VolumeName::from("v"),
        live: LayerName::from("v-1"),
    }));
}

#[test]
fn readers_of_one_chunk_share_one_fetch_and_the_first_bytes_come_first() {
    let place = Place::new(512 * MIB, 64 * MIB, 16 * MIB);
    let size = 64 * MIB;
    place.record.put("v", size, &[], Some("v-0"), None);
    let writer = place.worker("worker-0");
    let disk = writer.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(size);
    model.write(&disk, 0, &pattern(5, (40 * MIB) as usize));
    writer
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("freeze");
    settle(&writer);
    place
        .record
        .put("copy", size, &["v-0"], Some("copy-0"), None);
    let reader = place.worker("worker-1");
    let copy = reader.warm(&VolumeName::from("copy")).expect("warm");
    place.pool.set_delay(Duration::from_millis(25));
    let before = place.pool.read_bytes();
    let mut readers = Vec::new();
    for index in 0..12u64 {
        let copy = Arc::clone(&copy);
        let expected = model.bytes[(index * 1_300_000 / 4096 * 4096) as usize..][..4096].to_vec();
        readers.push(thread::spawn(move || {
            let at = index * 1_300_000 / 4096 * 4096;
            let mut data = vec![0; 4096];
            copy.read(at, &mut data).expect("a read");
            assert!(data == expected, "4 KiB at {at} differ");
        }));
    }
    for reader in readers {
        reader.join().expect("a reader");
    }
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        place.pool.read_bytes() - before,
        16 * MIB,
        "the readers of one chunk did not share one fetch"
    );
    let first = Instant::now();
    let mut data = vec![0; 4096];
    copy.read(16 * MIB + 9 * MIB, &mut data).expect("a read");
    let first = first.elapsed();
    let whole = Instant::now();
    let mut chunk = vec![0; (16 * MIB) as usize];
    copy.read(32 * MIB, &mut chunk).expect("a whole chunk");
    let whole = whole.elapsed();
    place.pool.set_delay(Duration::ZERO);
    assert!(chunk[..] == model.bytes[(32 * MIB) as usize..(48 * MIB) as usize]);
    assert!(
        first < whole,
        "the first 4 KiB took {first:?}, a whole chunk {whole:?}"
    );
    model.check(&copy);
}

#[test]
fn a_live_log_comes_back_after_the_storage_server_stops() {
    let place = Place::small();
    let size = 32 * MIB;
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(size);
    {
        let engine = place.worker("worker-0");
        let disk = engine.warm(&VolumeName::from("v")).expect("warm");
        scribble(&mut model, &disk, 7, 300);
        disk.flush().expect("a flush");
        settle(&engine);
        place.pool.set_delay(Duration::from_millis(200));
        scribble(&mut model, &disk, 8, 300);
        disk.flush().expect("a flush");
        engine.stop();
        place.pool.set_delay(Duration::ZERO);
    }
    let local = place.dir.path().join("worker-0/layers/v-0");
    let last = std::fs::read_dir(&local)
        .expect("the layer's files")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .max()
        .expect("a log file");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(local.join(last.to_string()))
        .expect("the last log file");
    let torn = pattern(1, 4096);
    use std::os::unix::fs::FileExt;
    let mut probe = vec![0; 4096];
    let mut at = 4096;
    while at + 4096 <= place.segment {
        std::fs::File::open(local.join(last.to_string()))
            .expect("the log")
            .read_exact_at(&mut probe, at)
            .expect("a probe");
        if probe.iter().all(|byte| *byte == 0) {
            break;
        }
        at += 4096;
    }
    file.write_all_at(&torn, at).expect("a torn tail");
    let engine = place.worker("worker-0");
    let disk = engine
        .warm(&VolumeName::from("v"))
        .expect("warm after a restart");
    model.check(&disk);
    scribble(&mut model, &disk, 9, 200);
    model.check(&disk);
    engine
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("freeze");
    settle(&engine);
    place
        .record
        .put("copy", size, &["v-0"], Some("copy-0"), None);
    let other = place.worker("worker-1");
    model.check(
        &other
            .warm(&VolumeName::from("copy"))
            .expect("warm the copy"),
    );
}

#[test]
fn a_frozen_layer_left_unfinished_is_finished_after_a_restart() {
    let place = Place::small();
    let size = 32 * MIB;
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(size);
    {
        let engine = place.worker("worker-0");
        let disk = engine.warm(&VolumeName::from("v")).expect("warm");
        scribble(&mut model, &disk, 21, 400);
        place.pool.set_broken(true);
        scribble(&mut model, &disk, 22, 100);
        engine
            .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
            .expect("freeze");
        thread::sleep(Duration::from_millis(100));
        engine.stop();
        place.pool.set_broken(false);
    }
    assert!(!place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))));
    place
        .record
        .put("copy", size, &["v-0"], Some("copy-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    assert!(matches!(
        other.warm(&VolumeName::from("copy")),
        Err(EngineError::NotWhole(_))
    ));
    place
        .record
        .put("v", size, &["v-0"], Some("v-1"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine
        .warm(&VolumeName::from("v"))
        .expect("warm after a restart");
    model.check(&disk);
    settle(&engine);
    assert!(
        place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))),
        "{:?}",
        place.record.told()
    );
    place
        .record
        .put("copy-2", size, &["v-0"], Some("copy-2-0"), Some("worker-1"));
    model.check(
        &other
            .warm(&VolumeName::from("copy-2"))
            .expect("warm the copy"),
    );
}

#[test]
fn a_live_layer_opens_on_another_worker_from_the_pool() {
    let place = Place::small();
    let size = 32 * MIB;
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(size);
    {
        let engine = place.worker("worker-0");
        let disk = engine.warm(&VolumeName::from("v")).expect("warm");
        scribble(&mut model, &disk, 31, 500);
        disk.flush().expect("a flush");
        settle(&engine);
    }
    let elsewhere = place.worker("worker-2");
    assert!(matches!(
        elsewhere.warm(&VolumeName::from("v")),
        Err(EngineError::OpenElsewhere { .. })
    ));
    drop(elsewhere);
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    let disk = other
        .warm(&VolumeName::from("v"))
        .expect("warm on another worker");
    model.check(&disk);
    scribble(&mut model, &disk, 32, 300);
    model.check(&disk);
    other
        .freeze(&VolumeName::from("v"), LayerName::from("v-1"))
        .expect("freeze");
    settle(&other);
    place
        .record
        .put("copy", size, &["v-0"], Some("copy-0"), None);
    let third = place.worker("worker-3");
    model.check(
        &third
            .warm(&VolumeName::from("copy"))
            .expect("warm the copy"),
    );
}

#[test]
fn a_flush_is_answered_while_nothing_has_reached_the_pool() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pool = Arc::new(FilePool::create(&dir.path().join("pool"), 64 * MIB, 512).expect("a pool"));
    let record = Record::range("pool-a", 0, 0, 4 * MIB);
    record.put("v", 8 * MIB, &[], Some("v-0"), None);
    let engine = Engine::new(EngineConfig {
        node: NodeName::from("worker-0"),
        local: dir.path().join("worker-0"),
        pools: HashMap::from([(PoolName::from("pool-a"), pool as Arc<dyn PoolIo>)]),
        chunk: 2 * MIB,
        segment: 4 * MIB,
        cluster: record.view("worker-0"),
    })
    .expect("an engine");
    let disk = engine.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model::new(8 * MIB);
    scribble(&mut model, &disk, 41, 100);
    let started = Instant::now();
    disk.flush().expect("a flush");
    assert!(started.elapsed() < Duration::from_millis(100));
    model.check(&disk);
    assert!(
        !record
            .told()
            .iter()
            .any(|told| matches!(told, Told::Pushed { .. }))
    );
    assert!(!engine.settle(Duration::from_millis(200)));
}

#[test]
fn a_dropped_volume_is_pushed_and_given_up_and_warms_again_from_the_pool() {
    let place = Place::small();
    let size = 16 * MIB;
    let volume = VolumeName::from("v");
    place.record.put("v", size, &[], Some("v-0"), None);
    place.record.put("w", size, &[], Some("w-0"), None);
    let mut model = Model::new(size);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume).expect("warm");
    engine.warm(&VolumeName::from("w")).expect("warm another");
    scribble(&mut model, &disk, 51, 300);
    engine
        .freeze(&volume, LayerName::from("v-1"))
        .expect("freeze");
    place.record.put("v", size, &["v-0"], Some("v-1"), None);
    scribble(&mut model, &disk, 52, 300);
    let layers = place.dir.path().join("worker-0").join("layers");
    assert!(layers.join("v-0").exists() && layers.join("v-1").exists());

    engine.drop_volume(&volume).expect("drop");
    assert_eq!(
        place.record.told().last(),
        Some(&Told::Dropped(volume.clone()))
    );
    assert!(place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))));
    assert!(engine.disk(&volume).is_none());
    assert!(!layers.join("v-0").exists() && !layers.join("v-1").exists());
    assert!(layers.join("w-0").exists());
    assert!(engine.settle(Duration::from_secs(1)));

    engine.drop_volume(&volume).expect("drop again");
    assert_eq!(
        place.record.told().last(),
        Some(&Told::Dropped(volume.clone()))
    );
    engine
        .drop_volume(&VolumeName::from("nothing"))
        .expect("drop what is not there");

    model.check(&engine.warm(&volume).expect("warm again on this worker"));
    engine.drop_volume(&volume).expect("drop");
    place
        .record
        .put("v", size, &["v-0"], Some("v-1"), Some("worker-1"));
    let other = place.worker("worker-1");
    model.check(&other.warm(&volume).expect("warm on another worker"));
}

#[test]
fn a_kept_state_is_fetched_whole_on_another_worker_and_kept_only_once() {
    let place = Place::small();
    let point = PointId::from("p1");
    let state = pattern(61, 9 * MIB as usize + 77);
    let engine = place.worker("worker-0");
    engine.keep_state(&point, &state).expect("keep");
    assert!(place.record.told().contains(&Told::Kept(point.clone())));
    assert_eq!(place.record.sealed(&AnyLayer::State(point.clone())), 3);
    engine
        .keep_state(&point, &state)
        .expect("keep the same again");
    assert_eq!(place.record.sealed(&AnyLayer::State(point.clone())), 3);
    assert!(matches!(
        engine.keep_state(&point, b"another"),
        Err(EngineError::Invalid(_))
    ));

    let other = place.worker("worker-1");
    assert_eq!(other.fetch_state(&point).expect("fetch"), state);
    assert!(place.record.told().contains(&Told::Fetched {
        point: point.clone(),
        state: state.clone(),
    }));
    assert!(matches!(
        other.fetch_state(&PointId::from("p2")),
        Err(EngineError::NotWhole(_))
    ));
}

struct Source {
    pages: Vec<Pages>,
    memory: Vec<u8>,
    fail_after: Option<u64>,
    reads: AtomicU64,
}

impl PageSource for Source {
    fn pages(&self) -> Vec<Pages> {
        self.pages.clone()
    }

    fn read(&self, from: u64, into: &mut [u8]) -> std::io::Result<()> {
        let count = self.reads.fetch_add(into.len() as u64, Ordering::SeqCst);
        if self.fail_after.is_some_and(|limit| count >= limit) {
            return Err(std::io::Error::other("the module went away"));
        }
        into.copy_from_slice(&self.memory[from as usize..from as usize + into.len()]);
        Ok(())
    }
}

struct Sink {
    memory: Mutex<Vec<u8>>,
    written: Mutex<Vec<(u64, u64)>>,
    finished: AtomicBool,
}

impl PageSink for Sink {
    fn write(&self, from: u64, data: &[u8]) -> std::io::Result<()> {
        self.memory.lock().expect("sink")[from as usize..from as usize + data.len()]
            .copy_from_slice(data);
        self.written
            .lock()
            .expect("sink")
            .push((from, data.len() as u64));
        Ok(())
    }

    fn finish(&self) -> std::io::Result<()> {
        self.finished.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn a_layer_of_memory_goes_into_the_pool_and_comes_back_whole() {
    let place = Place::small();
    let size = 160 * MIB;
    let memory = pattern(77, size as usize);
    let pages = vec![
        Pages {
            from: Bytes(0),
            size: Bytes(4096),
        },
        Pages {
            from: Bytes(3 * 4096),
            size: Bytes(5 * MIB + 8192),
        },
        Pages {
            from: Bytes(20 * MIB),
            size: Bytes(100 * MIB),
        },
        Pages {
            from: Bytes(size - 4096),
            size: Bytes(4096),
        },
    ];
    let layer = MemoryLayerName::try_from("point-1").expect("a name");
    let engine = place.worker("worker-0");
    let failing = Source {
        pages: pages.clone(),
        memory: memory.clone(),
        fail_after: Some(80 * MIB),
        reads: AtomicU64::new(0),
    };
    assert!(engine.save_memory(&layer, &failing).is_err());
    assert!(!place.record.whole(&AnyLayer::Memory(layer.clone())));
    let source = Source {
        pages: pages.clone(),
        memory: memory.clone(),
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    engine.save_memory(&layer, &source).expect("save");
    let total: u64 = pages.iter().map(|run| run.size.0).sum();
    let read = source.reads.load(Ordering::SeqCst);
    assert!(
        read < total,
        "the second save read {read} of {total} bytes: it did not carry on"
    );
    assert!(place.record.whole(&AnyLayer::Memory(layer.clone())));
    let other = place.worker("worker-1");
    let sink = Sink {
        memory: Mutex::new(vec![0; size as usize]),
        written: Mutex::new(Vec::new()),
        finished: AtomicBool::new(false),
    };
    other.bring_memory(&layer, &sink).expect("bring");
    assert!(sink.finished.load(Ordering::SeqCst));
    let brought = sink.memory.lock().expect("sink");
    for run in &pages {
        let range = run.from.0 as usize..(run.from.0 + run.size.0) as usize;
        assert!(brought[range.clone()] == memory[range], "a run differs");
    }
    let written: u64 = sink
        .written
        .lock()
        .expect("sink")
        .iter()
        .map(|(_, len)| len)
        .sum();
    assert_eq!(written, total);
    assert!(brought[4096..3 * 4096].iter().all(|byte| *byte == 0));
    let missing = MemoryLayerName::try_from("nothing").expect("a name");
    assert!(matches!(
        other.bring_memory(&missing, &sink),
        Err(EngineError::NoSuchLayer(_))
    ));
}

#[test]
fn an_imported_file_is_a_base_layer() {
    let place = Place::small();
    let size = 24 * MIB;
    let image = place.dir.path().join("image.ext4");
    let mut content = vec![0u8; size as usize];
    for (at, len) in [
        (0u64, 8192usize),
        (MIB + 512, 3 * 4096),
        (10 * MIB, 2 * MIB as usize),
    ] {
        content[at as usize..at as usize + len].copy_from_slice(&pattern(at, len));
    }
    std::fs::write(&image, &content).expect("an image");
    let engine = place.worker("worker-0");
    let imported = engine
        .import(&LayerName::from("image"), Path::new(&image))
        .expect("import");
    assert_eq!(imported.size, size);
    assert!(imported.data < 3 * MIB);
    assert!(
        place
            .record
            .whole(&AnyLayer::Disk(LayerName::from("image")))
    );
    place.record.put("v", size, &["image"], Some("v-0"), None);
    let other = place.worker("worker-1");
    let disk = other.warm(&VolumeName::from("v")).expect("warm");
    let mut model = Model { bytes: content };
    model.check(&disk);
    scribble(&mut model, &disk, 3, 100);
    model.check(&disk);
    place.record.put("w", size, &["image"], Some("w-0"), None);
    let local = engine
        .warm(&VolumeName::from("w"))
        .expect("warm where it was imported");
    let read_before = place.pool.read_bytes();
    let mut whole = vec![0; size as usize];
    local.read(0, &mut whole).expect("a read");
    assert_eq!(
        place.pool.read_bytes(),
        read_before,
        "the importing worker read the pool"
    );
}

fn counted(seed: u64, len: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(len);
    let mut value = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    while data.len() < len {
        value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
        data.extend_from_slice(&value.to_le_bytes());
    }
    data.truncate(len);
    data
}

fn uuid(text: &str) -> [u8; 16] {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    let mut out = [0; 16];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).expect("a uuid");
    }
    out
}

fn spread(mut times: Vec<Duration>) -> String {
    times.sort();
    format!(
        "min {:?} median {:?} max {:?} of {}",
        times[0],
        times[times.len() / 2],
        times[times.len() - 1],
        times.len()
    )
}

const LIMIT_BYTES: u64 = 16 << 30;
const LIMIT_TIME: Duration = Duration::from_secs(10);

struct Limited {
    pool: virtax_pool::PoolVolume,
    over_the_limit: bool,
    moved: AtomicU64,
    first: std::sync::OnceLock<Instant>,
    passed: AtomicBool,
}

impl Limited {
    fn admit(&self, bytes: u64) -> Result<(), virtax_storage::engine::PoolFailure> {
        let first = *self.first.get_or_init(Instant::now);
        let moved = self.moved.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let within = moved <= LIMIT_BYTES && first.elapsed() <= LIMIT_TIME;
        if within || self.over_the_limit {
            return Ok(());
        }
        self.passed.store(true, Ordering::Relaxed);
        Err(virtax_storage::engine::PoolFailure(format!(
            "the run passed its limit of {LIMIT_BYTES} bytes and {LIMIT_TIME:?} on the pool"
        )))
    }
}

impl PoolIo for Limited {
    fn size(&self) -> u64 {
        PoolIo::size(&self.pool)
    }

    fn block(&self) -> u32 {
        PoolIo::block(&self.pool)
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), virtax_storage::engine::PoolFailure> {
        self.admit(into.len() as u64)?;
        PoolIo::read(&self.pool, at, into)
    }

    fn write(&self, at: u64, data: &[u8]) -> Result<(), virtax_storage::engine::PoolFailure> {
        self.admit(data.len() as u64)?;
        PoolIo::write(&self.pool, at, data)
    }

    fn write_zeroes(&self, at: u64, len: u64) -> Result<(), virtax_storage::engine::PoolFailure> {
        self.admit(len)?;
        PoolIo::write_zeroes(&self.pool, at, len)
    }

    fn flush(&self) -> Result<(), virtax_storage::engine::PoolFailure> {
        self.admit(0)?;
        PoolIo::flush(&self.pool)
    }

    fn read_then(&self, at: u64, len: usize, done: virtax_storage::engine::ReadDone) {
        match self.admit(len as u64) {
            Ok(()) => PoolIo::read_then(&self.pool, at, len, done),
            Err(failure) => done(Err(failure)),
        }
    }

    fn write_then(&self, at: u64, data: Arc<[u8]>, done: virtax_storage::engine::WriteDone) {
        match self.admit(data.len() as u64) {
            Ok(()) => PoolIo::write_then(&self.pool, at, data, done),
            Err(failure) => done(Err(failure)),
        }
    }
}

#[test]
#[ignore = "needs the pool: run by worker/storage/try/engine-on-worker"]
fn on_the_pool() {
    let host_id = std::env::var("VIRTAX_ENGINE_HOST_ID").expect("VIRTAX_ENGINE_HOST_ID");
    let local = std::path::PathBuf::from(
        std::env::var("VIRTAX_ENGINE_LOCAL")
            .unwrap_or_else(|_| "/var/tmp/virtax-engine".to_owned()),
    );
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock")
        .as_secs();
    let gib = 1u64 << 30;
    let target = virtax_pool::Target {
        paths: (180..196)
            .map(|last| std::net::SocketAddr::from(([10, 248, 213, last], 4420)))
            .collect(),
        subsystem: "nqn.2024-08.com.vastdata:67d8742a-30d3-5c08-80df-405e43fae9a3:storage-test-32715:storage-test-32715-block".to_owned(),
        host_nqn: "nqn.2014-08.sh.latitude:id:sv-ogXka9ZxM0JdB".to_owned(),
        host_id: uuid(&host_id),
    };
    let volume = virtax_pool::PoolVolume::connect(&virtax_pool::Config {
        target,
        nguid: uuid("91cfa70d-b9f2-45d5-8c87-26d8c80e4e54"),
        connections: 8,
        timeout: Duration::from_secs(10),
    })
    .expect("storage-2");
    assert!(
        volume.size() >= 192 * gib,
        "storage-2 is {} bytes",
        volume.size()
    );
    println!(
        "storage-2: {} bytes in blocks of {}",
        volume.size(),
        volume.block()
    );
    let limited = Arc::new(Limited {
        pool: volume,
        over_the_limit: std::env::var("VIRTAX_ENGINE_OVER_THE_LIMIT")
            .is_ok_and(|over| over == "yes"),
        moved: AtomicU64::new(0),
        first: std::sync::OnceLock::new(),
        passed: AtomicBool::new(false),
    });
    let pool: Arc<dyn PoolIo> = Arc::clone(&limited) as Arc<dyn PoolIo>;
    let record = Record::range("storage-2", 64 * gib, 192 * gib, 64 * MIB);
    let worker = |node: &str| {
        Engine::new(EngineConfig {
            node: NodeName::from(node),
            local: local.join(node),
            pools: HashMap::from([(PoolName::from("storage-2"), Arc::clone(&pool))]),
            chunk: 16 * MIB,
            segment: 64 * MIB,
            cluster: record.view(node),
        })
        .expect("an engine")
    };
    let name = |what: &str| format!("try-{run}-{what}");
    let size = 8 * gib;
    let written = 1536 * MIB;
    record.put(&name("v"), size, &[], Some(&name("v-0")), None);
    let first = worker("worker-0");
    let disk = first.warm(&VolumeName::from(name("v"))).expect("warm");
    let started = Instant::now();
    for index in 0..written / MIB {
        disk.write(index * MIB, &counted(index, MIB as usize))
            .expect("a write");
    }
    let wrote = started.elapsed();
    disk.flush().expect("a flush");
    settle(&first);
    let pushed = started.elapsed();
    println!(
        "push: {} MiB written locally in {wrote:?}, all in the pool after {pushed:?}: {:.0} MiB/s",
        written / MIB,
        (written / MIB) as f64 / pushed.as_secs_f64()
    );
    let mut seed = run;
    let mut small = HashMap::new();
    let started = Instant::now();
    for _ in 0..20_000 {
        seed = next(seed);
        let at = (seed >> 20) % (written / 4096) * 4096;
        let data = counted(seed, 4096);
        disk.write(at, &data).expect("a write");
        small.insert(at, data);
    }
    settle(&first);
    println!(
        "push: 20000 writes of 4 KiB in the pool after {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    first
        .freeze(&VolumeName::from(name("v")), LayerName::from(name("v-1")))
        .expect("freeze");
    let froze = started.elapsed();
    settle(&first);
    println!(
        "freeze: {froze:?}; the frozen layer whole in the pool after {:?}",
        started.elapsed()
    );
    record.put(&name("c"), size, &[&name("v-0")], Some(&name("c-0")), None);
    let second = worker("worker-1");
    let started = Instant::now();
    let copy = second
        .warm(&VolumeName::from(name("c")))
        .expect("warm the copy");
    println!("warm: the copy's whole map in {:?}", started.elapsed());
    let expect = |at: u64, len: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut mib = at / MIB;
        while (out.len() as u64) < (at % MIB) + len as u64 {
            let mut data = counted(mib, MIB as usize);
            for block in (0..MIB).step_by(4096) {
                if let Some(small) = small.get(&(mib * MIB + block)) {
                    data[block as usize..block as usize + 4096].copy_from_slice(small);
                }
            }
            out.extend_from_slice(&data);
            mib += 1;
        }
        out.drain(..(at % MIB) as usize);
        out.truncate(len);
        out
    };
    let chunks = written / (16 * MIB);
    let mut firsts = Vec::new();
    let mut wholes = Vec::new();
    assert!(chunks >= 62, "the samples need 62 chunks written");
    for sample in 0..20u64 {
        seed = next(seed);
        let chunk = 2 + sample * 3;
        if sample % 2 == 0 {
            let at = chunk * 16 * MIB + (seed >> 24) % (16 * MIB / 4096) * 4096;
            let mut data = vec![0; 4096];
            let started = Instant::now();
            copy.read(at, &mut data).expect("a read");
            firsts.push(started.elapsed());
            assert!(data == expect(at, 4096), "4 KiB at {at} differ");
        } else {
            let at = chunk * 16 * MIB;
            let mut data = vec![0; (16 * MIB) as usize];
            let started = Instant::now();
            copy.read(at, &mut data).expect("a read");
            wholes.push(started.elapsed());
            assert!(data == expect(at, data.len()), "the chunk at {at} differs");
        }
    }
    println!(
        "read: the first 4 KiB of an unfetched chunk: {}",
        spread(firsts)
    );
    println!("read: a whole chunk of 16 MiB: {}", spread(wholes));
    let started = Instant::now();
    let mut data = vec![0; (256 * MIB) as usize];
    copy.read(gib, &mut data).expect("a read");
    let took = started.elapsed();
    assert!(data == expect(gib, data.len()));
    println!(
        "read: 256 MiB in order in {took:?}: {:.0} MiB/s",
        256.0 / took.as_secs_f64()
    );
    let memory_size = 256 * MIB;
    let memory = counted(run, memory_size as usize);
    let pages = vec![
        Pages {
            from: Bytes(0),
            size: Bytes(64 * MIB),
        },
        Pages {
            from: Bytes(100 * MIB),
            size: Bytes(memory_size - 100 * MIB),
        },
    ];
    let layer = MemoryLayerName::try_from(name("m").as_str()).expect("a name");
    let source = Source {
        pages: pages.clone(),
        memory: memory.clone(),
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    let started = Instant::now();
    first.save_memory(&layer, &source).expect("save");
    let saved = started.elapsed();
    let sink = Sink {
        memory: Mutex::new(vec![0; memory_size as usize]),
        written: Mutex::new(Vec::new()),
        finished: AtomicBool::new(false),
    };
    let started = Instant::now();
    second.bring_memory(&layer, &sink).expect("bring");
    let brought = started.elapsed();
    let total = memory_size - 36 * MIB;
    assert!(
        !limited.passed.load(Ordering::Relaxed),
        "the run passed its limit on the pool"
    );
    println!(
        "memory: {} MiB saved in {saved:?} ({:.0} MiB/s), brought in {brought:?} ({:.0} MiB/s)",
        total / MIB,
        (total / MIB) as f64 / saved.as_secs_f64(),
        (total / MIB) as f64 / brought.as_secs_f64()
    );
    let held = sink.memory.lock().expect("sink");
    for run in &pages {
        let range = run.from.0 as usize..(run.from.0 + run.size.0) as usize;
        assert!(held[range.clone()] == memory[range]);
    }
    drop(held);
    first.stop();
    second.stop();
    drop((first, second));
    std::fs::remove_dir_all(&local).expect("the local directory removed");
    println!(
        "on the pool: done, {} MiB moved in {:?}",
        limited.moved.load(Ordering::Relaxed) / MIB,
        limited
            .first
            .get()
            .map(Instant::elapsed)
            .unwrap_or_default()
    );
}

fn word(seed: u64, index: u64) -> u64 {
    let mut value = seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn fill(seed: u64, from: u64, into: &mut [u8]) {
    for (index, bytes) in into.chunks_mut(8).enumerate() {
        let value = word(seed, from / 8 + index as u64).to_le_bytes();
        bytes.copy_from_slice(&value[..bytes.len()]);
    }
}

struct Made {
    seed: u64,
    pages: Vec<Pages>,
}

impl PageSource for Made {
    fn pages(&self) -> Vec<Pages> {
        self.pages.clone()
    }

    fn read(&self, from: u64, into: &mut [u8]) -> std::io::Result<()> {
        fill(self.seed, from, into);
        Ok(())
    }
}

struct Nowhere;

impl PageSink for Nowhere {
    fn write(&self, _: u64, data: &[u8]) -> std::io::Result<()> {
        std::hint::black_box(data);
        Ok(())
    }

    fn finish(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn every(extent: u64, run: u64, stride: u64) -> Vec<Pages> {
    (0..extent / stride)
        .map(|index| Pages {
            from: Bytes(index * stride),
            size: Bytes(run),
        })
        .collect()
}

fn rate(bytes: u64, took: Duration) -> String {
    format!("{:.2} GB/s", bytes as f64 / took.as_secs_f64() / 1e9)
}

#[test]
#[ignore = "needs the pool and the host module: run by worker/storage/try/bring-on-worker"]
fn bring_on_the_pool() {
    let host_id = std::env::var("VIRTAX_ENGINE_HOST_ID").expect("VIRTAX_ENGINE_HOST_ID");
    let local = std::path::PathBuf::from(
        std::env::var("VIRTAX_ENGINE_LOCAL")
            .unwrap_or_else(|_| "/var/tmp/virtax-engine".to_owned()),
    );
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock")
        .as_secs();
    let gib = 1u64 << 30;
    let connections = std::env::var("VIRTAX_ENGINE_CONNECTIONS")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(8);
    let volume = virtax_pool::PoolVolume::connect(&virtax_pool::Config {
        target: virtax_pool::Target {
            paths: (180..196)
                .map(|last| std::net::SocketAddr::from(([10, 248, 213, last], 4420)))
                .collect(),
            subsystem: "nqn.2024-08.com.vastdata:67d8742a-30d3-5c08-80df-405e43fae9a3:storage-test-32715:storage-test-32715-block".to_owned(),
            host_nqn: "nqn.2014-08.sh.latitude:id:sv-ogXka9ZxM0JdB".to_owned(),
            host_id: uuid(&host_id),
        },
        nguid: uuid("91cfa70d-b9f2-45d5-8c87-26d8c80e4e54"),
        connections,
        timeout: Duration::from_secs(10),
    })
    .expect("storage-2");
    let limited = Arc::new(Limited {
        pool: volume.clone(),
        over_the_limit: std::env::var("VIRTAX_ENGINE_OVER_THE_LIMIT")
            .is_ok_and(|over| over == "yes"),
        moved: AtomicU64::new(0),
        first: std::sync::OnceLock::new(),
        passed: AtomicBool::new(false),
    });
    let pool: Arc<dyn PoolIo> = Arc::clone(&limited) as Arc<dyn PoolIo>;
    let record = Record::range("storage-2", 64 * gib, 192 * gib, 64 * MIB);
    let worker = |node: &str| {
        Engine::new(EngineConfig {
            node: NodeName::from(node),
            local: local.join(node),
            pools: HashMap::from([(PoolName::from("storage-2"), Arc::clone(&pool))]),
            chunk: 16 * MIB,
            segment: 64 * MIB,
            cluster: record.view(node),
        })
        .expect("an engine")
    };
    let extent = 2 * gib;
    let chain = [
        ("base", every(extent, MIB, MIB + 256 * 1024)),
        ("one", every(extent, 64 * 1024, 320 * 1024)),
        ("two", every(extent, 16 * 1024, 128 * 1024)),
        ("three", every(extent, 4096, 64 * 1024)),
    ];
    let layers: Vec<(MemoryLayerName, Made, u64)> = chain
        .iter()
        .enumerate()
        .map(|(index, (what, pages))| {
            let name =
                MemoryLayerName::try_from(format!("try-{run}-{what}").as_str()).expect("a name");
            let bytes = pages.iter().map(|run| run.size.0).sum();
            let made = Made {
                seed: run + index as u64,
                pages: pages.clone(),
            };
            (name, made, bytes)
        })
        .collect();
    let total: u64 = layers.iter().map(|layer| layer.2).sum();
    for (name, made, bytes) in &layers {
        println!(
            "layer {name}: {} runs, {} MiB",
            made.pages.len(),
            bytes / MIB
        );
    }
    let saver = worker("saver");
    let started = Instant::now();
    thread::scope(|scope| {
        for (name, made, _) in &layers {
            let saver = &saver;
            scope.spawn(move || saver.save_memory(name, made).expect("save"));
        }
    });
    println!(
        "save: {} MiB of 4 layers at once in {:?}: {}",
        total / MIB,
        started.elapsed(),
        rate(total, started.elapsed())
    );
    let bringer = worker("bringer");
    let control = virtax_host_module::Control::open().expect("the module's control device");
    let module = virtax_storage::memory::module();
    let into_module = |suffix: &str| -> Duration {
        let names: Vec<MemoryLayerName> = layers
            .iter()
            .map(|(name, _, _)| {
                let received =
                    MemoryLayerName::try_from(format!("{name}{suffix}").as_str()).expect("a name");
                control
                    .receive(&received, Bytes(extent))
                    .expect("receive")
                    .expect("a new layer");
                received
            })
            .collect();
        let started = Instant::now();
        thread::scope(|scope| {
            for ((name, _, _), received) in layers.iter().zip(&names) {
                let (bringer, module) = (&bringer, &module);
                scope.spawn(move || {
                    let sink = module.incoming(received).expect("incoming");
                    bringer.bring_memory(name, sink.as_ref()).expect("bring");
                });
            }
        });
        let took = started.elapsed();
        let storage = virtax_host_module::Storage::open().expect("the module's storage device");
        for ((_, made, _), received) in layers.iter().zip(&names) {
            let outgoing = storage
                .outgoing(received)
                .expect("outgoing")
                .expect("a layer");
            let mut seed = made.seed;
            for _ in 0..32 {
                seed = next(seed);
                let run = made.pages[(seed >> 20) as usize % made.pages.len()];
                let mut held = vec![0; run.size.0.min(256 * 1024) as usize];
                outgoing.read(run.from.0, &mut held).expect("a read out");
                let mut expected = vec![0; held.len()];
                fill(made.seed, run.from.0, &mut expected);
                assert!(held == expected, "{received} differs at {}", run.from.0);
            }
        }
        for received in &names {
            control
                .forget(received)
                .expect("forget")
                .expect("forgotten");
        }
        took
    };
    let took = into_module("-a");
    println!(
        "bring: 4 layers into the module, {} MiB in {took:?}: {}",
        total / MIB,
        rate(total, took)
    );
    let started = Instant::now();
    thread::scope(|scope| {
        for (name, _, _) in &layers {
            let bringer = &bringer;
            scope.spawn(move || bringer.bring_memory(name, &Nowhere).expect("bring"));
        }
    });
    let took = started.elapsed();
    println!(
        "bring: 4 layers into nothing (no copy), {} MiB in {took:?}: {}",
        total / MIB,
        rate(total, took)
    );
    for (name, _, bytes) in &layers {
        let started = Instant::now();
        bringer.bring_memory(name, &Nowhere).expect("bring");
        let took = started.elapsed();
        println!(
            "bring: {name} alone into nothing, {} MiB in {took:?}: {}",
            bytes / MIB,
            rate(*bytes, took)
        );
    }
    let segments: Vec<(u64, u64)> = {
        let state = record.state.lock().expect("record");
        state
            .segments
            .iter()
            .filter(|segment| matches!(segment.layer(), Some(AnyLayer::Memory(_))))
            .map(|segment| (segment.at + 4096, 64 * MIB - 4096))
            .collect()
    };
    let read_bytes: u64 = segments.iter().map(|(_, len)| len).sum();
    let started = Instant::now();
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut commands = segments.iter().flat_map(|&(at, len)| {
        (0..len)
            .step_by(MIB as usize)
            .map(move |offset| (at + offset, (len - offset).min(MIB)))
    });
    let mut in_flight = 0;
    loop {
        while in_flight < 1024 {
            let Some((at, len)) = commands.next() else {
                break;
            };
            let sender = sender.clone();
            volume.read_then(at, len as usize, move |read| {
                let _ = sender.send(read.map(|data| data.len()));
            });
            in_flight += 1;
        }
        if in_flight == 0 {
            break;
        }
        receiver.recv().expect("a read").expect("read");
        in_flight -= 1;
    }
    let took = started.elapsed();
    println!(
        "pool: the layers' {} segments read whole with virtax-pool, 1024 MiB in flight, {} MiB in {took:?}: {}",
        segments.len(),
        read_bytes / MIB,
        rate(read_bytes, took)
    );
    for writers in [1usize, 8] {
        let names: Vec<MemoryLayerName> = layers
            .iter()
            .map(|(name, _, _)| {
                let received = MemoryLayerName::try_from(format!("{name}-w{writers}").as_str())
                    .expect("a name");
                control
                    .receive(&received, Bytes(extent))
                    .expect("receive")
                    .expect("a new layer");
                received
            })
            .collect();
        let piece = vec![0x5au8; MIB as usize];
        let sinks: Vec<Box<dyn PageSink>> = names
            .iter()
            .map(|received| module.incoming(received).expect("incoming"))
            .collect();
        let started = Instant::now();
        thread::scope(|scope| {
            for ((_, made, _), sink) in layers.iter().zip(&sinks) {
                let next_run = Arc::new(AtomicU64::new(0));
                for _ in 0..writers {
                    let (sink, next_run, piece, made) =
                        (sink.as_ref(), Arc::clone(&next_run), &piece, made);
                    scope.spawn(move || {
                        loop {
                            let index = next_run.fetch_add(64, Ordering::Relaxed) as usize;
                            if index >= made.pages.len() {
                                return;
                            }
                            for run in &made.pages[index..(index + 64).min(made.pages.len())] {
                                let mut done = 0;
                                while done < run.size.0 {
                                    let len = (run.size.0 - done).min(MIB);
                                    sink.write(run.from.0 + done, &piece[..len as usize])
                                        .expect("a write");
                                    done += len;
                                }
                            }
                        }
                    });
                }
            }
        });
        let took = started.elapsed();
        println!(
            "copy: the same pages written into the module alone, {writers} writer(s) a layer, {} MiB in {took:?}: {}",
            total / MIB,
            rate(total, took)
        );
        drop(sinks);
        for received in &names {
            control
                .forget(received)
                .expect("forget")
                .expect("forgotten");
        }
    }
    let took = into_module("-b");
    println!(
        "bring: 4 layers into the module again, {} MiB in {took:?}: {}",
        total / MIB,
        rate(total, took)
    );
    assert!(
        !limited.passed.load(Ordering::Relaxed),
        "the run passed its limit on the pool"
    );
    saver.stop();
    bringer.stop();
    drop((saver, bringer));
    std::fs::remove_dir_all(&local).expect("the local directory removed");
    println!(
        "bring on the pool: done, {} MiB moved",
        limited.moved.load(Ordering::Relaxed) / MIB
    );
}
