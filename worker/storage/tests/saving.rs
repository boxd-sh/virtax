//! A save of a layer of memory says how far it has come while it goes on.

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
            layer,
        };
        Ok(free.clone())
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

    fn state(&self, _point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        Ok(Vec::new())
    }

    fn tell(&self, told: Told) {
        if let Told::Whole(layer) = &told {
            for segment in self.0.segments.lock().expect("record").iter_mut() {
                if segment.layer() == Some(layer) {
                    segment.usage = Use::Sealed {
                        layer: layer.clone(),
                    };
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
        .rposition(|told| *told == Told::Whole(AnyLayer::Memory(layer.clone())))
        .expect("the layer is whole");
    let last_saving = told
        .iter()
        .rposition(|told| matches!(told, Told::Saving { .. }))
        .expect("a saving");
    assert!(last_saving < whole_after, "whole comes last");
    engine.stop();
}
