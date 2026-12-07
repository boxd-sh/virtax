use super::*;
use virtax_storage::engine::Tail;

const SIZE: u64 = 32 * MIB;

/// The cluster's change at a switch, as far as the storage servers see it:
/// the volume open on `to`, and the places `from` held for its live layer
/// held by `to`.
fn switched(place: &Place, live: &str, from: &str, to: &str) {
    let mut state = place.record.state.lock().expect("record");
    let layer = AnyLayer::Disk(LayerName::from(live));
    for segment in &mut state.segments {
        if let Use::Held { by, layer: held } = &mut segment.usage
            && by.as_str() == from
            && *held == layer
        {
            *by = NodeName::from(to);
        }
    }
    if let Some(volume) = state.volumes.get_mut(&VolumeName::from("v")) {
        volume.open = Some(NodeName::from(to));
    }
}

/// How far `layer` is in the pool, as its writer last told.
fn pushed(place: &Place, layer: &str) -> u64 {
    place
        .record
        .told()
        .iter()
        .filter_map(|told| match told {
            Told::Pushed {
                layer: pushed,
                through,
                ..
            } if pushed.as_str() == layer => Some(*through),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

fn held_by(place: &Place, node: &str, live: &str) -> Vec<(PoolName, u64)> {
    let state = place.record.state.lock().expect("record");
    let layer = AnyLayer::Disk(LayerName::from(live));
    let mut held: Vec<(PoolName, u64)> = state
        .segments
        .iter()
        .filter(|segment| {
            matches!(&segment.usage, Use::Held { by, layer: held } if by.as_str() == node && *held == layer)
        })
        .map(|segment| (segment.on.clone(), segment.at))
        .collect();
    held.sort();
    held
}

#[test]
fn a_live_layer_followed_while_it_is_written_is_taken_over_exactly_where_it_was_let_go() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let destination = place.worker("worker-1");
    let first = destination.follow(&volume, None).expect("a follow");
    assert!(first.ready, "{first:?}");
    for round in 0..6u64 {
        scribble(&mut model, &disk, 100 + round, 150);
        overwrite(&mut model, &disk, 4, MIB);
        disk.flush().expect("a flush");
        let through = pushed(&place, "v-0");
        let followed = destination
            .follow(&volume, Some(through))
            .expect("a follow on");
        let in_pool = stats(&source, "v-0").pushed;
        assert!(
            followed.at <= in_pool + 4096,
            "never past what the pool has: {followed:?} {in_pool}"
        );
    }
    assert!(
        stats(&source, "v-0").checkpoint > 4096,
        "a checkpoint was written while it was followed"
    );
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    assert_eq!(released.volume, volume);
    let mut held: Vec<(PoolName, u64)> = released.held.clone();
    held.sort();
    assert_eq!(
        held,
        held_by(&place, "worker-0", "v-0"),
        "it answers every place it holds, as the cluster has them"
    );
    switched(&place, "v-0", "worker-0", "worker-1");
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    model.check(&taken);
    source.give_up_volume(&volume).expect("given up");
    assert!(source.disk(&volume).is_none());
    scribble(&mut model, &taken, 200, 300);
    taken.flush().expect("a flush");
    settle(&destination);
    model.check(&taken);
    destination.stop();
    source.stop();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-2"));
    let third = place.worker("worker-2");
    model.check(&third.warm(&volume).expect("warm on a third worker"));
}

#[test]
fn a_follower_left_behind_by_given_back_segments_reads_on_from_the_newest_checkpoint() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 1, 100);
    disk.flush().expect("a flush");
    let destination = place.worker("worker-1");
    destination
        .follow(&volume, Some(pushed(&place, "v-0")))
        .expect("a follow");
    for round in 0..40 {
        overwrite(&mut model, &disk, 2, 2 * MIB);
        if round % 10 == 9 {
            disk.flush().expect("a flush");
        }
    }
    disk.flush().expect("a flush");
    settle(&source);
    assert!(
        !stats(&source, "v-0").given_back.is_empty(),
        "the writer gave back segments the follower had not read past"
    );
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(&place, "v-0", "worker-0", "worker-1");
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over after reading from the newest checkpoint");
    model.check(&taken);
}

#[test]
fn a_take_over_is_refused_unless_the_pool_has_exactly_what_was_let_go() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 3, 200);
    disk.flush().expect("a flush");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(&place, "v-0", "worker-0", "worker-1");
    let more = Tail {
        seq: released.tail.seq + 1,
        ..released.tail.clone()
    };
    assert!(
        destination.take_over(&volume, &more, false).is_err(),
        "a batch the pool does not have is never taken as written"
    );
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("the take over as it was let go");
    model.check(&taken);
}

#[test]
fn a_released_volume_taken_back_goes_on_where_it_was_let_go() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 5, 200);
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    assert!(released.tail.end > 4096);
    source.resume(&volume).expect("taken back");
    scribble(&mut model, &disk, 6, 200);
    disk.flush().expect("a flush");
    settle(&source);
    model.check(&disk);
    source.stop();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    model.check(&other.warm(&volume).expect("warm on another worker"));
}

#[test]
fn a_volume_with_frozen_layers_is_followed_and_taken_over_with_them() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 7, 200);
    source
        .freeze(&volume, LayerName::from("v-1"))
        .expect("a freeze");
    settle(&source);
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-0"));
    scribble(&mut model, &disk, 8, 200);
    disk.flush().expect("a flush");
    let destination = place.worker("worker-1");
    let followed = destination
        .follow(&volume, Some(pushed(&place, "v-1")))
        .expect("a follow");
    assert!(followed.ready, "its frozen layer is open: {followed:?}");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(&place, "v-1", "worker-0", "worker-1");
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    assert_eq!(taken.layers().len(), 2);
    model.check(&taken);
}

#[test]
fn a_volume_no_longer_followed_keeps_nothing_here() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 9, 100);
    disk.flush().expect("a flush");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    destination.unfollow(&volume);
    let tail = Tail {
        live: LayerName::from("v-0"),
        end: 0,
        seq: 0,
        newest: None,
    };
    assert!(destination.take_over(&volume, &tail, false).is_err());
    assert!(
        local_files(&place, "worker-1", "v-0") == 0,
        "nothing of the live layer is kept by the follower"
    );
}

fn left_at(place: &Place, live: &str, end: u64, sequence: u64) {
    let mut state = place.record.state.lock().expect("record");
    if let Some(volume) = state.volumes.get_mut(&VolumeName::from("v")) {
        volume.left = Some(virtax_storage::engine::LiveLeft {
            layer: LayerName::from(live),
            end,
            sequence,
        });
    }
}

#[test]
fn a_worker_restarted_after_a_take_over_opens_the_disk_from_the_pool_only_with_all_that_was_left() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 11, 300);
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(&place, "v-0", "worker-0", "worker-1");
    left_at(&place, "v-0", released.tail.end, released.tail.seq);
    destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    source.give_up_volume(&volume).expect("given up");
    destination.stop();
    let again = place.worker("worker-1");
    model.check(&again.warm(&volume).expect("warm again after a restart"));
    let let_go = again
        .release(&volume, Duration::from_secs(30))
        .expect("a release after the restart");
    assert!(let_go.tail.seq >= released.tail.seq);
    again.stop();
    left_at(&place, "v-0", let_go.tail.end, let_go.tail.seq + 1);
    place
        .record
        .put_left_kept("v", SIZE, &[], Some("v-0"), Some("worker-2"));
    let third = place.worker("worker-2");
    assert!(
        third.warm(&volume).is_err(),
        "a disk the pool has less of than was left is not opened"
    );
}

/// What `node` told the cluster of layer `live` since the `since`-th tell.
fn told_of(place: &Place, node: &str, live: &str, since: usize) -> Vec<Told> {
    let state = place.record.state.lock().expect("record");
    let layer = AnyLayer::Disk(LayerName::from(live));
    state.told[since..]
        .iter()
        .filter(|(by, _)| by.as_str() == node)
        .map(|(_, told)| told.clone())
        .filter(|told| match told {
            Told::Pushed { layer: pushed, .. } => pushed.as_str() == live,
            Told::GivenBack { layer: given, .. } => *given == layer,
            _ => false,
        })
        .collect()
}

#[test]
fn a_disk_refused_for_less_than_was_left_leaves_nothing_behind_and_stays_refused() {
    let segment = 4 * MIB;
    let size = 16 * MIB;
    let place = Place::new(128 * MIB, segment, 2 * MIB);
    place.record.state.lock().expect("record").segments.clear();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", size, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(size);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let mut state = 13u64;
    for _ in 0..256 {
        state = next(state);
        let at = (state >> 33) % (size / (256 << 10)) * (256 << 10);
        model.write(&disk, at, &pattern(state, 256 << 10));
    }
    disk.flush().expect("a flush");
    place.record.free("pool-a", 0, 128 * MIB, segment);
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    let log = source
        .log_stats(&LayerName::from("v-0"))
        .expect("the released layer");
    let reached: u64 = log.live.values().sum();
    assert!(
        log.live.len() as u64 * segment > reached / 100 * LOG_BOUND_PERCENT + 2 * segment,
        "the live layer is let go over its log's bound: {log:?}"
    );
    switched(&place, "v-0", "worker-0", "worker-1");
    left_at(&place, "v-0", released.tail.end, released.tail.seq + 1);
    let stray = held_stray(&place, "worker-1", "v-0");
    let pool_file = place.dir.path().join("pool");
    let before = std::fs::read(&pool_file).expect("the pool");
    let segments_before = place.record.state.lock().expect("record").segments.clone();
    let since = place.record.state.lock().expect("record").told.len();
    let refused = place.worker("worker-1");
    assert!(
        refused.warm(&volume).is_err(),
        "a disk the pool has less of than was left is not opened"
    );
    assert!(
        refused.log_stats(&LayerName::from("v-0")).is_none(),
        "nothing of a live layer that was refused is kept here"
    );
    assert!(
        !place.dir.path().join("worker-1/layers/v-0").exists(),
        "nothing of a live layer that was refused is on this worker's disk"
    );
    thread::sleep(Duration::from_secs(1));
    assert!(
        refused.warm(&volume).is_err(),
        "a disk refused once is refused again while the pool has no more"
    );
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        told_of(&place, "worker-1", "v-0", since),
        Vec::new(),
        "a worker refused a disk pushes and gives back nothing of its live layer"
    );
    assert!(
        place.record.state.lock().expect("record").segments == segments_before,
        "a worker refused a disk takes no segment of the pool"
    );
    assert!(
        std::fs::read(&pool_file).expect("the pool") == before,
        "a worker refused a disk writes nothing into the pool"
    );
    left_at(&place, "v-0", released.tail.end, released.tail.seq);
    model.check(
        &refused
            .warm(&volume)
            .expect("warm once the pool has all that was left"),
    );
    assert!(
        told_of(&place, "worker-1", "v-0", since).contains(&Told::GivenBack {
            layer: AnyLayer::Disk(LayerName::from("v-0")),
            segments: vec![stray],
        }),
        "the stray place is given back once the layer is opened"
    );
}

/// A free segment of the pool held by `node` for `live` whose header was
/// never written, as a grant whose write did not happen.
fn held_stray(place: &Place, node: &str, live: &str) -> (PoolName, u64) {
    let mut state = place.record.state.lock().expect("record");
    let free = state
        .segments
        .iter_mut()
        .rev()
        .find(|segment| segment.usage == Use::Free)
        .expect("a free segment");
    free.usage = Use::Held {
        by: NodeName::from(node),
        layer: AnyLayer::Disk(LayerName::from(live)),
    };
    (free.on.clone(), free.at)
}

/// Every file under `dir` with its bytes, by its path under `dir`.
fn files_under(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let bytes = std::fs::read(&path).expect("a file");
                files.push((path.strip_prefix(dir).expect("under").to_path_buf(), bytes));
            }
        }
    }
    files.sort();
    files
}

/// The pool's place of the last segment of `live`'s log, and its header.
fn last_log_header(place: &Place, live: &str) -> (u64, Vec<u8>) {
    use std::os::unix::fs::FileExt;
    let pool = std::fs::File::open(place.dir.path().join("pool")).expect("the pool's file");
    let ats: Vec<u64> = place
        .record
        .state
        .lock()
        .expect("record")
        .segments
        .iter()
        .filter(|segment| segment.layer() == Some(&AnyLayer::Disk(LayerName::from(live))))
        .map(|segment| segment.at)
        .collect();
    ats.into_iter()
        .filter_map(|at| {
            let mut block = vec![0u8; 4096];
            pool.read_exact_at(&mut block, at).ok()?;
            let len = usize::from(u16::from_le_bytes([block[40], block[41]]));
            let log =
                &block[..4] == b"VXSG" && block[6] == 1 && &block[48..48 + len] == live.as_bytes();
            let ordinal = u32::from_le_bytes([block[8], block[9], block[10], block[11]]);
            log.then_some((ordinal, at, block))
        })
        .max_by_key(|(ordinal, _, _)| *ordinal)
        .map(|(_, at, block)| (at, block))
        .expect("a log segment")
}

fn write_pool(place: &Place, at: u64, bytes: &[u8]) {
    use std::os::unix::fs::FileExt;
    std::fs::OpenOptions::new()
        .write(true)
        .open(place.dir.path().join("pool"))
        .expect("the pool's file")
        .write_all_at(bytes, at)
        .expect("a write to the pool's file");
}

#[test]
fn a_disk_the_pool_really_has_less_of_keeps_this_workers_own_copy_as_it_was() {
    for own in ["a torn record", "no record"] {
        let place = Place::small();
        let volume = VolumeName::from("v");
        place
            .record
            .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
        let mut model = Model::new(SIZE);
        let source = place.worker("worker-0");
        let disk = source.warm(&volume).expect("warm");
        scribble(&mut model, &disk, 14, 300);
        let released = source
            .release(&volume, Duration::from_secs(30))
            .expect("a release");
        switched(&place, "v-0", "worker-0", "worker-1");
        left_at(&place, "v-0", released.tail.end, released.tail.seq);
        let copy = place.dir.path().join("worker-1/layers/v-0");
        std::fs::create_dir_all(&copy).expect("a copy's directory");
        std::fs::write(copy.join("7"), pattern(7, 64 << 10)).expect("a segment file");
        if own == "a torn record" {
            std::fs::write(copy.join("layer"), b"torn").expect("a record");
        }
        let kept = files_under(&copy);
        let (at, header) = last_log_header(&place, "v-0");
        write_pool(&place, at, &[0; 4096]);
        let since = place.record.state.lock().expect("record").told.len();
        let refused = place.worker("worker-1");
        assert!(
            refused.warm(&volume).is_err(),
            "a disk the pool has less of than was left is not opened ({own})"
        );
        assert!(
            refused.log_stats(&LayerName::from("v-0")).is_none(),
            "nothing of a live layer that was refused is kept here ({own})"
        );
        assert!(
            files_under(&copy) == kept,
            "this worker's own copy is as it was ({own})"
        );
        assert!(
            refused.warm(&volume).is_err(),
            "a disk refused once is refused again while the pool has no more ({own})"
        );
        assert!(files_under(&copy) == kept, "and still as it was ({own})");
        assert_eq!(
            told_of(&place, "worker-1", "v-0", since),
            Vec::new(),
            "a worker refused a disk pushes and gives back nothing of its live layer ({own})"
        );
        write_pool(&place, at, &header);
        model.check(
            &refused
                .warm(&volume)
                .expect("warm once the pool has all that was left"),
        );
    }
}

#[test]
fn a_copy_a_crashed_open_held_aside_never_replaces_what_was_written_after_it() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 11, 300);
    let held = place.dir.path().join("worker-1/layers/%held/v-0");
    std::fs::create_dir_all(&held).expect("a held copy's directory");
    std::fs::write(held.join("layer"), b"torn").expect("a record");
    std::fs::write(held.join("7"), pattern(7, 64 << 10)).expect("a segment file");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(&place, "v-0", "worker-0", "worker-1");
    left_at(&place, "v-0", released.tail.end, released.tail.seq);
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    source.give_up_volume(&volume).expect("given up");
    place
        .record
        .state
        .lock()
        .expect("record")
        .segments
        .retain(|segment| segment.usage != Use::Free);
    scribble(&mut model, &taken, 15, 300);
    taken.flush().expect("a flush");
    destination.stop();
    let again = place.worker("worker-1");
    model.check(&again.warm(&volume).expect("warm again after a restart"));
    assert!(
        !held.exists(),
        "no copy is held aside once the engine has started"
    );
}

/// A live layer let go by worker-0 and switched to worker-1, as left.
fn switched_to_worker_1(place: &Place, model: &mut Model) {
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(model, &disk, 16, 200);
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(place, "v-0", "worker-0", "worker-1");
    left_at(place, "v-0", released.tail.end, released.tail.seq);
    source.give_up_volume(&volume).expect("given up");
    source.stop();
}

/// Writes to `disk` that reach the pool, then writes that stay on this
/// worker's disk, as the pool has no free segment for them, and stops.
fn written_and_stopped(place: &Place, model: &mut Model, engine: &Arc<Engine>, disk: &Disk) {
    scribble(model, disk, 17, 50);
    disk.flush().expect("a flush");
    settle(engine);
    place
        .record
        .state
        .lock()
        .expect("record")
        .segments
        .retain(|segment| segment.usage != Use::Free);
    scribble(model, disk, 18, 300);
    disk.flush().expect("a flush");
    engine.stop();
}

#[test]
fn a_live_layer_is_not_opened_while_a_copy_of_it_is_held_aside() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    let mut model = Model::new(SIZE);
    switched_to_worker_1(&place, &mut model);
    let engine = place.worker("worker-1");
    let held = place.dir.path().join("worker-1/layers/%held/v-0");
    std::fs::create_dir_all(&held).expect("a held copy's directory");
    std::fs::write(held.join("layer"), b"torn").expect("a record");
    std::fs::write(held.join("7"), pattern(7, 64 << 10)).expect("a segment file");
    let kept = files_under(&held);
    let (engine, disk) = match engine.warm(&volume) {
        Ok(disk) => (engine, disk),
        Err(_) => {
            assert!(
                files_under(&held) == kept,
                "the held copy is kept while the layer is refused"
            );
            assert!(
                !place.dir.path().join("worker-1/layers/v-0").exists(),
                "nothing of the layer is made in its place"
            );
            engine.stop();
            let started = place.worker("worker-1");
            let disk = started
                .warm(&volume)
                .expect("warm once the engine started again and put the copy back");
            (started, disk)
        }
    };
    written_and_stopped(&place, &mut model, &engine, &disk);
    let again = place.worker("worker-1");
    model.check(&again.warm(&volume).expect("warm again after a restart"));
}

#[test]
fn a_copy_that_cannot_be_set_aside_to_be_deleted_is_deleted_where_it_is() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    let mut model = Model::new(SIZE);
    switched_to_worker_1(&place, &mut model);
    let copy = place.dir.path().join("worker-1/layers/v-0");
    std::fs::create_dir_all(&copy).expect("a copy's directory");
    std::fs::write(copy.join("layer"), b"torn").expect("a record");
    std::fs::write(copy.join("7"), pattern(7, 64 << 10)).expect("a segment file");
    let engine = place.worker("worker-1");
    let blocker = place.dir.path().join("worker-1/layers/%dropped");
    std::fs::write(&blocker, b"").expect("a file where the dropped go");
    let disk = engine
        .warm(&volume)
        .expect("warm, the copy deleted where it is");
    assert!(
        !place.dir.path().join("worker-1/layers/%held/v-0").exists(),
        "no copy is left held aside"
    );
    std::fs::remove_file(&blocker).expect("the file gone");
    written_and_stopped(&place, &mut model, &engine, &disk);
    let again = place.worker("worker-1");
    model.check(&again.warm(&volume).expect("warm again after a restart"));
}

#[test]
fn a_live_layer_left_with_batches_the_pool_has_none_of_is_not_opened_fresh() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-1"));
    left_at(&place, "v-0", 4096 * 3, 2);
    let since = place.record.state.lock().expect("record").told.len();
    let segments_before = place.record.state.lock().expect("record").segments.clone();
    let refused = place.worker("worker-1");
    assert!(
        refused.warm(&volume).is_err(),
        "a disk the pool has nothing of is not opened empty when batches were left"
    );
    assert!(refused.log_stats(&LayerName::from("v-0")).is_none());
    assert!(!place.dir.path().join("worker-1/layers/v-0").exists());
    thread::sleep(Duration::from_millis(500));
    assert!(refused.warm(&volume).is_err());
    assert_eq!(told_of(&place, "worker-1", "v-0", since), Vec::new());
    assert!(place.record.state.lock().expect("record").segments == segments_before);
}

/// Writes one sector of zeros at every `stride`-th sector from `offset`, over
/// `threads` threads at once, so that the writes are batched as a busy
/// guest's are: one extent each.
fn sprinkle(disk: &Arc<Disk>, size: u64, stride: u64, offset: u64, threads: u64) {
    let sectors = size / 512;
    thread::scope(|scope| {
        for part in 0..threads {
            let disk = Arc::clone(disk);
            scope.spawn(move || {
                let mut sector = offset + part * stride;
                while sector < sectors {
                    disk.write_zeroes(sector * 512, 512).expect("a write");
                    sector += stride * threads;
                }
            });
        }
    });
}

fn env_or(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// The shape of staging's busiest disk, or what the environment asks for:
/// frozen layers, extents in each, extents in the live layer.
fn staging_shape() -> (u64, u64, u64) {
    (
        env_or("VIRTAX_FOLLOW_LAYERS", 9),
        env_or("VIRTAX_FOLLOW_EXTENTS", 1 << 20),
        env_or("VIRTAX_FOLLOW_LIVE", 500_000),
    )
}

/// Volume `v` open on worker-0 with `layers` frozen layers of about
/// `extents` extents each, whole in the pool, and a live layer of about
/// `live_extents`, all of it in the pool: its engine, its disk, its layers'
/// names (the live one last) and its size.
fn staging_disk(
    place: &Place,
    layers: u64,
    extents: u64,
    live_extents: u64,
) -> (Arc<Engine>, Arc<Disk>, Vec<String>, u64) {
    let size = (extents.max(live_extents) * 2 * 512).next_multiple_of(MIB);
    let volume = VolumeName::from("v");
    let names: Vec<String> = (0..=layers).map(|at| format!("v-{at}")).collect();
    place
        .record
        .put("v", size, &[], Some(&names[0]), Some("worker-0"));
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let built = Instant::now();
    for at in 0..layers as usize {
        sprinkle(&disk, size, 2, at as u64 % 2, 8);
        disk.flush().expect("a flush");
        source
            .freeze(&volume, LayerName::from(names[at + 1].as_str()))
            .expect("a freeze");
        settle(&source);
        let frozen: Vec<&str> = names[..=at].iter().map(String::as_str).collect();
        place
            .record
            .put("v", size, &frozen, Some(&names[at + 1]), Some("worker-0"));
    }
    let live_stride = (size / 512 / live_extents).max(2);
    sprinkle(&disk, size, live_stride, 1, 8);
    disk.flush().expect("a flush");
    settle(&source);
    eprintln!(
        "built {layers} frozen layers and the live one in {:?}",
        built.elapsed()
    );
    (source, disk, names, size)
}

/// How long a disk shaped like staging's busiest takes to be followed ready
/// and to be taken over: VIRTAX_FOLLOW_LAYERS frozen layers (9) of about
/// VIRTAX_FOLLOW_EXTENTS extents each (1 M), and a live layer of
/// VIRTAX_FOLLOW_LIVE extents (500 k), in 64 MiB segments of a file pool.
/// For comparison, how long today's warm of the same disk takes on a third
/// worker. Prints the figures; checks only that the disk reads the same.
#[test]
#[ignore = "a measurement: builds millions of extents"]
fn how_long_a_disk_shaped_like_stagings_busiest_takes_to_follow_and_take_over() {
    let (layers, extents, live_extents) = staging_shape();
    let place = Place::new(64 * 1024 * MIB, 64 * MIB, 2 * MIB);
    let (source, disk, names, size) = staging_disk(&place, layers, extents, live_extents);
    let volume = VolumeName::from("v");
    let live_stride = (size / 512 / live_extents).max(2);
    let live = names[layers as usize].as_str();

    let destination = place.worker("worker-1");
    let started = Instant::now();
    let followed = destination.follow(&volume, None).expect("a follow");
    let follow_took = started.elapsed();
    assert!(followed.ready);
    let started = Instant::now();
    let again = destination
        .follow(&volume, Some(stats(&source, live).pushed))
        .expect("a follow on");
    let follow_on_took = started.elapsed();

    sprinkle(&disk, size, live_stride * 7, 3, 8);
    disk.flush().expect("a flush");
    let started = Instant::now();
    let released = source
        .release(&volume, Duration::from_secs(60))
        .expect("a release");
    let release_took = started.elapsed();
    let started = Instant::now();
    let handed = destination
        .follow(&volume, Some(released.tail.end))
        .expect("read up to where it was let go");
    let hand_took = started.elapsed();
    assert_eq!(handed.seq, released.tail.seq);
    switched(&place, live, "worker-0", "worker-1");
    let started = Instant::now();
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    let take_over_took = started.elapsed();
    let mut whole = vec![0u8; size as usize];
    disk.read(0, &mut whole).expect("the source reads its disk");
    let mut there = vec![0u8; size as usize];
    taken
        .read(0, &mut there)
        .expect("the destination reads the disk");
    assert!(whole == there, "the disk reads the same on both workers");
    source.give_up_volume(&volume).expect("given up");
    settle(&destination);
    destination.stop();

    place.record.put(
        "v",
        size,
        &names[..layers as usize]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        Some(live),
        Some("worker-2"),
    );
    let third = place.worker("worker-2");
    let started = Instant::now();
    third.warm(&volume).expect("warm on a third worker");
    let warm_took = started.elapsed();
    eprintln!(
        "FIGURES layers={layers} extents_per_layer~{extents} live_extents~{live_extents} follow={follow_took:?} follow_on={follow_on_took:?} (at {} seq {}) release={release_took:?} hand={hand_took:?} take_over={take_over_took:?} todays_warm={warm_took:?}",
        again.at, again.seq
    );
}

/// How long the point path's warm of a disk shaped like staging's busiest
/// takes on a worker that followed it during the move, against a worker that
/// did not: at the switch the source freezes the live layer and lets the
/// volume go, so the destination opens one frozen layer more than it
/// followed. Prints the figures; checks that both read the disk the same.
#[test]
#[ignore = "a measurement: builds millions of extents"]
fn how_long_the_point_paths_warm_takes_after_a_follow_against_cold() {
    let (layers, extents, live_extents) = staging_shape();
    let place = Place::new(64 * 1024 * MIB, 64 * MIB, 2 * MIB);
    let (source, disk, names, size) = staging_disk(&place, layers, extents, live_extents);
    let volume = VolumeName::from("v");
    let followed_here = place.worker("worker-1");
    let started = Instant::now();
    followed_here.follow(&volume, None).expect("a follow");
    let follow_took = started.elapsed();
    let next = format!("v-{}", layers + 1);
    source
        .freeze(&volume, LayerName::from(next.as_str()))
        .expect("the switch's freeze");
    source.drop_volume(&volume).expect("let go");
    let frozen: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut whole = vec![0u8; size as usize];
    place
        .record
        .put("v", size, &frozen, Some(&next), Some("worker-1"));
    let started = Instant::now();
    let warmed = followed_here.warm(&volume).expect("warm after a follow");
    let followed_warm_took = started.elapsed();
    warmed.read(0, &mut whole).expect("a read");
    drop(disk);
    followed_here.stop();
    place
        .record
        .put("v", size, &frozen, Some(&next), Some("worker-2"));
    let cold = place.worker("worker-2");
    let started = Instant::now();
    let warmed = cold.warm(&volume).expect("a cold warm");
    let cold_warm_took = started.elapsed();
    let mut there = vec![0u8; size as usize];
    warmed.read(0, &mut there).expect("a read");
    assert!(whole == there, "both workers read the disk the same");
    eprintln!(
        "FIGURES layers={layers} extents_per_layer~{extents} live_extents~{live_extents} follow={follow_took:?} warm_after_follow={followed_warm_took:?} cold_warm={cold_warm_took:?}"
    );
}

/// A volume let go for a switch is never frozen: a drop gives its live layer
/// up as it is, with nothing sealed or made whole in the pool, since the
/// worker it went to may write that layer now; a freeze is refused. Taking
/// back a volume not open here changes nothing.
#[test]
fn a_released_volume_is_given_up_by_a_drop_and_never_frozen() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 15, 200);
    source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    assert!(
        source.freeze(&volume, LayerName::from("v-1")).is_err(),
        "a released volume is not frozen"
    );
    source.drop_volume(&volume).expect("dropped");
    assert!(source.disk(&volume).is_none());
    assert!(
        !place.record.whole(&AnyLayer::Disk(LayerName::from("v-0"))),
        "the live layer is not made whole by the drop"
    );
    assert!(place.record.told().contains(&Told::Dropped(volume.clone())));
    source
        .resume(&VolumeName::from("not-here"))
        .expect("taking back a volume not open here changes nothing");
    source.stop();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-1"));
    let other = place.worker("worker-1");
    let warmed = other.warm(&volume).expect("warm where it went");
    model.check(&warmed);
    scribble(&mut model, &warmed, 16, 100);
    model.check(&warmed);
}

/// A worker's view of the cluster that does not name some places yet, as a
/// view behind the grants another worker reported.
struct Behind {
    inner: Arc<View>,
    hidden: Mutex<Vec<(PoolName, u64)>>,
}

impl Cluster for Behind {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        let (record, mut segments) = self.inner.volume(volume)?;
        let hidden = self.hidden.lock().expect("hidden");
        segments.retain(|segment| !hidden.contains(&(segment.on.clone(), segment.at)));
        Ok((record, segments))
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        self.inner.segment(layer)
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

/// The places the worker that writes a live layer names as it lets it go
/// are read by the worker following it, whose view does not have them yet:
/// it reads up to where the layer was let go and takes it over from there,
/// every byte as written. A place named that is not the layer's is passed
/// over; without the places named, the follower stops where its view does.
#[test]
fn a_follower_behind_the_grants_reads_on_from_the_places_the_writer_named() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 1, 100);
    disk.flush().expect("a flush");
    let behind = Arc::new(Behind {
        inner: place.record.view("worker-1"),
        hidden: Mutex::new(Vec::new()),
    });
    let destination = Engine::new(EngineConfig {
        node: NodeName::from("worker-1"),
        local: place.dir.path().join("worker-1"),
        pools: HashMap::from([(
            PoolName::from("pool-a"),
            Arc::clone(&place.pool) as Arc<dyn PoolIo>,
        )]),
        chunk: place.chunk,
        segment: place.segment,
        cluster: Arc::clone(&behind) as Arc<dyn Cluster>,
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine");
    let first = destination
        .follow(&volume, Some(pushed(&place, "v-0")))
        .expect("a follow");
    overwrite(&mut model, &disk, 2, 3 * MIB);
    disk.flush().expect("a flush");
    let mut released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    if released
        .tail
        .newest
        .is_some_and(|newest| newest.at >= released.tail.end)
    {
        source.resume(&volume).expect("taken back");
        model.write(&disk, 0, &pattern(3, 4096));
        disk.flush().expect("a flush");
        released = source
            .release(&volume, Duration::from_secs(30))
            .expect("a release");
    }
    assert!(
        released
            .tail
            .newest
            .is_none_or(|newest| newest.at < released.tail.end),
        "the log goes on past its newest checkpoint, which a follower reads from: {:?}",
        released.tail
    );
    let pool = std::fs::File::open(place.dir.path().join("pool")).expect("the pool's file");
    let log_ordinal = |at: u64| -> Option<u64> {
        use std::os::unix::fs::FileExt;
        let mut block = vec![0u8; 4096];
        pool.read_exact_at(&mut block, at).ok()?;
        let layer_len = usize::from(u16::from_le_bytes([block[40], block[41]]));
        let log = &block[..4] == b"VXSG" && block[6] == 1 && &block[48..48 + layer_len] == b"v-0";
        log.then(|| {
            u64::from(u32::from_le_bytes([
                block[8], block[9], block[10], block[11],
            ]))
        })
    };
    let unseen: Vec<(PoolName, u64)> = released
        .held
        .iter()
        .filter(|(_, at)| {
            log_ordinal(*at).is_some_and(|ordinal| ordinal > first.at / place.segment)
        })
        .cloned()
        .collect();
    assert!(
        !unseen.is_empty(),
        "the log reached segments past where it was first followed"
    );
    behind.hidden.lock().expect("hidden").extend(unseen);
    let short = destination
        .follow(&volume, Some(released.tail.end))
        .expect("a follow");
    assert!(
        short.at < released.tail.end,
        "without the places named, it stops where its view does: {short:?} {:?}",
        released.tail
    );
    let mut named = released.held.clone();
    named.push((PoolName::from("pool-a"), 0));
    let followed = destination
        .follow_carrying(&volume, Some(released.tail.end), &named)
        .expect("a follow with the places named");
    assert_eq!(
        (followed.at, followed.seq),
        (released.tail.end, released.tail.seq),
        "read exactly up to where it was let go"
    );
    switched(&place, "v-0", "worker-0", "worker-1");
    behind.hidden.lock().expect("hidden").clear();
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over, once the view has the switch and the grants before it");
    model.check(&taken);
    source.give_up_volume(&volume).expect("given up");
    destination.stop();
    source.stop();
}

/// A writer that outpaces the follower's view: the places of its newest log
/// segments are granted and written, but not yet in the view. A follow that
/// knows only its view stops short of where the pool is; the same follow
/// carrying the places the writer holds, as a moving machine's worker tells
/// them while the rounds run, reads on to there.
/// Each place with a digest of all it holds, so that a place written since
/// differs from the same place before: one the writer went on filling, one it
/// wrote a checkpoint over, and one it gave back and took again.
fn contents(place: &Place, places: &[(PoolName, u64)]) -> Vec<(PoolName, u64, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut held = vec![0; place.segment as usize];
    places
        .iter()
        .map(|(on, at)| {
            place.pool.read(*at, &mut held).expect("a place's bytes");
            let mut digest = DefaultHasher::new();
            held.hash(&mut digest);
            (on.clone(), *at, digest.finish())
        })
        .collect()
}

#[test]
fn a_follow_carrying_the_writers_places_keeps_up_with_a_writer_the_view_lags() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    scribble(&mut model, &disk, 9, 150);
    disk.flush().expect("a flush");
    destination
        .follow(&volume, Some(pushed(&place, "v-0")))
        .expect("a follow on");
    let before = contents(&place, &held_by(&place, "worker-0", "v-0"));
    for round in 0..12u64 {
        model.write(
            &disk,
            round * 2 * MIB,
            &pattern(20 + round, (2 * MIB) as usize),
        );
    }
    disk.flush().expect("a flush");
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release, after which nothing of the layer changes");
    let through = released.tail.end;
    let written: Vec<(PoolName, u64)> = contents(&place, &released.held)
        .into_iter()
        .filter(|now| !before.contains(now))
        .map(|(on, at, _)| (on, at))
        .collect();
    assert!(!written.is_empty(), "the writer wrote places since");
    let withheld: Vec<_> = {
        let mut state = place.record.state.lock().expect("record");
        let (withheld, kept): (Vec<_>, Vec<_>) = state
            .segments
            .drain(..)
            .partition(|segment| written.contains(&(segment.on.clone(), segment.at)));
        state.segments = kept;
        withheld
    };
    let plain = destination
        .follow(&volume, Some(through))
        .expect("a follow that knows only its view");
    assert!(
        plain.at < through,
        "it stops where its view runs out: {plain:?} {through}"
    );
    let carried = destination
        .follow_carrying(&volume, Some(through), &released.held)
        .expect("a follow carrying the writer's places");
    assert!(
        carried.at >= through,
        "it reads on to where the pool is: {carried:?} {through}"
    );
    place
        .record
        .state
        .lock()
        .expect("record")
        .segments
        .extend(withheld);
    switched(&place, "v-0", "worker-0", "worker-1");
    let taken = destination
        .take_over(&volume, &released.tail, false)
        .expect("a take over");
    model.check(&taken);
}

/// A source that wrote a live layer and let it go for a switch, and a
/// destination following it: the layer released and the cluster's switch
/// done, ready to be taken over on `worker-1`.
fn let_go_to_worker_1(place: &Place, model: &mut Model) -> (Arc<Engine>, Arc<Engine>, Tail) {
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    let destination = place.worker("worker-1");
    destination.follow(&volume, None).expect("a follow");
    for round in 0..4u64 {
        scribble(model, &disk, 300 + round, 150);
        overwrite(model, &disk, 4, MIB);
        disk.flush().expect("a flush");
        destination
            .follow(&volume, Some(pushed(place, "v-0")))
            .expect("a follow on");
    }
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    switched(place, "v-0", "worker-0", "worker-1");
    (source, destination, released.tail)
}

/// What was told of `v` and its live layer since `since`: a push further,
/// a freeze or segments given back.
fn changes_of_v(place: &Place, since: usize, pushed_before: u64) -> Vec<Told> {
    place.record.told()[since..]
        .iter()
        .filter(|told| match told {
            Told::Pushed { layer, through, .. } => {
                layer.as_str() == "v-0" && *through > pushed_before
            }
            Told::Frozen { volume, .. } => volume.as_str() == "v",
            Told::GivenBack { layer, .. } => *layer == AnyLayer::Disk(LayerName::from("v-0")),
            _ => false,
        })
        .cloned()
        .collect()
}

/// A volume taken over until it is resumed writes nothing of its live layer:
/// a write waits, nothing is pushed further, frozen or given back, and the
/// layer's log stays where it was let go; once resumed the write lands.
#[test]
fn a_volume_taken_over_until_resumed_writes_nothing_until_it_is_resumed() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    let mut model = Model::new(SIZE);
    let (source, destination, tail) = let_go_to_worker_1(&place, &mut model);
    let taken = destination
        .take_over(&volume, &tail, true)
        .expect("a take over");
    assert!(taken.held(), "the live layer is held until it is resumed");
    model.check(&taken);
    let before = stats(&destination, "v-0");
    let told = place.record.told().len();
    let data = pattern(77, 64 * 1024);
    let (done, written) = std::sync::mpsc::channel();
    let writing = {
        let taken = Arc::clone(&taken);
        let data = data.clone();
        thread::spawn(move || {
            let _ = done.send(taken.write(0, &data).map_err(|error| error.to_string()));
        })
    };
    assert!(
        written.recv_timeout(Duration::from_millis(500)).is_err(),
        "a write waits while the layer is held"
    );
    thread::sleep(Duration::from_millis(300));
    let held = stats(&destination, "v-0");
    assert_eq!(
        (held.end, held.pushed, held.checkpoint, &held.given_back),
        (
            before.end,
            before.pushed,
            before.checkpoint,
            &before.given_back
        ),
        "nothing of the layer changes while it is held"
    );
    assert_eq!(changes_of_v(&place, told, before.pushed), Vec::new());
    destination.resume(&volume).expect("resumed");
    assert_eq!(
        written
            .recv_timeout(Duration::from_secs(10))
            .expect("the waiting write is answered once the layer is resumed"),
        Ok(())
    );
    writing.join().expect("the writer");
    model.bytes[..data.len()].copy_from_slice(&data);
    assert!(!taken.held());
    source.give_up_volume(&volume).expect("given up");
    scribble(&mut model, &taken, 400, 100);
    taken.flush().expect("a flush");
    settle(&destination);
    model.check(&taken);
    destination.stop();
    source.stop();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-2"));
    model.check(&place.worker("worker-2").warm(&volume).expect("warm"));
}

/// A volume taken over until it is resumed, whose machine does not come to
/// run there, is left exactly as the worker it came from let it go: dropped
/// there it is given up, never frozen, a write that waited fails, and the
/// worker it came from takes its live layer back and writes on.
#[test]
fn a_volume_taken_over_for_a_machine_that_does_not_run_there_is_left_as_it_was_let_go() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    let mut model = Model::new(SIZE);
    let (source, destination, tail) = let_go_to_worker_1(&place, &mut model);
    let taken = destination
        .take_over(&volume, &tail, true)
        .expect("a take over");
    let before = stats(&destination, "v-0");
    let told = place.record.told().len();
    let (done, written) = std::sync::mpsc::channel();
    let writing = {
        let taken = Arc::clone(&taken);
        thread::spawn(move || {
            let _ = done.send(
                taken
                    .write(0, &pattern(78, 4096))
                    .map_err(|error| error.to_string()),
            );
        })
    };
    thread::sleep(Duration::from_millis(200));
    destination.drop_volume(&volume).expect("dropped");
    assert!(destination.disk(&volume).is_none());
    assert!(
        written
            .recv_timeout(Duration::from_secs(10))
            .expect("the waiting write is answered")
            .is_err(),
        "a write that waited fails once the volume is given up"
    );
    writing.join().expect("the writer");
    assert!(place.record.told()[told..].contains(&Told::Dropped(volume.clone())));
    assert_eq!(
        changes_of_v(&place, told, before.pushed),
        Vec::new(),
        "nothing of the layer is pushed further, frozen or given back"
    );
    switched(&place, "v-0", "worker-1", "worker-0");
    source.resume(&volume).expect("taken back");
    let back = source.disk(&volume).expect("still open on the source");
    model.check(&back);
    scribble(&mut model, &back, 500, 100);
    back.flush().expect("a flush");
    settle(&source);
    model.check(&back);
    source.stop();
    destination.stop();
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-2"));
    model.check(&place.worker("worker-2").warm(&volume).expect("warm"));
}

/// How long the writes a machine makes while its disk is held wait once the
/// disk is resumed: eight writers waiting, from the resume to each answer,
/// idle and with every other processor busy. Run with --ignored --nocapture.
#[test]
#[ignore = "a measurement"]
fn how_long_writes_wait_once_a_held_volume_is_resumed() {
    for loaded in [false, true] {
        let busy = Arc::new(AtomicBool::new(loaded));
        let cpus = thread::available_parallelism().map_or(2, std::num::NonZero::get);
        let spinning: Vec<_> = (1..if loaded { cpus } else { 1 })
            .map(|_| {
                let busy = Arc::clone(&busy);
                thread::spawn(move || {
                    let mut spin = 0u64;
                    while busy.load(Ordering::Relaxed) {
                        spin = std::hint::black_box(spin.wrapping_add(1));
                    }
                })
            })
            .collect();
        let mut waited = Vec::new();
        for _ in 0..20 {
            let place = Place::small();
            let volume = VolumeName::from("v");
            let mut model = Model::new(SIZE);
            let (source, destination, tail) = let_go_to_worker_1(&place, &mut model);
            let taken = destination
                .take_over(&volume, &tail, true)
                .expect("a take over");
            let (done, answered) = std::sync::mpsc::channel();
            let writers: Vec<_> = (0..8u64)
                .map(|writer| {
                    let taken = Arc::clone(&taken);
                    let done = done.clone();
                    thread::spawn(move || {
                        taken
                            .write(writer * MIB, &pattern(writer + 1, 64 * 1024))
                            .expect("a write");
                        let _ = done.send(Instant::now());
                    })
                })
                .collect();
            thread::sleep(Duration::from_millis(50));
            let resumed = Instant::now();
            destination.resume(&volume).expect("resumed");
            for _ in 0..8 {
                let at = answered
                    .recv_timeout(Duration::from_secs(10))
                    .expect("a write is answered");
                waited.push(at.saturating_duration_since(resumed));
            }
            for writer in writers {
                writer.join().expect("a writer");
            }
            destination.stop();
            source.stop();
        }
        busy.store(false, Ordering::Relaxed);
        for thread in spinning {
            thread.join().expect("a busy thread");
        }
        waited.sort();
        let at = |part: f64| waited[((waited.len() - 1) as f64 * part) as usize];
        eprintln!(
            "writes after the resume, {}: {} writes, median {:?}, p90 {:?}, p99 {:?}, most {:?}",
            if loaded { "loaded" } else { "idle" },
            waited.len(),
            at(0.5),
            at(0.9),
            at(0.99),
            waited[waited.len() - 1]
        );
    }
}

/// A live layer written over its log's bound on worker-0 with the pool
/// starved, so that nothing of it could be cleaned, then let go with the
/// pool's segments freed: over its bound, all of it in the pool.
fn over_bound_let_go(
    place: &Place,
    model: &mut Model,
    follower: Option<&Engine>,
) -> (Arc<Engine>, Tail) {
    place.record.state.lock().expect("record").segments.clear();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", 16 * MIB, &[], Some("v-0"), Some("worker-0"));
    let source = place.worker("worker-0");
    let disk = source.warm(&volume).expect("warm");
    if let Some(follower) = follower {
        follower.follow(&volume, None).expect("a follow");
    }
    let mut state = 13u64;
    for _ in 0..256 {
        state = next(state);
        let at = (state >> 33) % ((16 * MIB) / (256 << 10)) * (256 << 10);
        model.write(&disk, at, &pattern(state, 256 << 10));
    }
    disk.flush().expect("a flush");
    place.record.free("pool-a", 0, 128 * MIB, place.segment);
    let released = source
        .release(&volume, Duration::from_secs(30))
        .expect("a release");
    let log = source.log_stats(&LayerName::from("v-0")).expect("stats");
    let reached: u64 = log.live.values().sum();
    assert!(
        log.live.len() as u64 * place.segment
            > reached / 100 * LOG_BOUND_PERCENT + 2 * place.segment,
        "let go over its bound: {log:?}"
    );
    switched(place, "v-0", "worker-0", "worker-1");
    (source, released.tail)
}

fn of_worker_1(place: &Place, since: usize) -> Vec<String> {
    let state = place.record.state.lock().expect("record");
    state.told[since..]
        .iter()
        .filter(|(by, _)| by.as_str() == "worker-1")
        .map(|(_, told)| format!("{told:?}").chars().take(90).collect())
        .collect()
}

#[test]
fn probe_held_over_its_bound_writes_nothing_until_resumed() {
    for how in ["take over", "warm held"] {
        let place = Place::new(128 * MIB, 4 * MIB, 2 * MIB);
        let volume = VolumeName::from("v");
        let mut model = Model::new(16 * MIB);
        let destination = place.worker("worker-1");
        let follower = (how == "take over").then_some(destination.as_ref());
        let (source, tail) = over_bound_let_go(&place, &mut model, follower);
        source.give_up_volume(&volume).expect("given up");
        let stray = {
            let mut state = place.record.state.lock().expect("record");
            let free = state
                .segments
                .iter_mut()
                .rev()
                .find(|s| s.usage == Use::Free)
                .expect("free");
            free.usage = Use::Held {
                by: NodeName::from("worker-1"),
                layer: AnyLayer::Disk(LayerName::from("v-0")),
            };
            (free.on.clone(), free.at)
        };
        let pool_file = place.dir.path().join("pool");
        let before = std::fs::read(&pool_file).expect("the pool");
        let segments_before = place.record.state.lock().expect("record").segments.clone();
        let since = place.record.state.lock().expect("record").told.len();
        let disk = match how {
            "take over" => destination
                .take_over(&volume, &tail, true)
                .expect("a take over"),
            _ => destination
                .warm_until_resumed(&volume)
                .expect("a held warm"),
        };
        assert!(disk.held(), "{how}: held");
        thread::sleep(Duration::from_secs(2));
        let told_held = of_worker_1(&place, since);
        let segments_same = place.record.state.lock().expect("record").segments == segments_before;
        let pool_same = std::fs::read(&pool_file).expect("the pool") == before;
        eprintln!(
            "PROBE939 {how}: held 2 s: told={told_held:?} segments_same={segments_same} pool_same={pool_same}"
        );
        destination.resume(&volume).expect("resumed");
        thread::sleep(Duration::from_secs(3));
        let told_after = of_worker_1(&place, since);
        let stray_still = place
            .record
            .state
            .lock()
            .expect("record")
            .segments
            .iter()
            .any(|s| {
                (s.on.clone(), s.at) == stray
                    && matches!(&s.usage, Use::Held { by, .. } if by.as_str() == "worker-1")
            });
        eprintln!(
            "PROBE939 {how}: resumed 3 s: tells={} stray_still_held={stray_still}",
            told_after.len()
        );
        model.check(&disk);
        assert!(
            told_held.is_empty() && segments_same && pool_same,
            "{how}: nothing written while held"
        );
        destination.stop();
    }
}

/// A held takeover whose storage server starts again before the worker lets
/// the volume go: after a reconnect the worker no longer hears it held, and
/// orders Drop.
#[test]
fn probe_a_held_takeover_dropped_after_a_storage_restart() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    let mut model = Model::new(SIZE);
    let (source, destination, tail) = let_go_to_worker_1(&place, &mut model);
    let taken = destination
        .take_over(&volume, &tail, true)
        .expect("a take over");
    assert!(taken.held());
    source.give_up_volume(&volume).ok();
    destination.stop();
    let since = place.record.state.lock().expect("record").told.len();
    let restarted = place.worker("worker-1");
    let dropped = restarted.drop_volume(&volume);
    let told: Vec<String> = place.record.state.lock().expect("record").told[since..]
        .iter()
        .map(|(by, told)| format!("{by}: {told:?}").chars().take(70).collect())
        .collect();
    eprintln!(
        "PROBE939c dropped={:?} told={told:?}",
        dropped.map_err(|e| e.to_string())
    );
    restarted.stop();
    source.stop();
}
