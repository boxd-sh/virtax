//! A pool an earlier engine wrote reads back byte for byte with this one: a
//! frozen layer of a disk, a live layer's log with a checkpoint, a layer of
//! memory and a point's state. Each directory under tests/golden is named for
//! the commit whose engine wrote it, with `write_a_golden_pool`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use virtax_machine::Bytes;
use virtax_storage::engine::{
    AnyLayer, Asking, Chain, Cluster, Engine, EngineConfig, FilePool, LayerName, MemoryLayerName,
    NoSuchLayer, NoSuchPoint, NoSuchVolume, NodeName, PageSink, PageSource, Pages, PointId,
    PoolFull, PoolIo, PoolName, Segment, Told, Use, Volume, VolumeName,
};

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const POOL: u64 = 64 * MIB;
const SEGMENT: u64 = 256 * KIB;
const CHUNK: u64 = 64 * KIB;
const SIZE: u64 = 4 * MIB;
const MEMORY: u64 = 2 * MIB;
const SECTOR: u64 = 512;
const POOL_NAME: &str = "pool-golden";
const VOLUME: &str = "golden";
const FROZEN: &str = "golden-0";
const LIVE: &str = "golden-1";
const LAYER_OF_MEMORY: &str = "golden-memory";
const POINT: &str = "golden-point";

fn next(seed: u64) -> u64 {
    seed.wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407)
}

/// Bytes for `len` bytes at `at`: each sector starts with 32 bytes of its own,
/// from `seed` and where it is, and the rest of it is zeros.
fn sectors(seed: u64, at: u64, len: u64) -> Vec<u8> {
    let mut bytes = vec![0; len as usize];
    for (index, sector) in bytes.chunks_mut(SECTOR as usize).enumerate() {
        let mut state = next(seed ^ (at + index as u64 * SECTOR).wrapping_mul(0x9e37_79b9));
        for byte in sector.iter_mut().take(32) {
            state = next(state);
            *byte = (state >> 56) as u8 | 1;
        }
    }
    bytes
}

enum Write {
    Bytes(u64, Vec<u8>),
    Zeros(u64, u64),
}

fn writes(seed: u64, count: usize) -> Vec<Write> {
    let mut state = seed;
    (0..count)
        .map(|index| {
            state = next(state);
            let len = ((state >> 40) % 32 + 1) * SECTOR;
            let at = (state >> 9) % ((SIZE - len) / SECTOR + 1) * SECTOR;
            match index % 13 {
                12 => Write::Zeros(at, len),
                _ => Write::Bytes(at, sectors(state, at, len)),
            }
        })
        .collect()
}

fn frozen_writes() -> Vec<Write> {
    let mut all = vec![Write::Bytes(0, sectors(1, 0, 256 * KIB))];
    all.extend(writes(2, 120));
    all
}

fn live_writes() -> Vec<Write> {
    writes(3, 500)
}

fn applied(model: &mut [u8], writes: &[Write]) {
    for write in writes {
        match write {
            Write::Bytes(at, data) => {
                model[*at as usize..*at as usize + data.len()].copy_from_slice(data);
            }
            Write::Zeros(at, len) => model[*at as usize..(*at + *len) as usize].fill(0),
        }
    }
}

fn memory() -> (Vec<Pages>, Vec<u8>) {
    let pages = vec![
        Pages {
            from: Bytes(0),
            size: Bytes(4096),
        },
        Pages {
            from: Bytes(3 * 4096),
            size: Bytes(256 * KIB + 8192),
        },
        Pages {
            from: Bytes(MIB),
            size: Bytes(512 * KIB),
        },
        Pages {
            from: Bytes(MEMORY - 4096),
            size: Bytes(4096),
        },
    ];
    let mut memory = vec![0; MEMORY as usize];
    for run in &pages {
        let (from, size) = (run.from.0, run.size.0);
        memory[from as usize..(from + size) as usize].copy_from_slice(&sectors(5, from, size));
    }
    (pages, memory)
}

fn state() -> Vec<u8> {
    sectors(6, 0, 40 * KIB + 3 * SECTOR)
}

struct Kept {
    volumes: HashMap<VolumeName, Volume>,
    segments: Vec<Segment>,
}

#[derive(Clone)]
struct Record {
    kept: Arc<Mutex<Kept>>,
}

impl Record {
    fn fresh() -> Self {
        let segments = (0..POOL / SEGMENT)
            .map(|index| Segment {
                on: PoolName::from(POOL_NAME),
                at: index * SEGMENT,
                usage: Use::Free,
            })
            .collect();
        Self {
            kept: Arc::new(Mutex::new(Kept {
                volumes: HashMap::new(),
                segments,
            })),
        }
    }

    fn put(&self, name: &str, frozen: &[&str], live: &str, open: &str) {
        let volume = Volume {
            name: VolumeName::from(name),
            size: SIZE,
            chain: Chain {
                frozen: frozen.iter().map(|layer| LayerName::from(*layer)).collect(),
                live: Some(LayerName::from(live)),
            },
            open: Some(NodeName::from(open)),
            left: None,
        };
        self.kept
            .lock()
            .expect("record")
            .volumes
            .insert(volume.name.clone(), volume);
    }

    fn whole(&self, layer: &AnyLayer) -> bool {
        self.kept.lock().expect("record").segments.iter().any(
            |segment| matches!(&segment.usage, Use::Sealed { layer: sealed } if sealed == layer),
        )
    }

    fn written(&self) -> String {
        let kept = self.kept.lock().expect("record");
        let mut lines = Vec::new();
        for segment in &kept.segments {
            let usage = match &segment.usage {
                Use::Free => "free".to_owned(),
                Use::Held { by, layer } => format!("held {} {}", by.as_str(), layer_words(layer)),
                Use::Sealed { layer } => format!("sealed {}", layer_words(layer)),
            };
            lines.push(format!(
                "segment {} {} {usage}",
                segment.on.as_str(),
                segment.at
            ));
        }
        let mut volumes: Vec<&Volume> = kept.volumes.values().collect();
        volumes.sort_by(|one, other| one.name.as_str().cmp(other.name.as_str()));
        for volume in volumes {
            let frozen: Vec<&str> = volume.chain.frozen.iter().map(LayerName::as_str).collect();
            lines.push(format!(
                "volume {} {} {}",
                volume.name.as_str(),
                volume.size,
                frozen.join(",")
            ));
        }
        lines.join("\n") + "\n"
    }

    fn read(text: &str) -> Self {
        let record = Self::fresh();
        let mut segments = Vec::new();
        for line in text.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.as_slice() {
                ["segment", on, at, rest @ ..] => {
                    let usage = match rest {
                        ["free"] => Use::Free,
                        ["held", by, kind, name] => Use::Held {
                            by: NodeName::from(*by),
                            layer: layer_of(kind, name),
                        },
                        ["sealed", kind, name] => Use::Sealed {
                            layer: layer_of(kind, name),
                        },
                        _ => panic!("a segment line the guard cannot read: {line}"),
                    };
                    segments.push(Segment {
                        on: PoolName::from(*on),
                        at: at.parse().expect("a place"),
                        usage,
                    });
                }
                ["volume", ..] => {}
                _ => panic!("a line the guard cannot read: {line}"),
            }
        }
        record.kept.lock().expect("record").segments = segments;
        record
    }
}

fn layer_words(layer: &AnyLayer) -> String {
    match layer {
        AnyLayer::Disk(layer) => format!("disk {}", layer.as_str()),
        AnyLayer::Memory(layer) => format!("memory {}", layer.as_str()),
        AnyLayer::State(point) => format!("state {}", point.as_str()),
    }
}

fn layer_of(kind: &str, name: &str) -> AnyLayer {
    match kind {
        "disk" => AnyLayer::Disk(LayerName::from(name)),
        "memory" => AnyLayer::Memory(MemoryLayerName::try_from(name).expect("a name")),
        "state" => AnyLayer::State(PointId::from(name)),
        _ => panic!("no kind of layer is called {kind}"),
    }
}

struct View {
    node: NodeName,
    record: Record,
}

impl View {
    fn of(&self, wanted: &AnyLayer) -> Vec<Segment> {
        self.record
            .kept
            .lock()
            .expect("record")
            .segments
            .iter()
            .filter(|segment| segment.layer() == Some(wanted))
            .cloned()
            .collect()
    }
}

impl Cluster for View {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        let kept = self.record.kept.lock().expect("record");
        let found = kept
            .volumes
            .get(volume)
            .cloned()
            .ok_or(Asking::No(NoSuchVolume {
                volume: volume.clone(),
            }))?;
        let segments = kept
            .segments
            .iter()
            .filter(|segment| segment.usage != Use::Free)
            .cloned()
            .collect();
        Ok((found, segments))
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        let mut kept = self.record.kept.lock().expect("record");
        let free = kept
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
        let segments = self.of(&AnyLayer::Memory(layer.clone()));
        if segments.is_empty() {
            return Err(Asking::No(NoSuchLayer {
                layer: layer.clone(),
            }));
        }
        Ok(segments)
    }

    fn state(&self, point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        Ok(self.of(&AnyLayer::State(point.clone())))
    }

    fn place(&self, on: &PoolName, at: u64) -> Result<Vec<Segment>, String> {
        let kept = self.record.kept.lock().expect("record");
        Ok(kept
            .segments
            .iter()
            .filter(|segment| segment.on == *on && segment.at == at)
            .filter(|segment| segment.usage != Use::Free)
            .cloned()
            .collect())
    }

    fn tell(&self, told: Told) {
        let sealing = match &told {
            Told::Whole { layer, .. } => Some(layer.clone()),
            Told::Kept { point, .. } => Some(AnyLayer::State(point.clone())),
            _ => None,
        };
        if let Some(layer) = sealing {
            let mut kept = self.record.kept.lock().expect("record");
            for segment in &mut kept.segments {
                if segment.layer() == Some(&layer) {
                    segment.usage = Use::Sealed {
                        layer: layer.clone(),
                    };
                }
            }
        }
    }
}

fn engine(record: &Record, pool: &Arc<FilePool>, local: &Path, node: &str) -> Arc<Engine> {
    let pools: HashMap<PoolName, Arc<dyn PoolIo>> = HashMap::from([(
        PoolName::from(POOL_NAME),
        Arc::clone(pool) as Arc<dyn PoolIo>,
    )]);
    Engine::new(EngineConfig {
        node: NodeName::from(node),
        local: local.join(node),
        pools,
        chunk: CHUNK,
        segment: SEGMENT,
        cluster: Arc::new(View {
            node: NodeName::from(node),
            record: record.clone(),
        }),
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine")
}

struct Source {
    pages: Vec<Pages>,
    memory: Vec<u8>,
}

impl PageSource for Source {
    fn pages(&self) -> Vec<Pages> {
        self.pages.clone()
    }

    fn read(&self, from: u64, into: &mut [u8]) -> std::io::Result<()> {
        into.copy_from_slice(&self.memory[from as usize..from as usize + into.len()]);
        Ok(())
    }
}

struct Sink {
    memory: Mutex<Vec<u8>>,
    finished: AtomicBool,
}

impl PageSink for Sink {
    fn write(&self, from: u64, data: &[u8]) -> std::io::Result<()> {
        self.memory.lock().expect("sink")[from as usize..from as usize + data.len()]
            .copy_from_slice(data);
        Ok(())
    }

    fn finish(&self) -> std::io::Result<()> {
        self.finished.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// The pool's bytes as the golden keeps them: each run of zeros as its
/// length, and each run of other bytes as its length and the bytes.
fn packed(pool: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < pool.len() {
        let zeros = pool[at..].iter().take_while(|byte| **byte == 0).count();
        at += zeros;
        let mut end = at;
        while end < pool.len() && !pool[end..].iter().take(64).all(|byte| *byte == 0) {
            end += 1;
        }
        out.extend_from_slice(&(zeros as u64).to_le_bytes());
        out.extend_from_slice(&((end - at) as u64).to_le_bytes());
        out.extend_from_slice(&pool[at..end]);
        at = end;
    }
    out
}

fn unpacked(packed: &[u8], size: u64) -> Vec<u8> {
    let mut pool = Vec::with_capacity(size as usize);
    let mut at = 0;
    let number =
        |at: usize| u64::from_le_bytes(packed[at..at + 8].try_into().expect("eight bytes"));
    while at < packed.len() {
        let zeros = number(at) as usize;
        let bytes = number(at + 8) as usize;
        pool.resize(pool.len() + zeros, 0);
        pool.extend_from_slice(&packed[at + 16..at + 16 + bytes]);
        at += 16 + bytes;
    }
    assert_eq!(
        pool.len() as u64,
        size,
        "the golden pool unpacks to its size"
    );
    pool
}

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

#[test]
#[ignore = "writes a golden pool into VIRTAX_GOLDEN_OUT; run it against the engine of the commit it is named for"]
fn write_a_golden_pool() {
    let out = PathBuf::from(
        std::env::var("VIRTAX_GOLDEN_OUT").expect("VIRTAX_GOLDEN_OUT names a directory"),
    );
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("pool");
    let pool = Arc::new(FilePool::create(&path, POOL, 512).expect("a file pool"));
    let record = Record::fresh();
    record.put(VOLUME, &[], FROZEN, "worker-0");
    let engine = engine(&record, &pool, directory.path(), "worker-0");
    let disk = engine.warm(&VolumeName::from(VOLUME)).expect("warm");
    let write = |writes: &[Write]| {
        for write in writes {
            match write {
                Write::Bytes(at, data) => disk.write(*at, data).expect("a write"),
                Write::Zeros(at, len) => disk.write_zeroes(*at, *len).expect("write zeroes"),
            }
        }
        disk.flush().expect("a flush");
    };
    write(&frozen_writes());
    engine
        .freeze(&VolumeName::from(VOLUME), LayerName::from(LIVE))
        .expect("freeze");
    record.put(VOLUME, &[FROZEN], LIVE, "worker-0");
    write(&live_writes());
    assert!(engine.settle(Duration::from_secs(60)), "the engine settles");
    assert!(
        record.whole(&AnyLayer::Disk(LayerName::from(FROZEN))),
        "the frozen layer is whole in the pool"
    );
    let stats = engine
        .log_stats(&LayerName::from(LIVE))
        .expect("the live layer");
    assert!(
        stats.checkpoint > 4096,
        "the live log has a checkpoint: {stats:?}"
    );
    let (pages, memory) = memory();
    let layer = MemoryLayerName::try_from(LAYER_OF_MEMORY).expect("a name");
    engine
        .save_memory(&layer, &Source { pages, memory })
        .expect("the layer of memory is saved");
    engine
        .keep_state(&PointId::from(POINT), &state())
        .expect("the state is kept");
    assert!(engine.settle(Duration::from_secs(60)), "the engine settles");
    let _ = engine.stop();
    drop(disk);
    drop(engine);
    std::fs::create_dir_all(&out).expect("the golden directory");
    std::fs::write(out.join("record"), record.written()).expect("the record is written");
    let bytes = std::fs::read(&path).expect("the pool reads");
    std::fs::write(out.join("pool"), packed(&bytes)).expect("the pool is written");
    println!("a golden pool is in {}", out.display());
}

#[test]
fn every_golden_pool_reads_back_byte_for_byte() {
    let mut pools: Vec<PathBuf> = std::fs::read_dir(golden())
        .expect("tests/golden is there")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.join("record").exists())
        .collect();
    pools.sort();
    assert!(!pools.is_empty(), "there is a golden pool");
    for golden in pools {
        reads_back(&golden);
    }
}

fn reads_back(golden: &Path) {
    let named = golden
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("?")
        .to_owned();
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("pool");
    let pool = Arc::new(FilePool::create(&path, POOL, 512).expect("a file pool"));
    let bytes = unpacked(
        &std::fs::read(golden.join("pool")).expect("the golden pool"),
        POOL,
    );
    for (index, chunk) in bytes.chunks(MIB as usize).enumerate() {
        if chunk.iter().any(|byte| *byte != 0) {
            pool.write(index as u64 * MIB, chunk)
                .expect("the pool is written");
        }
    }
    let record = Record::read(&std::fs::read_to_string(golden.join("record")).expect("the record"));
    record.put(VOLUME, &[FROZEN], LIVE, "worker-9");
    record.put("copy", &[FROZEN], "copy-0", "worker-9");
    let engine = engine(&record, &pool, directory.path(), "worker-9");

    let mut frozen = vec![0; SIZE as usize];
    applied(&mut frozen, &frozen_writes());
    let copy = engine
        .warm(&VolumeName::from("copy"))
        .expect("warm a copy of the frozen layer");
    let mut read = vec![0; SIZE as usize];
    copy.read(0, &mut read).expect("a read");
    assert!(
        read == frozen,
        "{named}: the frozen layer reads back other bytes"
    );

    let mut live = frozen.clone();
    applied(&mut live, &live_writes());
    let disk = engine
        .warm(&VolumeName::from(VOLUME))
        .expect("warm the volume with its live layer");
    let stats = engine
        .log_stats(&LayerName::from(LIVE))
        .expect("the live layer");
    assert!(
        stats.replayed_from > 4096,
        "{named}: the live log is read from its checkpoint: {stats:?}"
    );
    disk.read(0, &mut read).expect("a read");
    assert!(
        read == live,
        "{named}: the live layer reads back other bytes"
    );

    let (_, memory) = memory();
    let sink = Sink {
        memory: Mutex::new(vec![0; MEMORY as usize]),
        finished: AtomicBool::new(false),
    };
    engine
        .bring_memory(
            &MemoryLayerName::try_from(LAYER_OF_MEMORY).expect("a name"),
            &sink,
        )
        .expect("the layer of memory is brought");
    assert!(sink.finished.load(Ordering::SeqCst));
    assert!(
        *sink.memory.lock().expect("sink") == memory,
        "{named}: the layer of memory comes back other bytes"
    );

    let kept = engine
        .fetch_state(&PointId::from(POINT))
        .expect("the state is fetched");
    assert!(
        kept == state(),
        "{named}: the point's state comes back other bytes"
    );
    let _ = engine.stop();
}
