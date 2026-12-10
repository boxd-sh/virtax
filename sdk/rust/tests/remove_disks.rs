#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, placed};
use virtax::RemoveDisks;
use virtax_client::api::disk as d;
use virtax_machine::proto as model;

fn with_data() -> virtax_cluster_proto::Placed {
    let mut machine = placed("mch_1", model::Phase::Stopped);
    if let Some(shape) = machine.shape.as_mut() {
        shape.devices.insert(
            0,
            model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: "data".to_owned(),
                    disk: "dsk_data".to_owned(),
                    mount_at: None,
                })),
            },
        );
    }
    machine
}

async fn removing(disks: Option<RemoveDisks>) -> (Fake, virtax::Removed) {
    let (fake, client) = Fake::start().await;
    fake.state.put(with_data());
    fake.forget_calls();
    let remove = client.machine("mch_1").remove();
    let removed = match disks {
        Some(disks) => remove.disks(disks).await,
        None => remove.await,
    };
    (fake, removed.unwrap())
}

fn removed_disks(fake: &Fake) -> Vec<String> {
    fake.asked::<d::RemoveRequest>("Disk.Remove")
        .into_iter()
        .map(|asked| asked.disk)
        .collect()
}

#[tokio::test]
async fn a_removed_machine_answers_the_disks_it_leaves_its_boot_disk_first() {
    let (fake, removed) = removing(None).await;
    assert_eq!(removed.removed.as_str(), "mch_1");
    assert!(removed.disks.is_empty());
    let left: Vec<&str> = removed.left.iter().map(|disk| disk.as_str()).collect();
    assert_eq!(left, ["dsk_boot", "dsk_data"]);
    assert_eq!(fake.methods(), ["Machine.Remove"]);
}

#[tokio::test]
async fn with_its_boot_disk_or_all_its_disks_they_go_after_it() {
    let (fake, removed) = removing(Some(RemoveDisks::Boot)).await;
    assert_eq!(removed_disks(&fake), ["dsk_boot"]);
    assert_eq!(
        removed
            .left
            .iter()
            .map(|disk| disk.as_str())
            .collect::<Vec<_>>(),
        ["dsk_data"]
    );

    let (fake, removed) = removing(Some(RemoveDisks::All)).await;
    assert_eq!(
        fake.methods(),
        ["Machine.Remove", "Disk.Remove", "Disk.Remove"]
    );
    assert_eq!(removed_disks(&fake), ["dsk_boot", "dsk_data"]);
    assert!(removed.left.is_empty());
}

#[tokio::test]
async fn with_disks_asked_for_an_answer_that_names_no_disk_removes_none() {
    let (fake, client) = Fake::start().await;
    let mut old = placed("mch_1", model::Phase::Stopped);
    old.shape = None;
    fake.state.put(old);
    fake.forget_calls();
    let failed = client
        .machine("mch_1")
        .remove()
        .disks(RemoveDisks::All)
        .await
        .unwrap_err();
    assert!(matches!(
        failed,
        virtax::Error::Unavailable(virtax::Unavailable::DisksNotSaid { ref machine })
            if machine.as_str() == "mch_1"
    ));
    assert_eq!(fake.methods(), ["Machine.Remove"]);
}
