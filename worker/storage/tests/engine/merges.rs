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

/// The places the record has for `layer`, by their use.
fn uses_of(place: &Place, layer: &str) -> Vec<((PoolName, u64), bool)> {
    let layer = AnyLayer::Disk(name(layer));
    let state = place.record.state.lock().expect("record");
    state
        .segments
        .iter()
        .filter(|segment| segment.layer() == Some(&layer))
        .map(|segment| {
            (
                (segment.on.clone(), segment.at),
                matches!(segment.usage, Use::Sealed { .. }),
            )
        })
        .collect()
}

/// The places of `layer` told given back.
fn given_back(place: &Place, layer: &str) -> BTreeSet<(PoolName, u64)> {
    place
        .record
        .told()
        .into_iter()
        .filter_map(|told| match told {
            Told::GivenBack {
                layer: AnyLayer::Disk(given),
                segments,
            } if given == name(layer) => Some(segments),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The volume's record as the three freezes left it, for a worker that
/// starts again: the run in its chain, or `merged` in its place.
fn chain_again(place: &Place, size: u64, merged: bool) {
    let frozen: &[&str] = match merged {
        true => &["v-0", "m-1"],
        false => &["v-0", "v-1", "v-2"],
    };
    place
        .record
        .put("v", size, frozen, Some("v-3"), Some("worker-0"));
}

/// Cut while it writes its layer (the layer never whole), and the storage
/// server started again: the merge ordered again gives back every place the
/// cut one held, makes its layer anew and is told once, and the disk reads
/// as written through it.
#[test]
fn a_merge_cut_before_its_layer_is_whole_is_made_anew_after_a_restart_its_places_given_back() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, model) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    virtax_storage::engine::hold_whole_under(place.dir.path(), true);
    assert!(
        engine.merge(&volume(), &run, &name("m-1")).is_err(),
        "a merge whose layer is not whole is not told merged"
    );
    virtax_storage::engine::hold_whole_under(place.dir.path(), false);
    assert!(merged(&place, "m-1").is_empty());
    let cut: BTreeSet<(PoolName, u64)> = uses_of(&place, "m-1")
        .into_iter()
        .map(|(at, sealed)| {
            assert!(!sealed, "nothing of a merge never told is sealed");
            at
        })
        .collect();
    assert!(!cut.is_empty(), "the cut merge held places");
    let _ = engine.stop();
    drop(engine);
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume()).expect("warm after the restart");
    let places = engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge ordered again");
    assert_eq!(
        given_back(&place, "m-1"),
        cut,
        "every place the cut merge held is given back"
    );
    assert_eq!(merged(&place, "m-1").len(), 1, "told merged once");
    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap");
    until_replaced(&place, "m-1", 1);
    assert!(!places.is_empty());
    model.check(&disk);
    let _ = engine.stop();
}

/// Whole and told merged, the record not having taken it (its places still
/// held), and the storage server started again: the merge ordered again
/// opens the layer from the pool and tells the same places, making nothing
/// and giving nothing back.
#[test]
fn a_merge_whole_whose_word_was_not_taken_is_told_again_after_a_restart_with_the_same_places() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, model) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    let places: BTreeSet<(PoolName, u64)> = engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge")
        .into_iter()
        .collect();
    let _ = engine.stop();
    drop(engine);
    {
        let into = AnyLayer::Disk(name("m-1"));
        let mut state = place.record.state.lock().expect("record");
        for segment in &mut state.segments {
            if segment.layer() == Some(&into) {
                segment.usage = Use::Held {
                    by: NodeName::from("worker-0"),
                    layer: into.clone(),
                };
            }
        }
    }
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume()).expect("warm after the restart");
    let again: BTreeSet<(PoolName, u64)> = engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge ordered again")
        .into_iter()
        .collect();
    assert_eq!(again, places, "the same places are told");
    assert!(
        given_back(&place, "m-1").is_empty(),
        "nothing is given back"
    );
    assert_eq!(merged(&place, "m-1").len(), 2);
    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap");
    until_replaced(&place, "m-1", 1);
    model.check(&disk);
    let _ = engine.stop();
}

/// Taken by the record, and the storage server started again before its
/// swap (or after it, before it was told replaced): the volume opens with
/// the merged layer in the run's place, the swap ordered again is answered
/// at once, and the disk reads as written.
#[test]
fn a_merge_the_record_took_opens_in_its_place_after_a_restart_swapped_or_not() {
    for swapped in [false, true] {
        let place = Place::small();
        let size = 8 * MIB;
        let (engine, _, _, model) = three_frozen(&place, size);
        let run = vec![name("v-1"), name("v-2")];
        engine
            .merge(&volume(), &run, &name("m-1"))
            .expect("the merge");
        if swapped {
            engine
                .replace(&volume(), &run, &name("m-1"))
                .expect("the swap");
            until_replaced(&place, "m-1", 1);
        }
        let _ = engine.stop();
        drop(engine);
        chain_again(&place, size, true);
        let engine = place.worker("worker-0");
        let disk = engine.warm(&volume()).expect("warm after the restart");
        assert_eq!(
            engine.chain_names(&volume()),
            Some((Some(name("v-3")), vec![name("v-0"), name("m-1")])),
            "the volume opens with the merged layer in the run's place"
        );
        let told = replaced(&place, "m-1");
        engine
            .replace(&volume(), &run, &name("m-1"))
            .expect("the swap ordered again");
        until_replaced(&place, "m-1", told + 1);
        model.check(&disk);
        let _ = engine.stop();
    }
}

/// Whether `layer` has a dir on worker-0's disk.
fn on_disk(place: &Place, layer: &str) -> bool {
    place
        .dir
        .path()
        .join("worker-0")
        .join("layers")
        .join(layer)
        .exists()
}

/// The merges the engine holds unfinished, as a Sizes says them.
fn unfinished(engine: &Engine) -> Vec<(String, Vec<String>, String)> {
    engine
        .unfinished_merges()
        .into_iter()
        .map(|merge| (merge.volume, merge.run, merge.into))
        .collect()
}

/// Seals nothing of `layer` in the record: its merge was told and the
/// record did not take it.
fn not_taken(place: &Place, layer: &str) {
    let into = AnyLayer::Disk(name(layer));
    let mut state = place.record.state.lock().expect("record");
    for segment in &mut state.segments {
        if segment.layer() == Some(&into) {
            segment.usage = Use::Held {
                by: NodeName::from("worker-0"),
                layer: into.clone(),
            };
        }
    }
}

/// A merge cut by a restart is named unfinished by the engine started
/// again, with its volume and run, and given up by an OrderForget of its
/// layer: every place it held given back, its dir gone, named no more.
#[test]
fn a_merge_cut_by_a_restart_is_named_unfinished_and_given_up_by_a_forget_of_its_layer() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, _model) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    virtax_storage::engine::hold_whole_under(place.dir.path(), true);
    assert!(engine.merge(&volume(), &run, &name("m-1")).is_err());
    virtax_storage::engine::hold_whole_under(place.dir.path(), false);
    let cut: BTreeSet<(PoolName, u64)> = uses_of(&place, "m-1")
        .into_iter()
        .map(|(at, _)| at)
        .collect();
    assert!(!cut.is_empty());
    let _ = engine.stop();
    drop(engine);
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let _disk = engine.warm(&volume()).expect("warm after the restart");
    let said = vec![(
        "v".to_owned(),
        vec!["v-1".to_owned(), "v-2".to_owned()],
        "m-1".to_owned(),
    )];
    assert_eq!(
        unfinished(&engine),
        said,
        "named unfinished after the restart"
    );
    let refused = engine
        .forget(&[LocalLayer::Disk(name("m-1"))])
        .expect("the give-up");
    assert!(refused.is_empty(), "nothing refused: {refused:?}");
    assert_eq!(
        given_back(&place, "m-1"),
        cut,
        "every place it held is given back"
    );
    assert!(!on_disk(&place, "m-1"), "its dir is gone");
    assert!(unfinished(&engine).is_empty(), "named no more");
    let _ = engine.stop();
    drop(engine);
    let engine = place.worker("worker-0");
    assert!(unfinished(&engine).is_empty(), "nor after a restart");
    let _ = engine.stop();
}

/// A merge told and not taken by the record is named unfinished while it
/// runs on, and after a restart; its give-up gives back the places it is
/// made of; a merge the record took is not given up, its give-up refused
/// with nothing touched, and once swapped in it is named no more, after a
/// restart too.
#[test]
fn a_merge_not_taken_is_given_up_and_one_taken_is_refused_then_settled_by_its_swap() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, model) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge");
    assert_eq!(unfinished(&engine).len(), 1, "told merged, not swapped in");
    let refused = engine
        .forget(&[LocalLayer::Disk(name("m-1"))])
        .expect("the give-up of a merge taken");
    assert!(
        matches!(
            refused.as_slice(),
            [Refused {
                by: InUse::Taken,
                ..
            }]
        ),
        "refused as taken: {refused:?}"
    );
    assert!(on_disk(&place, "m-1"), "nothing of it touched");
    assert!(given_back(&place, "m-1").is_empty());
    assert!(uses_of(&place, "m-1").iter().all(|(_, sealed)| *sealed));
    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap");
    until_replaced(&place, "m-1", 1);
    assert!(unfinished(&engine).is_empty(), "swapped in: named no more");
    model.check(&engine.disk(&volume()).expect("the disk"));
    let _ = engine.stop();
    drop(engine);
    chain_again(&place, size, true);
    let engine = place.worker("worker-0");
    assert!(unfinished(&engine).is_empty(), "nor after a restart");
    let _ = engine.stop();
    drop(engine);

    let place = Place::small();
    let (engine, _, _, _model) = three_frozen(&place, size);
    engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge");
    let _ = engine.stop();
    drop(engine);
    not_taken(&place, "m-1");
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let _disk = engine.warm(&volume()).expect("warm after the restart");
    assert_eq!(unfinished(&engine).len(), 1, "named after the restart");
    let made: BTreeSet<(PoolName, u64)> = uses_of(&place, "m-1")
        .into_iter()
        .map(|(at, _)| at)
        .collect();
    let refused = engine
        .forget(&[LocalLayer::Disk(name("m-1"))])
        .expect("the give-up");
    assert!(refused.is_empty(), "nothing refused: {refused:?}");
    assert_eq!(
        given_back(&place, "m-1"),
        made,
        "the places it is made of are given back"
    );
    assert!(!on_disk(&place, "m-1"));
    assert!(unfinished(&engine).is_empty());
    let _ = engine.stop();
}

/// A volume written all the time by two writers, frozen, its two newest
/// frozen layers merged (the live layer's parent among them) and swapped in,
/// round after round, so that from the third on a merge merges a merge:
/// every write is answered within a bound, and the disk reads back as each
/// writer last wrote its half of it, here and from the pool on a worker that
/// never had it open.
#[test]
fn every_write_is_answered_across_freezes_merges_and_swaps_round_after_round() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let place = Place::small();
    let size = 8 * MIB;
    let mut model = Model::new(size);
    open_on(&place, "worker-0");
    let engine = place.worker("worker-0");
    let disk = engine.warm(&volume()).expect("warm");
    scribble(&mut model, &disk, 61, 40);
    let stop = Arc::new(AtomicBool::new(false));
    // When each writer's write under way began, in ms since `epoch`; 0 for none.
    let epoch = Instant::now();
    let began: Arc<Vec<AtomicU64>> = Arc::new((0..2).map(|_| AtomicU64::new(0)).collect());
    // Each writer its own half of the disk, and its own model of it.
    let half = size / 2;
    let writers: Vec<_> = (0..2u64)
        .map(|writer| {
            let (disk, stop, began) = (Arc::clone(&disk), Arc::clone(&stop), Arc::clone(&began));
            let mut model = model.clone();
            thread::spawn(move || {
                let mut state = 7 + writer;
                let mut written = 0u64;
                while !stop.load(Ordering::Acquire) {
                    state = next(state);
                    let len = ((state >> 40) % 16 + 1) * 4096;
                    let at = writer * half + (state >> 9) % ((half - len) / 4096) * 4096;
                    began[writer as usize]
                        .store(epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
                    model.write(&disk, at, &pattern(state, len as usize));
                    began[writer as usize].store(0, Ordering::Release);
                    written += 1;
                }
                (written, model)
            })
        })
        .collect();
    let watching = {
        let (stop, began) = (Arc::clone(&stop), Arc::clone(&began));
        thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let now = epoch.elapsed().as_millis() as u64 + 1;
                for (writer, at) in began.iter().enumerate() {
                    let at = at.load(Ordering::Acquire);
                    if at != 0 && now.saturating_sub(at) > 60_000 {
                        eprintln!(
                            "writer {writer}'s write is not answered after {} ms",
                            now.saturating_sub(at)
                        );
                        std::process::abort();
                    }
                }
                thread::sleep(Duration::from_millis(200));
            }
        })
    };
    let mut frozen: Vec<LayerName> = Vec::new();
    for round in 0..300u32 {
        // The live layer is v-{round}; the freeze makes v-{round + 1}.
        engine
            .freeze(&volume(), name(&format!("v-{}", round + 1)))
            .expect("a freeze");
        frozen.push(name(&format!("v-{round}")));
        if frozen.len() >= 3 {
            let run = frozen[frozen.len() - 2..].to_vec();
            let into = name(&format!("m-{round}"));
            let since = Instant::now();
            while let Err(error) = engine.merge(&volume(), &run, &into) {
                assert!(
                    since.elapsed() < Duration::from_secs(30),
                    "round {round}: the run is not merged within 30 s: {error}"
                );
                thread::sleep(Duration::from_millis(10));
            }
            engine.replace(&volume(), &run, &into).expect("a swap");
            until_replaced(&place, into.as_str(), 1);
            // As the record does once every reader let the run go.
            {
                let gone: Vec<AnyLayer> = run.iter().cloned().map(AnyLayer::Disk).collect();
                let mut state = place.record.state.lock().expect("record");
                for segment in &mut state.segments {
                    if segment.layer().is_some_and(|layer| gone.contains(layer)) {
                        segment.usage = Use::Free;
                    }
                }
            }
            frozen.truncate(frozen.len() - 2);
            frozen.push(into);
        }
        if round % 10 == 0 {
            eprintln!(
                "round {round}: free {} chain {:?}",
                place.record.state.lock().expect("record").free(),
                engine
                    .chain_names(&volume())
                    .map(|(_, frozen)| frozen.len())
            );
        }
        // A write begun after `now` was read stamps a later time than it:
        // waited for no time yet, never a negative one.
        let now = epoch.elapsed().as_millis() as u64 + 1;
        for (writer, at) in began.iter().enumerate() {
            let at = at.load(Ordering::Acquire);
            assert!(
                at == 0 || now.saturating_sub(at) < 10_000,
                "round {round}: writer {writer}'s write is not answered after {} ms; chain {:?}",
                now.saturating_sub(at),
                engine.chain_names(&volume())
            );
        }
    }
    stop.store(true, Ordering::Release);
    watching.join().expect("the watch");
    let mut written: Vec<Model> = Vec::new();
    for writer in writers {
        let (count, model) = writer.join().expect("a writer");
        assert!(count > 0);
        written.push(model);
    }
    // The disk as the two writers left it: each half as its writer wrote it.
    let mut last = written[0].clone();
    last.bytes[half as usize..].copy_from_slice(&written[1].bytes[half as usize..]);
    last.check(&disk);
    // From the pool, on a worker that never had it open: the live layer
    // frozen too, everything whole, the chain as the record has it.
    engine
        .freeze(&volume(), name("v-301"))
        .expect("the last freeze");
    frozen.push(name("v-300"));
    settle(&engine);
    let names: Vec<String> = frozen.iter().map(ToString::to_string).collect();
    let chain: Vec<&str> = names.iter().map(String::as_str).collect();
    place.record.put("copy", size, &chain, None, None);
    let other = place.worker("worker-1");
    let read = other
        .warm(&VolumeName::from("copy"))
        .expect("the chain warms on another worker");
    last.check(&read);
    let _ = other.stop();
    let _ = engine.stop();
}

/// A write that waits for room in the pool while a merge's swap is made
/// holds no chain: the swap is told replaced while the write still waits,
/// so that the record can free the run's places, which are its room.
#[test]
fn a_swap_is_told_replaced_while_a_write_waits_for_room() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, disk, _, _) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    engine
        .merge(&volume(), &run, &name("m-1"))
        .expect("the merge");
    // No room left: every free place is another worker's.
    let taken: Vec<(PoolName, u64)> = {
        let mut state = place.record.state.lock().expect("record");
        let mut taken = Vec::new();
        for segment in &mut state.segments {
            if segment.usage == Use::Free {
                segment.usage = Use::Held {
                    by: NodeName::from("worker-9"),
                    layer: AnyLayer::Disk(name("elsewhere")),
                };
                taken.push((segment.on.clone(), segment.at));
            }
        }
        taken
    };
    let stop = Arc::new(AtomicBool::new(false));
    let written = Arc::new(AtomicU64::new(0));
    let writer = {
        let (disk, stop, written) = (Arc::clone(&disk), Arc::clone(&stop), Arc::clone(&written));
        thread::spawn(move || {
            let mut state = 91u64;
            while !stop.load(Ordering::Acquire) {
                state = next(state);
                let at = (state >> 9) % (size / MIB) * MIB;
                disk.write(at, &pattern(state, MIB as usize))
                    .expect("a write");
                written.fetch_add(1, Ordering::AcqRel);
            }
        })
    };
    // The writer waits for room: nothing written for a second.
    let since = Instant::now();
    loop {
        let before = written.load(Ordering::Acquire);
        thread::sleep(Duration::from_secs(1));
        if written.load(Ordering::Acquire) == before {
            break;
        }
        assert!(
            since.elapsed() < Duration::from_secs(120),
            "the writer comes to wait for room"
        );
    }
    let waited_at = written.load(Ordering::Acquire);
    engine
        .replace(&volume(), &run, &name("m-1"))
        .expect("the swap");
    until_replaced(&place, "m-1", 1);
    assert_eq!(
        written.load(Ordering::Acquire),
        waited_at,
        "told replaced while the write still waits for room"
    );
    // The record frees the run's places and gives the room back.
    {
        let gone: Vec<AnyLayer> = run.iter().cloned().map(AnyLayer::Disk).collect();
        let mut state = place.record.state.lock().expect("record");
        for segment in &mut state.segments {
            if segment.layer().is_some_and(|layer| gone.contains(layer))
                || taken.contains(&(segment.on.clone(), segment.at))
            {
                segment.usage = Use::Free;
            }
        }
    }
    let since = Instant::now();
    while written.load(Ordering::Acquire) == waited_at {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the write that waited is answered once there is room"
        );
        thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::Release);
    writer.join().expect("the writer");
    let _ = engine.stop();
}

/// A test's hold of a merge: the merge makes its layer and waits before it
/// is told merged; let go, it is told merged once; made to fail, it is not
/// told, and the merge is left unfinished.
#[test]
fn a_held_merge_waits_before_it_is_told_merged_and_goes_on_or_fails_as_its_test_says() {
    for fails in [false, true] {
        let place = Place::small();
        let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
        let run = vec![name("v-1"), name("v-2")];
        let held =
            virtax_storage::engine::merge_held::hold_under(place.dir.path(), volume().as_str());
        let merging = {
            let (engine, run) = (Arc::clone(&engine), run.clone());
            thread::spawn(move || engine.merge(&volume(), &run, &name("m-1")))
        };
        assert!(
            held.reached(Duration::from_secs(60)),
            "the merge reaches its hold"
        );
        assert!(
            merged(&place, "m-1").is_empty(),
            "not told merged while held"
        );
        match fails {
            false => held.go(),
            true => held.fail(),
        }
        assert!(held.done(Duration::from_secs(10)), "past its hold");
        let answered = merging.join().expect("the merge");
        match fails {
            false => {
                assert!(answered.is_ok(), "{answered:?}");
                assert_eq!(merged(&place, "m-1").len(), 1, "told merged once");
            }
            true => {
                assert!(answered.is_err(), "made to fail");
                assert!(merged(&place, "m-1").is_empty(), "never told merged");
                assert_eq!(
                    engine.unfinished_merges().len(),
                    1,
                    "left unfinished, as one cut there is"
                );
            }
        }
        let _ = engine.stop();
    }
}

/// A merge's layer is written by this engine while the merge is under way:
/// a put of it a bucket refuses on a place's earlier life is written over,
/// as any layer's written here, not asked again as one no writer here owns.
#[test]
fn a_merge_s_layer_is_written_here_while_its_merge_is_under_way() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    let run = vec![name("v-1"), name("v-2")];
    let into = AnyLayer::Disk(name("m-1"));
    assert!(!engine.writes(&into), "no merge into m-1 is under way");
    let held = virtax_storage::engine::merge_held::hold_under(place.dir.path(), volume().as_str());
    let merging = {
        let (engine, run) = (Arc::clone(&engine), run.clone());
        thread::spawn(move || engine.merge(&volume(), &run, &name("m-1")))
    };
    assert!(
        held.reached(Duration::from_secs(60)),
        "the merge reaches its hold"
    );
    assert!(
        engine.writes(&into),
        "m-1 is written here while its merge is under way"
    );
    held.go();
    merging.join().expect("the merge").expect("merged");
    assert!(
        !engine.writes(&into),
        "and no more once it is merged and whole"
    );
    let _ = engine.stop();
}

/// A merge waits, writing nothing, while this worker's disk does not hold
/// its layer above the reserve its machines' writes keep; it goes on once
/// the disk does; and a merge that waits so ends once its volume is let go
/// of here.
#[test]
fn a_merge_writes_nothing_while_the_worker_s_disk_lacks_room_for_it_above_its_reserve() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    let run = vec![name("v-1"), name("v-2")];
    let gib = 1u64 << 30;
    // A disk of 64 GiB with its reserve of 2 GiB and 2 GiB free: no room.
    engine.room_seen(2 * gib, 2 * gib, 64 * gib);
    let merging = {
        let (engine, run) = (Arc::clone(&engine), run.clone());
        thread::spawn(move || engine.merge(&volume(), &run, &name("m-1")))
    };
    thread::sleep(Duration::from_secs(3));
    assert!(!merging.is_finished(), "the merge waits for room");
    assert!(merged(&place, "m-1").is_empty(), "nothing merged");
    assert!(
        uses_of(&place, "m-1").is_empty(),
        "nothing of the merged layer is written or granted while it waits"
    );
    // Room comes back.
    engine.room_seen(32 * gib, 2 * gib, 64 * gib);
    let places = merging.join().expect("the merge").expect("merged");
    assert!(!places.is_empty());
    assert_eq!(merged(&place, "m-1").len(), 1, "told merged once room came");

    // Waiting again, into another layer, the volume let go of: it ends.
    engine.room_seen(2 * gib, 2 * gib, 64 * gib);
    let merging = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-0"), name("v-1")], &name("m-2")))
    };
    thread::sleep(Duration::from_secs(2));
    assert!(!merging.is_finished(), "the merge waits for room");
    engine.drop_volume(&volume()).expect("the volume let go of");
    let since = Instant::now();
    while !merging.is_finished() {
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "a merge whose volume is let go of ends"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        merging.join().expect("the merge").is_err(),
        "and is not merged"
    );
    assert!(merged(&place, "m-2").is_empty());
    let _ = engine.stop();
}

/// A merge into a layer left unfinished here by a merge of another run is
/// refused: a merge's layer is named for its run.
#[test]
fn a_merge_into_a_layer_left_unfinished_by_another_run_is_refused() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, _) = three_frozen(&place, size);
    virtax_storage::engine::hold_whole_under(place.dir.path(), true);
    assert!(
        engine
            .merge(&volume(), &[name("v-1"), name("v-2")], &name("m-1"))
            .is_err()
    );
    virtax_storage::engine::hold_whole_under(place.dir.path(), false);
    let _ = engine.stop();
    drop(engine);
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let _disk = engine.warm(&volume()).expect("warm after the restart");
    let refused = engine.merge(&volume(), &[name("v-0"), name("v-1")], &name("m-1"));
    assert!(
        refused.is_err(),
        "another run into the same layer: {refused:?}"
    );
    assert!(merged(&place, "m-1").is_empty());
    let _ = engine.stop();
}

/// Whether a Local told now names `layer` as kept on this worker's disk.
fn local_names(engine: &Engine, layer: &str) -> bool {
    engine
        .local_layers()
        .expect("the local layers")
        .contains(&LocalLayer::Disk(name(layer)))
}

/// A Local told while a merge waits for room, while it runs, and after a
/// cut left it unfinished, never leaves a place the record holds for its
/// layer unnamed: waiting, nothing is held for it; running and unfinished,
/// its layer is named kept.
#[test]
fn a_local_told_at_each_moment_of_a_merge_names_its_layer_whenever_a_place_is_held_for_it() {
    let place = Place::small();
    let size = 8 * MIB;
    let (engine, _, _, _) = three_frozen(&place, size);
    let run = vec![name("v-1"), name("v-2")];
    let gib = 1u64 << 30;

    // Waiting for room: nothing held for it, nothing to name.
    engine.room_seen(2 * gib, 2 * gib, 64 * gib);
    let merging = {
        let (engine, run) = (Arc::clone(&engine), run.clone());
        thread::spawn(move || engine.merge(&volume(), &run, &name("m-1")))
    };
    thread::sleep(Duration::from_secs(2));
    assert!(!merging.is_finished(), "the merge waits for room");
    assert!(
        uses_of(&place, "m-1").is_empty(),
        "nothing held for it while it waits"
    );

    // Running (held once its layer is whole, before it is told merged).
    let held = virtax_storage::engine::merge_held::hold_under(place.dir.path(), volume().as_str());
    engine.room_seen(32 * gib, 2 * gib, 64 * gib);
    assert!(
        held.reached(Duration::from_secs(60)),
        "the merge reaches its hold"
    );
    assert!(!uses_of(&place, "m-1").is_empty(), "places held for it");
    assert!(
        local_names(&engine, "m-1"),
        "a Local names it while it runs"
    );
    held.fail();
    assert!(merging.join().expect("the merge").is_err());

    // Left unfinished, and the storage server started again.
    assert!(
        !uses_of(&place, "m-1").is_empty(),
        "places still held for it"
    );
    let _ = engine.stop();
    drop(engine);
    chain_again(&place, size, false);
    let engine = place.worker("worker-0");
    let _disk = engine.warm(&volume()).expect("warm after the restart");
    assert_eq!(engine.unfinished_merges().len(), 1, "unfinished");
    assert!(local_names(&engine, "m-1"), "a Local names it, unfinished");
    let _ = engine.stop();
}

/// A run a merge reads is in use while the merge is under way, whatever
/// else is ordered: its volume let go of here and its layer forgotten, the
/// layer is refused as served until the merge ends, and forgotten after.
#[test]
fn a_run_s_layer_forgotten_while_its_merge_is_under_way_is_held_until_the_merge_ends() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    let run = vec![name("v-1"), name("v-2")];
    let held = virtax_storage::engine::merge_held::hold_under(place.dir.path(), volume().as_str());
    let merging = {
        let (engine, run) = (Arc::clone(&engine), run.clone());
        thread::spawn(move || engine.merge(&volume(), &run, &name("m-1")))
    };
    assert!(
        held.reached(Duration::from_secs(60)),
        "the merge reaches its hold"
    );
    // No chain names the run any more: only the merge under way uses it.
    engine.drop_volume(&volume()).expect("the volume let go of");
    let refused = engine
        .forget(&[LocalLayer::Disk(name("v-1"))])
        .expect("the forget");
    assert!(
        matches!(
            refused.as_slice(),
            [Refused {
                by: InUse::Served,
                ..
            }]
        ),
        "the run's layer is in use while its merge is under way: {refused:?}"
    );
    assert!(
        local_names(&engine, "v-1"),
        "and kept on this worker's disk"
    );
    held.go();
    let _ = merging.join().expect("the merge");
    let refused = engine
        .forget(&[LocalLayer::Disk(name("v-1"))])
        .expect("the forget again");
    assert!(
        refused.is_empty(),
        "forgotten once the merge ended: {refused:?}"
    );
    let _ = engine.stop();
}

/// Two merges at once on a disk with room above its reserve for one of
/// them: the second does not begin while the first holds the room promised
/// to it, though the first has written nothing yet, and begins once there
/// is room for it; neither waits on the other for good.
#[test]
fn a_merge_begins_only_with_room_for_it_beside_what_the_merges_under_way_still_write() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    // Nothing here the keeper could let go of for the merges.
    engine.make_room(u64::MAX);
    let gib = 1u64 << 30;
    // A disk of 64 GiB, its reserve of 2 GiB and margin of 1 GiB, with room
    // above them for one merge of the 8 MiB disk and not two; looked at as
    // the watcher does, nothing written meanwhile.
    let one = 3 * gib + 9 * MIB;
    let looking = Arc::new(std::sync::atomic::AtomicU64::new(one));
    let watcher = {
        let (engine, looking) = (Arc::clone(&engine), Arc::clone(&looking));
        thread::spawn(move || {
            loop {
                match looking.load(std::sync::atomic::Ordering::Relaxed) {
                    0 => return,
                    free => engine.room_seen(free, 2 * gib, 64 * gib),
                }
                thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let held =
        virtax_storage::engine::merge_held::hold_begun_under(place.dir.path(), volume().as_str());
    let first = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-1"), name("v-2")], &name("m-1")))
    };
    assert!(
        held.reached(Duration::from_secs(60)),
        "the first merge begins"
    );
    let second = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-0"), name("v-1")], &name("m-2")))
    };
    thread::sleep(Duration::from_secs(2));
    assert!(!second.is_finished(), "the second merge waits for room");
    assert!(
        uses_of(&place, "m-2").is_empty(),
        "nothing of the second merge is written or granted while it waits"
    );
    held.go();
    first.join().expect("the first merge").expect("merged");
    looking.store(32 * gib, std::sync::atomic::Ordering::Relaxed);
    second
        .join()
        .expect("the second merge")
        .expect("merged once there is room");
    assert_eq!(merged(&place, "m-2").len(), 1);
    looking.store(0, std::sync::atomic::Ordering::Relaxed);
    watcher.join().expect("the watcher");
    let _ = engine.stop();
}

/// A merge that waits for room the room keeper could not free does not ask
/// it, however often the disk is looked at: it is asked only when what it
/// could let go of would be enough.
#[test]
fn a_merge_that_waits_for_room_the_keeper_cannot_free_does_not_ask_it() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    engine.make_room(u64::MAX);
    let gib = 1u64 << 30;
    // Above the reserve and margin, where the keeper does nothing for the
    // machines' writes, and short of what the merge writes.
    let short = 3 * gib + MIB;
    let looking = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let watcher = {
        let (engine, looking) = (Arc::clone(&engine), Arc::clone(&looking));
        thread::spawn(move || {
            while looking.load(std::sync::atomic::Ordering::Relaxed) {
                engine.room_seen(short, 2 * gib, 64 * gib);
                thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let merging = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-1"), name("v-2")], &name("m-1")))
    };
    thread::sleep(Duration::from_secs(3));
    assert!(!merging.is_finished(), "the merge waits for room");
    assert_eq!(
        engine.merge_room_asks(),
        0,
        "the keeper is not asked for room it cannot make"
    );
    engine.drop_volume(&volume()).expect("the volume let go of");
    assert!(merging.join().expect("the merge").is_err());
    looking.store(false, std::sync::atomic::Ordering::Relaxed);
    watcher.join().expect("the watcher");
    let _ = engine.stop();
}

/// A run's layers a give-up passed over while its merge read them, its
/// volume let go of here, are given up as the merge ends: none stays open
/// here for good.
#[test]
fn a_run_s_layers_passed_over_by_a_give_up_while_its_merge_reads_them_are_given_up_as_it_ends() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    let held = virtax_storage::engine::merge_held::hold_under(place.dir.path(), volume().as_str());
    let merging = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-1"), name("v-2")], &name("m-1")))
    };
    assert!(
        held.reached(Duration::from_secs(60)),
        "the merge reaches its hold"
    );
    engine.drop_volume(&volume()).expect("the volume let go of");
    assert!(
        local_names(&engine, "v-1") && local_names(&engine, "v-2"),
        "the run is kept while its merge reads it"
    );
    held.go();
    let _ = merging.join().expect("the merge");
    assert!(
        !local_names(&engine, "v-1") && !local_names(&engine, "v-2"),
        "the run is given up as its merge ends, no volume here using it"
    );
    let _ = engine.stop();
}

/// A look at the worker's disk older than the room keeper acts on is not
/// begun on: the merge waits for a fresh one.
#[test]
fn a_merge_begins_on_no_look_at_the_worker_s_disk_older_than_the_keeper_acts_on() {
    let place = Place::small();
    let (engine, _, _, _) = three_frozen(&place, 8 * MIB);
    let gib = 1u64 << 30;
    engine.room_seen(32 * gib, 2 * gib, 64 * gib);
    thread::sleep(Duration::from_millis(800));
    let merging = {
        let engine = Arc::clone(&engine);
        thread::spawn(move || engine.merge(&volume(), &[name("v-1"), name("v-2")], &name("m-1")))
    };
    thread::sleep(Duration::from_secs(2));
    assert!(!merging.is_finished(), "the merge waits for a fresh look");
    assert!(uses_of(&place, "m-1").is_empty());
    engine.room_seen(32 * gib, 2 * gib, 64 * gib);
    merging
        .join()
        .expect("the merge")
        .expect("merged on a fresh look");
    let _ = engine.stop();
}
