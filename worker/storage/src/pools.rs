use std::collections::HashMap;
use std::sync::Arc;

use crate::config::{PoolSource, Target};
use crate::engine::{FilePool, PoolIo, PoolName};

const FILE_BLOCK: u32 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum PoolsError {
    #[error("cannot open the pool volume {name} in the file {path}")]
    File {
        name: String,
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot reach the pool volume {name}: {reason}")]
    Namespace { name: String, reason: String },
    #[error("cannot use the bucket of the pool volume {name}: {reason}")]
    Bucket { name: String, reason: String },
}

/// Opens every pool volume the configuration names, all at once: each pool
/// volume is connected on a thread of its own, so a worker's start waits for
/// the slowest one rather than for them all in turn. The first that fails, in
/// name order, is the error.
pub fn open(
    pools: &std::collections::BTreeMap<String, PoolSource>,
) -> Result<HashMap<PoolName, Arc<dyn PoolIo>>, PoolsError> {
    std::thread::scope(|scope| {
        let opening: Vec<_> = pools
            .iter()
            .map(|(name, source)| (name, scope.spawn(move || open_one(name, source))))
            .collect();
        opening
            .into_iter()
            .map(|(name, opening)| {
                let opened = opening
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                Ok((PoolName::from(name.as_str()), opened))
            })
            .collect()
    })
}

fn open_one(name: &str, source: &PoolSource) -> Result<Arc<dyn PoolIo>, PoolsError> {
    let started = std::time::Instant::now();
    let opened: Arc<dyn PoolIo> = match source {
        PoolSource::File { path, size } => {
            Arc::new(FilePool::create(path, *size, FILE_BLOCK).map_err(|source| {
                PoolsError::File {
                    name: name.to_owned(),
                    path: path.display().to_string(),
                    source,
                }
            })?)
        }
        PoolSource::Bucket(source) => Arc::new(
            virtax_bucket::open(source, crate::engine::SEGMENT).map_err(|reason| {
                PoolsError::Bucket {
                    name: name.to_owned(),
                    reason,
                }
            })?,
        ),
        PoolSource::Gcs(source) => Arc::new(
            virtax_bucket::open_gcs(source, crate::engine::SEGMENT).map_err(|reason| {
                PoolsError::Bucket {
                    name: name.to_owned(),
                    reason,
                }
            })?,
        ),
        PoolSource::Namespace { target, nguid } => Arc::new(
            virtax_pool::PoolVolume::connect(&namespace(target, nguid.0)).map_err(|error| {
                PoolsError::Namespace {
                    name: name.to_owned(),
                    reason: error.to_string(),
                }
            })?,
        ),
    };
    tracing::info!(pool = %name, size = opened.size(), took_ms = started.elapsed().as_millis(), "pool volume");
    Ok(opened)
}

fn namespace(target: &Target, nguid: [u8; 16]) -> virtax_pool::Config {
    virtax_pool::Config {
        target: virtax_pool::Target {
            paths: target.paths.clone(),
            subsystem: target.subsystem.clone(),
            host_nqn: target.host_nqn.clone(),
            host_id: target.host_id.0,
        },
        nguid,
        connections: target.connections,
        timeout: target.timeout,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::config::Identifier;

    #[test]
    fn every_pool_volume_is_opened_and_named() {
        let dir = tempfile::tempdir().expect("a directory");
        let pools: BTreeMap<String, PoolSource> = ["storage-1", "storage-2"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    PoolSource::File {
                        path: dir.path().join(name),
                        size: 1 << 20,
                    },
                )
            })
            .collect();
        let opened = open(&pools).expect("both open");
        assert_eq!(opened.len(), 2);
        for name in ["storage-1", "storage-2"] {
            assert_eq!(opened[&PoolName::from(name)].size(), 1 << 20);
        }
    }

    #[test]
    fn a_pool_volume_that_cannot_be_opened_is_named_in_the_error() {
        let dir = tempfile::tempdir().expect("a directory");
        let mut pools = BTreeMap::new();
        pools.insert(
            String::from("storage-1"),
            PoolSource::File {
                path: dir.path().join("storage-1"),
                size: 1 << 20,
            },
        );
        pools.insert(
            String::from("storage-2"),
            PoolSource::File {
                path: dir.path().join("no-such-directory").join("storage-2"),
                size: 1 << 20,
            },
        );
        match open(&pools) {
            Err(PoolsError::File { name, .. }) => assert_eq!(name, "storage-2"),
            Err(other) => panic!("storage-2 is named: {other}"),
            Ok(_) => panic!("storage-2 cannot be opened"),
        }
    }

    /// Two pool volumes no answer comes from are waited for at once: the
    /// start takes about one timeout, not one for each.
    #[test]
    fn pool_volumes_are_connected_at_once() {
        let timeout = Duration::from_secs(1);
        let target = Target {
            paths: vec!["192.0.2.1:4420".parse().expect("a test address")],
            subsystem: String::from("nqn.2024-08.example:none"),
            host_nqn: String::from("nqn.2014-08.example:host"),
            host_id: Identifier([1; 16]),
            connections: 1,
            timeout,
        };
        let pools: BTreeMap<String, PoolSource> = ["storage-1", "storage-2"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    PoolSource::Namespace {
                        target: target.clone(),
                        nguid: Identifier([2; 16]),
                    },
                )
            })
            .collect();
        let started = Instant::now();
        let opened = open(&pools);
        let took = started.elapsed();
        assert!(opened.is_err(), "nothing answers there");
        assert!(
            took < timeout * 2 - Duration::from_millis(200),
            "two pool volumes are waited for at once: {took:?}"
        );
    }
}
