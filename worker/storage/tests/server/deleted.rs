//! An order to delete given-back segments is answered once its deletes have
//! ended: the worker holds the segments as in use until it hears it.

use super::*;

#[tokio::test]
async fn an_order_to_delete_is_told_ended_with_its_segments() {
    let server = Server::start().await;
    let mut worker = server.talk().await;
    let segments = vec![
        Segment {
            on: String::from("scratch"),
            at: 0,
            r#use: None,
        },
        Segment {
            on: String::from("scratch"),
            at: 64 << 20,
            r#use: None,
        },
    ];
    worker.order(ordered::Order::Delete(virtax_storage::OrderDelete {
        segments: segments.clone(),
    }));
    let deleted = loop {
        if let told::Told::Deleted(deleted) = worker.told().await {
            break deleted;
        }
    };
    assert_eq!(deleted.segments, segments);
    drop(worker);
    server.stop().await;
}
