use std::pin::Pin;

use bytes::{Buf, BufMut, Bytes};
use hyper_util::rt::TokioIo;
use tokio_stream::{Stream, StreamExt};
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::{Response, Status};
use virtax_program::passed::{FailingCodec, Passed, failing, pass_on};

use crate::proto::{CallRequest, Characters};
use crate::vm::virtio::vsock::Connector;

// One message each way, as the worker's client to the vmm and the vmm's
// orders server take (tonic's default): no honest call carries more.
const MOST_MESSAGE: usize = virtax_program::LARGEST_CALL_MESSAGE;

pub const PORT: u32 = 7410;
const FRAME: u32 = 256 * 1024;

pub type Answers = Pin<Box<dyn Stream<Item = Result<Characters, Status>> + Send>>;

#[derive(Debug, Clone, Copy, Default)]
pub struct Raw;

impl Codec for Raw {
    type Encode = Bytes;
    type Decode = Bytes;
    type Encoder = Raw;
    type Decoder = Raw;

    fn encoder(&mut self) -> Raw {
        Raw
    }

    fn decoder(&mut self) -> Raw {
        Raw
    }
}

impl Encoder for Raw {
    type Item = Bytes;
    type Error = Status;

    fn encode(&mut self, item: Bytes, into: &mut EncodeBuf<'_>) -> Result<(), Status> {
        into.put(item);
        Ok(())
    }
}

impl Decoder for Raw {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, from: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(from.copy_to_bytes(from.remaining())))
    }
}

/// How often the connection to init is pinged, and how long an answer may
/// take, so that a connection the machine dropped without a word is found
/// dead and the next call opens a new one.
const PING: std::time::Duration = std::time::Duration::from_secs(5);

/// The ask of how the machine's command ends ([`ENDED`]).
pub const ENDED: &str = "/virtax.init.Init/Ended";

/// Whether a call is made on a connection of its own: the ask of how the
/// machine's command ends waits up to half a minute and is answered then,
/// whatever became of the machine meanwhile. After a carry-on (a point's
/// copy, a wake, a move) the connection a call had is reset at init's first
/// byte on it, and every call on it with it; so that ask's answer is
/// written on no connection another call holds, and the calls on the other
/// see only what they themselves write.
pub fn on_its_own(method: &str) -> bool {
    method == ENDED
}

/// The connections to init a run's calls are made on: one for the ask of
/// how the machine's command ends ([`on_its_own`]), one every other call
/// shares; each opened when first needed, and again after it broke.
#[derive(Default)]
pub struct Connections {
    calls: Option<(u64, Channel)>,
    ended: Option<(u64, Channel)>,
}

impl Connections {
    fn kept(&mut self, own: bool) -> &mut Option<(u64, Channel)> {
        match own {
            true => &mut self.ended,
            false => &mut self.calls,
        }
    }

    /// The connection a call of run `run` is made on, opened by `open` when
    /// there is none for this run.
    pub fn of(&mut self, own: bool, run: u64, open: impl FnOnce() -> Channel) -> Channel {
        let kept = self.kept(own);
        match kept {
            Some((of, channel)) if *of == run => channel.clone(),
            _ => {
                let channel = open();
                *kept = Some((run, channel.clone()));
                channel
            }
        }
    }

    /// A call of run `run` found its connection broken: the next is made on
    /// a new one. Whether it was this run's to let go.
    pub fn broke(&mut self, own: bool, run: u64) -> bool {
        let kept = self.kept(own);
        let ours = kept.as_ref().is_some_and(|(of, _)| *of == run);
        if ours {
            *kept = None;
        }
        ours
    }
}

pub fn channel(connector: Connector) -> Channel {
    Endpoint::from_static("http://machine")
        .max_frame_size(FRAME)
        .http2_keep_alive_interval(PING)
        .keep_alive_timeout(PING)
        .keep_alive_while_idle(true)
        .connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
            let connector = connector.clone();
            async move {
                connector
                    .connect_when_listening(PORT)
                    .await
                    .map(TokioIo::new)
            }
        }))
}

fn method(named: &str) -> Result<PathAndQuery, Status> {
    let wrong = || {
        Status::invalid_argument(format!(
            "{named:?} is not a method: a method is /<package>.<Service>/<Operation>"
        ))
    };
    let (service, operation) = named
        .strip_prefix('/')
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(wrong)?;
    if service.is_empty() || operation.is_empty() || operation.contains(['/', '?']) {
        return Err(wrong());
    }
    PathAndQuery::try_from(named).map_err(|_| wrong())
}

pub async fn call(
    channel: Channel,
    said: impl Stream<Item = Result<CallRequest, Status>> + Send + 'static,
) -> Result<Response<Answers>, Status> {
    call_with_parent(channel, said, None).await
}

pub async fn call_with_parent(
    channel: Channel,
    said: impl Stream<Item = Result<CallRequest, Status>> + Send + 'static,
    parent: Option<opentelemetry::Context>,
) -> Result<Response<Answers>, Status> {
    use tracing::Instrument;
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    use virtax_program::telemetry::grpc::{
        GuestCallKind, Side, TracedStream, classify_guest_method, finish_grpc_span, split_grpc_path,
    };

    let mut said = Box::pin(said);
    let first =
        said.next().await.transpose()?.ok_or_else(|| {
            Status::invalid_argument("a call names its method in its first message")
        })?;
    let path = method(&first.method)?;
    let span = match classify_guest_method(&first.method) {
        GuestCallKind::Traced => {
            let (service, op) = split_grpc_path(&first.method);
            let name = format!("{service}/{op}");
            let span = tracing::info_span!(
                parent: None,
                "grpc.server",
                otel.name = %name,
                otel.kind = "server",
                rpc.system = "grpc",
                rpc.service = %service,
                rpc.method = %op,
            );
            if let Some(parent) = parent {
                let _ = span.set_parent(parent);
            }
            Some(span)
        }
        GuestCallKind::Streaming => None,
    };
    // What the caller says goes on to init until it ends where the caller
    // ended it; a stream that fails fails the call to init, not ends it.
    let (send, receive) = tokio::sync::mpsc::channel(16);
    if let Some(characters) = first.said {
        let _ = send
            .send(Passed::Message(Bytes::from(characters.bytes)))
            .await;
    }
    let mut failed = pass_on(
        said,
        |request: CallRequest| request.said.map(|characters| Bytes::from(characters.bytes)),
        send,
    );
    let run = async move {
        let messages = tokio_stream::wrappers::ReceiverStream::new(receive);
        let mut client = tonic::client::Grpc::new(channel)
            .max_decoding_message_size(MOST_MESSAGE)
            .max_encoding_message_size(MOST_MESSAGE);
        client.ready().await.map_err(|error| {
            Status::unavailable(format!("the machine cannot be reached: {error}"))
        })?;
        let (metadata, answers, _) = client
            .streaming(tonic::Request::new(messages), path, FailingCodec(Raw))
            .await?
            .into_parts();
        Ok::<_, Status>((metadata, answers))
    };
    let called = match &span {
        Some(span) => run.instrument(span.clone()).await,
        None => run.await,
    };
    let (metadata, answers) = match called {
        Ok(called) => called,
        Err(_) if let Some(said) = failed.now() => {
            let answers: Answers = Box::pin(tokio_stream::iter([Err(said)]));
            return Ok(Response::new(answers));
        }
        Err(status) => {
            if let Some(span) = &span {
                finish_grpc_span(span, status.code() as i32, Some(status.message()), true);
            }
            return Err(status);
        }
    };
    let answers = answers.map(|answer| {
        answer.map(|bytes| Characters {
            bytes: bytes.to_vec(),
        })
    });
    let answers: Answers = match span {
        Some(span) => Box::pin(failing(
            TracedStream::new(answers, span, Side::Server),
            failed,
        )),
        None => Box::pin(failing(answers, failed)),
    };
    Ok(Response::from_parts(
        metadata,
        answers,
        tonic::Extensions::default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ask of how the machine's command ends is made on a connection of
    /// its own, every other call on one they share; each is kept for its
    /// run, and the ended ask's, once it broke, is opened again for the next
    /// ask while the other calls keep theirs.
    #[tokio::test]
    async fn the_ended_ask_has_a_connection_of_its_own_opened_again_once_it_broke() {
        assert!(on_its_own(ENDED));
        for other in [
            "/virtax.init.Init/Exec",
            "/virtax.init.Init/Begin",
            "/virtax.init.Init/Tunnel",
            "/virtax.files.Files/Write",
        ] {
            assert!(!on_its_own(other), "{other}");
        }
        let opened = std::cell::Cell::new(0);
        let open = || {
            opened.set(opened.get() + 1);
            Endpoint::from_static("http://machine").connect_lazy()
        };
        let mut connections = Connections::default();
        connections.of(on_its_own("/virtax.init.Init/Exec"), 1, open);
        connections.of(on_its_own(ENDED), 1, open);
        assert_eq!(
            opened.get(),
            2,
            "two connections: the ended ask's and the others'"
        );
        connections.of(on_its_own("/virtax.files.Files/Write"), 1, open);
        connections.of(on_its_own(ENDED), 1, open);
        assert_eq!(opened.get(), 2, "each kept for its run");
        assert!(
            !connections.broke(true, 0),
            "another run's breaking lets nothing go"
        );
        assert!(
            connections.broke(true, 1),
            "the ended ask's connection broke"
        );
        connections.of(on_its_own(ENDED), 1, open);
        assert_eq!(opened.get(), 3, "opened again for the next ask");
        connections.of(on_its_own("/virtax.init.Init/Exec"), 1, open);
        assert_eq!(opened.get(), 3, "the other calls keep theirs");
        connections.of(false, 2, open);
        connections.of(true, 2, open);
        assert_eq!(opened.get(), 5, "a new run opens both again");
    }

    #[test]
    fn a_method_is_a_grpc_path() {
        assert!(method("/virtax.init.Root/Which").is_ok());
        for wrong in [
            "",
            "/",
            "virtax.init.Root/Which",
            "/virtax.init.Root",
            "//Which",
            "/a/b/c",
            "/a/b?c",
        ] {
            assert!(method(wrong).is_err(), "{wrong}");
        }
    }

    struct Long(usize);

    #[tonic::async_trait]
    impl virtax_init_proto::init::root_server::Root for Long {
        async fn which(
            &self,
            _request: tonic::Request<virtax_init_proto::init::WhichRequest>,
        ) -> Result<tonic::Response<virtax_init_proto::init::WhichAnswer>, Status> {
            Ok(tonic::Response::new(virtax_init_proto::init::WhichAnswer {
                library: "l".repeat(self.0),
            }))
        }

        async fn replace(
            &self,
            request: tonic::Request<virtax_init_proto::init::ReplaceRequest>,
        ) -> Result<tonic::Response<virtax_init_proto::init::ReplaceAnswer>, Status> {
            Ok(tonic::Response::new(
                virtax_init_proto::init::ReplaceAnswer {
                    library: request.into_inner().library,
                },
            ))
        }
    }

    async fn answering(long: usize) -> Channel {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::init::root_server::RootServer::new(Long(
                    long,
                )))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        Endpoint::from_static("http://machine")
            .connect_with_connector(tower::service_fn(move |_: Uri| {
                let taken = ours.lock().ok().and_then(|mut held| held.take());
                async move {
                    taken
                        .map(TokioIo::new)
                        .ok_or_else(|| std::io::Error::other("one connection only"))
                }
            }))
            .await
            .expect("an in-memory connection")
    }

    async fn asked(channel: Channel, method: &str, said: Vec<u8>) -> Result<Vec<u8>, Status> {
        let request = CallRequest {
            method: method.into(),
            said: Some(Characters { bytes: said }),
        };
        let answers = call(channel, tokio_stream::once(Ok(request))).await?;
        let mut answers = answers.into_inner();
        let mut bytes = Vec::new();
        while let Some(answer) = answers.next().await {
            bytes.extend(answer?.bytes);
        }
        Ok(bytes)
    }

    #[tokio::test]
    async fn a_message_init_sends_is_taken_up_to_the_bound_and_one_past_it_fails_the_call() {
        use prost::Message;
        let which = virtax_init_proto::init::WhichRequest {}.encode_to_vec();
        let within = asked(
            answering(1 << 20).await,
            "/virtax.init.Root/Which",
            which.clone(),
        )
        .await
        .expect("an answer within the bound comes back");
        assert!(within.len() > 1 << 20);
        let past = asked(
            answering(MOST_MESSAGE).await,
            "/virtax.init.Root/Which",
            which,
        )
        .await
        .expect_err("an answer past the bound fails the call");
        assert_ne!(past.code(), tonic::Code::Ok, "{past:?}");
    }

    #[tokio::test]
    async fn a_message_to_init_past_the_bound_is_not_sent() {
        use prost::Message;
        let replace = virtax_init_proto::init::ReplaceRequest {
            library: "l".repeat(MOST_MESSAGE),
        }
        .encode_to_vec();
        let past = asked(answering(0).await, "/virtax.init.Root/Replace", replace)
            .await
            .expect_err("a message past the bound fails the call");
        assert_ne!(past.code(), tonic::Code::Ok, "{past:?}");
    }

    /// A fake init whose Write notes how its stream ended: whole, where its
    /// sender ended it, or failed. It is a plain tonic server, as an init
    /// from before the rule is (no CutIsFailure of its own).
    #[derive(Clone, Default)]
    struct Writes(std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>);

    #[tonic::async_trait]
    impl virtax_init_proto::files::files_server::Files for Writes {
        async fn write(
            &self,
            request: tonic::Request<tonic::Streaming<virtax_init_proto::files::WriteRequest>>,
        ) -> Result<tonic::Response<virtax_init_proto::files::Entry>, Status> {
            let mut said = request.into_inner();
            loop {
                match said.message().await {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        self.0.lock().unwrap().push("whole");
                        return Ok(tonic::Response::new(Default::default()));
                    }
                    Err(status) => {
                        self.0.lock().unwrap().push("failed");
                        return Err(status);
                    }
                }
            }
        }
    }

    async fn writing(writes: Writes) -> Channel {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::files::files_server::FilesServer::new(
                    writes,
                ))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        Endpoint::from_static("http://machine")
            .connect_with_connector(tower::service_fn(move |_: Uri| {
                let taken = ours.lock().ok().and_then(|mut held| held.take());
                async move {
                    taken
                        .map(TokioIo::new)
                        .ok_or_else(|| std::io::Error::other("one connection only"))
                }
            }))
            .await
            .expect("an in-memory connection")
    }

    fn write_piece(first: bool) -> Result<CallRequest, Status> {
        use prost::Message;
        let request = virtax_init_proto::files::WriteRequest {
            path: b"/tmp/f".to_vec(),
            bytes: (!first).then(|| virtax_init_proto::files::Chunk {
                bytes: vec![7; 1024],
            }),
            ..Default::default()
        };
        Ok(CallRequest {
            method: if first {
                "/virtax.files.Files/Write".into()
            } else {
                String::new()
            },
            said: Some(Characters {
                bytes: request.encode_to_vec(),
            }),
        })
    }

    /// What the vmm passes on to init ends only where its sender
    /// ended it. A stream that fails (here as a message too large fails it)
    /// fails the call to init, which sees it fail and takes nothing as whole,
    /// and the caller is answered with what the stream failed with. Init here
    /// is a plain tonic server, as an older init is: it refuses the cut write
    /// all the same.
    #[tokio::test]
    async fn a_stream_that_fails_on_its_way_to_init_fails_the_call_and_never_ends_it() {
        let writes = Writes::default();
        let channel = writing(writes.clone()).await;
        let said = tokio_stream::iter([
            write_piece(true),
            write_piece(false),
            Err(Status::out_of_range("decoded message length too large")),
        ]);
        let mut answers = call(channel, said)
            .await
            .expect("the call is made")
            .into_inner();
        let first = answers.next().await.expect("an answer");
        assert_eq!(
            first.map(|_| ()).map_err(|status| status.code()),
            Err(tonic::Code::OutOfRange),
            "the caller hears what the stream failed with"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while writes.0.lock().unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("init hears of the call's end");
        assert_eq!(
            *writes.0.lock().unwrap(),
            ["failed"],
            "init never took it as whole"
        );

        let writes = Writes::default();
        let channel = writing(writes.clone()).await;
        let said = tokio_stream::iter([write_piece(true), write_piece(false)]);
        let mut answers = call(channel, said)
            .await
            .expect("the call is made")
            .into_inner();
        while let Some(answer) = answers.next().await {
            answer.expect("a stream that ends is a whole write");
        }
        assert_eq!(*writes.0.lock().unwrap(), ["whole"]);
    }
}
