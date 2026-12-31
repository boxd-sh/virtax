use super::*;

/// A call the vmm let go before it was made, waiting on a connection it let
/// go, is told to a person as the calls open on that connection are when it
/// breaks: the machine's worker or init does not answer, never the vmm's own
/// words.
#[test]
fn a_call_the_vmm_let_go_is_told_as_the_calls_on_its_connection_are() {
    let let_go = crate::reach::translated(
        tonic::Status::unavailable("init in the machine does not answer"),
        "m",
    );
    let broken = crate::reach::translated(
        tonic::Status::unavailable("error trying to connect: broken pipe"),
        "m",
    );
    assert_eq!(let_go.code(), tonic::Code::Unavailable);
    assert_eq!(let_go.code(), broken.code());
    assert_eq!(let_go.message(), broken.message());
    assert_eq!(
        let_go.message(),
        "the machine's worker, or init in the machine, does not answer"
    );
}

#[tokio::test]
async fn one_channel_is_kept_for_each_worker_until_it_is_forgotten() {
    let channels = Channels::default();
    channels.to("10.0.0.20", 7404).unwrap();
    channels.to("10.0.0.20", 7404).unwrap();
    assert_eq!(
        channels.kept(),
        1,
        "a second call to a worker uses the same connection"
    );
    channels.to("10.0.0.21", 7404).unwrap();
    assert_eq!(channels.kept(), 2);
    channels.forget("10.0.0.20");
    assert_eq!(
        channels.kept(),
        1,
        "a worker that did not answer gets a new connection next time"
    );
    channels.to("10.0.0.20", 7404).unwrap();
    assert_eq!(channels.kept(), 2);
}

mod gone {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;
    use tonic::{Response, Status};

    use crate::reach::proto::reach_client::ReachClient;
    use crate::reach::proto::reach_server::{Reach, ReachServer};
    use crate::reach::proto::{
        CallRequest, Chunk, ConsoleRequest, MoveProgress, ProgressRequest, RunsAnswer, RunsRequest,
    };
    use virtax_program::testing::Relay;

    type Stream<T> = std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<T, Status>> + Send>>;

    /// A worker whose every call answers one chunk at once and then each
    /// chunk the test sends it, for as long as the call lasts.
    #[derive(Clone, Default)]
    struct Worker(Arc<Mutex<Vec<Answering>>>);

    /// Where a call's chunks are sent from.
    type Answering = mpsc::Sender<Result<Chunk, Status>>;

    impl Worker {
        async fn send(&self, bytes: &[u8]) {
            let senders: Vec<_> = self.0.lock().unwrap().clone();
            for sender in senders {
                let _ = sender
                    .send(Ok(Chunk {
                        bytes: bytes.to_vec(),
                    }))
                    .await;
            }
        }
    }

    #[tonic::async_trait]
    impl Reach for Worker {
        type ConsoleStream = Stream<Chunk>;
        type CallStream = Stream<Chunk>;
        type ProgressStream = Stream<MoveProgress>;

        async fn console(
            &self,
            _: tonic::Request<tonic::Streaming<ConsoleRequest>>,
        ) -> Result<Response<Self::ConsoleStream>, Status> {
            Err(Status::unimplemented("console"))
        }

        async fn call(
            &self,
            _: tonic::Request<tonic::Streaming<CallRequest>>,
        ) -> Result<Response<Self::CallStream>, Status> {
            let (sender, receiver) = mpsc::channel(8);
            sender
                .send(Ok(Chunk {
                    bytes: b"first".to_vec(),
                }))
                .await
                .expect("the stream is open");
            self.0.lock().unwrap().push(sender);
            Ok(Response::new(Box::pin(
                tokio_stream::wrappers::ReceiverStream::new(receiver),
            )))
        }

        async fn progress(
            &self,
            _: tonic::Request<ProgressRequest>,
        ) -> Result<Response<Self::ProgressStream>, Status> {
            Err(Status::unimplemented("progress"))
        }

        async fn runs(
            &self,
            _: tonic::Request<RunsRequest>,
        ) -> Result<Response<RunsAnswer>, Status> {
            Err(Status::unimplemented("runs"))
        }
    }

    /// A worker served on loopback, and a relay in front of it.
    async fn worker() -> (Worker, Relay) {
        let listener = tokio::net::TcpListener::bind((virtax_program::testing::loopback(), 0))
            .await
            .expect("a port");
        let at = listener.local_addr().expect("its address");
        let worker = Worker::default();
        let serving = worker.clone();
        tokio::spawn(async move {
            virtax_program::server()
                .add_service(ReachServer::new(serving))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await
        });
        (worker, Relay::to(at).await)
    }

    async fn call(channels: &super::Channels, relay: &Relay) -> tonic::Streaming<Chunk> {
        let channel = channels
            .to(&relay.at.ip().to_string(), relay.at.port())
            .expect("a channel");
        let mut answers = ReachClient::new(channel)
            .call(tokio_stream::iter(vec![CallRequest::default()]))
            .await
            .expect("the call is taken")
            .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(10), answers.message())
            .await
            .expect("the first chunk comes")
            .expect("a chunk")
            .expect("not the end");
        assert_eq!(first.bytes, b"first");
        answers
    }

    /// A call to a worker that goes silent, as a host that lost power does,
    /// fails as unavailable within seconds; the next call to it makes a new
    /// connection and is answered.
    #[tokio::test]
    async fn a_call_to_a_worker_gone_silent_fails_within_seconds_and_the_next_is_answered() {
        let (_worker, relay) = worker().await;
        let channels = super::Channels::default();
        let mut answers = call(&channels, &relay).await;
        relay.silence();
        let silenced = Instant::now();
        let ended = tokio::time::timeout(Duration::from_secs(20), answers.message())
            .await
            .expect("the call ends within seconds of the worker going silent");
        let status = ended.expect_err("the call fails");
        let said = crate::reach::translated(status, "m");
        assert_eq!(
            said.code(),
            tonic::Code::Unavailable,
            "a person is told it is unavailable: {said:?}"
        );
        assert!(
            silenced.elapsed() < Duration::from_secs(12),
            "it ended after {:?}",
            silenced.elapsed()
        );
        let _next = call(&channels, &relay).await;
        assert_eq!(
            relay.connections(),
            2,
            "the next call made a new connection"
        );
    }

    /// A call that rightly lasts, a stream followed with nothing to send for
    /// several of the channel's pings, lives on while both ends are there.
    #[tokio::test]
    async fn a_followed_call_with_nothing_to_send_lives_while_both_ends_are_there() {
        let (worker, relay) = worker().await;
        let channels = super::Channels::default();
        let mut answers = call(&channels, &relay).await;
        tokio::time::sleep(virtax_program::WATCH_PING * 4 + virtax_program::WATCH_PING_ANSWER)
            .await;
        worker.send(b"later").await;
        let later = tokio::time::timeout(Duration::from_secs(10), answers.message())
            .await
            .expect("the chunk comes")
            .expect("the call is still open")
            .expect("not the end");
        assert_eq!(later.bytes, b"later");
        assert_eq!(relay.connections(), 1, "on the same connection");
    }
}
