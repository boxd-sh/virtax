#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::Fake;
use virtax::{Bytes, DiskState};
use virtax_client::api::disk as d;

#[tokio::test]
async fn a_disk_that_is_waited_on_is_made_then_waited_for_with_the_apis_ready() {
    let (fake, client) = Fake::start().await;
    let made = client
        .disks()
        .create(Bytes::gib(1))
        .name("data")
        .wait()
        .await
        .unwrap();
    assert_eq!(made.state, DiskState::Ready);
    let image = client
        .disks()
        .from_image("docker.io/library/nginx:1.29")
        .wait()
        .await
        .unwrap();
    assert_eq!(image.state, DiskState::Ready);
    client
        .disks()
        .from_url("https://images.example.com/w.raw")
        .wait()
        .await
        .unwrap();
    client.disk("dsk_1").copy().wait().await.unwrap();
    assert_eq!(
        fake.methods(),
        [
            "Disk.Create",
            "Disk.Ready",
            "Disk.FromImage",
            "Disk.Ready",
            "Disk.FromUrl",
            "Disk.Ready",
            "Disk.Copy",
            "Disk.Ready",
        ]
    );
    let readies = fake.asked::<d::ReadyRequest>("Disk.Ready");
    assert_eq!(readies.len(), 4);
    assert_eq!(readies[0].disk, "dsk_1");
}
