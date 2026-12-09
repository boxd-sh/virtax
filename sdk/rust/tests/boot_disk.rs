#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, lock};
use virtax::{Conflict, Error};
use virtax_client::api::{disk as d, point as p};
use virtax_machine::proto as model;

fn kept(ready: bool, failed: Option<&str>) -> model::Point {
    model::Point {
        id: "pnt_1".to_owned(),
        of: "mch_1".to_owned(),
        ready,
        failed: failed.map(str::to_owned),
        disks: vec![model::PointDisk {
            name: "boot".to_owned(),
            disk: "dsk_frozen".to_owned(),
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn a_boot_disk_from_a_point_waits_for_the_point_then_copies_its_boot_disk_and_waits_for_the_copy()
 {
    let (fake, client) = Fake::start().await;
    lock(&fake.state.points).insert("pnt_1".to_owned(), kept(true, None));
    fake.forget_calls();
    let disk = client.point("pnt_1").boot_disk().await.unwrap();
    assert_eq!(disk.id.as_str(), "dsk_copy");
    assert_eq!(fake.methods(), ["Point.Ready", "Disk.Copy", "Disk.Ready"]);
    let [ready] = fake
        .asked::<p::ReadyRequest>("Point.Ready")
        .try_into()
        .unwrap();
    assert_eq!(ready.point, "pnt_1");
    let [copy] = fake
        .asked::<d::CopyRequest>("Disk.Copy")
        .try_into()
        .unwrap();
    assert_eq!(copy.disk, "dsk_frozen");
}

#[tokio::test]
async fn a_point_that_failed_gives_no_boot_disk() {
    let (fake, client) = Fake::start().await;
    lock(&fake.state.points).insert("pnt_1".to_owned(), kept(false, Some("the pool lost it")));
    fake.forget_calls();
    let failed = client.point("pnt_1").boot_disk().await.unwrap_err();
    assert!(matches!(
        failed,
        Error::Conflict(Conflict::PointFailed { .. })
    ));
    assert_eq!(fake.methods(), ["Point.Ready"]);
}
