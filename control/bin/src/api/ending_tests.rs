use std::time::Duration;

use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;
use tonic::{Code, Status};

use super::Ending;

fn ending<S>(stream: S, stop: &CancellationToken) -> Ending<S> {
    Ending {
        stream: Box::pin(stream),
        stop: Some(Box::pin(stop.clone().cancelled_owned())),
    }
}

/// A stream its node still answers when it is told to stop fails at once,
/// unavailable, and gives nothing after: it is never ended as if it were
/// whole, a follower's no more than a listing's.
#[tokio::test]
async fn a_stream_fails_unavailable_the_moment_its_node_is_told_to_stop() {
    let stop = CancellationToken::new();
    let mut following = ending(tokio_stream::pending::<Result<u32, Status>>(), &stop);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), following.next())
            .await
            .is_err(),
        "it waits while the node runs"
    );
    stop.cancel();
    let failed = tokio::time::timeout(Duration::from_secs(1), following.next())
        .await
        .expect("it fails at once");
    assert_eq!(
        failed.map(|said| said.map_err(|status| status.code())),
        Some(Err(Code::Unavailable))
    );
    assert!(
        following.next().await.is_none(),
        "nothing after its failure"
    );
}

#[tokio::test]
async fn what_a_stream_has_is_given_to_its_end_while_the_node_runs() {
    let stop = CancellationToken::new();
    let given: Vec<u32> = ending(tokio_stream::iter([Ok(1), Ok(2), Ok(3)]), &stop)
        .map(|said: Result<u32, Status>| said.unwrap())
        .collect()
        .await;
    assert_eq!(given, [1, 2, 3]);
}
