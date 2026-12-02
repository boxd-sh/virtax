//! While this worker's reports pile up, a disk that exists already waits for
//! its next place of the pool; what a machine waits on does not.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn while_reports_pile_up_a_disk_s_writes_wait_and_a_machine_s_memory_does_not() {
    let pool = Pool::up(4).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-p".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: "dsk-p-live".into(),
        base: "dsk-p-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        let agreed = pool.agreed();
        !agreed.making.iter().any(|making| making.disk == "dsk-p")
            && agreed.volumes.iter().any(|volume| volume.name == "dsk-p")
    })
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    writer.hold_reports_back(true);
    let memory = AnyLayer::Memory(MemoryLayerName::from("mch_pile.1"));
    let mut granted = 0;
    while granted <= crate::real::PILE {
        match writer.grant(&memory).await {
            Ok(_) => granted += 1,
            Err(crate::state::Refused::PoolFull) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(why) => panic!("a machine's memory is not held back: {why}"),
        }
    }
    let disk = AnyLayer::Disk(LayerName::from("dsk-p-live"));
    let waiting = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move { writer.grant(&disk).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !waiting.is_finished(),
        "a disk that exists already waits while more than {} reports are on their way",
        crate::real::PILE
    );
    writer.hold_reports_back(false);
    tokio::time::timeout(Duration::from_secs(120), waiting)
        .await
        .expect("the disk's writes go on once the reports are agreed")
        .expect("the task ends")
        .expect("the disk is granted its place");
    pool.down().await;
}
