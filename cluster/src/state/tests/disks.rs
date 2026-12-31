//! The disks through every change that writes one: after every change the
//! settling, waiting and by-state indexes agree with a scan, and what the change
//! touched turns a copy of the rows before into the rows after.

use super::images::{agrees, follows};
use crate::proto;
use crate::proto::change::Change;
use crate::proto::reported::Reported;
use crate::state::{DiskByState, DiskSettling, DiskWaiting, Disks, State};
use virtax_machine::proto as model;

fn xorshift(dice: &mut u64) -> u64 {
    *dice ^= *dice << 13;
    *dice ^= *dice >> 7;
    *dice ^= *dice << 17;
    *dice
}

fn report(reported: Reported) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(reported),
        ..Default::default()
    })
}

fn change_of(roll: u64, state: &State) -> Change {
    let id = format!("dsk_{}", roll % 10);
    let other = format!("dsk_{}", roll / 10 % 10);
    match roll / 100 % 11 {
        0 => Change::CreateDisk(proto::CreateDisk {
            id,
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{other}-live-{roll}"),
            base: format!("{other}-base-{roll}"),
        }),
        1 => Change::DiskFromImage(proto::DiskFromImage {
            id: id.clone(),
            image: String::from("alpine:3.20"),
            live: format!("{id}-live-{roll}"),
            ..Default::default()
        }),
        2 => report(Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            layer: String::new(),
            disk: id,
            size: 4096,
            says: None,
        })),
        3 => report(Reported::Failed(proto::reported::Failed {
            failed: id,
            why: String::from("gone"),
        })),
        4 | 5 => report(Reported::DiskWaiting(proto::reported::DiskWaiting {
            disk: id,
            why: (!(roll / 1_100).is_multiple_of(3)).then(|| String::from("fetching its image")),
        })),
        6 => Change::GrowDisk(proto::GrowDisk {
            disk: id,
            size: (roll / 1_100 % 4 + 1) << 30,
        }),
        7 => Change::UpdateDisk(proto::UpdateDisk {
            disk: id,
            described: Some(model::Described {
                name: Some(format!("n{}", roll / 1_100 % 3)),
                ..Default::default()
            }),
        }),
        8 => match state.table::<Disks>().in_order().find(|disk| disk.ready) {
            Some(source) => Change::CopyDisk(proto::CopyDisk {
                id: format!("dsk_{roll}"),
                made: None,
                disk: source.id.clone(),
                described: None,
                live: format!("dsk_{roll}-live"),
                source_live: format!("{}-live-after-{roll}", source.id),
            }),
            None => Change::LeaderElected(Default::default()),
        },
        9 => Change::RemoveDisk(proto::RemoveDisk { disk: id }),
        _ => Change::LeaderElected(Default::default()),
    }
}

#[test]
fn the_settling_and_waiting_disks_agree_with_a_scan_after_every_change_that_writes_a_disk() {
    let mut state = State::default();
    let mut dice = 0x2545_f491_4f6c_dd1du64;
    let (mut settling, mut waiting, mut done) = (0usize, 0usize, 0usize);
    for step in 0..4_000 {
        let roll = xorshift(&mut dice);
        let change = change_of(roll, &state);
        let what = format!("step {step}: {change:?}");
        let _ = state.take_touched();
        let before = state.clone();
        let noted = crate::apply::apply_noting(
            &mut state,
            proto::Change {
                change: Some(change),
            },
        );
        done += usize::from(matches!(noted.outcome, crate::apply::Outcome::Done(_)));
        agrees::<Disks, DiskSettling>(state.table::<Disks>(), &what);
        agrees::<Disks, DiskWaiting>(state.table::<Disks>(), &what);
        agrees::<Disks, DiskByState>(state.table::<Disks>(), &what);
        follows::<Disks>(&before, &state, &noted.touched, &what);
        settling += usize::from(state.table::<Disks>().settling().next().is_some());
        waiting += before
            .table::<Disks>()
            .in_order()
            .filter(|disk| !disk.ready && disk.waiting.is_some())
            .filter(|disk| {
                state
                    .table::<Disks>()
                    .get(&disk.id)
                    .is_some_and(|after| after.ready)
            })
            .count();
    }
    assert!(done > 1_000, "only {done} changes were done");
    assert!(
        settling > 500,
        "only {settling} states held a settling disk"
    );
    assert!(waiting > 20, "no disk was made ready while it waited");
}

#[test]
fn a_disk_stands_failed_before_frozen_before_ready_before_being_made() {
    use crate::state::DiskState;
    let disk = |ready: bool, frozen: bool, failed: bool| model::Disk {
        id: String::from("dsk_1"),
        ready,
        frozen,
        failed: failed.then(|| String::from("gone")),
        ..Default::default()
    };
    assert_eq!(DiskState::of(&disk(true, true, true)), DiskState::Failed);
    assert_eq!(DiskState::of(&disk(false, true, true)), DiskState::Failed);
    assert_eq!(DiskState::of(&disk(true, false, true)), DiskState::Failed);
    assert_eq!(DiskState::of(&disk(true, true, false)), DiskState::Frozen);
    assert_eq!(DiskState::of(&disk(false, true, false)), DiskState::Frozen);
    assert_eq!(DiskState::of(&disk(true, false, false)), DiskState::Ready);
    assert_eq!(DiskState::of(&disk(false, false, false)), DiskState::Making);
}
