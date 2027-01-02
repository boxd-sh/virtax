//! A vmm that attaches a volume again at each restart of its machine: what
//! the storage server writes of it at info stays within the rule for
//! restarts.

use std::sync::atomic::AtomicBool;

use super::*;

const VOLUME: &str = "disk-restarting";
const EACH: usize = virtax_program::restarts::EACH as usize;

/// One session of the vmm over the volume's socket, as a boot of its machine
/// makes one: it gives its memory and its ring, then goes.
fn session(socket: &Path) {
    let writing = AtomicBool::new(false);
    super::stop_stall::write_on(socket, &writing);
}

/// Thirty restarts in a row, each an attach, a session and a detach by the
/// same vmm: the first ten are each said, and the twenty after them, within
/// the same minute, write nothing at info.
#[tokio::test(flavor = "multi_thread")]
async fn a_volume_attached_again_at_each_of_thirty_restarts_is_said_of_at_the_first_ten_alone() {
    let server = Server::start().await;
    let mut worker = server.talk().await;
    worker.order(ordered::Order::Warm(virtax_storage::OrderWarm {
        volume: VOLUME.to_owned(),
        ..Default::default()
    }));
    worker.answer_volume(VOLUME, 1 << 20).await;
    assert!(matches!(worker.told().await, told::Told::Warm(_)));
    let socket = virtax_storage::vhost_socket(&server.blocks(), &VOLUME.into());
    let mut storage = server.storage();
    let before = written_of(VOLUME).len();
    let mut after = Vec::new();
    for _ in 0..3 * EACH {
        let attachment = storage
            .attach(AttachRequest {
                volume: VOLUME.to_owned(),
                r#as: "data".to_owned(),
                machine: String::new(),
            })
            .await
            .expect("served")
            .into_inner()
            .attachment;
        let at = socket.clone();
        tokio::task::spawn_blocking(move || session(&at))
            .await
            .expect("the session ran");
        storage
            .detach(DetachRequest {
                volume: VOLUME.to_owned(),
                attachment,
            })
            .await
            .expect("detached");
        after.push(written_of(VOLUME).len() - before);
    }
    let lines = written_of(VOLUME);
    let each: Vec<usize> = after
        .iter()
        .scan(0, |was, &now| Some(now - std::mem::replace(was, now)))
        .collect();
    assert!(
        each[..EACH].iter().all(|&written| written >= 4),
        "each of the first ten says its attach, the vmm's connection and end, and its detach: {each:?} {lines:#?}"
    );
    assert!(
        each[EACH..].iter().all(|&written| written == 0),
        "the twenty after the first ten, within the same minute, write nothing at info: {each:?} {:#?}",
        &lines[before + after[EACH - 1]..]
    );
    drop(worker);
    server.stop().await;
}
