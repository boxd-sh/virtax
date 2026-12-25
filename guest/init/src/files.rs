mod failure;
mod ops;
mod passwd;
mod served;
mod user;
mod walk;

#[cfg(test)]
mod tests;

use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, Streaming};
use virtax_init_proto::files::{
    Chunk, Entry, ListRequest, MkdirRequest, OpenRequest, Opened, Read, ReadRequest,
    RealpathAnswer, RealpathRequest, RemoveAnswer, RemoveRequest, RenameRequest, StatRequest,
    WriteRequest, open_request, opened,
};

use failure::Failure;
use ops::{Arrived, Items};
use user::{answer, as_user};
use walk::Given;

pub use passwd::Unresolved;
pub(crate) use passwd::from_tables;
pub use served::Served;
pub use user::{Place, User};
pub(crate) use walk::in_root;

type Placing = dyn Fn() -> Result<Place, Status> + Send + Sync;

pub struct Files {
    place: Box<Placing>,
}

impl Files {
    pub fn new(place: impl Fn() -> Result<Place, Status> + Send + Sync + 'static) -> Self {
        Self {
            place: Box::new(place),
        }
    }

    pub fn server(self) -> Served {
        Served::new(self)
    }

    fn place(&self) -> Result<Place, Status> {
        (self.place)()
    }
}

/// The most bytes one piece of an opened file answers: a larger piece asked
/// is answered with this many.
const MOST_PIECE: u64 = 1 << 20;

pub fn not_begun() -> Status {
    Status::unavailable("the machine has not begun: its files cannot be reached yet")
}

async fn once<T: Send + 'static>(
    place: Place,
    user: Option<String>,
    work: impl FnOnce(&Place) -> Result<T, Failure> + Send + 'static,
) -> Result<Response<T>, Status> {
    answer(as_user(place, user, move |place| {
        work(place).map_err(Status::from)
    }))
    .await
    .map(Response::new)
}

async fn streamed<T: Send + 'static>(
    place: Place,
    user: Option<String>,
    work: impl FnOnce(&Place, &Items<T>) -> Result<(), Failure> + Send + 'static,
) -> Result<Response<BoxStream<T>>, Status> {
    let (items, mut taken) = mpsc::channel(8);
    let answered = as_user(place, user, move |place| {
        if let Err(refused) = work(place, &items)
            && items.blocking_send(Err(refused.into())).is_err()
        {
            tracing::debug!("a file operation failed after its caller left");
        }
        Ok(())
    });
    match taken.recv().await {
        Some(Err(status)) => Err(status),
        Some(Ok(first)) => {
            let rest = ReceiverStream::new(taken);
            Ok(Response::new(Box::pin(
                tokio_stream::once(Ok(first)).chain(rest),
            )))
        }
        None => {
            answer(answered).await?;
            Ok(Response::new(Box::pin(tokio_stream::empty())))
        }
    }
}

#[tonic::async_trait]
impl virtax_init_proto::files::files_server::Files for Files {
    async fn open(
        &self,
        request: Request<Streaming<OpenRequest>>,
    ) -> Result<Response<BoxStream<Opened>>, Status> {
        let mut asked = request.into_inner();
        let Some(OpenRequest {
            request: Some(open_request::Request::Start(start)),
        }) = asked.message().await?
        else {
            return Err(Status::invalid_argument(
                "an open begins with the path of the file it opens",
            ));
        };
        let given = Given::parse(start.path)?;
        let (file, entry) = answer(as_user(self.place()?, start.user, move |place| {
            ops::opened(place, &given).map_err(Status::from)
        }))
        .await?;
        let file = std::sync::Arc::new(file);
        let (answers, answered) = mpsc::channel(4);
        let _ = answers
            .send(Ok(Opened {
                opened: Some(opened::Opened::Entry(entry)),
            }))
            .await;
        // The file is held for as long as this goes on: it is let go when the
        // caller ends what it asks, its stream fails or is cut, or no one
        // reads the answers any more.
        tokio::spawn(async move {
            loop {
                let next = tokio::select! {
                    next = asked.message() => next,
                    () = answers.closed() => return,
                };
                let piece = match next {
                    Ok(Some(OpenRequest {
                        request: Some(open_request::Request::Piece(piece)),
                    })) => piece,
                    Ok(Some(_)) => {
                        let _ = answers
                            .send(Err(Status::invalid_argument(
                                "after its opening, an open asks for pieces only",
                            )))
                            .await;
                        return;
                    }
                    Ok(None) | Err(_) => return,
                };
                let held = std::sync::Arc::clone(&file);
                let length = usize::try_from(piece.length.min(MOST_PIECE)).unwrap_or(0);
                let read =
                    tokio::task::spawn_blocking(move || ops::piece_of(&held, piece.offset, length))
                        .await;
                let answer = match read {
                    Ok(Ok(bytes)) => Ok(Opened {
                        opened: Some(opened::Opened::Chunk(Chunk { bytes })),
                    }),
                    Ok(Err(error)) => Err(Status::internal(format!(
                        "the opened file cannot be read: {error}"
                    ))),
                    Err(error) => Err(Status::internal(format!(
                        "the opened file cannot be read: {error}"
                    ))),
                };
                let failed = answer.is_err();
                if answers.send(answer).await.is_err() || failed {
                    return;
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(answered))))
    }

    async fn read(
        &self,
        request: Request<ReadRequest>,
    ) -> Result<Response<BoxStream<Read>>, Status> {
        let ReadRequest {
            path,
            offset,
            length,
            user,
        } = request.into_inner();
        let given = Given::parse(path)?;
        let offset = offset.unwrap_or(0);
        streamed(self.place()?, user, move |place, items| {
            ops::read(place, &given, offset, length, items)
        })
        .await
    }

    async fn write(
        &self,
        request: Request<Streaming<WriteRequest>>,
    ) -> Result<Response<Entry>, Status> {
        let mut incoming = request.into_inner();
        let WriteRequest {
            path,
            mode,
            size,
            bytes,
            user,
        } = incoming.message().await?.ok_or(Failure::BadPath)?;
        let given = Given::parse(path)?;
        let place = self.place()?;
        let (arrivals, arrived) = mpsc::channel(8);
        let answered = as_user(place, user, move |place| {
            ops::write(place, &given, mode, size, arrived)
        });
        let mut next = bytes.map(|chunk| {
            Ok(Some(WriteRequest {
                bytes: Some(chunk),
                ..WriteRequest::default()
            }))
        });
        loop {
            let message = match next.take() {
                Some(message) => message,
                None => tokio::select! {
                    message = incoming.message() => message,
                    () = arrivals.closed() => break,
                },
            };
            let arrival = match message {
                Ok(Some(WriteRequest {
                    bytes: Some(chunk), ..
                })) => Arrived::Bytes(chunk.bytes),
                Ok(Some(WriteRequest { bytes: None, .. })) => continue,
                Ok(None) => Arrived::End,
                Err(status) => Arrived::Cut(status),
            };
            let last = !matches!(arrival, Arrived::Bytes(_));
            if arrivals.send(arrival).await.is_err() || last {
                break;
            }
        }
        drop(arrivals);
        answer(answered).await.map(Response::new)
    }

    async fn stat(&self, request: Request<StatRequest>) -> Result<Response<Entry>, Status> {
        let StatRequest { path, user } = request.into_inner();
        let given = Given::parse(path)?;
        once(self.place()?, user, move |place| ops::stat(place, &given)).await
    }

    async fn list(
        &self,
        request: Request<ListRequest>,
    ) -> Result<Response<BoxStream<Entry>>, Status> {
        let ListRequest { path, user } = request.into_inner();
        let given = Given::parse(path)?;
        streamed(self.place()?, user, move |place, items| {
            ops::list(place, &given, items)
        })
        .await
    }

    async fn mkdir(&self, request: Request<MkdirRequest>) -> Result<Response<Entry>, Status> {
        let MkdirRequest { path, mode, user } = request.into_inner();
        let given = Given::parse(path)?;
        once(self.place()?, user, move |place| {
            ops::mkdir(place, &given, mode)
        })
        .await
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let RemoveRequest {
            path,
            recursive,
            user,
        } = request.into_inner();
        let given = Given::parse(path)?;
        let recursive = recursive.unwrap_or(false);
        once(self.place()?, user, move |place| {
            ops::remove(place, &given, recursive).map(|removed| RemoveAnswer { removed })
        })
        .await
    }

    async fn rename(&self, request: Request<RenameRequest>) -> Result<Response<Entry>, Status> {
        let RenameRequest {
            from,
            to,
            overwrite,
            user,
        } = request.into_inner();
        let from = Given::parse(from)?;
        let to = Given::parse(to)?;
        let overwrite = overwrite.unwrap_or(true);
        once(self.place()?, user, move |place| {
            ops::rename(place, &from, &to, overwrite)
        })
        .await
    }

    async fn realpath(
        &self,
        request: Request<RealpathRequest>,
    ) -> Result<Response<RealpathAnswer>, Status> {
        let RealpathRequest { path, user } = request.into_inner();
        let given = Given::parse(path)?;
        once(self.place()?, user, move |place| {
            ops::realpath(place, &given).map(|path| RealpathAnswer { path })
        })
        .await
    }
}
