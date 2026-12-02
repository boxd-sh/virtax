use super::*;

fn open_on(to: answered::To, node: &str) -> answered::To {
    match to {
        answered::To::Volume(mut answer) => {
            if let Some(volume) = answer.volume.as_mut() {
                volume.open = Some(node.to_owned());
            }
            answered::To::Volume(answer)
        }
        other => other,
    }
}

#[tokio::test]
async fn a_volume_the_cluster_has_open_on_another_worker_is_not_served_to_a_vmm_that_attaches() {
    let server = Server::start().await;
    let mut worker = server.talk().await;
    let attaching = tokio::spawn({
        let mut storage = server.storage();
        async move {
            storage
                .attach(AttachRequest {
                    volume: "disk-elsewhere".to_owned(),
                    r#as: "data".to_owned(),
                })
                .await
        }
    });
    let asked = worker.asked().await;
    let to = open_on(
        worker.cluster.volume("disk-elsewhere", 1 << 20),
        "worker-other",
    );
    worker.answer(asked.question, to);
    let refused = attaching.await.unwrap().unwrap_err();
    assert_eq!(refused.code(), tonic::Code::Unavailable, "{refused:?}");
    let detail: virtax_storage::CannotServe =
        virtax_program::failure_detail(&refused, "virtax.storage.CannotServe").unwrap();
    assert_eq!(detail.volume, "disk-elsewhere");
    let socket = virtax_storage::vhost_socket(&server.blocks(), &"disk-elsewhere".into());
    assert!(!socket.exists(), "nothing is served for it");
    drop(worker);
    server.stop().await;
}

#[tokio::test]
async fn a_vmm_that_attaches_again_after_a_drop_that_was_called_off_is_served_at_once() {
    let server = Server::start().await;
    let mut worker = server.talk().await;
    worker.order(ordered::Order::Warm(virtax_storage::OrderWarm {
        volume: "disk-back".to_owned(),
    }));
    worker.answer_volume("disk-back", 1 << 20).await;
    assert!(matches!(worker.told().await, told::Told::Warm(_)));
    let attach = || {
        let mut storage = server.storage();
        async move {
            storage
                .attach(AttachRequest {
                    volume: "disk-back".to_owned(),
                    r#as: "data".to_owned(),
                })
                .await
        }
    };
    attach().await.expect("the first attach is served");
    let socket = virtax_storage::vhost_socket(&server.blocks(), &"disk-back".into());
    assert!(socket.exists());

    worker.order(ordered::Order::Drop(virtax_storage::OrderDrop {
        volume: "disk-back".to_owned(),
    }));
    assert!(matches!(worker.told().await, told::Told::Dropped(_)));
    assert!(!socket.exists(), "a drop ends what was served");

    worker.order(ordered::Order::Warm(virtax_storage::OrderWarm {
        volume: "disk-back".to_owned(),
    }));
    worker.answer_volume("disk-back", 1 << 20).await;
    assert!(matches!(worker.told().await, told::Told::Warm(_)));
    let again = tokio::time::timeout(Duration::from_secs(5), attach())
        .await
        .expect("the attach is answered at once, with no question to the worker");
    again.expect("the same vmm attaches again and is served");
    assert!(
        socket.exists(),
        "the volume is served again at the same place"
    );
    drop(worker);
    server.stop().await;
}
