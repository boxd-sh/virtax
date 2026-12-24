//! A storage server that starts again goes on with each disk it had open at
//! the layer it was writing, whatever layers the record has named since: a
//! capture accepted while it was away freezes, at its own hold, what was
//! written up to then, and no layer the record names is left unmade.

use super::*;

const SIZE: u64 = 16 * MIB;

/// How the storage server went away.
#[derive(Clone, Copy)]
enum Away {
    /// Stopped, its threads waited for.
    Stopped,
    /// Killed: halted, nothing of it waited for.
    Killed,
}

fn away(engine: &Engine, how: Away) {
    let _ = match how {
        Away::Stopped => engine.stop(),
        Away::Killed => engine.stop_within(Duration::ZERO),
    };
}

fn snapshot(model: &Model) -> Model {
    Model {
        bytes: model.bytes.clone(),
    }
}

/// What a point whose disk is `frozen` reads, on another worker, once each of
/// its layers is whole in the pool: a disk of its own over them.
fn point_reads(place: &Place, writer: &Engine, frozen: &[&str], copy: &str, model: &Model) {
    settle(writer);
    for layer in frozen {
        let whole = AnyLayer::Disk(LayerName::from(*layer));
        let deadline = Instant::now() + Duration::from_secs(60);
        while !place.record.whole(&whole) {
            assert!(Instant::now() < deadline, "{layer} is whole in the pool");
            thread::sleep(Duration::from_millis(20));
        }
    }
    let live = format!("{copy}-0");
    place
        .record
        .put(copy, SIZE, frozen, Some(&live), Some("worker-1"));
    let reader = place.worker("worker-1");
    let disk = reader
        .warm(&VolumeName::from(copy))
        .expect("the point's disk opens on another worker");
    model.check(&disk);
    drop(disk);
    let _ = reader.stop();
}

/// The machine writes on worker-0 into `v-0`, and its storage server goes
/// away; `captures` captures are accepted meanwhile, each freezing the disk's
/// live layer in the record and naming the next. It comes back, the machine
/// writes on, and each capture's hold freezes into the layer its capture
/// named. Each point reads every write acknowledged before its hold, and the
/// machine's disk every write.
fn captures_accepted_while_away(captures: usize, how: Away) {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 31, 200);
    disk.flush().expect("a flush");
    drop(disk);
    away(&first, how);
    let names: Vec<String> = (0..=captures).map(|at| format!("v-{at}")).collect();
    let frozen: Vec<&str> = names[..captures].iter().map(String::as_str).collect();
    place
        .record
        .put("v", SIZE, &frozen, Some(&names[captures]), Some("worker-0"));
    let again = place.worker("worker-0");
    let disk = again
        .warm(&volume)
        .expect("the disk is had back after its storage server started again");
    let mut points = Vec::new();
    for (at, next) in names[1..].iter().enumerate() {
        scribble(&mut model, &disk, 41 + at as u64, 100);
        disk.flush().expect("a flush");
        // The capture's hold: the machine held still, its disk frozen into
        // the layer the capture named.
        again
            .freeze(&volume, LayerName::from(next.as_str()))
            .expect("the capture's freeze");
        points.push((names[..=at].to_vec(), snapshot(&model)));
    }
    scribble(&mut model, &disk, 61, 100);
    disk.flush().expect("a flush");
    model.check(&disk);
    for (at, (frozen, model)) in points.iter().enumerate() {
        let frozen: Vec<&str> = frozen.iter().map(String::as_str).collect();
        point_reads(&place, &again, &frozen, &format!("p{at}"), model);
    }
    drop(disk);
    let _ = again.stop();
}

#[test]
fn a_capture_accepted_while_the_storage_server_was_stopped_freezes_every_write_before_its_hold() {
    captures_accepted_while_away(1, Away::Stopped);
}

#[test]
fn a_capture_accepted_while_the_storage_server_was_killed_freezes_every_write_before_its_hold() {
    captures_accepted_while_away(1, Away::Killed);
}

#[test]
fn two_captures_accepted_while_the_storage_server_was_stopped_leave_the_disk_and_both_points_whole()
{
    captures_accepted_while_away(2, Away::Stopped);
}

#[test]
fn two_captures_accepted_while_the_storage_server_was_killed_leave_the_disk_and_both_points_whole()
{
    captures_accepted_while_away(2, Away::Killed);
}

/// With no capture meanwhile, a storage server that starts again goes on
/// with the live layer the record names, which is the one it was writing.
#[test]
fn a_storage_server_started_again_with_nothing_accepted_meanwhile_goes_on_as_it_was() {
    captures_accepted_while_away(0, Away::Stopped);
}

/// A layer this worker froze before it stopped, its successor made and told,
/// is never written again: the disk goes on in the successor, and the point
/// over the frozen layer reads what it held at its freeze.
#[test]
fn a_layer_frozen_here_before_a_stop_is_never_written_again() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 71, 200);
    disk.flush().expect("a flush");
    first
        .freeze(&volume, LayerName::from("v-1"))
        .expect("a freeze");
    let at_the_freeze = snapshot(&model);
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-0"));
    drop(disk);
    away(&first, Away::Killed);
    let again = place.worker("worker-0");
    let disk = again.warm(&volume).expect("warm again");
    assert_eq!(
        again.live_of(&volume),
        Some(LayerName::from("v-1")),
        "the disk goes on in the layer that followed the freeze"
    );
    scribble(&mut model, &disk, 72, 100);
    disk.flush().expect("a flush");
    model.check(&disk);
    point_reads(&place, &again, &["v-0"], "p", &at_the_freeze);
    drop(disk);
    let _ = again.stop();
}

/// A disk opened on a worker that never had it open (a start, or a move's
/// arrival) opens at the record's live layer: a frozen layer the record names
/// is the pool's, whole, and nothing here is gone on with.
#[test]
fn a_disk_opened_for_the_first_time_here_opens_at_the_record_s_live_layer() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 81, 200);
    disk.flush().expect("a flush");
    first
        .freeze(&volume, LayerName::from("v-1"))
        .expect("a freeze");
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-0"));
    settle(&first);
    drop(disk);
    first.drop_volume(&volume).expect("a drop");
    let _ = first.stop();
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-1"), Some("worker-1"));
    let second = place.worker("worker-1");
    let disk = second.warm(&volume).expect("warm on another worker");
    assert_eq!(second.live_of(&volume), Some(LayerName::from("v-1")));
    model.check(&disk);
    drop(disk);
    let _ = second.stop();
}

/// The operator's way out for a disk that two captures, accepted while its
/// storage server was away on a build before this one, left with a layer in
/// the middle that no storage server made, once the copy of the layer it was
/// writing is gone too: `virtax-control empty` records that layer whole and
/// empty, the worker leaves a layer whole with nothing in the pool out of the
/// chain it answers, and what is left opens with everything that was pushed.
#[test]
fn a_disk_whose_unmade_layer_was_recorded_empty_opens_with_all_that_was_pushed() {
    let place = Place::small();
    let volume = VolumeName::from("v");
    place
        .record
        .put("v", SIZE, &[], Some("v-0"), Some("worker-0"));
    let mut model = Model::new(SIZE);
    let first = place.worker("worker-0");
    let disk = first.warm(&volume).expect("warm");
    scribble(&mut model, &disk, 91, 200);
    disk.flush().expect("a flush");
    settle(&first);
    drop(disk);
    let _ = first.stop();
    std::fs::remove_dir_all(place.dir.path().join("worker-0/layers/v-0"))
        .expect("the copy of the layer it was writing is gone");
    // Two captures accepted meanwhile froze v-0 and v-1 in the record; v-1,
    // never made, was then recorded empty, so the chain the worker answers
    // with leaves it out.
    place
        .record
        .put("v", SIZE, &["v-0"], Some("v-2"), Some("worker-0"));
    let again = place.worker("worker-0");
    let disk = again
        .warm(&volume)
        .expect("the disk opens once its unmade layer is recorded empty");
    assert_eq!(again.live_of(&volume), Some(LayerName::from("v-2")));
    model.check(&disk);
    scribble(&mut model, &disk, 92, 50);
    disk.flush().expect("a flush");
    model.check(&disk);
    drop(disk);
    let _ = again.stop();
}
