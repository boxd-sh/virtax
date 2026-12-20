//! A place the cluster freed and granted again, its earlier life still in
//! the pool (on a bucket, the pieces of a removed disk, layer of memory or
//! point's state, as nothing deletes them): every kind of layer written
//! there writes over it, on the place's own tag, and reads back as written.
//! On a bucket the first put there is refused, and the pool asks the record
//! who holds the place: by the place itself, whatever the layer.

use super::*;

/// Frees every place the record has for `layer`, as the cluster does when
/// nothing refers to it any more: its bytes stay in the pool.
fn freed(place: &Place, layer: &AnyLayer) -> BTreeSet<(PoolName, u64)> {
    let mut state = place.record.state.lock().expect("record");
    let mut freed = BTreeSet::new();
    for segment in &mut state.segments {
        if segment.layer() == Some(layer) {
            segment.usage = Use::Free;
            freed.insert((segment.on.clone(), segment.at));
        }
    }
    freed
}

fn image(place: &Place, name: &str, seed: u64, size: u64) -> (std::path::PathBuf, Vec<u8>) {
    let path = place.dir.path().join(format!("{name}.ext4"));
    let content = pattern(seed, size as usize);
    std::fs::write(&path, &content).expect("an image");
    (path, content)
}

/// Reads volume `volume`, made of the frozen layer `layer` alone, on a
/// worker of its own, and checks it is `content`.
fn reads_as(place: &Place, volume: &str, layer: &str, content: &[u8]) {
    place.record.put(
        volume,
        content.len() as u64,
        &[layer],
        Some(&format!("{volume}-0")),
        None,
    );
    let reader = place.worker("worker-9");
    let disk = reader.warm(&VolumeName::from(volume)).expect("warm");
    let mut read = vec![0; content.len()];
    disk.read(0, &mut read).expect("a read");
    assert!(read == content, "{volume} reads as {layer} was made");
    drop(disk);
    let _ = reader.stop();
}

/// An image's layer made, the disk removed, and another image's layer made
/// at the same places by the same worker, whose pool is opened once for
/// every layer it makes (as the worker program's is): written over, read
/// back as the second image, and the pool not fenced for a third.
#[test]
fn an_image_layer_made_where_a_removed_one_was_writes_over_it_and_reads_back() {
    let place = Place::small();
    let size = 8 * MIB;
    let maker = place.worker("worker-0");
    let (first, _) = image(&place, "first", 71, size);
    maker
        .import(&LayerName::from("image-a"), &first)
        .expect("the first image's layer");
    let before = freed(&place, &AnyLayer::Disk(LayerName::from("image-a")));
    assert!(!before.is_empty());
    let (second, content) = image(&place, "second", 72, size);
    maker
        .import(&LayerName::from("image-b"), &second)
        .expect("the second image's layer, over the first's places");
    assert_eq!(
        place
            .record
            .places_of(&AnyLayer::Disk(LayerName::from("image-b"))),
        before,
        "the same places"
    );
    reads_as(&place, "v", "image-b", &content);
    let (third, content) = image(&place, "third", 73, size);
    freed(&place, &AnyLayer::Disk(LayerName::from("image-b")));
    maker
        .import(&LayerName::from("image-c"), &third)
        .expect("a third, the pool not fenced");
    reads_as(&place, "w", "image-c", &content);
    let _ = maker.stop();
}

/// The same with the maker started again between the two: a pool that
/// knows nothing of the places, their earlier life still there.
#[test]
fn an_image_layer_made_where_a_removed_one_was_after_the_maker_restarts_writes_over_it() {
    let place = Place::small();
    let size = 8 * MIB;
    let maker = place.worker("worker-0");
    let (first, _) = image(&place, "first", 81, size);
    maker
        .import(&LayerName::from("image-a"), &first)
        .expect("the first image's layer");
    let _ = maker.stop();
    drop(maker);
    freed(&place, &AnyLayer::Disk(LayerName::from("image-a")));
    let again = place.worker("worker-0");
    let (second, content) = image(&place, "second", 82, size);
    again
        .import(&LayerName::from("image-b"), &second)
        .expect("the second image's layer, after a restart");
    reads_as(&place, "v", "image-b", &content);
    let _ = again.stop();
}

/// A volume's live layer written where a removed volume's was, by another
/// worker: written over, and read back.
#[test]
fn a_live_layer_written_where_a_removed_volume_was_writes_over_it_and_reads_back() {
    let place = Place::small();
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let first = place.worker("worker-0");
    let v = first.warm(&VolumeName::from("v")).expect("warm v");
    v.write(0, &pattern(91, 6 * MIB as usize)).expect("a write");
    v.flush().expect("a flush");
    assert!(first.settle(Duration::from_secs(60)));
    drop(v);
    let _ = first.stop();
    drop(first);
    let before = freed(&place, &AnyLayer::Disk(LayerName::from("v-0")));
    assert!(!before.is_empty());
    place
        .record
        .put("w", 8 * MIB, &[], Some("w-0"), Some("worker-1"));
    let second = place.worker("worker-1");
    let w = second.warm(&VolumeName::from("w")).expect("warm w");
    let content = pattern(92, 6 * MIB as usize);
    w.write(0, &content).expect("a write");
    w.flush().expect("a flush");
    assert!(second.settle(Duration::from_secs(60)));
    assert!(
        !place
            .record
            .places_of(&AnyLayer::Disk(LayerName::from("w-0")))
            .is_disjoint(&before),
        "w's layer is written where v's was"
    );
    drop(w);
    let _ = second.stop();
    drop(second);
    place
        .record
        .put("w", 8 * MIB, &[], Some("w-0"), Some("worker-2"));
    let reader = place.worker("worker-2");
    let w = reader
        .warm(&VolumeName::from("w"))
        .expect("warm w elsewhere");
    let mut read = vec![0; content.len()];
    w.read(0, &mut read).expect("a read");
    assert!(read == content, "w reads as written");
    drop(w);
    let _ = reader.stop();
}

/// A layer of memory saved where a removed point's was: written over, and
/// brought back whole.
#[test]
fn a_layer_of_memory_saved_where_a_removed_one_was_writes_over_it_and_is_brought_back() {
    let place = Place::small();
    let size = 8 * MIB;
    let pages = vec![Pages {
        from: Bytes(0),
        size: Bytes(size),
    }];
    let saver = place.worker("worker-0");
    let save = |name: &str, seed: u64| {
        let layer = MemoryLayerName::try_from(name).expect("a name");
        let source = Source {
            pages: pages.clone(),
            memory: pattern(seed, size as usize),
            fail_after: None,
            reads: AtomicU64::new(0),
        };
        saver.save_memory(&layer, &source).expect("saved");
        (layer, source.memory)
    };
    let (first, _) = save("point-first", 101);
    let before = freed(&place, &AnyLayer::Memory(first));
    assert!(!before.is_empty());
    let (second, memory) = save("point-second", 102);
    assert_eq!(
        place.record.places_of(&AnyLayer::Memory(second.clone())),
        before,
        "the same places"
    );
    let bringer = place.worker("worker-1");
    let sink = Sink {
        memory: Mutex::new(vec![0; size as usize]),
        written: Mutex::new(Vec::new()),
        finished: AtomicBool::new(false),
    };
    bringer.bring_memory(&second, &sink).expect("brought");
    assert!(*sink.memory.lock().expect("sink") == memory);
    let _ = saver.stop();
    let _ = bringer.stop();
}

/// A point's state kept where a removed point's was: written over, and
/// fetched whole.
#[test]
fn a_state_kept_where_a_removed_one_was_writes_over_it_and_is_fetched_back() {
    let place = Place::small();
    let keeper = place.worker("worker-0");
    let first = PointId::from("p-first");
    keeper
        .keep_state(&first, &pattern(111, 5 * MIB as usize))
        .expect("kept");
    let before = freed(&place, &AnyLayer::State(first));
    assert!(!before.is_empty());
    let second = PointId::from("p-second");
    let state = pattern(112, 5 * MIB as usize);
    keeper.keep_state(&second, &state).expect("kept over");
    assert_eq!(
        place.record.places_of(&AnyLayer::State(second.clone())),
        before,
        "the same places"
    );
    let other = place.worker("worker-1");
    assert_eq!(other.fetch_state(&second).expect("fetched"), state);
    let _ = keeper.stop();
    let _ = other.stop();
}

/// Who holds a place is asked of the record by the place, and answered by
/// the layer it names: held by this worker for a layer this engine writes
/// now (here a volume's live layer open on it), its own; held by this worker
/// for a layer it does not write, of any kind, not known (nothing written
/// over, nothing fenced); held by another worker, or sealed, not; no one's,
/// not known.
#[test]
fn a_place_is_answered_by_the_layer_the_record_names_for_every_kind() {
    use virtax_storage::bucket::Holding;
    let place = Place::small();
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let v = engine.warm(&VolumeName::from("v")).expect("warm v");
    let (on, at) = (PoolName::from("pool-a"), 0);
    let set = |usage: Use| {
        let mut state = place.record.state.lock().expect("record");
        let segment = state
            .segments
            .iter_mut()
            .find(|segment| segment.on == on && segment.at == at)
            .expect("the place");
        segment.usage = usage;
    };
    let worker = |name: &str| NodeName::from(name);
    set(Use::Held {
        by: worker("worker-0"),
        layer: AnyLayer::Disk(LayerName::from("v-0")),
    });
    assert_eq!(
        engine.holds_place(&on, at),
        Holding::Holds,
        "v's live layer"
    );
    for layer in [
        AnyLayer::Disk(LayerName::from("an-image-made-elsewhere")),
        AnyLayer::Memory(MemoryLayerName::try_from("point-a").expect("a name")),
        AnyLayer::State(PointId::from("p-a")),
    ] {
        set(Use::Held {
            by: worker("worker-0"),
            layer: layer.clone(),
        });
        assert!(
            matches!(engine.holds_place(&on, at), Holding::Unknown(why) if why.contains("does not write now")),
            "{layer}: this worker's, not this writer's"
        );
        set(Use::Held {
            by: worker("worker-1"),
            layer: layer.clone(),
        });
        assert_eq!(engine.holds_place(&on, at), Holding::Lost, "{layer}");
        set(Use::Sealed {
            layer: layer.clone(),
        });
        assert_eq!(engine.holds_place(&on, at), Holding::Lost, "{layer}");
    }
    set(Use::Free);
    assert!(
        matches!(engine.holds_place(&on, at), Holding::Unknown(why) if why.contains("no layer at")),
        "a place no one's is not known"
    );
    drop(v);
    let _ = engine.stop();
}

/// The seam: an image's layer being made at place X on worker-0, its places
/// freed under the make (the disk removed, the image's layer renamed), and X
/// granted on the same worker to volume v's live layer, which another engine
/// writes there over what the make left. A put of the make's at X still to
/// come is refused on its old tag; the record holds X by this worker, but
/// for v's layer, which the maker does not write: not known, nothing is
/// written over, and v's bytes stand.
#[test]
fn a_late_put_of_a_layer_freed_under_its_writer_never_lands_over_the_layer_granted_the_place_next()
{
    use virtax_storage::bucket::Holding;
    let place = Place::small();
    if place.on_the_file() {
        return;
    }
    let (on, at) = {
        let state = place.record.state.lock().expect("record");
        let free = state
            .segments
            .iter()
            .find(|segment| segment.usage == Use::Free)
            .expect("a free place");
        (free.on.clone(), free.at)
    };
    let set = |usage: Use| {
        let mut state = place.record.state.lock().expect("record");
        let segment = state
            .segments
            .iter_mut()
            .find(|segment| segment.on == on && segment.at == at)
            .expect("the place");
        segment.usage = usage;
    };
    set(Use::Held {
        by: NodeName::from("worker-0"),
        layer: AnyLayer::Disk(LayerName::from("image-l1")),
    });
    let maker_pool = place.base();
    let maker = place.worker_on("worker-0", Arc::clone(&maker_pool));
    maker_pool
        .write(at + MIB, &pattern(121, 64 * 1024))
        .expect("the make's write");
    maker_pool.flush().expect("the make's put");
    // The disk removed: the image's layer is freed under the make, and X is
    // the next place granted, to v's live layer on the same worker.
    set(Use::Free);
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let server = place.worker_on("worker-0", place.base());
    let v = server.warm(&VolumeName::from("v")).expect("warm v");
    v.write(0, &pattern(122, 6 * MIB as usize))
        .expect("v's write");
    v.flush().expect("v's flush");
    assert!(server.settle(Duration::from_secs(60)));
    assert!(
        place
            .record
            .places_of(&AnyLayer::Disk(LayerName::from("v-0")))
            .contains(&(on.clone(), at)),
        "X is v's now"
    );
    let mut before = vec![0; place.segment as usize];
    place.pool_read(at, &mut before);
    assert_eq!(server.holds_place(&on, at), Holding::Holds, "v's writer");
    assert!(
        matches!(maker.holds_place(&on, at), Holding::Unknown(why) if why.contains("does not write now")),
        "the maker's"
    );
    maker_pool
        .write(at + MIB, &pattern(123, 64 * 1024))
        .expect("the make's late write, held in its pool");
    assert!(
        maker_pool.flush().is_err(),
        "the make's late put is not taken: refused, and nothing written over"
    );
    let mut after = vec![0; place.segment as usize];
    place.pool_read(at, &mut after);
    assert!(after == before, "v's bytes stand at X");
    drop(v);
    let _ = server.stop();
    let _ = maker.stop();
}

/// A layer the cluster freed with no give-back of this worker's, its places
/// written by this very engine in this life: the delete that names it
/// deletes them, and they read as nothing after.
#[test]
fn a_layer_freed_by_the_cluster_is_deleted_where_this_engine_wrote_it() {
    let place = Place::small();
    if place.on_the_file() {
        return;
    }
    let maker = place.worker("worker-0");
    let (first, _) = image(&place, "first", 131, 8 * MIB);
    maker
        .import(&LayerName::from("image-a"), &first)
        .expect("the image's layer");
    let layer = AnyLayer::Disk(LayerName::from("image-a"));
    let places = freed(&place, &layer);
    assert!(!places.is_empty());
    let ordered: Vec<(PoolName, u64, Option<AnyLayer>)> = places
        .iter()
        .map(|(on, at)| (on.clone(), *at, Some(layer.clone())))
        .collect();
    maker.delete_given_back(&ordered);
    for (_, at) in &places {
        let mut read = vec![1; 4096];
        place.pool_read(*at, &mut read);
        assert!(
            read.iter().all(|byte| *byte == 0),
            "{at}: deleted, it reads as nothing"
        );
    }
    let _ = maker.stop();
}

/// The same places granted again here to another image's layer, written
/// before the delete naming the freed layer comes: the delete leaves them,
/// and the new layer reads back as made.
#[test]
fn a_layer_freed_and_its_places_granted_again_is_not_deleted_over_the_new_writing() {
    let place = Place::small();
    if place.on_the_file() {
        return;
    }
    let maker = place.worker("worker-0");
    let (first, _) = image(&place, "first", 141, 8 * MIB);
    maker
        .import(&LayerName::from("image-a"), &first)
        .expect("the first image's layer");
    let layer = AnyLayer::Disk(LayerName::from("image-a"));
    let places = freed(&place, &layer);
    let (second, content) = image(&place, "second", 142, 8 * MIB);
    maker
        .import(&LayerName::from("image-b"), &second)
        .expect("the second image's layer, at the same places");
    let ordered: Vec<(PoolName, u64, Option<AnyLayer>)> = places
        .iter()
        .map(|(on, at)| (on.clone(), *at, Some(layer.clone())))
        .collect();
    maker.delete_given_back(&ordered);
    reads_as(&place, "v", "image-b", &content);
    let _ = maker.stop();
}

/// A place freed of a layer this engine wrote, its delete ordered, and
/// granted on the same worker to an image being made by another engine
/// (another instance of the pool over the same bucket) that writes it before
/// the delete runs: the delete asks the record, finds the image there, and
/// deletes nothing; the image reads back as made.
#[test]
fn a_delete_of_a_freed_place_granted_again_to_another_writer_here_deletes_nothing() {
    let place = Place::small();
    if place.on_the_file() {
        return;
    }
    let server = place.worker("worker-0");
    let (first, _) = image(&place, "first", 151, 8 * MIB);
    server
        .import(&LayerName::from("image-a"), &first)
        .expect("the layer this engine writes");
    let layer = AnyLayer::Disk(LayerName::from("image-a"));
    let places = freed(&place, &layer);
    let maker = place.worker("worker-0");
    let (second, content) = image(&place, "second", 152, 8 * MIB);
    maker
        .import(&LayerName::from("image-m"), &second)
        .expect("the image's layer, at the freed places, by another engine");
    assert_eq!(
        place
            .record
            .places_of(&AnyLayer::Disk(LayerName::from("image-m"))),
        places,
        "the same places"
    );
    let ordered: Vec<(PoolName, u64, Option<AnyLayer>)> = places
        .iter()
        .map(|(on, at)| (on.clone(), *at, Some(layer.clone())))
        .collect();
    server.delete_given_back(&ordered);
    reads_as(&place, "v", "image-m", &content);
    let _ = server.stop();
    let _ = maker.stop();
}

/// A give-back told late: v's layer wrote place X here and its pool let X
/// go; the record had freed X around it and granted it to w's layer on
/// another worker, which wrote there. The delete of X as a told give-back
/// then asks the record, finds w there, and deletes nothing; w reads back
/// as written.
#[test]
fn a_give_back_told_late_after_its_place_was_granted_again_deletes_nothing() {
    let place = Place::small();
    if place.on_the_file() {
        return;
    }
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let pool = place.base();
    let server = place.worker_on("worker-0", Arc::clone(&pool));
    let v = server.warm(&VolumeName::from("v")).expect("warm v");
    v.write(0, &pattern(161, 6 * MIB as usize))
        .expect("v's write");
    v.flush().expect("v's flush");
    assert!(server.settle(Duration::from_secs(60)));
    drop(v);
    let _ = server.stop();
    drop(server);
    let places = freed(&place, &AnyLayer::Disk(LayerName::from("v-0")));
    for (_, at) in &places {
        assert!(pool.give_back(*at, place.segment).is_ok(), "let go here");
    }
    place
        .record
        .put("w", 8 * MIB, &[], Some("w-0"), Some("worker-1"));
    let writer = place.worker("worker-1");
    let w = writer.warm(&VolumeName::from("w")).expect("warm w");
    let content = pattern(162, 6 * MIB as usize);
    w.write(0, &content).expect("w's write");
    w.flush().expect("w's flush");
    assert!(writer.settle(Duration::from_secs(60)));
    let again: BTreeSet<(PoolName, u64)> = place
        .record
        .places_of(&AnyLayer::Disk(LayerName::from("w-0")));
    let shared: Vec<(PoolName, u64, Option<AnyLayer>)> = places
        .intersection(&again)
        .map(|(on, at)| (on.clone(), *at, None))
        .collect();
    assert!(
        !shared.is_empty(),
        "w's layer is written where v's was: v {places:?}, w {again:?}"
    );
    // The same pool instance, its give-back done, under the server's engine
    // as it runs on.
    let server = place.worker_on("worker-0", Arc::clone(&pool));
    server.delete_given_back(&shared);
    drop(w);
    let _ = writer.stop();
    place
        .record
        .put("w", 8 * MIB, &[], Some("w-0"), Some("worker-2"));
    let reader = place.worker("worker-2");
    let w = reader
        .warm(&VolumeName::from("w"))
        .expect("warm w elsewhere");
    let mut read = vec![0; content.len()];
    w.read(0, &mut read).expect("a read");
    assert!(read == content, "w reads as written");
    drop(w);
    let _ = reader.stop();
    let _ = server.stop();
}
