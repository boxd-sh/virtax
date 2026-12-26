//! A machine is made from a point only over that point's own disks: each
//! block the point names is given a disk of the same size that holds what
//! the point's disk of that name holds and nothing written since, a copy of
//! it or the very disk the point was taken of; any other disk is refused as
//! not lining up with the point, naming the block. Control asks it before it
//! proposes the machine.

use super::*;

fn at(rules: u32) -> State {
    cluster_from(State::from(proto::State {
        rules,
        ..Default::default()
    }))
}

/// m1 running on w1 over d1, captured as p1 with its state, its memory and
/// d1's layers whole in the pool: p1 is ready.
fn ready_point() -> State {
    let mut state = at(9);
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    grant(&mut state, 9, Name::Disk(String::from("d1-base")));
    whole(&mut state, Name::Disk(String::from("d1-base")));
    grant(&mut state, 0, Name::Disk(String::from("d1-live")));
    capture(&mut state, "p1");
    taken(&mut state, "p1", "m1", "m1.a");
    grant(&mut state, 1, Name::State(String::from("p1")));
    grant(&mut state, 2, Name::Memory(String::from("m1.a")));
    whole(&mut state, Name::Memory(String::from("m1.a")));
    whole(&mut state, Name::Disk(String::from("d1-live")));
    done::<proto::Noted>(report(&mut state, Reported::Kept(String::from("p1"))));
    assert!(disk_of(&state, "p1-disk").ready);
    state
}

fn copied(state: &mut State, id: &str, of: &str) {
    done::<model::Disk>(apply(
        state,
        change(Change::CopyDisk(proto::CopyDisk {
            id: String::from(id),
            disk: String::from(of),
            live: format!("{id}-live"),
            source_live: format!("{of}-after-{id}"),
            ..Default::default()
        })),
    ));
}

fn mismatch(block: &str) -> Option<Refusal> {
    Some(
        model::Mismatch {
            device: String::from(block),
        }
        .into(),
    )
}

/// Why a machine from p1 over the boot disk `boot` is refused for its disks.
fn over(state: &State, boot: &str) -> Option<Refusal> {
    point_disks_refused(state, "p1", boot, [])
}

#[test]
fn a_machine_from_a_point_is_made_over_a_copy_of_the_point_s_disk() {
    let mut state = ready_point();
    copied(&mut state, "c1", "p1-disk");
    assert_eq!(over(&state, "c1"), None);
    done::<proto::Placed>(apply(&mut state, point_machine("m2", "p1", "c1")));
}

#[test]
fn a_machine_from_a_point_is_made_over_a_copy_of_an_unwritten_copy_of_the_point_s_disk() {
    let mut state = ready_point();
    copied(&mut state, "c1", "p1-disk");
    copied(&mut state, "c2", "c1");
    assert_eq!(
        over(&state, "c2"),
        None,
        "c1's live layer, frozen by the copy, holds nothing"
    );
    done::<proto::Placed>(apply(&mut state, point_machine("m2", "p1", "c2")));
}

#[test]
fn a_machine_from_a_point_is_not_made_over_a_disk_the_point_s_disk_is_not_in() {
    let mut state = ready_point();
    disk(&mut state, "d2");
    assert_eq!(over(&state, "d2"), mismatch("boot"));
}

#[test]
fn a_machine_from_a_point_is_not_made_over_a_copy_of_an_earlier_point_s_disk() {
    let mut state = at(9);
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    grant(&mut state, 9, Name::Disk(String::from("d1-base")));
    whole(&mut state, Name::Disk(String::from("d1-base")));
    grant(&mut state, 0, Name::Disk(String::from("d1-live")));
    capture(&mut state, "p0");
    grant(&mut state, 3, Name::Disk(String::from("p0-live")));
    capture(&mut state, "p1");
    whole(&mut state, Name::Disk(String::from("d1-live")));
    whole(&mut state, Name::Disk(String::from("p0-live")));
    taken(&mut state, "p1", "m1", "m1.a");
    grant(&mut state, 1, Name::State(String::from("p1")));
    grant(&mut state, 2, Name::Memory(String::from("m1.a")));
    whole(&mut state, Name::Memory(String::from("m1.a")));
    done::<proto::Noted>(report(&mut state, Reported::Kept(String::from("p1"))));
    assert!(disk_of(&state, "p0-disk").ready && disk_of(&state, "p1-disk").ready);
    copied(&mut state, "c0", "p0-disk");
    assert_eq!(
        over(&state, "c0"),
        mismatch("boot"),
        "c0 lacks what m1 wrote between p0 and p1"
    );
}

#[test]
fn a_machine_from_a_point_is_not_made_over_a_disk_of_another_size() {
    let mut state = ready_point();
    copied(&mut state, "c1", "p1-disk");
    done::<model::Disk>(apply(
        &mut state,
        change(Change::GrowDisk(proto::GrowDisk {
            disk: String::from("c1"),
            size: 2 << 30,
        })),
    ));
    assert_eq!(over(&state, "c1"), mismatch("boot"));
}

#[test]
fn a_machine_from_a_point_is_not_made_over_a_copy_written_since() {
    let mut state = ready_point();
    copied(&mut state, "c1", "p1-disk");
    grant(&mut state, 5, Name::Disk(String::from("c1-live")));
    assert_eq!(over(&state, "c1"), mismatch("boot"));
}

#[test]
fn a_machine_from_a_point_is_made_over_the_very_disk_the_point_was_taken_of_while_unwritten_since()
{
    let mut state = ready_point();
    transition(&mut state, "m1", Phase::Stopped);
    lets_go(&mut state, "d1");
    assert_eq!(over(&state, "d1"), None, "d1 holds what p1-disk holds");
    grant(&mut state, 6, Name::Disk(String::from("p1-live")));
    assert_eq!(
        over(&state, "d1"),
        mismatch("boot"),
        "once written since, it no longer does"
    );
}

#[test]
fn a_machine_from_a_point_is_not_made_over_a_disk_that_is_not_the_point_s_for_another_block() {
    let mut state = at(9);
    disk(&mut state, "d1");
    disk(&mut state, "d2");
    disk(&mut state, "d3");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    done::<proto::Placed>(apply(
        &mut state,
        change(Change::PlugDevice(proto::PlugDevice {
            machine: String::from("m1"),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from("data"),
                    disk: String::from("d2"),
                    mount_at: None,
                })),
            }),
        })),
    ));
    transition(&mut state, "m1", Phase::Running);
    for (at, layer) in [
        (9, "d1-base"),
        (8, "d2-base"),
        (0, "d1-live"),
        (7, "d2-live"),
    ] {
        grant(&mut state, at, Name::Disk(String::from(layer)));
    }
    done::<model::Point>(apply(
        &mut state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from("p1"),
            made: None,
            described: None,
            disks: ["boot", "data"]
                .into_iter()
                .map(|name| proto::CapturedDisk {
                    name: String::from(name),
                    disk: format!("p1-{name}"),
                    live: format!("p1-{name}-live"),
                })
                .collect(),
        })),
    ));
    transition(&mut state, "m1", Phase::Stopped);
    lets_go(&mut state, "d1");
    lets_go(&mut state, "d2");
    assert_eq!(
        point_disks_refused(&state, "p1", "d1", [("data", "d2")]),
        None,
        "the very disks, unwritten since"
    );
    assert_eq!(
        point_disks_refused(&state, "p1", "d1", [("data", "d3")]),
        mismatch("data")
    );
}
