mod failure;
mod ops;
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
    Entry, ListRequest, MkdirRequest, Read, ReadRequest, RealpathAnswer, RealpathRequest,
    RemoveAnswer, RemoveRequest, RenameRequest, StatRequest, WriteRequest,
};

use failure::Failure;
use ops::{Arrived, Items};
use user::{answer, as_user};
use walk::Given;

pub use served::Served;
pub use user::{Place, User};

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

pub fn not_begun() -> Status {
    Status::unavailable("the machine has not begun: its files cannot be reached yet")
}

async fn once<T: Send + 'static>(
    place: Place,
    work: impl FnOnce(&Place) -> Result<T, Failure> + Send + 'static,
) -> Result<Response<T>, Status> {
    answer(as_user(place, move |place| {
        work(place).map_err(Status::from)
    }))
    .await
    .map(Response::new)
}

async fn streamed<T: Send + 'static>(
    place: Place,
    work: impl FnOnce(&Place, &Items<T>) -> Result<(), Failure> + Send + 'static,
) -> Result<Response<BoxStream<T>>, Status> {
    let (items, mut taken) = mpsc::channel(8);
    let answered = as_user(place, move |place| {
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
    async fn read(
        &self,
        request: Request<ReadRequest>,
    ) -> Result<Response<BoxStream<Read>>, Status> {
        let ReadRequest {
            path,
            offset,
            length,
        } = request.into_inner();
        let given = Given::parse(path)?;
        let offset = offset.unwrap_or(0);
        streamed(self.place()?, move |place, items| {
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
        } = incoming.message().await?.ok_or(Failure::BadPath)?;
        let given = Given::parse(path)?;
        let place = self.place()?;
        let (arrivals, arrived) = mpsc::channel(8);
        let answered = as_user(place, move |place| {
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
        let given = Given::parse(request.into_inner().path)?;
        once(self.place()?, move |place| ops::stat(place, &given)).await
    }

    async fn list(
        &self,
        request: Request<ListRequest>,
    ) -> Result<Response<BoxStream<Entry>>, Status> {
        let given = Given::parse(request.into_inner().path)?;
        streamed(self.place()?, move |place, items| {
            ops::list(place, &given, items)
        })
        .await
    }

    async fn mkdir(&self, request: Request<MkdirRequest>) -> Result<Response<Entry>, Status> {
        let MkdirRequest { path, mode } = request.into_inner();
        let given = Given::parse(path)?;
        once(self.place()?, move |place| ops::mkdir(place, &given, mode)).await
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let RemoveRequest { path, recursive } = request.into_inner();
        let given = Given::parse(path)?;
        let recursive = recursive.unwrap_or(false);
        once(self.place()?, move |place| {
            ops::remove(place, &given, recursive).map(|removed| RemoveAnswer { removed })
        })
        .await
    }

    async fn rename(&self, request: Request<RenameRequest>) -> Result<Response<Entry>, Status> {
        let RenameRequest {
            from,
            to,
            overwrite,
        } = request.into_inner();
        let from = Given::parse(from)?;
        let to = Given::parse(to)?;
        let overwrite = overwrite.unwrap_or(true);
        once(self.place()?, move |place| {
            ops::rename(place, &from, &to, overwrite)
        })
        .await
    }

    async fn realpath(
        &self,
        request: Request<RealpathRequest>,
    ) -> Result<Response<RealpathAnswer>, Status> {
        let given = Given::parse(request.into_inner().path)?;
        once(self.place()?, move |place| {
            ops::realpath(place, &given).map(|path| RealpathAnswer { path })
        })
        .await
    }
}
