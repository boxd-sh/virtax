//! From the tenth rules, a held point's disk holds what the machine's disk
//! held at the hold only once the worker's word names its chain: before
//! that neither it nor its point is ready and it is not copied, and a point
//! whose disk the word can no longer name fails, in words.

use super::*;

fn copied(state: &mut State, disk: &str) -> Outcome {
    apply(
        state,
        change(Change::CopyDisk(proto::CopyDisk {
            id: String::from("c1"),
            disk: String::from(disk),
            live: String::from("c1-live"),
            ..Default::default()
        })),
    )
}

fn the_point(state: &State, id: &str) -> model::Point {
    state
        .table::<Points>()
        .get(&String::from(id))
        .cloned()
        .expect("the point")
}

fn still_being_made(disk: &str) -> Refusal {
    model::NotReady {
        what: Some(model::not_ready::What::Disk(String::from(disk))),
    }
    .into()
}

/// d1-base whole in the pool, as it is once the disk was ever written.
fn base_whole(state: &mut State) {
    grant(state, 9, Name::Disk(String::from("d1-base")));
    whole(state, Name::Disk(String::from("d1-base")));
}

/// p1's state and memory kept in the pool, as the worker reports them.
fn kept_in_pool(state: &mut State, point: &str, at: u64) {
    grant(state, at, Name::State(String::from(point)));
    grant(state, at + 1, Name::Memory(String::from("m1.a")));
    whole(state, Name::Memory(String::from("m1.a")));
    done::<proto::Noted>(report(state, Reported::Kept(String::from(point))));
}

/// The worker's word for `point` over the blocks it names, each with its
/// top.
fn word_of(point: &str, disks: &[(&str, &str, &str)]) -> Reported {
    Reported::Taken(proto::TakenHere {
        point: String::from(point),
        of: Some(proto::Taken {
            memory: vec![proto::MemoryRegion {
                at: 0,
                size: 1 << 20,
                layers: vec![String::from("m1.a")],
            }],
            disks: disks
                .iter()
                .map(|(name, volume, top)| proto::TakenDisk {
                    name: String::from(*name),
                    volume: String::from(*volume),
                    top: String::from(*top),
                })
                .collect(),
        }),
        machine: String::from("m1"),
    })
}

fn plug(state: &mut State, block: &str, disk: &str) {
    done::<proto::Placed>(apply(
        state,
        change(Change::PlugDevice(proto::PlugDevice {
            machine: String::from("m1"),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from(block),
                    disk: String::from(disk),
                    mount_at: None,
                })),
            }),
        })),
    ));
}

fn unplug(state: &mut State, block: &str) {
    done::<proto::Placed>(apply(
        state,
        change(Change::UnplugDevice(proto::UnplugDevice {
            machine: String::from("m1"),
            name: String::from(block),
        })),
    ));
}

/// A capture of m1 over its boot disk d1 and its data disk d2.
fn capture_both(state: &mut State, point: &str) {
    done::<model::Point>(apply(
        state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from(point),
            made: None,
            described: None,
            disks: ["boot", "data"]
                .into_iter()
                .map(|name| proto::CapturedDisk {
                    name: String::from(name),
                    disk: format!("{point}-{name}"),
                    live: format!("{point}-{name}-live"),
                })
                .collect(),
        })),
    ));
}

/// m1 running over d1 with d2 plugged in as `data`, captured as p1 and
/// at once as p2, then d2 unplugged before the worker took either.
fn two_captures_then_unplugged() -> State {
    let mut state = running(10);
    disk(&mut state, "d2");
    plug(&mut state, "data", "d2");
    capture_both(&mut state, "p1");
    capture_both(&mut state, "p2");
    unplug(&mut state, "data");
    state
}

#[test]
fn from_the_tenth_rules_a_held_point_s_disk_is_not_ready_and_is_not_copied_before_the_word() {
    let mut state = running(10);
    base_whole(&mut state);
    capture(&mut state, "p1");
    capture(&mut state, "p2");
    for disk in ["p1-disk", "p2-disk"] {
        assert!(
            !disk_of(&state, disk).ready,
            "{disk}: it holds nothing of the machine's disk yet"
        );
        let before = state.encode();
        assert_eq!(refused(copied(&mut state, disk)), still_being_made(disk));
        assert_eq!(state.encode(), before, "{disk}: nothing changes");
    }
}

#[test]
fn from_the_tenth_rules_a_held_point_s_disk_named_and_whole_is_ready_and_a_copy_holds_its_layers() {
    let mut state = running(10);
    base_whole(&mut state);
    capture(&mut state, "p1");
    freezes(&mut state, "d1", "d1-2");
    taken_noted(&mut state, "d1-live");
    assert!(
        !disk_of(&state, "p1-disk").ready,
        "named, but d1-live is not in the pool yet"
    );
    grant(&mut state, 3, Name::Disk(String::from("d1-live")));
    whole(&mut state, Name::Disk(String::from("d1-live")));
    assert!(disk_of(&state, "p1-disk").ready);
    done::<model::Disk>(copied(&mut state, "p1-disk"));
    assert_eq!(
        layers(&state, "c1"),
        [frozen("d1-base"), frozen("d1-live"), live("c1-live")]
    );
}

#[test]
fn from_the_tenth_rules_a_point_kept_before_the_word_is_ready_only_once_the_word_names_its_disk() {
    let mut state = running(10);
    base_whole(&mut state);
    capture(&mut state, "p1");
    kept_in_pool(&mut state, "p1", 1);
    assert!(!the_point(&state, "p1").ready, "its disk names nothing yet");
    assert!(!disk_of(&state, "p1-disk").ready);
    taken_noted(&mut state, "d1-base");
    assert!(the_point(&state, "p1").ready);
    assert!(disk_of(&state, "p1-disk").ready);
    assert_eq!(layers(&state, "p1-disk"), [frozen("d1-base")]);
}

#[test]
fn from_the_tenth_rules_a_point_whose_disk_was_unplugged_before_the_worker_took_it_fails() {
    let mut state = two_captures_then_unplugged();
    done::<proto::Noted>(report(
        &mut state,
        word_of(
            "p1",
            &[("boot", "d1", "d1-base"), ("data", "d2", "d2-base")],
        ),
    ));
    assert_eq!(layers(&state, "p1-data"), [frozen("d2-base")]);
    done::<proto::Noted>(report(
        &mut state,
        word_of("p2", &[("boot", "d1", "d1-base")]),
    ));
    let p2 = the_point(&state, "p2");
    assert_eq!(p2.failed.as_deref(), Some(TAKEN_FROM_THE_MACHINE));
    assert!(!p2.ready);
    for disk in ["p2-boot", "p2-data"] {
        let known = disk_of(&state, disk);
        assert!(!known.ready && known.failed.is_some(), "{disk}: {known:?}");
    }
    assert_eq!(captures_of(&state, "d1"), []);
    assert_eq!(captures_of(&state, "d2"), []);
    kept_in_pool(&mut state, "p2", 5);
    assert!(
        !the_point(&state, "p2").ready,
        "a failed point is never ready"
    );
    assert!(matches!(copied(&mut state, "p2-data"), Outcome::Refused(_)));
}

#[test]
fn from_the_tenth_rules_a_point_whose_machine_s_disk_is_removed_before_the_word_fails() {
    let mut state = two_captures_then_unplugged();
    done::<proto::Removed>(apply(
        &mut state,
        change(Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("d2"),
        })),
    ));
    for point in ["p1", "p2"] {
        let known = the_point(&state, point);
        assert_eq!(
            known.failed.as_deref(),
            Some(TAKEN_FROM_THE_MACHINE),
            "{point}: nothing is left to name its data disk from"
        );
        assert!(!known.ready);
    }
    assert_eq!(captures_of(&state, "d1"), [], "and its notes on d1 go");
    assert!(matches!(
        report(&mut state, word_of("p2", &[("boot", "d1", "d1-base")])),
        Outcome::Refused(_)
    ));
}

/// A copy of d1, which m1 writes, named `id`: the frozen layer it makes is
/// `d1-live-after-{id}`.
fn copy_in_use(state: &mut State, id: &str) -> model::Disk {
    done(apply(
        state,
        change(Change::CopyDisk(proto::CopyDisk {
            id: String::from(id),
            disk: String::from("d1"),
            live: format!("{id}-live"),
            source_live: format!("d1-live-after-{id}"),
            ..Default::default()
        })),
    ))
}

#[test]
fn from_the_tenth_rules_a_second_copy_of_a_disk_in_use_is_ready_only_once_every_frozen_layer_is_whole()
 {
    let mut state = running(10);
    base_whole(&mut state);
    grant(&mut state, 1, Name::Disk(String::from("d1-live")));
    grant(&mut state, 2, Name::Disk(String::from("d1-live-after-c1")));
    assert!(!copy_in_use(&mut state, "c1").ready);
    assert!(!copy_in_use(&mut state, "c2").ready);
    whole(&mut state, Name::Disk(String::from("d1-live-after-c1")));
    assert!(
        !disk_of(&state, "c2").ready,
        "what was written before the first copy, in d1-live, is not in the pool yet"
    );
    whole(&mut state, Name::Disk(String::from("d1-live")));
    assert!(disk_of(&state, "c1").ready);
    assert!(disk_of(&state, "c2").ready);
}

#[test]
fn from_the_tenth_rules_a_copy_of_a_disk_in_use_waits_for_what_a_point_of_it_waits_for() {
    let mut state = running(10);
    grant(&mut state, 1, Name::Disk(String::from("d1-live")));
    copy_in_use(&mut state, "c1");
    whole(&mut state, Name::Disk(String::from("d1-live")));
    assert!(
        !disk_of(&state, "c1").ready,
        "d1-base is not whole in the pool, so neither is what the copy holds"
    );
    capture(&mut state, "p1");
    taken_noted(&mut state, "d1-live");
    kept_in_pool(&mut state, "p1", 3);
    assert!(
        !the_point(&state, "p1").ready,
        "a point of the same layers waits for d1-base just the same"
    );
    base_whole(&mut state);
    assert!(disk_of(&state, "c1").ready);
}

#[test]
fn below_the_tenth_rules_a_copy_of_a_disk_in_use_is_ready_once_its_top_frozen_layer_is_whole() {
    let mut state = running(9);
    grant(&mut state, 1, Name::Disk(String::from("d1-live")));
    copy_in_use(&mut state, "c1");
    copy_in_use(&mut state, "c2");
    grant(&mut state, 2, Name::Disk(String::from("d1-live-after-c1")));
    whole(&mut state, Name::Disk(String::from("d1-live-after-c1")));
    assert!(
        disk_of(&state, "c2").ready,
        "as a build before the tenth rules applies it"
    );
}

#[test]
fn from_the_tenth_rules_a_point_made_ready_with_a_disk_never_named_is_listed_as_made_empty() {
    use crate::apply::made_empty::{MadeEmpty, listed};
    let mut state = two_captures_then_unplugged();
    done::<proto::Noted>(report(
        &mut state,
        word_of(
            "p1",
            &[("boot", "d1", "d1-base"), ("data", "d2", "d2-base")],
        ),
    ));
    state.update::<Points, _>(&String::from("p1"), |point| point.ready = true);
    state.update::<Points, _>(&String::from("p2"), |point| point.ready = true);
    assert_eq!(
        listed(&state),
        [
            MadeEmpty {
                point: String::from("p2"),
                disk: String::from("p2-boot"),
                sure: true,
            },
            MadeEmpty {
                point: String::from("p2"),
                disk: String::from("p2-data"),
                sure: true,
            },
        ],
        "p2 made ready as a build before the mend left it, its captures still noted; p1 named both"
    );
    let mut nothing_held = running(10);
    base_taken_out(&mut nothing_held);
    capture(&mut nothing_held, "p1");
    taken_noted(&mut nothing_held, "");
    nothing_held.update::<Points, _>(&String::from("p1"), |point| point.ready = true);
    assert_eq!(
        listed(&nothing_held),
        [MadeEmpty {
            point: String::from("p1"),
            disk: String::from("p1-disk"),
            sure: false,
        }],
        "a disk named with no layer is listed, not surely empty"
    );
    assert_eq!(listed(&running(9)), []);
}

/// At `rules`: m1 running over d1 with d2 plugged in as `data`, captured as
/// p1; then d2 unplugged and d4 plugged in its place as `data`, before the
/// worker took the point.
fn swapped_before_the_word(rules: u32) -> State {
    let mut state = running(rules);
    disk(&mut state, "d2");
    disk(&mut state, "d4");
    plug(&mut state, "data", "d2");
    capture_both(&mut state, "p1");
    unplug(&mut state, "data");
    plug(&mut state, "data", "d4");
    state
}

/// The three ways a worker's word names a point's disk: by the point's own
/// disk, as a worker's view of the point has it; by `{point}.{name}`, as a
/// worker that does not know the point's disks names it; and not at all, as
/// a worker of a build before the field did in the mixed window of a roll.
/// The record judges each the same.
fn words_naming(point: &str, tops: &[(&str, &str)]) -> Vec<Reported> {
    let named = |volume: &dyn Fn(&str) -> String| {
        let disks: Vec<(String, String, String)> = tops
            .iter()
            .map(|(name, top)| (String::from(*name), volume(name), String::from(*top)))
            .collect();
        let disks: Vec<(&str, &str, &str)> = disks
            .iter()
            .map(|(name, volume, top)| (name.as_str(), volume.as_str(), top.as_str()))
            .collect();
        word_of(point, &disks)
    };
    vec![
        named(&|name| format!("{point}-{name}")),
        named(&|name| format!("{point}.{name}")),
        named(&|_| String::new()),
    ]
}

#[test]
fn from_the_eleventh_rules_a_point_whose_disk_had_another_put_in_its_place_fails() {
    for word in words_naming("p1", &[("boot", "d1-base"), ("data", "d4-base")]) {
        let mut tenth = swapped_before_the_word(10);
        assert!(
            matches!(report(&mut tenth, word.clone()), Outcome::Refused(_)),
            "below the eleventh the word is refused, and the point waits"
        );
        assert_eq!(the_point(&tenth, "p1").failed, None);
        let mut eleventh = swapped_before_the_word(11);
        done::<proto::Noted>(report(&mut eleventh, word));
        let p1 = the_point(&eleventh, "p1");
        assert_eq!(
            p1.failed.as_deref(),
            Some(
                "another disk was put in the place of a disk of its machine before the point was taken"
            )
        );
        assert!(!p1.ready);
        assert_eq!(captures_of(&eleventh, "d2"), [], "its capture's notes go");
    }
}

/// A point whose machine kept its disks is taken at every rules, however
/// the word names them, and whether or not it names the machine: a word
/// that names none is of the point's own.
#[test]
fn a_point_whose_machine_kept_its_disks_is_taken_however_the_word_names_them() {
    let words = words_naming("p1", &[("boot", "d1-base"), ("data", "d2-base")]);
    let unnamed = words.iter().cloned().map(|word| match word {
        Reported::Taken(taken) => Reported::Taken(proto::TakenHere {
            machine: String::new(),
            ..taken
        }),
        other => other,
    });
    let words: Vec<Reported> = words.iter().cloned().chain(unnamed).collect();
    for rules in [10, 11] {
        for word in words.iter().cloned() {
            let mut state = running(rules);
            disk(&mut state, "d2");
            plug(&mut state, "data", "d2");
            capture_both(&mut state, "p1");
            done::<proto::Noted>(report(&mut state, word));
            assert_eq!(the_point(&state, "p1").failed, None, "at rules {rules}");
            assert_eq!(
                layers(&state, "p1-data"),
                [frozen("d2-base")],
                "at rules {rules}"
            );
        }
    }
}

/// From the eleventh rules a block gone from the machine before the worker
/// took the point fails it as taken from the machine, whatever the word
/// names for it, and not as put in its place.
#[test]
fn from_the_eleventh_rules_a_block_gone_before_the_word_fails_its_point_as_taken_from_the_machine()
{
    for word in words_naming("p1", &[("boot", "d1-base"), ("data", "d2-base")]) {
        let mut state = running(11);
        disk(&mut state, "d2");
        plug(&mut state, "data", "d2");
        capture_both(&mut state, "p1");
        unplug(&mut state, "data");
        done::<proto::Noted>(report(&mut state, word));
        let p1 = the_point(&state, "p1");
        assert_eq!(p1.failed.as_deref(), Some(TAKEN_FROM_THE_MACHINE));
        assert!(!p1.ready);
    }
}
