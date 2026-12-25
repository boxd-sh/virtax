//! A disk a worker still holds for the machine it was taken from (unplugged,
//! or its machine removed) is given to no other machine, on whichever
//! worker, and is not removed, until that worker has said it let it go:
//! until then it is refused as a disk not let go yet, and asked again later
//! it goes through. Control asks it before it proposes.

use super::*;

fn plugged(state: &mut State, machine: &str, block: &str, disk: &str) -> Outcome {
    apply(
        state,
        change(Change::PlugDevice(proto::PlugDevice {
            machine: String::from(machine),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from(block),
                    disk: String::from(disk),
                    mount_at: None,
                })),
            }),
        })),
    )
}

fn unplugged(state: &mut State, machine: &str, block: &str) {
    done::<proto::Placed>(apply(
        state,
        change(Change::UnplugDevice(proto::UnplugDevice {
            machine: String::from(machine),
            name: String::from(block),
        })),
    ));
}

fn removed(state: &mut State, machine: &str) {
    done::<proto::Removed>(apply(
        state,
        change(Change::RemoveMachine(proto::RemoveMachine {
            machine: String::from(machine),
        })),
    ));
}

fn held_by_w1(disk: &str) -> Option<model::DiskNotLetGo> {
    Some(model::DiskNotLetGo {
        disk: String::from(disk),
        worker: String::from("w1"),
    })
}

/// m1 and m2 running on w1, each over a boot disk of its own (d1, d3), and
/// d2 plugged into m1 as `data`, which w1 then holds.
fn two_machines_on_one_worker() -> State {
    let mut state = cluster();
    for id in ["d1", "d2", "d3"] {
        disk(&mut state, id);
    }
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    done::<proto::Placed>(apply(&mut state, efi_machine("m2", "d3", "10.1.0.3")));
    transition(&mut state, "m1", Phase::Running);
    transition(&mut state, "m2", Phase::Running);
    done::<proto::Placed>(plugged(&mut state, "m1", "data", "d2"));
    assert_eq!(held(&state, "d2").as_deref(), Some("w1"));
    state
}

#[test]
fn a_disk_unplugged_is_held_for_its_machine_until_its_worker_lets_it_go() {
    let mut state = two_machines_on_one_worker();
    assert_eq!(
        held_for_another(&state, "d2"),
        None,
        "while m1 has it, it is a disk in use"
    );
    unplugged(&mut state, "m1", "data");
    assert_eq!(
        held_for_another(&state, "d2"),
        held_by_w1("d2"),
        "m1's guest may still have it mounted"
    );
    dropped(&mut state, "w1", "d2");
    assert_eq!(held_for_another(&state, "d2"), None);
    done::<proto::Placed>(plugged(&mut state, "m2", "data", "d2"));
}

#[test]
fn a_disk_of_a_machine_removed_is_held_until_its_worker_lets_it_go() {
    let mut state = two_machines_on_one_worker();
    stop(&mut state, "m1");
    transition(&mut state, "m1", Phase::Stopped);
    assert_eq!(
        held_for_another(&state, "d2"),
        None,
        "a stopped machine's disk is still its own"
    );
    removed(&mut state, "m1");
    assert_eq!(held_for_another(&state, "d2"), held_by_w1("d2"));
    dropped(&mut state, "w1", "d2");
    assert_eq!(held_for_another(&state, "d2"), None);
}

#[test]
fn a_disk_no_worker_ever_held_is_given_and_removed_freely() {
    let mut state = cluster();
    disk(&mut state, "d9");
    assert_eq!(held_for_another(&state, "d9"), None);
}

#[test]
fn a_disk_unplugged_and_not_let_go_is_not_copied() {
    let mut state = two_machines_on_one_worker();
    unplugged(&mut state, "m1", "data");
    assert!(matches!(
        apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("c1"),
                disk: String::from("d2"),
                live: String::from("c1-live"),
                source_live: String::from("d2-after"),
                ..Default::default()
            })),
        ),
        Outcome::Refused(_)
    ));
}
