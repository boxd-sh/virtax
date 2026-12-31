//! From rules 17: frozen layers of a volume merged into one from what the
//! pool holds, and the merged layer put in their place in the chain: every
//! byte reads the same on the running disk, and from the pool on another
//! worker; the orders are answered the same when given again; and a run
//! that is not one is refused with nothing made.

use super::*;

fn volume() -> VolumeName {
    VolumeName::from("v")
}

fn name(name: &str) -> LayerName {
    LayerName::from(name)
}

/// A merge as told: its run and the places of the layer it made.
type MergeTold = (Vec<LayerName>, Vec<(PoolName, u64)>);

/// What a merge into `into` told, if it did: its run and places.
fn merged(place: &Place, into: &str) -> Vec<MergeTold> {
    place
        .record
        .told()
        .into_iter()
        .filter_map(|told| match told {
            Told::Merged {
                into: merged,
                run,
                places,
                ..
            } if merged == name(into) => Some((run, places)),
            _ => None,
        })
        .collect()
}

fn replaced(place: &Place, into: &str) -> usize {
    place
        .record
        .told()
        .iter()
        .filter(|told| matches!(told, Told::Replaced { into: merged, .. } if *merged == name(into)))
        .count()
}

fn until_replaced(place: &Place, into: &str, count: usize) {
    let since = Instant::now();
    while replaced(place, into) < count {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "{into} told replaced {count} times"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// A volume opened as `v-0`, then frozen three times with writes and
/// zeroes before each: `v-1` and `v-2` are begun here and whole, `v-3` is
/// its live layer. Answers the engine, the disk, the model as the run's top
/// left it, and the model as it is.
fn three_frozen(place: &Place, size: u64) -> (Arc<Engine>, Arc<Disk>, Model, Model) {
    let mut model = Model::new(size);
    open_on(place, "worker-0");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume()).expect("warm");
    scribble(&mut model, &disk, 61, 120);
    for (live, seed, zeroed) in [("v-1", 62, MIB), ("v-2", 63, 3 * MIB)] {
        engine.freeze(&volume(), name(live)).expect("a freeze");
        scribble(&mut model, &disk, seed, 120);
        model.zero(&disk, zeroed, 512 * 1024);
    }
    engine.freeze(&volume(), name("v-3")).expect("a freeze");
    let run_top = model.clone();
    scribble(&mut model, &disk, 64, 60);
    disk.flush().expect("a flush");
    settle(&engine);
    (engine, disk, run_top, model)
}

#[test]
fn a_run_merged_and_put_in_its_place_reads_the_same_on_its_running_disk_and_from_the_pool_elsewhere()
 {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, disk, run_top, mut model) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    let places = engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge");
    assert_eq!(
        merged(&place, "m-1"),
        [(run.clone(), places.clone())],
        "the merge is told once, with its run and its places"
    );
    assert!(
        !place.record.whole(&AnyLayer::Disk(name("m-1"))),
        "a merge's layer is never told whole on its own"
    );
    assert!(!places.is_empty());
    assert_eq!(
        engine.chain_names(&volume()),
        Some((
            Some(name("v-3")),
            vec![name("v-0"), name("v-1"), name("v-2")]
        )),
        "the chain is as it was until the record has the merge"
    );
    model.check(&disk);

    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap");
    until_replaced(&place, "m-1", 1);
    assert_eq!(
        engine.chain_names(&volume()),
        Some((Some(name("v-3")), vec![name("v-0"), name("m-1")])),
        "the merged layer takes the run's place"
    );
    model.check(&disk);
    scribble(&mut model, &disk, 65, 60);
    model.check(&disk);

    // Given again, each is answered the same.
    assert_eq!(
        engine
            .merge(&volume(), &run, &name("m-1"))
            .expect("the merge again"),
        places
    );
    assert_eq!(merged(&place, "m-1").len(), 2);
    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap again");
    until_replaced(&place, "m-1", 2);

    // From the pool, on a worker that never had the run open.
    place
        .record
        .put("merged", size, &["v-0", "m-1"], None, None);
    let other = place.worker("worker-1");
    let read = other
        .warm(&VolumeName::from("merged"))
        .expect("the merged chain warms on another worker");
    run_top.check(&read);
    let _ = other.stop();
    let _ = engine.stop();
}

#[test]
fn a_run_that_is_not_one_is_refused_and_nothing_is_made() {
    let place = Place::small();
    let (engine, disk, _, model) = three_frozen(&place, 8 * MIB);
    for (run, why) in [
        (vec!["v-1"], "a single layer"),
        (vec!["v-0", "v-2"], "layers with one between"),
        (vec!["v-2", "v-1"], "layers out of order"),
        (vec!["v-2", "v-3"], "the live layer"),
        (vec!["v-1", "v-9"], "a layer not in the chain"),
    ] {
        let run: Vec<LayerName> = run.into_iter().map(name).collect();
        assert!(
            engine.merge(&volume(), &run, &name("m-no")).is_err(),
            "{why} is refused"
        );
        assert!(
            engine.replace(&volume(), &run, &name("m-no")).is_err(),
            "{why} is not swapped"
        );
    }
    assert!(merged(&place, "m-no").is_empty(), "nothing is told merged");
    assert!(
        place
            .record
            .places_of(&AnyLayer::Disk(name("m-no")))
            .is_empty(),
        "no place is taken for a merge refused"
    );
    assert_eq!(
        engine.chain_names(&volume()),
        Some((
            Some(name("v-3")),
            vec![name("v-0"), name("v-1"), name("v-2")]
        ))
    );
    model.check(&disk);
    assert!(
        engine
            .merge(
                &VolumeName::from("w"),
                &[name("v-1"), name("v-2")],
                &name("m-no")
            )
            .is_err(),
        "a volume not open here is refused"
    );
    let _ = engine.stop();
}

/// A machine writes all through a merge and its swap: nothing of the merge
/// waits on its writes nor they on it, and every byte reads as written.
#[test]
fn a_disk_written_all_through_a_merge_and_its_swap_reads_as_written() {
    let place = Place::small();
    let (engine, disk, _, model) = three_frozen(&place, 8 * MIB);
    let model = Arc::new(Mutex::new(model));
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (disk, model, stop) = (Arc::clone(&disk), Arc::clone(&model), Arc::clone(&stop));
        thread::spawn(move || {
            let mut seed = 70;
            let mut rounds = 0;
            while !stop.load(Ordering::SeqCst) || rounds < 4 {
                scribble(&mut model.lock().expect("model"), &disk, seed, 20);
                seed += 1;
                rounds += 1;
            }
            rounds
        })
    };
    let run = vec![name("v-1"), name("v-2")];
    engine
        .merge(&volume(), &run, &name("m-2"))
        .expect("the merge");
    engine
        .replace(&volume(), &run, &name("m-2"))
        .expect("the swap");
    until_replaced(&place, "m-2", 1);
    stop.store(true, Ordering::SeqCst);
    let rounds = writer.join().expect("the writer");
    assert!(rounds >= 4, "the machine wrote on through the merge");
    model.lock().expect("model").check(&disk);
    let _ = engine.stop();
}
