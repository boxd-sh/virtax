use std::time::Duration;

use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;

use super::Ending;

fn ending<S: tokio_stream::Stream>(stream: S, stop: &CancellationToken) -> Ending<S> {
    Ending {
        stream: Box::pin(stream),
        stop: Box::pin(stop.clone().cancelled_owned()),
    }
}

#[tokio::test]
async fn a_followed_stream_ends_the_moment_its_node_is_told_to_stop() {
    let stop = CancellationToken::new();
    let mut following = ending(tokio_stream::pending::<u32>(), &stop);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), following.next())
            .await
            .is_err(),
        "it waits while the node runs"
    );
    stop.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(1), following.next())
        .await
        .expect("it ends at once");
    assert_eq!(ended, None);
}

#[tokio::test]
async fn what_a_stream_has_is_given_until_the_node_stops() {
    let stop = CancellationToken::new();
    let given: Vec<u32> = ending(tokio_stream::iter([1, 2, 3]), &stop).collect().await;
    assert_eq!(given, [1, 2, 3]);
}
