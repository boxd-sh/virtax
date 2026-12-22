//! A call from one worker to another over the watched channel, the one the
//! moves take, finds out within seconds that the other worker is gone.

use std::time::{Duration, Instant};

use tonic::{Response, Status};
use virtax_program::testing::Relay;

use crate::proto::workers_client::WorkersClient;
use crate::proto::workers_server::{Workers, WorkersServer};
use crate::proto::{AssetsChunk, AssetsRequest, LastChunk, LastReady};

/// A worker a machine moves to that takes the machine's last and never says
/// it is ready, and gives one chunk of a machine's assets and then nothing.
struct Taking;

type Chunks =
    std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<AssetsChunk, Status>> + Send>>;

#[tonic::async_trait]
impl Workers for Taking {
    async fn assets(&self, _: tonic::Request<AssetsRequest>) -> Result<Response<Chunks>, Status> {
        let first = tokio_stream::once(Ok(AssetsChunk {
            size: 1 << 20,
            at: 0,
            data: vec![1; 4096].into(),
        }));
        Ok(Response::new(Box::pin(tokio_stream::StreamExt::chain(
            first,
            tokio_stream::pending(),
        ))))
    }

    async fn last(
        &self,
        request: tonic::Request<tonic::Streaming<LastChunk>>,
    ) -> Result<Response<LastReady>, Status> {
        let mut chunks = request.into_inner();
        while chunks.message().await?.is_some() {}
        std::future::pending().await
    }
}

/// A worker on loopback that takes, behind a relay.
async fn taking() -> Relay {
    let listener = tokio::net::TcpListener::bind((virtax_program::testing::loopback(), 0))
        .await
        .expect("a port");
    let at = listener.local_addr().expect("its address");
    tokio::spawn(async move {
        virtax_program::server()
            .add_service(WorkersServer::new(Taking))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
    });
    Relay::to(at).await
}

/// A machine's assets streamed from a worker that goes silent, read after
/// the channel it came on is let go, as a stream outlives the call that
/// opened it: the stream fails within seconds.
#[tokio::test]
async fn assets_streamed_from_a_worker_gone_silent_fail_within_seconds() {
    let relay = taking().await;
    let channel = virtax_program::watched_tcp_channel(&relay.at.ip().to_string(), relay.at.port())
        .expect("a channel");
    let mut chunks = WorkersClient::new(channel)
        .assets(AssetsRequest { seen: "a".into() })
        .await
        .expect("the assets are asked")
        .into_inner();
    let first = chunks
        .message()
        .await
        .expect("a chunk")
        .expect("not the end");
    assert_eq!(first.data.len(), 4096);
    relay.silence();
    let silenced = Instant::now();
    let ended = tokio::time::timeout(Duration::from_secs(20), chunks.message())
        .await
        .expect("the stream ends within seconds of the worker going silent");
    let status = virtax_program::unavailable_when_gone(ended.expect_err("it fails"));
    assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    assert!(
        silenced.elapsed() < Duration::from_secs(12),
        "it ended after {:?}",
        silenced.elapsed()
    );
}

/// The last of a moving machine, sent while it is held still, to a worker
/// that goes silent before it answers, as one whose host lost power does:
/// the call fails within seconds, so the machine is not held still for
/// ever, and the next call to that worker makes a new connection.
#[tokio::test]
async fn a_moving_machine_s_last_sent_to_a_worker_gone_silent_fails_within_seconds() {
    let listener = tokio::net::TcpListener::bind((virtax_program::testing::loopback(), 0))
        .await
        .expect("a port");
    let at = listener.local_addr().expect("its address");
    tokio::spawn(async move {
        virtax_program::server()
            .add_service(WorkersServer::new(Taking))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
    });
    let relay = Relay::to(at).await;
    let channel = virtax_program::watched_tcp_channel(&relay.at.ip().to_string(), relay.at.port())
        .expect("a channel");
    let mut peer = WorkersClient::new(channel);
    let sending = tokio::spawn({
        let mut peer = peer.clone();
        async move {
            peer.last(tokio_stream::iter(vec![LastChunk {
                machine: "m".into(),
                state: vec![1; 4096],
                ..LastChunk::default()
            }]))
            .await
        }
    });
    let since = Instant::now();
    while relay.connections() == 0 {
        assert!(
            since.elapsed() < Duration::from_secs(5),
            "the last reaches the worker"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    relay.silence();
    let silenced = Instant::now();
    let answered = tokio::time::timeout(Duration::from_secs(20), sending)
        .await
        .expect("the last ends within seconds of the worker going silent")
        .expect("the call ran");
    let status = virtax_program::unavailable_when_gone(answered.expect_err("it fails"));
    assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    assert!(
        silenced.elapsed() < Duration::from_secs(12),
        "it ended after {:?}",
        silenced.elapsed()
    );
    let again = tokio::time::timeout(
        Duration::from_secs(5),
        peer.last(tokio_stream::iter(Vec::<LastChunk>::new())),
    )
    .await;
    assert!(
        again.is_err(),
        "the next call is taken and waits, as the worker holds it"
    );
    assert_eq!(
        relay.connections(),
        2,
        "the next call made a new connection"
    );
}
