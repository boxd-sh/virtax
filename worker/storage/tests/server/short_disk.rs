//! A machine's first write on a worker whose own disk is under its reserve:
//! the write waits, and the worker is told which disk waits and why.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const SHORT: &str = "VIRTAX_TEST_SHORT_DISK";

/// Answers every question as `answer_everything` does, and keeps every
/// `waiting` told.
async fn answer_keeping_waits(
    mut worker: FakeWorker,
    size: u64,
    waits: Arc<Mutex<Vec<virtax_storage::TellWaiting>>>,
) {
    loop {
        let Ok(Some(message)) = worker.said.message().await else {
            return;
        };
        match message.said {
            Some(talk_answer::Said::Asked(Asked {
                question,
                ask: Some(ask),
            })) => {
                let to = worker.cluster.answer(ask, size);
                worker.answer(question, to);
            }
            Some(talk_answer::Said::Told(virtax_storage::Told { told: Some(told) })) => {
                if let told::Told::Waiting(waiting) = &told {
                    waits.lock().expect("kept").push(waiting.clone());
                }
                worker.cluster.heard(&told);
            }
            _ => {}
        }
    }
}

/// The first told `waiting` that `wanted` takes, within 10 s.
async fn told_one(
    waits: &Mutex<Vec<virtax_storage::TellWaiting>>,
    wanted: impl Fn(&virtax_storage::TellWaiting) -> bool,
) -> virtax_storage::TellWaiting {
    let began = std::time::Instant::now();
    loop {
        if let Some(found) = waits.lock().expect("kept").iter().find(|told| wanted(told)) {
            return found.clone();
        }
        assert!(
            began.elapsed() < PATIENCE,
            "told: {:?}",
            waits.lock().expect("kept")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A server whose reserve is more than any disk has: the machine's first
/// write waits, the worker is told so once it has waited a second, with the
/// disk's figures; once the reserve is small again the writes go on and the
/// worker is told that the disk no longer waits.
#[tokio::test]
#[ignore = "run by a_write_held_for_the_workers_disk_is_told_waiting, as a process of its own"]
async fn helper_short_disk() {
    if std::env::var_os(SHORT).is_none() {
        return;
    }
    const RESERVE: u64 = 1 << 62;
    virtax_storage::reserve_for_tests(RESERVE);
    let server = Server::start().await;
    let worker = server.talk().await;
    let waits = Arc::new(Mutex::new(Vec::new()));
    let answering = tokio::spawn(answer_keeping_waits(worker, 256 << 20, Arc::clone(&waits)));
    server
        .storage()
        .attach(AttachRequest {
            volume: "disk-short".to_owned(),
            r#as: "data".to_owned(),
            machine: String::new(),
        })
        .await
        .expect("the disk is served");
    let socket = virtax_storage::vhost_socket(&server.blocks(), &"disk-short".into());
    let writing = Arc::new(AtomicBool::new(true));
    let began = std::time::Instant::now();
    let machine = std::thread::spawn({
        let writing = Arc::clone(&writing);
        move || super::stop_stall::write_on(&socket, &writing)
    });
    let told = told_one(&waits, |told| !told.disk.is_empty()).await;
    let after = began.elapsed();
    assert!(
        after >= Duration::from_secs(1),
        "told after a second: {after:?}"
    );
    assert_eq!(told.disk, ["disk-short"]);
    assert!(told.volumes.is_empty(), "the pool is not what it waits for");
    assert_eq!(told.reserve, RESERVE);
    assert!(told.free > 0 && told.free < RESERVE, "{}", told.free);
    virtax_storage::reserve_for_tests(1 << 20);
    let ended = told_one(&waits, |told| told.disk.is_empty()).await;
    assert_eq!(ended, virtax_storage::TellWaiting::default());
    writing.store(false, Ordering::SeqCst);
    let answered = tokio::task::spawn_blocking(move || machine.join().expect("the machine ran"))
        .await
        .expect("joined");
    assert!(!answered.is_empty(), "the writes go on once there is room");
    answering.abort();
    println!("TOLD {after:?} {told:?}");
    server.stop().await;
}

#[test]
fn a_write_held_for_the_workers_disk_is_told_waiting() {
    let out = super::helper("short_disk::helper_short_disk")
        .arg("--nocapture")
        .env(SHORT, "1")
        .output()
        .expect("the helper runs");
    let said = String::from_utf8_lossy(&out.stdout);
    eprintln!("{said}");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("TOLD "), "the helper ran: {said}");
}
