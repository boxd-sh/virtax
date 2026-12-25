use virtax_cluster::state::{Disks, Points, State};
use virtax_machine::proto::{Disk, FromPoint, Mismatch, Point, PointDisk, Start, start};

use super::own_disks;

/// The point p1, whose boot disk is dsk_p, and dsk_x, a disk of another
/// size that is none of it.
fn a_point_and_another_disk() -> State {
    let mut state = State::default();
    let Ok(_) = state.put::<Points>(Point {
        id: String::from("p1"),
        ready: true,
        disks: vec![PointDisk {
            name: String::from("boot"),
            disk: String::from("dsk_p"),
        }],
        ..Default::default()
    });
    for (id, size) in [("dsk_p", 1 << 30), ("dsk_x", 2 << 30)] {
        let Ok(_) = state.put::<Disks>(Disk {
            id: String::from(id),
            size,
            ready: true,
            ..Default::default()
        });
    }
    state
}

fn from_p1_over(disk: &str) -> Start {
    Start {
        from: Some(start::From::Point(FromPoint {
            point: String::from("p1"),
            disk: String::from(disk),
        })),
    }
}

#[test]
fn a_machine_from_a_point_over_a_disk_not_its_own_is_refused_as_it_comes_in() {
    let state = a_point_and_another_disk();
    let refused = own_disks(&state, Some(&from_p1_over("dsk_x")), &[]).expect_err("refused");
    let told = crate::failure::detail_of::<Mismatch>(&refused).expect("a Mismatch");
    assert_eq!(told.device, "boot");
}

#[test]
fn a_machine_that_starts_from_no_point_is_left_to_the_change() {
    let state = a_point_and_another_disk();
    assert!(own_disks(&state, None, &[]).is_ok());
}
