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
                    let _ = fail.send(status);
                    let _ = send.send(Passed::Failed).await;
                    send.closed().await;
                    return;
                }
            }
        }
    });
    Failed(failed)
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

impl http_body::Body for Uncancelled {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        Poll::Ready(match ready!(Pin::new(&mut self.0).poll_frame(cx)) {
            Some(Err(status)) if status.code() == tonic::Code::Cancelled => Some(Err(
                Status::aborted("the caller cancelled its stream before its end"),
            )),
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
