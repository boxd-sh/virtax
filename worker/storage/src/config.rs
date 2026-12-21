use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

pub const QUEUES: u16 = 4;
pub const CONNECTIONS: usize = 4;
pub const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the storage server's configuration {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the storage server's configuration {path} is not valid")]
    Parse {
        path: PathBuf,
        #[source]
        source: virtax_program::telemetry::config::Unparsed,
    },
    #[error("an NGUID or host id is 32 hexadecimal digits, with or without dashes: {0:?}")]
    Identifier(String),
    #[error("the pool volume {0} is an NVMe namespace, so the configuration needs a [target]")]
    NoTarget(String),
    #[error("the pool volume {0} is a bucket, and {1}")]
    Bucket(String, String),
    #[error("a chunk is a multiple of 4096 bytes: {0}")]
    Chunk(u64),
    #[error("invalid telemetry configuration: {0}")]
    Telemetry(#[from] virtax_program::telemetry::ConfigError),
    #[error(
        "push_before_stop_seconds is at most {most}, so that the push and the engine's own stop end within the {unit} seconds its unit gives it to stop: {0}",
        most = PUSH_BEFORE_STOP_MOST.as_secs(),
        unit = UNIT_STOPS_AT_MOST.as_secs()
    )]
    PushBeforeStop(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identifier(pub [u8; 16]);

impl TryFrom<&str> for Identifier {
    type Error = ConfigError;

    fn try_from(text: &str) -> Result<Self, ConfigError> {
        let digits: Vec<u8> = text.bytes().filter(|byte| *byte != b'-').collect();
        let bad = || ConfigError::Identifier(text.to_owned());
        let mut parsed = [0; 16];
        if digits.len() != 32 {
            return Err(bad());
        }
        for (byte, pair) in parsed.iter_mut().zip(digits.as_chunks::<2>().0) {
            let pair = std::str::from_utf8(pair).map_err(|_| bad())?;
            *byte = u8::from_str_radix(pair, 16).map_err(|_| bad())?;
        }
        Ok(Self(parsed))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub paths: Vec<SocketAddr>,
    pub subsystem: String,
    pub host_nqn: String,
    pub host_id: Identifier,
    pub connections: usize,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolSource {
    Namespace {
        target: Target,
        nguid: Identifier,
    },
    File {
        path: PathBuf,
        size: u64,
    },
    /// A bucket of an S3-compatible store, or the part of it under `prefix`.
    Bucket(virtax_bucket::Source),
    /// A zonal bucket of Google Cloud Storage, or the part of it under
    /// `prefix`, reached under the host's own service account.
    Gcs(virtax_bucket::GcsSource),
}

/// How long a storage server told to stop pushes before it stops, unless
/// its configuration says otherwise.
const PUSH_BEFORE_STOP_SECONDS: u64 = 100;
/// The most a storage server may be set to push before it stops.
pub const PUSH_BEFORE_STOP_MOST: Duration = Duration::from_secs(100);
/// How long the storage server's unit gives it to stop
/// (`TimeoutStopSec` of virtax-storage.service).
pub const UNIT_STOPS_AT_MOST: Duration = Duration::from_secs(120);
/// What a stop takes past its push and its engine's stop: the server's own
/// ending.
const ENDING_MARGIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub node: String,
    pub local: PathBuf,
    pub chunk: u64,
    pub queues: NonZero<u16>,
    pub pools: BTreeMap<String, PoolSource>,
    pub telemetry: Option<virtax_program::telemetry::TelemetryConfig>,
    /// How long the storage server, told to stop, goes on pushing what was
    /// written into the pool before it stops; under the time its unit is
    /// given to stop.
    pub push_before_stop: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    node: String,
    local: PathBuf,
    chunk: Option<u64>,
    queues: Option<NonZero<u16>>,
    target: Option<WrittenTarget>,
    #[serde(default)]
    pools: BTreeMap<String, WrittenPool>,
    telemetry: Option<virtax_program::telemetry::TelemetryConfig>,
    push_before_stop_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenTarget {
    paths: Vec<SocketAddr>,
    subsystem: String,
    host_nqn: String,
    host_id: String,
    connections: Option<NonZero<usize>>,
    timeout_seconds: Option<NonZero<u64>>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum WrittenPool {
    Namespace {
        nguid: String,
    },
    File {
        file: PathBuf,
        size: u64,
    },
    Bucket {
        endpoint: String,
        bucket: String,
        prefix: String,
        region: String,
        size: u64,
        key: Option<WrittenKey>,
    },
    Gcs {
        store: WrittenStore,
        bucket: String,
        prefix: String,
        size: u64,
    },
}

/// The store a bucket pool volume names, where it names one.
#[derive(Deserialize)]
enum WrittenStore {
    #[serde(rename = "gcs")]
    Gcs,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenKey {
    id: String,
    secret: String,
}

/// Refuses two bucket pool volumes whose objects would meet: on one bucket
/// of one store, with the same prefix, or one prefix inside the other.
fn refuse_shared_prefixes(pools: &BTreeMap<String, PoolSource>) -> Result<(), ConfigError> {
    // Each bucket volume as its store, bucket and prefix.
    let buckets: Vec<(&String, (&str, &str, &str))> = pools
        .iter()
        .filter_map(|(name, pool)| match pool {
            PoolSource::Bucket(source) => Some((
                name,
                (
                    source.endpoint.as_str(),
                    source.bucket.as_str(),
                    source.prefix.as_str(),
                ),
            )),
            PoolSource::Gcs(source) => Some((
                name,
                ("gcs", source.bucket.as_str(), source.prefix.as_str()),
            )),
            PoolSource::File { .. } | PoolSource::Namespace { .. } => None,
        })
        .collect();
    let inside = |outer: &str, inner: &str| {
        let outer = outer.trim_end_matches('/');
        let inner = inner.trim_end_matches('/');
        inner == outer || inner.starts_with(&format!("{outer}/"))
    };
    for (at, (name, one)) in buckets.iter().enumerate() {
        for (other, two) in &buckets[at + 1..] {
            let ((one_store, one_bucket, one_prefix), (two_store, two_bucket, two_prefix)) =
                (one, two);
            let same_bucket = one_store == two_store && one_bucket == two_bucket;
            if same_bucket && (inside(one_prefix, two_prefix) || inside(two_prefix, one_prefix)) {
                return Err(ConfigError::Bucket(
                    (*name).clone(),
                    format!(
                        "its prefix {one_prefix:?} meets pool volume {other}'s {two_prefix:?} in the same bucket: each needs a prefix of its own"
                    ),
                ));
            }
        }
    }
    Ok(())
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text).map_err(|error| match error {
            Parsed::Toml(source) => ConfigError::Parse {
                path: path.to_owned(),
                source,
            },
            Parsed::Config(error) => error,
        })
    }

    fn parse(text: &str) -> Result<Self, Parsed> {
        let written: Written = toml::from_str(text).map_err(|error| {
            Parsed::Toml(virtax_program::telemetry::config::Unparsed::new(
                error.message(),
                error.span(),
                text,
            ))
        })?;
        let target = written
            .target
            .map(|target| {
                Ok::<_, ConfigError>(Target {
                    paths: target.paths,
                    subsystem: target.subsystem,
                    host_nqn: target.host_nqn,
                    host_id: Identifier::try_from(target.host_id.as_str())?,
                    connections: target.connections.map_or(CONNECTIONS, NonZero::get),
                    timeout: target
                        .timeout_seconds
                        .map_or(TIMEOUT, |seconds| Duration::from_secs(seconds.get())),
                })
            })
            .transpose()?;
        let pools = written
            .pools
            .into_iter()
            .map(|(name, pool)| {
                let source = match pool {
                    WrittenPool::File { file, size } => PoolSource::File { path: file, size },
                    WrittenPool::Bucket {
                        endpoint,
                        bucket,
                        prefix,
                        region,
                        size,
                        key,
                    } => {
                        if !endpoint.starts_with("https://") {
                            return Err(ConfigError::Bucket(
                                name.clone(),
                                format!("its endpoint must be an https:// URL (got {endpoint:?})"),
                            ));
                        }
                        if bucket.is_empty() || prefix.is_empty() || region.is_empty() || size == 0
                        {
                            return Err(ConfigError::Bucket(
                                name.clone(),
                                String::from(
                                    "it needs a bucket, a prefix of its own, a region and a size",
                                ),
                            ));
                        }
                        PoolSource::Bucket(virtax_bucket::Source {
                            endpoint,
                            bucket,
                            prefix,
                            region,
                            size,
                            key: key.map(|key| virtax_bucket::BucketKey {
                                id: key.id,
                                secret: key.secret,
                            }),
                        })
                    }
                    WrittenPool::Gcs {
                        store: WrittenStore::Gcs,
                        bucket,
                        prefix,
                        size,
                    } => {
                        // Its trailing slashes are not part of it (`a/` is
                        // `a`), and no part of it may be empty (`/a`,
                        // `a//b`); for a zonal bucket alone, whose layout is
                        // not released: an S3 volume's prefix stays as written.
                        if bucket.is_empty() || size == 0 {
                            return Err(ConfigError::Bucket(
                                name.clone(),
                                String::from("it needs a bucket, a prefix of its own and a size"),
                            ));
                        }
                        let prefix = virtax_bucket::gcs_prefix(&prefix)
                            .map_err(|refused| ConfigError::Bucket(name.clone(), refused))?;
                        PoolSource::Gcs(virtax_bucket::GcsSource {
                            bucket,
                            prefix: prefix.to_owned(),
                            size,
                        })
                    }
                    WrittenPool::Namespace { nguid } => PoolSource::Namespace {
                        target: target
                            .clone()
                            .ok_or_else(|| ConfigError::NoTarget(name.clone()))?,
                        nguid: Identifier::try_from(nguid.as_str())?,
                    },
                };
                Ok((name, source))
            })
            .collect::<Result<_, ConfigError>>()?;
        refuse_shared_prefixes(&pools)?;
        let chunk = written.chunk.unwrap_or(crate::engine::CHUNK);
        if chunk == 0 || !chunk.is_multiple_of(4096) {
            return Err(ConfigError::Chunk(chunk).into());
        }
        if let Some(telemetry) = &written.telemetry {
            virtax_program::telemetry::config::validate_config(telemetry)
                .map_err(ConfigError::Telemetry)?;
        }
        let push_before_stop = Duration::from_secs(
            written
                .push_before_stop_seconds
                .unwrap_or(PUSH_BEFORE_STOP_SECONDS),
        );
        if push_before_stop > PUSH_BEFORE_STOP_MOST {
            return Err(ConfigError::PushBeforeStop(push_before_stop.as_secs()).into());
        }
        Ok(Self {
            node: written.node,
            local: written.local,
            chunk,
            queues: written
                .queues
                .unwrap_or(NonZero::new(QUEUES).expect("the default is not zero")),
            pools,
            telemetry: written.telemetry,
            push_before_stop,
        })
    }

    /// How long the storage server, told to stop, may take before it ends
    /// itself: its push, its engine's stop, and its own ending. Within its
    /// unit's own time to stop, as the most push allowed makes sure.
    pub fn stopping_at_most(&self) -> Duration {
        self.push_before_stop.max(crate::blocks::SERVED)
            + crate::engine::STOP_WAITS_MOST
            + ENDING_MARGIN
    }

    /// The most a stop's own bounds add up to: the push, less the blocks'
    /// time it leaves for them, the blocks' stop, and the engine's stop. It
    /// is [`ENDING_MARGIN`] under [`Self::stopping_at_most`], whatever the push.
    pub fn stop_bounds(&self) -> Duration {
        self.push_before_stop.saturating_sub(crate::blocks::SERVED)
            + crate::blocks::SERVED
            + crate::engine::STOP_WAITS_MOST
    }
}

enum Parsed {
    Toml(virtax_program::telemetry::config::Unparsed),
    Config(ConfigError),
}

impl From<ConfigError> for Parsed {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configuration_names_the_target_once_and_each_pool_volume() {
        let config = Config::parse(
            r#"
            node = "worker-0"
            local = "/var/lib/virtax/storage"
            chunk = 8388608

            [target]
            paths = ["10.0.0.1:4420", "10.0.0.2:4420"]
            subsystem = "nqn.2024-01.example:pool"
            host_nqn = "nqn.2014-08.example:host"
            host_id = "00000000-0000-4000-8000-000000000001"

            [pools.storage-2]
            nguid = "00000000-0000-4000-8000-0000000000bb"

            [pools.scratch]
            file = "/var/tmp/pool"
            size = 1073741824
            "#,
        )
        .unwrap_or_else(|_| panic!("the configuration is valid"));
        assert_eq!(config.chunk, 8 << 20);
        assert_eq!(config.queues.get(), QUEUES);
        let Some(PoolSource::Namespace { target, nguid }) = config.pools.get("storage-2") else {
            panic!("storage-2 is a namespace");
        };
        assert_eq!(target.paths.len(), 2);
        assert_eq!(target.connections, CONNECTIONS);
        assert_eq!(nguid.0[15], 0xbb);
        assert_eq!(target.host_id.0[15], 0x01);
        assert_eq!(
            config.pools.get("scratch"),
            Some(&PoolSource::File {
                path: PathBuf::from("/var/tmp/pool"),
                size: 1 << 30
            })
        );
    }

    #[test]
    fn a_namespace_without_a_target_is_refused() {
        let refused = Config::parse(
            r#"
            node = "worker-0"
            local = "/tmp/x"
            [pools.storage-2]
            nguid = "00000000-0000-4000-8000-0000000000bb"
            "#,
        );
        assert!(matches!(
            refused,
            Err(Parsed::Config(ConfigError::NoTarget(_)))
        ));
    }

    fn with_push(seconds: Option<u64>) -> Result<Config, Parsed> {
        let push = seconds.map_or(String::new(), |seconds| {
            format!("push_before_stop_seconds = {seconds}\n")
        });
        Config::parse(&format!("node = \"worker-0\"\nlocal = \"/tmp/x\"\n{push}"))
    }

    /// A stop's push, its engine's stop and its ending fit within the time
    /// the unit gives the storage server to stop, at the default and at the
    /// most allowed; more is refused, as the unit would cut it.
    #[test]
    fn a_stop_ends_within_its_units_time_and_a_longer_push_is_refused() {
        let default = with_push(None).unwrap_or_else(|_| panic!("valid"));
        assert_eq!(default.push_before_stop, Duration::from_secs(100));
        let most = with_push(Some(100)).unwrap_or_else(|_| panic!("valid"));
        for config in [&default, &most] {
            assert!(
                config.stopping_at_most() <= UNIT_STOPS_AT_MOST,
                "{:?}",
                config.stopping_at_most()
            );
        }
        for push in [None, Some(0), Some(1), Some(5), Some(30), Some(100)] {
            let config = with_push(push).unwrap_or_else(|_| panic!("valid"));
            assert!(
                config.stop_bounds() + ENDING_MARGIN <= config.stopping_at_most(),
                "push {push:?}: the stop's bounds {:?} leave its ending no margin under {:?}",
                config.stop_bounds(),
                config.stopping_at_most()
            );
        }
        assert!(with_push(Some(1)).is_ok());
        assert!(matches!(
            with_push(Some(101)),
            Err(Parsed::Config(ConfigError::PushBeforeStop(101)))
        ));
    }

    /// A bucket pool volume is read with its key, or without one where the
    /// host has its own; its endpoint is https, and it has a prefix.
    #[test]
    fn a_bucket_pool_is_read_with_its_key_or_without_one() {
        let text = |key: &str, endpoint: &str| {
            format!(
                "node = \"w\"\nlocal = \"/l\"\n\n[pools.b]\nendpoint = \"{endpoint}\"\nbucket = \"bk\"\nprefix = \"cluster/b\"\nregion = \"eu-central-1\"\nsize = 1099511627776\n{key}"
            )
        };
        let keyed = Config::parse(&text(
            "key = { id = \"AKIDEXAMPLE\", secret = \"not-a-real-secret\" }",
            "https://store.example",
        ))
        .unwrap_or_else(|_| panic!("valid"));
        let PoolSource::Bucket(virtax_bucket::Source { key, prefix, .. }) = &keyed.pools["b"]
        else {
            panic!("a bucket");
        };
        assert_eq!(prefix, "cluster/b");
        assert_eq!(key.as_ref().map(|key| key.id.as_str()), Some("AKIDEXAMPLE"));
        assert!(!format!("{keyed:?}").contains("not-a-real-secret"));
        let own =
            Config::parse(&text("", "https://store.example")).unwrap_or_else(|_| panic!("valid"));
        assert!(matches!(
            &own.pools["b"],
            PoolSource::Bucket(virtax_bucket::Source { key: None, .. })
        ));
        assert!(matches!(
            Config::parse(&text("", "http://store.example")),
            Err(Parsed::Config(ConfigError::Bucket(..)))
        ));
    }

    /// A pool volume on a zonal bucket of Google Cloud Storage names its
    /// store, its bucket, its prefix and its size, and nothing more; one
    /// missing a part, or naming another store, is refused.
    #[test]
    fn a_zonal_bucket_pool_names_its_store_bucket_prefix_and_size() {
        let text = |pool: &str| format!("node = \"w\"\nlocal = \"/l\"\n\n[pools.g]\n{pool}");
        let read = Config::parse(&text(
            "store = \"gcs\"\nbucket = \"pool-a\"\nprefix = \"cluster/g\"\nsize = 1099511627776\n",
        ))
        .unwrap_or_else(|_| panic!("valid"));
        assert_eq!(
            read.pools["g"],
            PoolSource::Gcs(virtax_bucket::GcsSource {
                bucket: String::from("pool-a"),
                prefix: String::from("cluster/g"),
                size: 1_099_511_627_776,
            })
        );
        assert!(matches!(
            Config::parse(&text(
                "store = \"gcs\"\nbucket = \"pool-a\"\nprefix = \"\"\nsize = 1099511627776\n"
            )),
            Err(Parsed::Config(ConfigError::Bucket(..)))
        ));
        for unread in [
            "store = \"gcs\"\nbucket = \"pool-a\"\nprefix = \"cluster/g\"\nsize = 1099511627776\nregion = \"r\"\n",
            "store = \"gcs\"\nbucket = \"pool-a\"\nprefix = \"cluster/g\"\nsize = 1099511627776\nendpoint = \"https://storage.googleapis.com\"\n",
            "store = \"azure\"\nbucket = \"pool-a\"\nprefix = \"cluster/g\"\nsize = 1099511627776\n",
        ] {
            assert!(Config::parse(&text(unread)).is_err(), "{unread}");
        }
    }

    /// A zonal pool volume's prefix is read without its trailing slashes
    /// (`cluster/g/` is `cluster/g`), one of slashes alone names none, and
    /// one that begins with a slash or has two together is refused; an S3
    /// volume's prefix stays exactly as written, its slashes too.
    #[test]
    fn a_zonal_prefix_drops_its_trailing_slashes_and_an_s3_one_keeps_them() {
        let text = |pool: &str| format!("node = \"w\"\nlocal = \"/l\"\n\n[pools.g]\n{pool}");
        let gcs = |prefix: &str| {
            Config::parse(&text(&format!(
                "store = \"gcs\"\nbucket = \"pool-a\"\nprefix = \"{prefix}\"\nsize = 1099511627776\n"
            )))
        };
        for given in ["cluster/g", "cluster/g/", "cluster/g//"] {
            let read = gcs(given).unwrap_or_else(|_| panic!("valid"));
            let PoolSource::Gcs(source) = &read.pools["g"] else {
                panic!("a zonal volume");
            };
            assert_eq!(source.prefix, "cluster/g", "{given:?}");
        }
        for none in ["/", "//", ""] {
            assert!(
                matches!(gcs(none), Err(Parsed::Config(ConfigError::Bucket(..)))),
                "{none:?}"
            );
        }
        for (empty, what) in [
            ("/cluster/g", "begins with a slash"),
            ("cluster//g", "has two slashes together"),
            ("cluster//g/", "has two slashes together"),
        ] {
            let Err(Parsed::Config(ConfigError::Bucket(pool, refused))) = gcs(empty) else {
                panic!("{empty:?} is refused");
            };
            assert_eq!(pool, "g");
            assert!(
                refused.starts_with(&format!("the prefix {empty:?} {what}"))
                    && refused.ends_with(
                        "joined by single slashes, as cluster/data, with no slash before it"
                    ),
                "{refused}"
            );
        }
        for kept in ["/cluster/b", "cluster//b"] {
            let read = Config::parse(&text(&format!(
                "endpoint = \"https://store.example\"\nbucket = \"bk\"\nprefix = \"{kept}\"\nregion = \"r\"\nsize = 1099511627776\n"
            )))
            .unwrap_or_else(|_| panic!("an S3 prefix {kept:?} is as released"));
            let PoolSource::Bucket(source) = &read.pools["g"] else {
                panic!("an S3 volume");
            };
            assert_eq!(source.prefix, kept);
        }
        let read = Config::parse(&text(
            "endpoint = \"https://s3.eu-central-1.amazonaws.com\"\nbucket = \"bk\"\nprefix = \"cluster/b/\"\nregion = \"eu-central-1\"\nsize = 1099511627776\n",
        ))
        .unwrap_or_else(|_| panic!("valid"));
        let PoolSource::Bucket(source) = &read.pools["g"] else {
            panic!("an S3 volume");
        };
        assert_eq!(source.prefix, "cluster/b/", "an S3 prefix as written");
    }

    /// Two zonal pool volumes on one bucket whose prefixes meet are refused;
    /// an S3 bucket of the same name is another store's.
    #[test]
    fn zonal_bucket_pools_whose_prefixes_meet_are_refused() {
        let gcs = |name: &str, prefix: &str| {
            format!(
                "[pools.{name}]\nstore = \"gcs\"\nbucket = \"bk\"\nprefix = \"{prefix}\"\nsize = 1099511627776\n"
            )
        };
        let s3 = |name: &str, prefix: &str| {
            format!(
                "[pools.{name}]\nendpoint = \"https://store.example\"\nbucket = \"bk\"\nprefix = \"{prefix}\"\nregion = \"r\"\nsize = 1099511627776\n"
            )
        };
        let parse =
            |pools: String| Config::parse(&format!("node = \"w\"\nlocal = \"/l\"\n\n{pools}"));
        assert!(matches!(
            parse(format!("{}{}", gcs("a", "c/x"), gcs("b", "c/x/y"))),
            Err(Parsed::Config(ConfigError::Bucket(..)))
        ));
        assert!(parse(format!("{}{}", gcs("a", "c/x"), gcs("b", "c/y"))).is_ok());
        assert!(parse(format!("{}{}", gcs("a", "c/x"), s3("b", "c/x"))).is_ok());
    }

    /// Two bucket pool volumes on one bucket with the same prefix, or one
    /// inside the other, are refused; prefixes apart are taken.
    #[test]
    fn bucket_pools_whose_prefixes_meet_are_refused() {
        let two = |a: &str, b: &str| {
            let pool = |name: &str, prefix: &str| {
                format!(
                    "[pools.{name}]\nendpoint = \"https://store.example\"\nbucket = \"bk\"\nprefix = \"{prefix}\"\nregion = \"r\"\nsize = 1099511627776\n"
                )
            };
            Config::parse(&format!(
                "node = \"w\"\nlocal = \"/l\"\n\n{}{}",
                pool("a", a),
                pool("b", b)
            ))
        };
        for (a, b) in [("c/p", "c/p"), ("c/p", "c/p/q"), ("c/p/", "c/p")] {
            assert!(
                matches!(two(a, b), Err(Parsed::Config(ConfigError::Bucket(..)))),
                "{a} and {b}"
            );
        }
        assert!(two("c/p", "c/q").is_ok());
        assert!(
            two("c/p", "c/pq").is_ok(),
            "a prefix is a path, not a string's start"
        );
    }
}
