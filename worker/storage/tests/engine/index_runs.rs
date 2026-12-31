//! The runs a saved layer of memory holds, read from its index in the pool
//! by a tool beside a running worker: headers and the index alone.

use super::*;

/// A pool that counts the bytes read and written through it.
struct Counted {
    pool: Arc<dyn PoolIo>,
    read: AtomicU64,
    written: AtomicU64,
}

impl through::Through for Counted {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        self.read.fetch_add(into.len() as u64, Ordering::SeqCst);
        self.pool.read(at, into)
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        self.read.fetch_add(len as u64, Ordering::SeqCst);
        self.pool.read_then(at, len, done);
    }

    fn write(&self, at: u64, data: &[u8]) -> Result<(), PoolFailure> {
        self.written.fetch_add(data.len() as u64, Ordering::SeqCst);
        self.pool.write(at, data)
    }

    fn write_then(&self, at: u64, data: Arc<[u8]>, done: WriteDone) {
        self.written.fetch_add(data.len() as u64, Ordering::SeqCst);
        self.pool.write_then(at, data, done);
    }
}

through!(Counted);

#[test]
fn a_tool_reads_a_saved_layers_runs_from_its_index_alone_and_writes_nothing() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let pages = vec![
        Pages {
            from: Bytes(MIB),
            size: Bytes(6 * MIB),
        },
        Pages {
            from: Bytes(12 * MIB + 4096),
            size: Bytes(3 * 4096),
        },
        Pages {
            from: Bytes(20 * MIB),
            size: Bytes(2 * MIB),
        },
    ];
    let layer = MemoryLayerName::try_from("point-indexed").expect("a name");
    let source = Source {
        pages: pages.clone(),
        memory: pattern(71, 32 * MIB as usize),
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    saver.save_memory(&layer, &source).expect("saved");
    let segments = place
        .record
        .view("tool")
        .layer(&layer)
        .expect("the record's segments");
    let counted = Arc::new(Counted {
        pool: place.base(),
        read: AtomicU64::new(0),
        written: AtomicU64::new(0),
    });
    let runs = virtax_storage::engine::memory_layer_runs(
        NodeName::from("tool"),
        place.segment,
        HashMap::from([(
            PoolName::from("pool-a"),
            Arc::clone(&counted) as Arc<dyn PoolIo>,
        )]),
        &layer,
        &segments,
    )
    .expect("its runs");
    assert_eq!(runs, pages, "the runs the layer was saved with");
    assert_eq!(counted.written.load(Ordering::SeqCst), 0, "nothing written");
    assert!(
        counted.read.load(Ordering::SeqCst) < MIB,
        "headers and the index alone read, not {} bytes of 8 MiB of data",
        counted.read.load(Ordering::SeqCst)
    );

    let missing = MemoryLayerName::try_from("point-never").expect("a name");
    assert!(
        virtax_storage::engine::memory_layer_runs(
            NodeName::from("tool"),
            place.segment,
            HashMap::from([(PoolName::from("pool-a"), place.base())]),
            &missing,
            &segments,
        )
        .is_err(),
        "a layer the segments do not hold is no answer"
    );
}
