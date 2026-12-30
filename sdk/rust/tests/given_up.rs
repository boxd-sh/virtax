//! A call given up by its caller at any moment ends as given up, and one given up before it was sent asks nothing of
//! the cluster (client/client.ts). In the Rust SDK a call is a future, and it is given up by dropping it: a future
//! dropped before it is polled has sent nothing, and one dropped under way drops its call with it.

mod fake;

use std::future::IntoFuture;
use std::time::Duration;

use fake::Fake;
use virtax_client::api::inside as i;
use virtax_client::api::machine as m;

#[tokio::test]
async fn a_call_dropped_just_after_it_is_made_asks_nothing() {
    let (fake, client) = Fake::start().await;
    let machine = client.machine("mch_1");
    let moving = machine.move_().into_future();
    drop(moving);
    let following = machine.logs(true, None);
    drop(following);
    // Or given up in a select before it is first polled: the same.
    tokio::select! {
        biased;
        () = std::future::ready(()) => {}
        _ = machine.move_().into_future() => unreachable!("a move given up first is never polled"),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fake.asked::<m::MoveRequest>("Machine.Move").is_empty());
    assert!(fake.asked::<i::LogsRequest>("Inside.Logs").is_empty());
}
