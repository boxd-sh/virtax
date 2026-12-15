use super::*;

const SEGMENT: u64 = 4 * MIB;
const KEPT: usize = 8;
const DISK: u64 = 8 * MIB;

/// A pool of `segments` whose worker keeps KEPT for what is new.
fn short_place(segments: u64) -> Place {
    let place = Place::new(segments * SEGMENT, SEGMENT, 2 * MIB);
    place.record.state.lock().expect("record").kept = KEPT;
    place
}

fn free(place: &Place) -> usize {
    place.record.state.lock().expect("record").free()
}

/// Another layer takes every free segment but `leave`: room that never
/// comes back from outside.
fn fill_to(place: &Place, leave: usize) {
    let mut state = place.record.state.lock().expect("record");
    let mut free = state.free();
    for segment in &mut state.segments {
        if free <= leave {
            break;
        }
        if segment.usage == Use::Free {
            segment.usage = Use::Held {
                by: NodeName::from("worker-9"),
                layer: AnyLayer::Disk(LayerName::from("other-0")),
            };
            free -= 1;
        }
    }
}

/// Another layer gives back `count` of the segments it took: room that
/// comes from outside.
fn hand_back(place: &Place, count: usize) {
    let other = AnyLayer::Disk(LayerName::from("other-0"));
    let mut state = place.record.state.lock().expect("record");
    for segment in state
        .segments
        .iter_mut()
        .filter(|segment| segment.layer() == Some(&other))
        .take(count)
    {
        segment.usage = Use::Free;
    }
}

/// The stats of `layer` once it owes nothing: the checkpoint that repays a
/// loan follows the push within an idle round of it.
fn repaid(engine: &Engine, layer: &str) -> virtax_storage::engine::LogStats {
    let since = Instant::now();
    loop {
        let now = stats(engine, layer);
        if (now.owed == 0 && now.pushed >= now.end) || since.elapsed() > Duration::from_secs(10) {
            return now;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Runs `work` on a thread of its own: its answer, or a failure naming
/// `what` when it does not end within a minute.
fn within_a_minute<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or_else(|_| panic!("{what} did not end within a minute"))
}

/// The guest's overwrites of a live layer at the reserve, with no room from
/// outside: `cleaned`, small writes besides that leave segments partly
/// read, which the cleaner copies (040's shape); else the guest's overwrites
/// alone, which leave whole segments it wrote over (041's). `paced`, the push settles after each round; else the
/// guest writes on. Whatever the guest has written is pushed, what the layer
/// borrowed is given back and the reserve is whole again, by the layer
/// alone; the guest's writes go on, or wait and say so (they may wait for
/// room that only what is written over can free). Room from outside lets
/// them end.
fn at_the_reserve(cleaned: bool, paced: bool) {
    let place = short_place(16);
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", DISK, &[], Some("v-0"), Some("worker-0"));
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let mut model = Model::new(DISK);
    scribble(&mut model, &disk, 6, 50);
    disk.flush().expect("a flush");
    settle(&source);
    let rounds = Arc::new(AtomicU64::new(0));
    let writing = {
        let (source, disk, rounds) = (Arc::clone(&source), Arc::clone(&disk), Arc::clone(&rounds));
        thread::spawn(move || {
            for round in 0..40u64 {
                rounds.store(round, Ordering::SeqCst);
                overwrite(&mut model, &disk, 1, 2 * MIB);
                if cleaned {
                    model.write(
                        &disk,
                        (round % 6) * MIB,
                        &pattern(round + 50, (256 << 10) as usize),
                    );
                }
                disk.flush().expect("a flush");
                if paced {
                    settle(&source);
                }
            }
            model
        })
    };
    // The pool fills while the guest writes over what it wrote: the layer
    // holds segments its map no longer reaches when it turns short.
    while rounds.load(Ordering::SeqCst) < 8 && !writing.is_finished() {
        thread::sleep(Duration::from_millis(5));
    }
    fill_to(&place, KEPT);
    {
        let source = Arc::clone(&source);
        let state = Arc::clone(&place.record.state);
        thread::spawn(move || {
            for at in 0..12 {
                thread::sleep(Duration::from_secs(5));
                let free = state.lock().expect("record").free();
                eprintln!("virtax-watch {at}: free {free} {:?}", stats(&source, "v-0"));
            }
        });
    }
    let since = Instant::now();
    let drained = loop {
        let now = stats(&source, "v-0");
        // A live layer never keeps room it could give back: it owes
        // nothing, and holds nothing its map no longer reaches.
        let still = now.owed == 0 && now.unreached == 0 && now.pinned.is_empty();
        let waits = !source.waiting_volumes(Duration::from_secs(1)).is_empty();
        if writing.is_finished() || (still && waits) {
            break now;
        }
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the layer drains and gives back by itself, or the guest ends: {now:?}"
        );
        thread::sleep(Duration::from_millis(50));
    };
    if !writing.is_finished() {
        assert!(
            drained.short,
            "the guest waits at a short pool: {drained:?}"
        );
        hand_back(&place, usize::MAX);
    }
    let model = within_a_minute("the guest's writes once room came", move || {
        writing.join().expect("the writes")
    });
    settle(&source);
    let now = repaid(&source, "v-0");
    assert_eq!(now.pushed, now.end, "everything written is pushed: {now:?}");
    assert_eq!(now.owed, 0, "and all it borrowed given back: {now:?}");
    assert_eq!(now.escapes, 0, "no write waited out the bound: {now:?}");
    assert!(free(&place) >= KEPT, "the reserve is whole again: {now:?}");
    model.check(&disk);
    eprintln!(
        "virtax-at-the-reserve cleaned {cleaned} paced {paced}: borrowed {}, waited {}",
        now.borrowed,
        !drained.pushed.eq(&drained.end) || drained.short
    );
}

#[test]
fn the_guest_alone_at_the_reserve_borrows_and_drains_paced() {
    at_the_reserve(false, true);
}

#[test]
fn the_guest_alone_at_the_reserve_borrows_and_drains_unpaced() {
    at_the_reserve(false, false);
}

#[test]
fn the_guest_and_the_cleaner_at_the_reserve_borrow_and_drain_paced() {
    at_the_reserve(true, true);
}

#[test]
fn the_guest_and_the_cleaner_at_the_reserve_borrow_and_drain_unpaced() {
    at_the_reserve(true, false);
}

/// Many live layers on one worker at the reserve, written on at once with
/// no room from outside: each pushes all it writes and gives back all it
/// borrowed by itself; their writes go on, or wait until room comes.
#[test]
fn live_layers_at_the_reserve_all_drain() {
    const LAYERS: u64 = 4;
    let place = short_place(48);
    let source = place.worker("worker-0");
    let mut disks = Vec::new();
    for at in 0..LAYERS {
        let name = format!("v{at}");
        place.record.put(
            &name,
            4 * MIB,
            &[],
            Some(&format!("{name}-0")),
            Some("worker-0"),
        );
        let disk = source.warm(&VolumeName::from(name.as_str())).expect("warm");
        let mut model = Model::new(4 * MIB);
        scribble(&mut model, &disk, at + 1, 30);
        disk.flush().expect("a flush");
        disks.push((name, disk, model));
    }
    settle(&source);
    let names: Vec<String> = disks
        .iter()
        .map(|(name, _, _)| format!("{name}-0"))
        .collect();
    let rounds = Arc::new(AtomicU64::new(0));
    let writing = {
        let rounds = Arc::clone(&rounds);
        thread::spawn(move || {
            thread::scope(|scope| {
                for (_, disk, model) in &mut disks {
                    let rounds = Arc::clone(&rounds);
                    scope.spawn(move || {
                        for round in 0..20u64 {
                            rounds.fetch_add(1, Ordering::SeqCst);
                            overwrite(model, disk, 1, MIB);
                            model.write(
                                disk,
                                (round % 3) * MIB,
                                &pattern(round + 9, (128 << 10) as usize),
                            );
                            disk.flush().expect("a flush");
                        }
                    });
                }
            });
            disks
        })
    };
    while rounds.load(Ordering::SeqCst) < 16 && !writing.is_finished() {
        thread::sleep(Duration::from_millis(5));
    }
    fill_to(&place, KEPT);
    let since = Instant::now();
    loop {
        let still = names.iter().all(|name| {
            let now = stats(&source, name);
            now.owed == 0 && now.unreached == 0 && now.pinned.is_empty()
        });
        let waits = !source.waiting_volumes(Duration::from_secs(1)).is_empty();
        if writing.is_finished() || (still && waits) {
            break;
        }
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the layers drain and give back by themselves, or their writes end"
        );
        thread::sleep(Duration::from_millis(50));
    }
    hand_back(&place, usize::MAX);
    let disks = within_a_minute("the layers' writes once room came", move || {
        writing.join().expect("the writes")
    });
    settle(&source);
    for (name, disk, model) in &disks {
        let now = repaid(&source, &format!("{name}-0"));
        assert_eq!(now.pushed, now.end, "{name} pushes all it writes: {now:?}");
        assert_eq!(now.owed, 0, "{name} gave back what it borrowed: {now:?}");
        model.check(disk);
    }
    assert!(free(&place) >= KEPT, "the reserve is whole again");
}

/// A grant asked of a pool whose reserve is gone too: the guest's writes
/// wait, say so, and the push asks no more than every tenth of a second;
/// room from outside lets them go on.
#[test]
fn at_a_pool_with_no_reserve_left_writes_wait_without_spinning() {
    let place = short_place(32);
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", DISK, &[], Some("v-0"), Some("worker-0"));
    let asked = Arc::new(AtomicU64::new(0));
    let counting = Arc::new(Asks {
        inner: place.record.view("worker-0"),
        asked: Arc::clone(&asked),
    });
    let source = Engine::new(EngineConfig {
        node: NodeName::from("worker-0"),
        local: place.dir.path().join("worker-0"),
        pools: HashMap::from([(
            PoolName::from("pool-a"),
            Arc::clone(&place.pool) as Arc<dyn PoolIo>,
        )]),
        chunk: place.chunk,
        segment: place.segment,
        cluster: counting,
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine");
    source.hold_cleaning(true);
    let disk = source.warm(&volume).expect("warm");
    let mut model = Model::new(DISK);
    scribble(&mut model, &disk, 6, 50);
    disk.flush().expect("a flush");
    settle(&source);
    fill_to(&place, 0);
    let writing = {
        let disk = Arc::clone(&disk);
        thread::spawn(move || {
            for round in 0..20u64 {
                model.write(&disk, 0, &pattern(round + 1, (2 * MIB) as usize));
            }
            disk.flush().expect("a flush");
            model
        })
    };
    let since = Instant::now();
    while source.waiting_volumes(Duration::from_secs(1)).is_empty() {
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "the volume says it waits"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let before = asked.load(Ordering::SeqCst);
    thread::sleep(Duration::from_secs(2));
    let asks = asked.load(Ordering::SeqCst) - before;
    assert!(
        asks <= 40,
        "{asks} grants asked in 2 s while nothing can be granted"
    );
    assert!(!writing.is_finished(), "the writes wait");
    hand_back(&place, usize::MAX);
    {
        let source = Arc::clone(&source);
        let state = Arc::clone(&place.record.state);
        thread::spawn(move || {
            for at in 0..6 {
                thread::sleep(Duration::from_secs(5));
                let free = state.lock().expect("record").free();
                eprintln!("virtax-watch {at}: free {free} {:?}", stats(&source, "v-0"));
            }
        });
    }
    let model = within_a_minute("the writes once room came", move || {
        writing.join().expect("the writes")
    });
    settle(&source);
    model.check(&disk);
}

/// Counts the grants and loans asked of the cluster.
struct Asks {
    inner: Arc<View>,
    asked: Arc<AtomicU64>,
}

impl Cluster for Asks {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        self.inner.volume(volume)
    }
    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.inner.segment(layer)
    }
    fn lend(&self, layer: AnyLayer, count: u32, returns: u32) -> Vec<Segment> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.inner.lend(layer, count, returns)
    }
    fn layer(&self, layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        self.inner.layer(layer)
    }
    fn state(&self, point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        self.inner.state(point)
    }
    fn tell(&self, told: Told) {
        self.inner.tell(told);
    }
}

/// A pool that runs short a segment at a time, as another layer takes them,
/// while LAYERS live layers write: `paced`, each settles after each round;
/// `cleaned`, small writes besides that the cleaner copies. Once the pool is
/// at the reserve no layer's tail lacks more than C lets it, no layer keeps
/// room it could give back, and whatever was written over comes back with no
/// room from outside. Answers the longest tail seen at the reserve.
fn gradually_short(paced: bool, cleaned: bool) -> u64 {
    const LAYERS: u64 = 4;
    let place = short_place(48);
    let source = place.worker("worker-0");
    let mut disks = Vec::new();
    for at in 0..LAYERS {
        let name = format!("v{at}");
        place.record.put(
            &name,
            4 * MIB,
            &[],
            Some(&format!("{name}-0")),
            Some("worker-0"),
        );
        let disk = source.warm(&VolumeName::from(name.as_str())).expect("warm");
        let mut model = Model::new(4 * MIB);
        scribble(&mut model, &disk, at + 1, 30);
        disk.flush().expect("a flush");
        disks.push((name, disk, model));
    }
    settle(&source);
    let names: Vec<String> = disks
        .iter()
        .map(|(name, _, _)| format!("{name}-0"))
        .collect();
    let writing = {
        let source = Arc::clone(&source);
        thread::spawn(move || {
            thread::scope(|scope| {
                for (_, disk, model) in &mut disks {
                    let source = &source;
                    scope.spawn(move || {
                        for round in 0..30u64 {
                            overwrite(model, disk, 1, MIB);
                            if cleaned {
                                model.write(
                                    disk,
                                    (round % 3) * MIB,
                                    &pattern(round + 9, (128 << 10) as usize),
                                );
                            }
                            disk.flush().expect("a flush");
                            if paced {
                                settle(source);
                            }
                        }
                    });
                }
            });
            disks
        })
    };
    // Another layer takes one free segment at a time, down to the reserve.
    while free(&place) > KEPT && !writing.is_finished() {
        fill_to(&place, free(&place) - 1);
        thread::sleep(Duration::from_millis(10));
    }
    fill_to(&place, KEPT);
    let since = Instant::now();
    let mut longest = 0;
    loop {
        let all: Vec<_> = names.iter().map(|name| stats(&source, name)).collect();
        longest = longest.max(
            all.iter()
                .map(|now| now.end.saturating_sub(now.pushed) / SEGMENT)
                .max()
                .unwrap_or(0),
        );
        let still = all
            .iter()
            .all(|now| now.owed == 0 && now.unreached == 0 && now.pinned.is_empty());
        let waits = !source.waiting_volumes(Duration::from_secs(1)).is_empty();
        if writing.is_finished() || (still && waits) {
            break;
        }
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "every layer drains and gives back by itself, or the writes end: {all:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
    hand_back(&place, usize::MAX);
    let disks = within_a_minute("the writes once room came", move || {
        writing.join().expect("the writes")
    });
    settle(&source);
    for (name, disk, model) in &disks {
        let now = repaid(&source, &format!("{name}-0"));
        assert_eq!(now.pushed, now.end, "{name} pushes all it writes: {now:?}");
        assert_eq!(now.owed, 0, "{name} gave back what it borrowed: {now:?}");
        model.check(disk);
    }
    assert!(free(&place) >= KEPT, "the reserve is whole again");
    longest
}

#[test]
fn a_pool_short_by_degrees_paced_with_the_cleaner() {
    let longest = gradually_short(true, true);
    assert!(longest <= 3, "a tail of {longest} segments at the reserve");
}

#[test]
fn a_pool_short_by_degrees_unpaced_with_the_cleaner() {
    let longest = gradually_short(false, true);
    assert!(longest <= 3, "a tail of {longest} segments at the reserve");
}

#[test]
fn a_pool_short_by_degrees_paced_the_guest_alone() {
    let longest = gradually_short(true, false);
    assert!(longest <= 3, "a tail of {longest} segments at the reserve");
}

#[test]
fn a_pool_short_by_degrees_unpaced_the_guest_alone() {
    let longest = gradually_short(false, false);
    assert!(longest <= 3, "a tail of {longest} segments at the reserve");
}

/// A pool that turns short in one step under a layer that only grows, its
/// tail unplaced: it is lent nothing, ever; it waits, saying how many
/// segments it needs and that it would give back none; nothing spins; room
/// from outside lets it go on.
#[test]
fn a_layer_that_only_grows_is_lent_nothing_and_says_what_it_waits_for() {
    let place = short_place(32);
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", 32 * MIB, &[], Some("v-0"), Some("worker-0"));
    let held = Arc::new(WritesHeld::new(Arc::clone(&place.pool)));
    let source = place.worker_on("worker-0", Arc::clone(&held) as Arc<dyn PoolIo>);
    let disk = source.warm(&volume).expect("warm");
    let mut model = Model::new(32 * MIB);
    for at in 0..6u64 {
        model.write(&disk, at * 2 * MIB, &pattern(at + 1, (2 * MIB) as usize));
    }
    disk.flush().expect("a flush");
    fill_to(&place, KEPT);
    held.let_go();
    let since = Instant::now();
    let waiting = loop {
        let now = stats(&source, "v-0");
        if now.unlent.is_some() {
            break now;
        }
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "the layer says what it waits for: {now:?}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let (needed, returns) = waiting.unlent.expect("what it waits for");
    assert!(
        needed > 0 && returns == 0,
        "it needs {needed} and would give back {returns}"
    );
    assert_eq!(
        waiting.borrowed, 0,
        "a layer that only grows is lent nothing: {waiting:?}"
    );
    thread::sleep(Duration::from_secs(2));
    let still = stats(&source, "v-0");
    assert_eq!(still.borrowed, 0, "{still:?}");
    assert!(still.pushed < still.end, "it waits: {still:?}");
    hand_back(&place, usize::MAX);
    settle(&source);
    let done = stats(&source, "v-0");
    assert_eq!(done.pushed, done.end, "{done:?}");
    assert_eq!(done.borrowed, 0, "{done:?}");
    model.check(&disk);
}
