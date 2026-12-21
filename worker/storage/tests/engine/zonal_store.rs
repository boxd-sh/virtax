//! What the zonal store itself does, met through the engine on the zonal
//! client over the zonal stand-in, whatever `VIRTAX_TEST_POOL` says: a whole
//! write over a writing lands by scratch and move; a key's moves are held to
//! the store's rate; a move whose answer is cut is settled; and an append
//! stream whose key another writer moved over writes nothing over it.

use super::*;

fn stand_in(place: &Place) -> &virtax_bucket_store::zonal::Zonal {
    match &place.bucket {
        Some((TestBucket::Zonal(zonal), _)) => &zonal.stand_in,
        _ => panic!("a place on the zonal stand-in"),
    }
}

/// Saves `size` bytes of `seed`'s pattern as memory layer `name` on `engine`.
fn save(engine: &Engine, name: &str, seed: u64, size: u64) -> Vec<u8> {
    let memory = pattern(seed, size as usize);
    let source = Source {
        pages: vec![Pages {
            from: Bytes(0),
            size: Bytes(size),
        }],
        memory: memory.clone(),
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    let layer = MemoryLayerName::try_from(name).expect("a name");
    engine
        .save_memory(&layer, &source)
        .unwrap_or_else(|error| panic!("save {name}: {error}"));
    memory
}

/// Memory layer `name` brought back on `engine`.
fn brought(engine: &Engine, name: &str, size: u64) -> Vec<u8> {
    let sink = Sink {
        memory: Mutex::new(vec![0; size as usize]),
        written: Mutex::new(Vec::new()),
        finished: AtomicBool::new(false),
    };
    let layer = MemoryLayerName::try_from(name).expect("a name");
    engine
        .bring_memory(&layer, &sink)
        .unwrap_or_else(|error| panic!("bring {name}: {error}"));
    sink.memory.into_inner().expect("the sink")
}

/// Frees in the record every place `layer` holds or sealed: as the cluster
/// does once nothing reads it, so that the next grants are those places,
/// whose objects are still in the bucket. Answers the places.
fn freed(place: &Place, layer: &AnyLayer) -> Vec<(PoolName, u64)> {
    let mut state = place.record.state.lock().expect("record");
    let mut places = Vec::new();
    for segment in &mut state.segments {
        if segment.layer() == Some(layer) {
            places.push((segment.on.clone(), segment.at));
            segment.usage = Use::Free;
        }
    }
    places
}

fn moves(place: &Place) -> usize {
    stand_in(place)
        .landings()
        .iter()
        .filter(|landing| landing.what == "move")
        .count()
}

fn scratches(place: &Place) -> Vec<String> {
    stand_in(place)
        .keys()
        .into_iter()
        .filter(|key| key.ends_with(".scratch"))
        .collect()
}

const SIZE: u64 = 4 * MIB;

/// A memory layer saved into places an earlier one left in the bucket: each
/// piece is a whole write over a writing with bytes, which lands by a scratch
/// object and a move onto the key; none is left half written, no scratch is
/// left, and the layer comes back whole on another worker.
#[test]
fn a_whole_write_over_an_earlier_life_lands_by_scratch_and_move() {
    let place = Place::small_on_zonal();
    let saver = place.worker("worker-0");
    save(&saver, "point-first", 1, SIZE);
    let first = AnyLayer::Memory(MemoryLayerName::try_from("point-first").expect("a name"));
    assert!(
        !freed(&place, &first).is_empty(),
        "the first save took places"
    );
    let before = moves(&place);
    let memory = save(&saver, "point-second", 2, SIZE);
    assert!(
        moves(&place) > before,
        "the second save's pieces land by moves onto the first's keys"
    );
    assert!(
        scratches(&place).is_empty(),
        "no scratch is left: {:?}",
        scratches(&place)
    );
    let bringer = place.worker("worker-1");
    assert!(
        brought(&bringer, "point-second", SIZE) == memory,
        "it comes back whole"
    );
}

/// Twelve saves in a row into the same places: each moves onto the same keys,
/// past the store's ten at once; the moves past it are refused and asked
/// again at the store's rate, and every save ends, the last one whole.
#[test]
fn a_key_moved_onto_past_the_stores_rate_is_waited_for_and_every_save_ends() {
    let place = Place::small_on_zonal();
    let saver = place.worker("worker-0");
    let mut last = Vec::new();
    for round in 0..12u64 {
        let name = format!("point-{round}");
        last = save(&saver, &name, 10 + round, SIZE);
        if round < 11 {
            let layer = AnyLayer::Memory(MemoryLayerName::try_from(name.as_str()).expect("a name"));
            freed(&place, &layer);
        }
    }
    assert!(
        moves(&place) >= 11,
        "the saves moved onto the same keys: {}",
        moves(&place)
    );
    assert!(scratches(&place).is_empty());
    let bringer = place.worker("worker-1");
    assert!(
        brought(&bringer, "point-11", SIZE) == last,
        "the last comes back whole"
    );
}

/// A move onto a key whose answer is cut, the move done or not: the client
/// settles which it was, the save ends, no scratch is left, and the layer
/// comes back whole.
#[test]
fn a_move_whose_answer_is_cut_is_settled_done_or_not() {
    for done in [true, false] {
        let place = Place::small_on_zonal();
        let saver = place.worker("worker-0");
        save(&saver, "point-first", 1, SIZE);
        let first = AnyLayer::Memory(MemoryLayerName::try_from("point-first").expect("a name"));
        freed(&place, &first);
        stand_in(&place).switch(|switches| switches.move_cut = Some(done));
        let memory = save(&saver, "point-second", 2, SIZE);
        assert!(
            scratches(&place).is_empty(),
            "done {done}: no scratch is left"
        );
        let bringer = place.worker("worker-1");
        assert!(
            brought(&bringer, "point-second", SIZE) == memory,
            "done {done}: it comes back whole"
        );
    }
}

/// A live layer's log piece, written by worker-0 on an append stream it keeps
/// open, is freed in the record and granted to worker-1, whose save moves
/// over its key: worker-0's stream is ended by the store. Worker-0 writing
/// on never writes over what worker-1 saved there, and nothing is done that
/// the store forbids.
#[test]
fn an_append_stream_whose_key_was_moved_over_writes_nothing_over_it() {
    let place = Place::small_on_zonal();
    place
        .record
        .put("v", 32 * MIB, &[], Some("v-0"), Some("worker-0"));
    let writer = place.worker("worker-0");
    let disk = writer.warm(&VolumeName::from("v")).expect("warm");
    disk.write(0, &pattern(3, 64 * 1024)).expect("a write");
    disk.flush().expect("a flush");
    settle(&writer);
    let live = AnyLayer::Disk(LayerName::from("v-0"));
    assert!(
        !freed(&place, &live).is_empty(),
        "the live layer took places"
    );
    let saver = place.worker("worker-1");
    let memory = save(&saver, "point-over", 4, SIZE);
    // Worker-0 writes on into the piece whose key was moved over.
    let _ = disk.write(64 * 1024, &pattern(5, 64 * 1024));
    let _ = disk.flush();
    thread::sleep(Duration::from_secs(2));
    let bringer = place.worker("worker-2");
    assert!(
        brought(&bringer, "point-over", SIZE) == memory,
        "what worker-1 saved is whole: worker-0's append landed nothing over it"
    );
}
