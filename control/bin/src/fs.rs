use std::pin::Pin;

use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};
use virtax_control_api::fs::fs_server::Fs as Service;
use virtax_control_api::fs::{
    Entry, ListRequest, MkdirRequest, Read, ReadRequest, RealpathAnswer, RealpathRequest,
    RemoveAnswer, RemoveRequest, RenameRequest, StatRequest, WriteRequest, read, write_request,
};
use virtax_init_proto::files;

use crate::api::Api;
use crate::reach::Pieces;

const FILES: &str = "/virtax.files.Files/";

type Answers<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn decoded<T: prost::Message + Default>(piece: Result<Vec<u8>, Status>) -> Result<T, Status> {
    T::decode(piece?.as_slice()).map_err(|error| Status::internal(error.to_string()))
}

#[tonic::async_trait]
impl Service for Api {
    async fn read(&self, request: Request<ReadRequest>) -> Result<Response<Answers<Read>>, Status> {
        let request = request.into_inner();
        let asked = files::ReadRequest {
            path: request.path,
            offset: request.offset,
            length: request.length,
            user: request.user,
        };
        let said: Pieces = Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(
            &asked,
        ))]));
        let answered = self
            .call(&request.machine, &format!("{FILES}Read"), said)
            .await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| {
                let piece: files::Read = decoded(piece)?;
                Ok(Read {
                    read: piece.read.map(|read| match read {
                        files::read::Read::Entry(entry) => read::Read::Entry(entry_of(entry)),
                        files::read::Read::Chunk(chunk) => read::Read::Bytes(chunk.bytes),
                        files::read::Read::End(end) => {
                            read::Read::End(virtax_control_api::fs::End { sent: end.sent })
                        }
                    }),
                })
            },
        )))))
    }

    async fn write(
        &self,
        request: Request<Streaming<WriteRequest>>,
    ) -> Result<Response<Entry>, Status> {
        let mut incoming = request.into_inner();
        let Some(write_request::Request::Start(start)) =
            incoming.message().await?.and_then(|first| first.request)
        else {
            return Err(Status::invalid_argument(
                "a write starts with the file it writes",
            ));
        };
        let first = files::WriteRequest {
            path: start.path,
            mode: start.mode,
            size: start.size,
            bytes: None,
            user: start.user,
        };
        let rest = incoming.filter_map(|piece| match piece {
            Ok(WriteRequest {
                request: Some(write_request::Request::Chunk(chunk)),
            }) => Some(Ok(prost::Message::encode_to_vec(&files::WriteRequest {
                path: Vec::new(),
                mode: None,
                size: None,
                bytes: Some(files::Chunk { bytes: chunk.bytes }),
                user: None,
            }))),
            Ok(_) => None,
            Err(status) => Some(Err(status)),
        });
        let said: Pieces =
            Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(&first))]).chain(rest));
        let mut answered = self
            .call(&start.machine, &format!("{FILES}Write"), said)
            .await?;
        let mut last = None;
        while let Some(piece) = answered.next().await {
            last = Some(piece?);
        }
        let last = last.ok_or_else(|| crate::reach::unreachable(&start.machine))?;
        decoded::<files::Entry>(Ok(last)).map(|entry| Response::new(entry_of(entry)))
    }

    async fn stat(&self, request: Request<StatRequest>) -> Result<Response<Entry>, Status> {
        let request = request.into_inner();
        let entry: files::Entry = self
            .unary(
                &request.machine,
                &format!("{FILES}Stat"),
                &files::StatRequest {
                    path: request.path,
                    user: request.user,
                },
            )
            .await?;
        Ok(Response::new(entry_of(entry)))
    }

    async fn list(
        &self,
        request: Request<ListRequest>,
    ) -> Result<Response<Answers<Entry>>, Status> {
        let request = request.into_inner();
        let asked = files::ListRequest {
            path: request.path,
            user: request.user,
        };
        let said: Pieces = Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(
            &asked,
        ))]));
        let answered = self
            .call(&request.machine, &format!("{FILES}List"), said)
            .await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| decoded::<files::Entry>(piece).map(entry_of),
        )))))
    }

    async fn mkdir(&self, request: Request<MkdirRequest>) -> Result<Response<Entry>, Status> {
        let request = request.into_inner();
        let entry: files::Entry = self
            .unary(
                &request.machine,
                &format!("{FILES}Mkdir"),
                &files::MkdirRequest {
                    path: request.path,
                    mode: request.mode,
                    user: request.user,
                },
            )
            .await?;
        Ok(Response::new(entry_of(entry)))
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        let removed: files::RemoveAnswer = self
            .unary(
                &request.machine,
                &format!("{FILES}Remove"),
                &files::RemoveRequest {
                    path: request.path,
                    recursive: request.recursive,
                    user: request.user,
                },
            )
            .await?;
        Ok(Response::new(RemoveAnswer {
            removed: removed.removed,
        }))
    }

    async fn rename(&self, request: Request<RenameRequest>) -> Result<Response<Entry>, Status> {
        let request = request.into_inner();
        let entry: files::Entry = self
            .unary(
                &request.machine,
                &format!("{FILES}Rename"),
                &files::RenameRequest {
                    from: request.from,
                    to: request.to,
                    overwrite: request.overwrite,
                    user: request.user,
                },
            )
            .await?;
        Ok(Response::new(entry_of(entry)))
    }

    async fn realpath(
        &self,
        request: Request<RealpathRequest>,
    ) -> Result<Response<RealpathAnswer>, Status> {
        let request = request.into_inner();
        let answer: files::RealpathAnswer = self
            .unary(
                &request.machine,
                &format!("{FILES}Realpath"),
                &files::RealpathRequest {
                    path: request.path,
                    user: request.user,
                },
            )
            .await?;
        Ok(Response::new(RealpathAnswer { path: answer.path }))
    }
}

fn entry_of(entry: files::Entry) -> Entry {
    Entry {
        name: entry.name,
        path: entry.path,
        r#type: entry.r#type,
        target: entry.target,
        size: entry.size,
        mode: entry.mode,
        modified: entry.modified,
        uid: entry.uid,
        gid: entry.gid,
        symlink: entry.symlink,
    }
}
