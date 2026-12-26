//! From the eleventh rules the change itself refuses a disk a worker still
//! holds for the machine it was taken from, to a plug, a machine's create
//! and the disk's removal, as control does before proposing; below them the
//! change takes it, as every build before did. And a worker's word that it
//! let a disk go leaves the hold of one it has open again.

use super::*;

/// A cluster at `rules`, its worker w1 applying every rules this build does.
fn at(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    done::<proto::Member>(apply(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    done::<model::Network>(apply(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n1"),
            ..Default::default()
        })),
    ));
    state
}

fn block(machine: &str, disk: &str) -> proto::Change {
    change(Change::PlugDevice(proto::PlugDevice {
        machine: String::from(machine),
        device: Some(proto::NewDevice {
            kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                name: String::from("data"),
                disk: String::from(disk),
                mount_at: None,
            })),
        }),
    }))
}

/// At `rules`: m1 and m2 running on w1 over d1 and d3, d2 plugged into m1
/// as `data` and unplugged, which w1 has not let go.
fn unplugged_at(rules: u32) -> State {
    let mut state = at(rules);
    for id in ["d1", "d2", "d3"] {
        disk(&mut state, id);
    }
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    done::<proto::Placed>(apply(&mut state, efi_machine("m2", "d3", "10.1.0.3")));
    transition(&mut state, "m1", Phase::Running);
    transition(&mut state, "m2", Phase::Running);
    done::<proto::Placed>(apply(&mut state, block("m1", "d2")));
    done::<proto::Placed>(apply(
        &mut state,
        change(Change::UnplugDevice(proto::UnplugDevice {
            machine: String::from("m1"),
            name: String::from("data"),
        })),
    ));
    state
}

fn not_let_go() -> Refusal {
    model::DiskNotLetGo {
        disk: String::from("d2"),
        worker: String::from("w1"),
    }
    .into()
}

fn refused(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Refused(refusal) => refusal,
        Outcome::Done(_) => panic!("applied"),
    }
}

#[test]
fn from_the_eleventh_rules_a_disk_still_held_is_plugged_into_no_other_machine() {
    let mut tenth = unplugged_at(10);
    done::<proto::Placed>(apply(&mut tenth, block("m2", "d2")));
    let mut eleventh = unplugged_at(11);
    let refusal = refused(apply(&mut eleventh, block("m2", "d2")));
    assert_eq!(refusal, not_let_go());
    assert_eq!(refusal.reason, "a worker has not let the disk go yet");
}

#[test]
fn from_the_eleventh_rules_no_machine_is_made_over_a_disk_still_held() {
    let mut tenth = unplugged_at(10);
    done::<proto::Placed>(apply(&mut tenth, efi_machine("m3", "d2", "10.1.0.4")));
    let mut eleventh = unplugged_at(11);
    assert_eq!(
        refused(apply(&mut eleventh, efi_machine("m3", "d2", "10.1.0.4"))),
        not_let_go()
    );
}

#[test]
fn from_the_eleventh_rules_a_disk_still_held_is_not_removed() {
    let remove = || {
        change(Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("d2"),
        }))
    };
    let mut tenth = unplugged_at(10);
    done::<proto::Removed>(apply(&mut tenth, remove()));
    let mut eleventh = unplugged_at(11);
    assert_eq!(refused(apply(&mut eleventh, remove())), not_let_go());
    dropped(&mut eleventh, "w1", "d2");
    done::<proto::Removed>(apply(&mut eleventh, remove()));
}

#[test]
fn from_the_eleventh_rules_a_let_go_leaves_the_hold_of_a_disk_open_again() {
    for (rules, held_after) in [(10, None), (11, Some("w1"))] {
        let mut state = at(rules);
        disk(&mut state, "d1");
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        transition(&mut state, "m1", Phase::Running);
        dropped(&mut state, "w1", "d1");
        assert_eq!(
            held(&state, "d1").as_deref(),
            held_after,
            "at rules {rules}: w1 has d1 open for m1"
        );
    }
}
