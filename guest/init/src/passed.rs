//! The same rule as virtax-program's `passed` (which the guest cannot use:
//! its files are built from the guest's crates alone), for init's own call
//! into a guest service and its servers.
//!
//! A caller's request stream passed on to the next call: what it carries,
//! until it ends where its sender ended it. One that stops any other way (a
//! message too large, a caller gone, a caller that cancelled) has failed:
//! the next call fails too, so that its peer sees the stream fail and never
//! end, and the caller is answered with what the stream failed with.
//!
//! tonic reads a request stream reset with CANCEL as its end; so the next
//! call is failed by an item its encoder refuses (hyper then resets it with
//! INTERNAL_ERROR), and a server reads a caller's CANCEL as a failure
//! (CutIsFailure) before tonic does.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use http_body::Frame;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::{Stream, StreamExt};
use tonic::Status;
use tonic::codec::{Codec, EncodeBuf, Encoder};
use tonic::codegen::{Bytes, http};

/// What a call passing a stream on sends: a message, or that the stream it
/// passes on failed, which fails the call.
#[derive(Debug)]
pub enum Passed<M> {
    Message(M),
    Failed,
}

/// Why a stream passed on failed, once it has; nothing when it ended where
/// its sender ended it.
pub struct Failed(oneshot::Receiver<Status>);

impl Failed {
    /// What the stream failed with, if it has failed by now: what a call
    /// that failed for it answers in place of its own failure.
    pub fn now(&mut self) -> Option<Status> {
        self.0.try_recv().ok()
    }
}

/// Passes what `incoming` carries, each message through `each` (which may
/// drop one), to `send`, the request of a call made with a FailingCodec.
/// When `incoming` stops any other way than at its end, the call is sent
/// Failed and what the stream failed with is in the returned `Failed`; the
/// request is never ended.
pub fn pass_on<T, U, S, F>(incoming: S, mut each: F, send: mpsc::Sender<Passed<U>>) -> Failed
where
    S: Stream<Item = Result<T, Status>> + Send + 'static,
    F: FnMut(T) -> Option<U> + Send + 'static,
    T: Send + 'static,
    U: Send + 'static,
{
    let (fail, failed) = oneshot::channel();
    tokio::spawn(async move {
        let mut incoming = Box::pin(incoming);
        while let Some(piece) = incoming.next().await {
            match piece {
                Ok(piece) => {
                    if let Some(passed) = each(piece)
                        && send.send(Passed::Message(passed)).await.is_err()
                    {
                        return;
                    }
                }
                Err(status) => {
                    let _ = fail.send(answered(status));
                    let _ = send.send(Passed::Failed).await;
                    send.closed().await;
                    return;
                }
            }
        }
    });
    Failed(failed)
}

/// What an operation whose stream failed answers: a caller that cancelled
/// its own stream left it, which is no failure of the operation (CANCELLED);
/// any other way a stream fails is answered as it failed.
fn answered(status: Status) -> Status {
    match std::error::Error::source(&status).is_some_and(|source| source.is::<CallerCancelled>()) {
        true => Status::cancelled("the caller cancelled its stream before its end"),
        false => status,
    }
}

/// The answers of a call whose request was passed on: they come as they
/// are, unless the request failed first; then what it failed with comes in
/// their place, and nothing after it.
pub fn failing<A, S>(answers: S, failed: Failed) -> Failing<A>
where
    S: Stream<Item = Result<A, Status>> + Send + 'static,
{
    Failing {
        answers: Box::pin(answers),
        failed: Some(failed.0),
        done: false,
    }
}

pub struct Failing<A> {
    answers: Pin<Box<dyn Stream<Item = Result<A, Status>> + Send>>,
    failed: Option<oneshot::Receiver<Status>>,
    done: bool,
}

impl<A> Stream for Failing<A> {
    type Item = Result<A, Status>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        if let Some(failed) = self.failed.as_mut() {
            match Pin::new(failed).poll(cx) {
                Poll::Ready(Ok(status)) => {
                    self.done = true;
                    return Poll::Ready(Some(Err(status)));
                }
                Poll::Ready(Err(_)) => self.failed = None,
                Poll::Pending => {}
            }
        }
        self.answers.as_mut().poll_next(cx)
    }
}

/// A codec that sends `Passed` messages with `C`: Failed is refused by its
/// encoder, which fails the call (hyper resets it, not with CANCEL).
#[derive(Debug, Clone, Default)]
pub struct FailingCodec<C>(pub C);

pub struct FailingEncoder<E>(E);

impl<C: Codec> Codec for FailingCodec<C> {
    type Encode = Passed<C::Encode>;
    type Decode = C::Decode;
    type Encoder = FailingEncoder<C::Encoder>;
    type Decoder = C::Decoder;

    fn encoder(&mut self) -> Self::Encoder {
        FailingEncoder(self.0.encoder())
    }

    fn decoder(&mut self) -> Self::Decoder {
        self.0.decoder()
    }
}

impl<E: Encoder<Error = Status>> Encoder for FailingEncoder<E> {
    type Item = Passed<E::Item>;
    type Error = Status;

    fn encode(&mut self, item: Self::Item, buf: &mut EncodeBuf<'_>) -> Result<(), Status> {
        match item {
            Passed::Message(message) => self.0.encode(message, buf),
            Passed::Failed => Err(Status::aborted(
                "the stream this call passes on failed before its end",
            )),
        }
    }
}

/// A server's service whose callers' request streams end only where their
/// senders end them: a body its caller reset with CANCEL fails (ABORTED)
/// where tonic would read it as the stream's end.
#[derive(Debug, Clone)]
pub struct CutIsFailure<S>(pub S);

impl<S: tonic::server::NamedService> tonic::server::NamedService for CutIsFailure<S> {
    const NAME: &'static str = S::NAME;
}

impl<S> tower::Service<http::Request<tonic::body::Body>> for CutIsFailure<S>
where
    S: tower::Service<http::Request<tonic::body::Body>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<tonic::body::Body>) -> S::Future {
        self.0
            .call(request.map(|body| tonic::body::Body::new(Uncancelled(body))))
    }
}

struct Uncancelled(tonic::body::Body);

/// What the ABORTED a caller's cancel is read as carries, so that the
/// operation it fails answers CANCELLED (`answered`) while the body below it
/// still fails, never ends.
#[derive(Debug)]
struct CallerCancelled;

impl std::fmt::Display for CallerCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the caller cancelled its stream")
    }
}

impl std::error::Error for CallerCancelled {}

fn caller_cancelled() -> Status {
    let mut status = Status::aborted("the caller cancelled its stream before its end");
    status.set_source(Arc::new(CallerCancelled));
    status
}

impl http_body::Body for Uncancelled {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        Poll::Ready(match ready!(Pin::new(&mut self.0).poll_frame(cx)) {
            Some(Err(status)) if status.code() == tonic::Code::Cancelled => {
                Some(Err(caller_cancelled()))
            }
            other => other,
        })
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.0.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use prost::Message;
    use tokio_util::sync::CancellationToken;
    use virtax_init_proto::files::files_server::{Files, FilesServer};
    use virtax_init_proto::files::{Chunk, Entry, WriteRequest};

    use super::*;

    /// A Files whose write notes how its stream ended: whole or failed.
    #[derive(Clone, Default)]
    struct Writes(Arc<Mutex<Vec<&'static str>>>);

    #[tonic::async_trait]
    impl Files for Writes {
        async fn write(
            &self,
            request: tonic::Request<tonic::Streaming<WriteRequest>>,
        ) -> Result<tonic::Response<Entry>, Status> {
            let mut said = request.into_inner();
            loop {
                match said.message().await {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        self.0.lock().unwrap().push("whole");
                        return Ok(tonic::Response::new(Entry::default()));
                    }
                    Err(status) => {
                        self.0.lock().unwrap().push("failed");
                        return Err(status);
                    }
                }
            }
        }
    }

    /// A Files whose write passes its stream on, as a hop does, and notes
    /// what the operation answers once the stream failed.
    #[derive(Clone, Default)]
    struct Passing(Arc<Mutex<Vec<tonic::Code>>>);

    #[tonic::async_trait]
    impl Files for Passing {
        async fn write(
            &self,
            request: tonic::Request<tonic::Streaming<WriteRequest>>,
        ) -> Result<tonic::Response<Entry>, Status> {
            // In a task of its own, as a hop whose answers already flow
            // goes on: hyper drops this future at the caller's reset.
            let noted = Arc::clone(&self.0);
            let (send, mut receive) = mpsc::channel(16);
            let mut failed = pass_on(request.into_inner(), Some, send);
            tokio::spawn(async move {
                while let Some(Passed::Message(_)) = receive.recv().await {}
                drop(receive);
                let answered = failed.now().expect("the stream failed");
                noted.lock().unwrap().push(answered.code());
            })
            .await
            .expect("the passing on runs");
            Err(Status::unknown("noted"))
        }
    }

    async fn heard(writes: &Writes) -> Vec<&'static str> {
        tokio::time::timeout(Duration::from_secs(5), async {
            while writes.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the write's end is heard");
        writes.0.lock().unwrap().clone()
    }

    fn piece(first: bool) -> Bytes {
        Bytes::from(
            WriteRequest {
                path: b"/tmp/f".to_vec(),
                bytes: (!first).then(|| Chunk {
                    bytes: vec![7; 1024],
                }),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    }

    /// Serves `writes` on a socket in `place`, with CutIsFailure or not.
    async fn served(
        place: &Path,
        writes: Writes,
        cut_is_failure: bool,
    ) -> tonic::transport::Channel {
        let at = place.join("files.sock");
        let stop = CancellationToken::new();
        let router = match cut_is_failure {
            true => tonic::transport::Server::builder()
                .add_service(CutIsFailure(FilesServer::new(writes))),
            false => tonic::transport::Server::builder().add_service(FilesServer::new(writes)),
        };
        let serving = at.clone();
        tokio::spawn(async move { virtax_guest_program::serve_unix(router, &serving, stop).await });
        for _ in 0..100 {
            if at.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        virtax_guest_program::unix_channel(at)
    }

    async fn written(
        channel: tonic::transport::Channel,
        messages: impl Stream<Item = Passed<Bytes>> + Send + 'static,
        cancel: Option<Duration>,
    ) -> Result<(), Status> {
        let mut client = tonic::client::Grpc::new(channel);
        client
            .ready()
            .await
            .map_err(|error| Status::unavailable(error.to_string()))?;
        let mut request = tonic::Request::new(messages);
        let handle = request.cancellation_handle();
        if let Some(after) = cancel {
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                handle.cancel();
            });
        }
        client
            .client_streaming(
                request,
                tonic::codegen::http::uri::PathAndQuery::from_static("/virtax.files.Files/Write"),
                FailingCodec(crate::services::Raw),
            )
            .await
            .map(|_| ())
    }

    /// A caller that cancels its write has not ended it: with CutIsFailure
    /// the server sees it fail; tonic alone reads the cancel as its end.
    #[tokio::test]
    async fn a_write_its_caller_cancels_is_no_whole_write() {
        for (cut_is_failure, wanted) in [(true, "failed"), (false, "whole")] {
            let place = tempfile::tempdir().unwrap();
            let writes = Writes::default();
            let channel = served(place.path(), writes.clone(), cut_is_failure).await;
            let messages =
                tokio_stream::iter([Passed::Message(piece(true)), Passed::Message(piece(false))])
                    .chain(tokio_stream::pending());
            let _ = written(channel, messages, Some(Duration::from_millis(300))).await;
            assert_eq!(
                heard(&writes).await,
                [wanted],
                "with CutIsFailure: {cut_is_failure}"
            );
        }
    }

    /// A caller that cancels its own stream is answered CANCELLED by the
    /// operation that passes it on, no failure of it, while what it passes
    /// the stream on to still sees it fail.
    #[tokio::test]
    async fn a_caller_that_cancels_is_answered_cancelled_where_its_stream_is_passed_on() {
        let place = tempfile::tempdir().unwrap();
        let at = place.path().join("files.sock");
        let passing = Passing::default();
        let router = tonic::transport::Server::builder()
            .add_service(CutIsFailure(FilesServer::new(passing.clone())));
        let serving = at.clone();
        let stop = CancellationToken::new();
        tokio::spawn(async move { virtax_guest_program::serve_unix(router, &serving, stop).await });
        for _ in 0..100 {
            if at.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let messages =
            tokio_stream::iter([Passed::Message(piece(true)), Passed::Message(piece(false))])
                .chain(tokio_stream::pending());
        let _ = written(
            virtax_guest_program::unix_channel(at),
            messages,
            Some(Duration::from_millis(300)),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while passing.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the operation answers");
        assert_eq!(*passing.0.lock().unwrap(), [tonic::Code::Cancelled]);
    }

    /// A stream passed on that fails fails the call (its Failed refused by
    /// the encoder); the server sees it fail, never end, even without a
    /// CutIsFailure of its own, as an older server.
    #[tokio::test]
    async fn a_stream_passed_on_that_fails_fails_the_call_it_feeds() {
        let place = tempfile::tempdir().unwrap();
        let writes = Writes::default();
        let channel = served(place.path(), writes.clone(), false).await;
        let incoming = tokio_stream::iter([
            Ok(piece(true)),
            Ok(piece(false)),
            Err(Status::out_of_range("decoded message length too large")),
        ]);
        let (send, receive) = mpsc::channel(16);
        let mut failed = pass_on(incoming, Some, send);
        let done = written(
            channel,
            tokio_stream::wrappers::ReceiverStream::new(receive),
            None,
        )
        .await;
        assert!(done.is_err(), "{done:?}");
        assert_eq!(heard(&writes).await, ["failed"]);
        assert_eq!(
            failed.now().map(|status| status.code()),
            Some(tonic::Code::OutOfRange),
            "what the stream failed with is kept for its caller"
        );
    }
}
