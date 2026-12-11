use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CopyDisk, CreateDisk, DiskFromImage, DiskFromUrl, GrowDisk, ImageCredentials, RemoveDisk,
    Removed, UpdateDisk, change::Change, image_credentials,
};
use virtax_control_api::disk::disk_server::Disk as Service;
use virtax_control_api::disk::{
    CopyRequest, CreateRequest, FromImageRequest, FromUrlRequest, GetRequest, GrowRequest,
    ListAnswer, ListRequest, ReadyRequest, RemoveAnswer, RemoveRequest, UpdateRequest, credentials,
};
use virtax_machine::proto::{Disk, NoSuchDisk};

use crate::api::{Agrees, Api, Kind, new_id, now};
use crate::failure;
use crate::things::matches;

pub fn no_such_disk(disk: &str) -> Status {
    failure::failure(
        tonic::Code::NotFound,
        "no such disk",
        "virtax.machine.NoSuchDisk",
        &NoSuchDisk {
            disk: disk.to_owned(),
        },
    )
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::CreateDisk(CreateDisk {
            id: new_id(Kind::Disk)?,
            made: Some(now()),
            size: request.size,
            described: request.described,
            live: new_id(Kind::Layer)?,
            base: new_id(Kind::Layer)?,
        }))
        .await
        .map(Response::new)
    }

    async fn from_image(
        &self,
        request: Request<FromImageRequest>,
    ) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        if request.credentials.is_some() && request.credential.is_some() {
            return Err(Status::invalid_argument(
                "a disk from an image signs in with a credential or with a user name and a password, not both",
            ));
        }
        let credential = request.credential.unwrap_or_default();
        let credentials = request
            .credentials
            .map(|credentials| {
                let password = match credentials.password {
                    Some(credentials::Password::Text(text)) => Some(
                        image_credentials::Password::Sealed(self.seal(text.as_bytes())?),
                    ),
                    Some(credentials::Password::Secret(secret)) => {
                        Some(image_credentials::Password::Secret(secret))
                    }
                    None => None,
                };
                Ok::<_, Status>(ImageCredentials {
                    username: credentials.username,
                    password,
                })
            })
            .transpose()?;
        self.propose(Change::DiskFromImage(DiskFromImage {
            id: new_id(Kind::Disk)?,
            made: Some(now()),
            image: request.image,
            credentials,
            described: request.described,
            live: new_id(Kind::Layer)?,
            credential,
        }))
        .await
        .map(Response::new)
    }

    async fn from_url(&self, request: Request<FromUrlRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::DiskFromUrl(DiskFromUrl {
            id: new_id(Kind::Disk)?,
            made: Some(now()),
            url: request.url,
            described: request.described,
            live: new_id(Kind::Layer)?,
            base: new_id(Kind::Layer)?,
        }))
        .await
        .map(Response::new)
    }

    async fn copy(&self, request: Request<CopyRequest>) -> Result<Response<Disk>, Status> {
        crate::given::Given::given(request.get_ref())?;
        copied(self, request.into_inner()).await.map(Response::new)
    }

    async fn grow(&self, request: Request<GrowRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::GrowDisk(GrowDisk {
            disk: request.disk,
            size: request.size,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .disks
            .iter()
            .find(|disk| disk.id == request.disk)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| no_such_disk(&request.disk))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        let state = self.state();
        let used = |disk: &Disk| {
            state.machines.iter().any(|machine| {
                machine.shape.as_ref().is_some_and(|shape| {
                    shape.devices.iter().any(|device| {
                        matches!(&device.kind, Some(virtax_machine::proto::device::Kind::Block(block)) if block.disk == disk.id)
                    })
                })
            })
        };
        let disks = state
            .disks
            .iter()
            .filter(|disk| request.frozen.is_none_or(|frozen| disk.frozen == frozen))
            .filter(|disk| request.unused.is_none_or(|unused| !unused || !used(disk)))
            .filter(|disk| matches(*disk, request.matching.as_ref()))
            .cloned()
            .collect();
        Ok(Response::new(ListAnswer { disks }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateDisk(UpdateDisk {
            disk: request.disk,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn ready(&self, request: Request<ReadyRequest>) -> Result<Response<Disk>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let id = request.disk;
        self.cluster
            .repository()
            .until(
                |state| match state.disks.iter().find(|disk| disk.id == id) {
                    None => Some(Err(no_such_disk(&id))),
                    Some(disk) if disk.ready || disk.failed.is_some() => Some(Ok(disk.clone())),
                    Some(_) => None,
                },
            )
            .await
            .unwrap_or_else(|| Err(Status::unavailable("this node stopped")))
            .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::RemoveDisk(RemoveDisk { disk: request.disk }))
            .await
            .map(|removed| {
                Response::new(RemoveAnswer {
                    removed: removed.removed,
                })
            })
    }
}

/// A copy as the cluster decides it. Under the fourth rules applying the copy
/// refuses a disk not let go or not made whole, so this node's copy of the
/// state, which may be behind, is not asked; before them it is the only one
/// that refuses.
pub(crate) async fn copied(agrees: &impl Agrees, request: CopyRequest) -> Result<Disk, Status> {
    let state = agrees.state();
    if !virtax_cluster::rules::fourth(&state)
        && let Some(refusal) = virtax_cluster::apply::copy_refused(&state, &request.disk)
    {
        return Err(failure::of_refusal(refusal));
    }
    agrees
        .propose(Change::CopyDisk(CopyDisk {
            id: new_id(Kind::Disk)?,
            made: Some(now()),
            disk: request.disk,
            described: request.described,
            live: new_id(Kind::Layer)?,
            source_live: new_id(Kind::Layer)?,
        }))
        .await
}
