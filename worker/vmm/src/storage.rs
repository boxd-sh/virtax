use std::future::Future;
use std::path::{Path, PathBuf};

use tokio::runtime::Handle;
use tonic::Code;
use tonic::transport::Channel;
use tracing::Instrument;
use virtax_machine::{BlockName, VolumeName};
use virtax_program::telemetry::grpc::{GrpcClientService, always_traced, traced_channel};
use virtax_storage::storage_client::StorageClient;
use virtax_storage::{AttachRequest, DetachRequest};

#[derive(Clone)]
pub struct Storage {
    client: StorageClient<GrpcClientService<Channel>>,
    vhost: PathBuf,
    runtime: Handle,
}

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("the storage server has no volume {0}")]
    NoSuchVolume(VolumeName),
    #[error("the storage server cannot serve the volume {volume}: {reason}")]
    CannotServe { volume: VolumeName, reason: String },
    #[error("the storage server does not know this vmm as a caller: {0}")]
    UnknownCaller(String),
    #[error("the storage server cannot attach the volume {volume}: {status}")]
    Unreachable {
        volume: VolumeName,
        status: tonic::Status,
    },
}

pub struct Lease {
    storage: Storage,
    volume: VolumeName,
    socket: PathBuf,
}

impl Lease {
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn volume(&self) -> &VolumeName {
        &self.volume
    }
}

fn wait<F>(runtime: &Handle, future: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    let span = tracing::Span::current();
    std::thread::scope(|scope| {
        scope
            .spawn(|| runtime.block_on(future.instrument(span)))
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

impl Storage {
    pub fn new(blocks: &Path, runtime: Handle) -> Self {
        let vhost = blocks.parent().map_or_else(
            || PathBuf::from("vhost"),
            |directory| directory.join("vhost"),
        );
        let client = {
            let _entered = runtime.enter();
            StorageClient::new(traced_channel(
                virtax_program::unix_channel(blocks),
                virtax_storage::METHODS,
                always_traced,
            ))
        };
        Self {
            client,
            vhost,
            runtime,
        }
    }

    pub fn attach(&self, volume: &VolumeName, block: &BlockName) -> Result<Lease, Refused> {
        let mut client = self.client.clone();
        let request = AttachRequest {
            volume: volume.to_string(),
            r#as: block.to_string(),
        };
        match wait(&self.runtime, client.attach(request)) {
            Ok(_) => {
                tracing::debug!(%volume, "attached");
                Ok(Lease {
                    storage: self.clone(),
                    volume: volume.clone(),
                    socket: socket(&self.vhost, volume),
                })
            }
            Err(status) => Err(match status.code() {
                Code::NotFound => Refused::NoSuchVolume(volume.clone()),
                Code::Unavailable => Refused::CannotServe {
                    volume: volume.clone(),
                    reason: status.message().to_owned(),
                },
                Code::PermissionDenied => Refused::UnknownCaller(status.message().to_owned()),
                _ => Refused::Unreachable {
                    volume: volume.clone(),
                    status,
                },
            }),
        }
    }
}

pub fn socket(vhost: &Path, volume: &VolumeName) -> PathBuf {
    vhost.join(virtax_storage::vhost_socket_name(volume))
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut client = self.storage.client.clone();
        let request = DetachRequest {
            volume: self.volume.to_string(),
        };
        match wait(&self.storage.runtime, client.detach(request)) {
            Ok(_) => tracing::debug!(volume = %self.volume, "detached"),
            Err(status) => {
                tracing::warn!(volume = %self.volume, %status, "cannot detach");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_is_served_on_a_socket_named_after_the_hash_of_its_name() {
        assert_eq!(
            socket(
                Path::new("/run/virtax/storage/vhost"),
                &VolumeName::from("abc")
            ),
            Path::new("/run/virtax/storage/vhost/ba7816bf8f01cfea414140de5dae2223.sock")
        );
    }
}
