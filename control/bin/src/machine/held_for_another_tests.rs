use virtax_cluster::proto::Volume;
use virtax_cluster::state::{Disks, State, Volumes};
use virtax_machine::proto::{BlockDevice, Disk, DiskNotLetGo, FromEfi, Start, device, start};

use super::not_held_for_another;

/// dsk_a, which worker w1 still holds with no machine having it open: it was
/// unplugged, or its machine removed, and w1 has not let it go.
fn held_by_w1() -> State {
    let mut state = State::default();
    let Ok(_) = state.put::<Disks>(Disk {
        id: String::from("dsk_a"),
        ready: true,
        ..Default::default()
    });
    let Ok(_) = state.put::<Volumes>(Volume {
        name: String::from("dsk_a"),
        held: Some(String::from("w1")),
        ..Default::default()
    });
    state
}

fn block(disk: &str) -> device::Kind {
    device::Kind::Block(BlockDevice {
        name: String::from("data"),
        disk: String::from(disk),
        mount_at: None,
    })
}

#[test]
fn a_block_over_a_disk_a_worker_still_holds_is_refused_as_it_comes_in() {
    let state = held_by_w1();
    let refused = not_held_for_another(&state, None, &[block("dsk_a")]).expect_err("refused");
    let told = crate::failure::detail_of::<DiskNotLetGo>(&refused).expect("a DiskNotLetGo");
    assert_eq!((told.disk.as_str(), told.worker.as_str()), ("dsk_a", "w1"));
    assert!(not_held_for_another(&state, None, &[block("dsk_b")]).is_ok());
}

#[test]
fn a_machine_made_over_a_disk_a_worker_still_holds_is_refused_as_it_comes_in() {
    let state = held_by_w1();
    let start = Start {
        from: Some(start::From::Efi(FromEfi {
            disk: String::from("dsk_a"),
            ..Default::default()
        })),
    };
    let refused = not_held_for_another(&state, Some(&start), &[]).expect_err("refused");
    assert!(crate::failure::detail_of::<DiskNotLetGo>(&refused).is_some());
}
