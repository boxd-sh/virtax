use std::pin::Pin;

use bytes::{Buf, BufMut, Bytes};
use hyper_util::rt::TokioIo;
use tokio_stream::{Stream, StreamExt};
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::{Response, Status};

use crate::proto::{CallRequest, Characters};
use crate::vm::virtio::vsock::Connector;

pub const PORT: u32 = 7410;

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

pub fn channel(connector: Connector) -> Channel {
    Endpoint::from_static("http://machine").connect_with_connector_lazy(tower::service_fn(
        move |_: Uri| {
            let connector = connector.clone();
            async move { connector.connect(PORT).await.map(TokioIo::new) }
        },
    ))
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
    let mut said = Box::pin(said);
    let first =
        said.next().await.transpose()?.ok_or_else(|| {
            Status::invalid_argument("a call names its method in its first message")
        })?;
    let path = method(&first.method)?;
    let messages = tokio_stream::iter(first.said)
        .chain(
            said.map_while(Result::ok)
                .filter_map(|request| request.said),
        )
        .map(|characters| Bytes::from(characters.bytes));
    let mut client = tonic::client::Grpc::new(channel)
        .max_decoding_message_size(usize::MAX)
        .max_encoding_message_size(usize::MAX);
    client
        .ready()
        .await
        .map_err(|error| Status::unavailable(format!("the machine cannot be reached: {error}")))?;
    let (metadata, answers, _) = client
        .streaming(tonic::Request::new(messages), path, Raw)
        .await?
        .into_parts();
    let answers: Answers = Box::pin(answers.map(|answer| {
        answer.map(|bytes| Characters {
            bytes: bytes.to_vec(),
        })
    }));
    Ok(Response::from_parts(
        metadata,
        answers,
        tonic::Extensions::default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
