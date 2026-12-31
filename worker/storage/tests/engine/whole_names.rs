//! A frozen layer told whole names the places its bytes and its map are in,
//! and no checkpoint slot: the cluster frees what a whole does not name, so
//! a layer begun here and frozen after its checkpoints keeps no place for
//! them.

use super::*;
use virtax_storage::engine::{SegmentHeader, SegmentKind};

/// The kind of segment the header at `at` says it is.
fn kind_at(place: &Place, at: u64) -> SegmentKind {
    let mut block = vec![0; 4096];
    place
        .base()
        .read(at, &mut block)
        .expect("the header is read");
    SegmentHeader::decode(&block)
        .expect("a segment header")
        .kind
}

/// Takes checkpoint turns of `volume`'s live layer `layer` until its
/// checkpoint has moved.
fn checkpointed_layer(engine: &Engine, volume: &VolumeName, layer: &str) {
    let before = stats(engine, layer).checkpoint;
    let since = Instant::now();
    while stats(engine, layer).checkpoint == before {
        assert!(engine.checkpoint_turn(volume), "a live layer to checkpoint");
        settle(engine);
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "a checkpoint is written within a minute"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_layer_frozen_after_its_checkpoints_is_told_whole_naming_no_checkpoint_slot_and_reads_back_elsewhere()
 {
    const WRITE: usize = 120 * 1024;
    let mut place = Place::new(512 * MIB, 256 * 1024, 128 * 1024);
    place.bucket = None;
    place.tally = None;
    let size = 32 * MIB;
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(size);
    let engine = place.worker("worker-0");
    engine.hold_checkpoints(true);
    let disk = engine.warm(&volume).expect("warm");
    engine
        .freeze(&volume, LayerName::from("v-1"))
        .expect("the first freeze");
    // Four writes of 120 KiB fill two segments of 256 KiB and pass a
    // checkpoint's least gap; the checkpoint is taken where the test puts it.
    for index in 0..4 {
        model.write(&disk, index * WRITE as u64, &pattern(47 + index, WRITE));
    }
    disk.flush().expect("a flush");
    settle(&engine);
    checkpointed_layer(&engine, &volume, "v-1");
    let frozen = AnyLayer::Disk(LayerName::from("v-1"));
    let slots: BTreeSet<(PoolName, u64)> = place
        .record
        .places_of(&frozen)
        .into_iter()
        .filter(|(_, at)| kind_at(&place, *at) == SegmentKind::Checkpoint)
        .collect();
    assert_eq!(
        slots.len(),
        2,
        "both checkpoint slots hold a place before the freeze"
    );
    engine
        .freeze(&volume, LayerName::from("v-2"))
        .expect("the second freeze");
    let named: BTreeSet<(PoolName, u64)> = told_whole(&place, &frozen, Duration::from_secs(30))
        .expect("the whole names its places")
        .into_iter()
        .collect();
    assert!(
        named.is_disjoint(&slots),
        "the whole names no checkpoint slot: {named:?} and {slots:?}"
    );
    let count = |kind: SegmentKind| {
        named
            .iter()
            .filter(|(_, at)| kind_at(&place, *at) == kind)
            .count()
    };
    let (logs, maps) = (count(SegmentKind::Log), count(SegmentKind::Map));
    assert!(
        logs > 0 && maps > 0 && logs + maps == named.len(),
        "the whole names the log's places and the map's alone: {logs} of the log and {maps} of the map of {}",
        named.len()
    );
    assert_eq!(
        place.record.places_of(&frozen),
        named.union(&slots).cloned().collect(),
        "every place the record had for the layer is named or a slot"
    );
    settle(&engine);
    place
        .record
        .put("frozen", size, &["v-0", "v-1"], None, None);
    let other = place.worker("worker-1");
    let read = other
        .warm(&VolumeName::from("frozen"))
        .expect("the frozen layer warms on another worker");
    model.check(&read);
    let _ = other.stop();
    let _ = engine.stop();
}
