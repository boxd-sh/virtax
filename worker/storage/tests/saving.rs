//! A save of a layer of memory says how far it has come while it goes on,
//! and a layer of memory or a point's state is told whole only once every
//! other place the cluster holds by this worker for it is given back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use virtax_machine::Bytes;
use virtax_storage::engine::{
    AnyLayer, Asking, Cluster, Engine, EngineConfig, FilePool, MemoryLayerName, NoSuchLayer,
    NoSuchPoint, NoSuchVolume, NodeName, PageSource, Pages, PointId, PoolFull, PoolIo, PoolName,
    Segment, Told, Use, Volume, VolumeName,
};

const MIB: u64 = 1 << 20;
const SEGMENT: u64 = 64 * MIB;
const POOL: u64 = 1024 * MIB;
const POOL_NAME: &str = "pool-saving";

#[derive(Default)]
struct Record {
    segments: Mutex<Vec<Segment>>,
    told: Mutex<Vec<Told>>,
    /// At the next grant the cluster holds one more place for the layer whose
    /// answer never comes here, as when the worker was started again between
    /// the grant's agreement and its answer.
    lose_one: std::sync::atomic::AtomicBool,
}

struct View(Arc<Record>, NodeName);

impl Cluster for View {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        Err(Asking::No(NoSuchVolume {
            volume: volume.clone(),
        }))
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        let mut segments = self.0.segments.lock().expect("record");
        let free = segments
            .iter_mut()
            .find(|segment| segment.usage == Use::Free)
            .ok_or(Asking::No(PoolFull))?;
        free.usage = Use::Held {
            by: self.1.clone(),
            layer: layer.clone(),
        };
        let given = free.clone();
        if self
            .0
            .lose_one
            .swap(false, std::sync::atomic::Ordering::SeqCst)
            && let Some(lost) = segments
                .iter_mut()
                .find(|segment| segment.usage == Use::Free)
        {
            lost.usage = Use::Held {
                by: self.1.clone(),
                layer,
            };
        }
        Ok(given)
    }

    fn layer(&self, layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        let wanted = AnyLayer::Memory(layer.clone());
        let segments: Vec<Segment> = self
            .0
            .segments
            .lock()
            .expect("record")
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
        let wanted = AnyLayer::State(point.clone());
        Ok(self
            .0
            .segments
            .lock()
            .expect("record")
            .iter()
            .filter(|segment| segment.layer() == Some(&wanted))
            .cloned()
            .collect())
    }

    fn place(&self, on: &PoolName, at: u64) -> Result<Vec<Segment>, String> {
        Ok(self
            .0
            .segments
            .lock()
            .expect("record")
            .iter()
            .filter(|segment| segment.on == *on && segment.at == at)
            .filter(|segment| segment.usage != Use::Free)
            .cloned()
            .collect())
    }

    fn tell(&self, told: Told) {
        let sealed = match &told {
            Told::Whole { layer, .. } => Some(layer.clone()),
            Told::Kept { point, .. } => Some(AnyLayer::State(point.clone())),
            _ => None,
        };
        if let Some(layer) = sealed {
            for segment in self.0.segments.lock().expect("record").iter_mut() {
                if segment.layer() == Some(&layer) {
                    segment.usage = Use::Sealed {
                        layer: layer.clone(),
                    };
                }
            }
        }
        if let Told::GivenBack { layer, segments } = &told {
            for segment in self.0.segments.lock().expect("record").iter_mut() {
                let named = segments
                    .iter()
                    .any(|(on, at)| *on == segment.on && *at == segment.at);
                if named
                    && matches!(&segment.usage, Use::Held { by, layer: of } if *by == self.1 && of == layer)
                {
                    segment.usage = Use::Free;
                }
            }
        }
        self.0.told.lock().expect("record").push(told);
    }
}

struct Source {
    pages: Vec<Pages>,
}

impl PageSource for Source {
    fn pages(&self) -> Vec<Pages> {
        self.pages.clone()
    }

    fn read(&self, from: u64, into: &mut [u8]) -> std::io::Result<()> {
        for (index, byte) in into.iter_mut().enumerate() {
            *byte = ((from + index as u64) % 251) as u8;
        }
        Ok(())
    }
}

#[test]
fn a_save_of_memory_says_how_far_it_has_come_until_the_layer_is_whole() {
    let directory = tempfile::tempdir().expect("a directory");
    let pool =
        Arc::new(FilePool::create(&directory.path().join("pool"), POOL, 512).expect("a file pool"));
    pool.set_delay(Duration::from_millis(60));
    let record = Arc::new(Record::default());
    *record.segments.lock().expect("record") = (0..POOL / SEGMENT)
        .map(|index| Segment {
            on: PoolName::from(POOL_NAME),
            at: index * SEGMENT,
            usage: Use::Free,
        })
        .collect();
    let pools: HashMap<PoolName, Arc<dyn PoolIo>> = HashMap::from([(
        PoolName::from(POOL_NAME),
        Arc::clone(&pool) as Arc<dyn PoolIo>,
    )]);
    let engine = Engine::new(EngineConfig {
        node: NodeName::from("worker-0"),
        local: directory.path().join("worker-0"),
        pools,
        chunk: 2 * MIB,
        segment: SEGMENT,
        cluster: Arc::new(View(Arc::clone(&record), NodeName::from("worker-0"))),
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine");
    let size = 192 * MIB;
    let layer = MemoryLayerName::try_from("saving").expect("a name");
    engine
        .save_memory(
            &layer,
            &Source {
                pages: vec![Pages {
                    from: Bytes(0),
                    size: Bytes(size),
                }],
            },
        )
        .expect("the layer is saved");
    let told = record.told.lock().expect("record").clone();
    let saving: Vec<(u64, u64)> = told
        .iter()
        .filter_map(|told| match told {
            Told::Saving {
                layer: of,
                saved,
                of: total,
            } if *of == layer => Some((*saved, *total)),
            _ => None,
        })
        .collect();
    assert_eq!(
        saving.first(),
        Some(&(0, size)),
        "a save says first that it begins: {saving:?}"
    );
    assert!(
        saving.len() >= 2,
        "a save of a few seconds says how far it has come: {saving:?}"
    );
    assert!(
        saving.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "it only goes forward: {saving:?}"
    );
    assert!(saving.iter().all(|(saved, of)| saved <= of && *of == size));
    let whole_after = told
        .iter()
        .rposition(|told| matches!(told, Told::Whole { layer: whole, .. } if *whole == AnyLayer::Memory(layer.clone())))
        .expect("the layer is whole");
    let last_saving = told
        .iter()
        .rposition(|told| matches!(told, Told::Saving { .. }))
        .expect("a saving");
    assert!(last_saving < whole_after, "whole comes last");
    let _ = engine.stop();
}

/// An engine on a fresh pool, every segment of it free in `record`.
fn up(directory: &std::path::Path) -> (Arc<Record>, Arc<Engine>) {
    let pool = Arc::new(FilePool::create(&directory.join("pool"), POOL, 512).expect("a file pool"));
    let record = Arc::new(Record::default());
    *record.segments.lock().expect("record") = (0..POOL / SEGMENT)
        .map(|index| Segment {
            on: PoolName::from(POOL_NAME),
            at: index * SEGMENT,
            usage: Use::Free,
        })
        .collect();
    let pools: HashMap<PoolName, Arc<dyn PoolIo>> =
        HashMap::from([(PoolName::from(POOL_NAME), pool as Arc<dyn PoolIo>)]);
    let engine = Engine::new(EngineConfig {
        node: NodeName::from("worker-0"),
        local: directory.join("worker-0"),
        pools,
        chunk: 2 * MIB,
        segment: SEGMENT,
        cluster: Arc::new(View(Arc::clone(&record), NodeName::from("worker-0"))),
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine");
    (record, engine)
}

/// The places `record` holds by worker-0 or has sealed for `layer`.
fn held_or_sealed(record: &Record, layer: &AnyLayer) -> (usize, usize) {
    let segments = record.segments.lock().expect("record");
    let of = |segment: &&Segment| segment.layer() == Some(layer);
    (
        segments
            .iter()
            .filter(of)
            .filter(|segment| matches!(segment.usage, Use::Held { .. }))
            .count(),
        segments
            .iter()
            .filter(of)
            .filter(|segment| matches!(segment.usage, Use::Sealed { .. }))
            .count(),
    )
}

/// Where in `told` the place given back for `layer` beyond those the writing
/// used was said, and where the layer was said whole (or kept).
fn given_back_then_done(
    told: &[Told],
    layer: &AnyLayer,
    done: impl Fn(&Told) -> bool,
) -> (Option<usize>, usize) {
    (
        told.iter()
            .position(|told| matches!(told, Told::GivenBack { layer: of, segments } if of == layer && segments.len() == 1)),
        told.iter()
            .rposition(done)
            .expect("the layer is done"),
    )
}

/// A grant of a layer of memory the cluster agreed and whose answer never
/// came (the worker started again between the two) is given back before the
/// layer is whole, so the whole seals only the places the save wrote.
#[test]
fn a_place_held_for_a_layer_of_memory_its_save_never_had_is_given_back_before_it_is_whole() {
    let directory = tempfile::tempdir().expect("a directory");
    let (record, engine) = up(directory.path());
    let layer = MemoryLayerName::try_from("lost-grant").expect("a name");
    let any = AnyLayer::Memory(layer.clone());
    record
        .lose_one
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let size = 96 * MIB;
    engine
        .save_memory(
            &layer,
            &Source {
                pages: vec![Pages {
                    from: Bytes(0),
                    size: Bytes(size),
                }],
            },
        )
        .expect("the layer is saved");
    let told = record.told.lock().expect("record").clone();
    let (given_back, whole) = given_back_then_done(
        &told,
        &any,
        |told| matches!(told, Told::Whole { layer, .. } if *layer == any),
    );
    let given_back = given_back.expect("the place the save never had is given back");
    assert!(given_back < whole, "given back before the layer is whole");
    let (held, sealed) = held_or_sealed(&record, &any);
    assert_eq!(held, 0, "nothing is left held for the layer");
    assert_eq!(
        sealed as u64,
        (size + 4096).div_ceil(SEGMENT),
        "the whole seals only the places the save wrote"
    );
    let named: Vec<(PoolName, u64)> = told
        .iter()
        .find_map(|told| match told {
            Told::Whole { layer, of } if *layer == any => of.clone(),
            _ => None,
        })
        .expect("a save begun here names the places it wrote");
    let lost: Vec<(PoolName, u64)> = told
        .iter()
        .filter_map(|told| match told {
            Told::GivenBack { layer, segments } if *layer == any => Some(segments.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(named.len() as u64, (size + 4096).div_ceil(SEGMENT));
    assert!(
        lost.iter().all(|place| !named.contains(place)),
        "the place it never had is not named"
    );
    let _ = engine.stop();
}

/// The same for a point's state: a place held for it that its writing never
/// had is given back before the state is kept.
#[test]
fn a_place_held_for_a_points_state_its_writing_never_had_is_given_back_before_it_is_kept() {
    let directory = tempfile::tempdir().expect("a directory");
    let (record, engine) = up(directory.path());
    let point = PointId::from("pnt_lost_grant");
    let any = AnyLayer::State(point.clone());
    record
        .lose_one
        .store(true, std::sync::atomic::Ordering::SeqCst);
    engine
        .keep_state(&point, &[7u8; 10_000])
        .expect("the state is kept");
    let told = record.told.lock().expect("record").clone();
    let (given_back, kept) = given_back_then_done(
        &told,
        &any,
        |told| matches!(told, Told::Kept { point: kept, .. } if *kept == point),
    );
    let given_back = given_back.expect("the place the writing never had is given back");
    assert!(given_back < kept, "given back before the state is kept");
    let (held, sealed) = held_or_sealed(&record, &any);
    assert_eq!(held, 0, "nothing is left held for the state");
    assert_eq!(sealed, 1, "the state's own place alone is sealed");
    let named = told
        .iter()
        .find_map(|told| match told {
            Told::Kept { point: kept, of } if *kept == point => of.clone(),
            _ => None,
        })
        .expect("a state written here from its first names its places");
    let lost: Vec<(PoolName, u64)> = told
        .iter()
        .filter_map(|told| match told {
            Told::GivenBack { layer, segments } if *layer == any => Some(segments.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(named.len(), 1, "it names its one place");
    assert!(lost.iter().all(|place| !named.contains(place)));
    let _ = engine.stop();
}
