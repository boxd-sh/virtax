//! A bucket pool volume on a zonal bucket of Google Cloud Storage, opened
//! from what the storage server's configuration says of it (`store = "gcs"`,
//! a bucket, a prefix and a size): the VM's own token taken from its
//! metadata server, its scopes refused in words where they do not let it
//! write to storage; the zonal client started; the bucket asked whether it
//! is zonal, refused where not; the probe; every scratch object a whole
//! write left under the prefix deleted; the layout; then the pool, which
//! appends, its rewrites held apart as the store asks.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::google_token::{GOOGLE_METADATA, MetadataToken};
use crate::pool::{BucketPool, Settings};
use crate::transport::Wire;
use crate::zonal::{self, Zonal};

/// What the configuration says of a pool volume on a zonal bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcsSource {
    pub bucket: String,
    pub prefix: String,
    pub size: u64,
}

/// Where the store and the metadata server answer: Google's, or stand-ins.
#[derive(Debug, Clone)]
pub struct Reach {
    pub host: String,
    pub port: u16,
    pub address: Option<SocketAddr>,
    pub wire: Wire,
    pub metadata: SocketAddr,
}

/// How many threads a zonal pool volume's client runs on.
const THREADS: usize = 4;
/// The longest each question asked at the open may take.
const ASKED: Duration = Duration::from_secs(30);

/// How long a scratch object must have been left before a start sweeps it:
/// far past any whole write's deadline, so that one younger may be another
/// worker's, between its create and its move, and is left to it.
const SCRATCH_LEFT: Duration = Duration::from_secs(15 * 60);

impl Reach {
    /// Google's own: storage.googleapis.com by TLS, checked with the host's
    /// certificates, and the VM's metadata server.
    ///
    /// # Errors
    ///
    /// When TLS cannot be set up on the host.
    pub fn google() -> Result<Self, String> {
        use rustls_platform_verifier::BuilderVerifierExt as _;
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("TLS cannot be set up: {error}"))?
        .with_platform_verifier()
        .map_err(|error| format!("the host's certificates cannot be used: {error}"))?
        .with_no_client_auth();
        Ok(Self {
            host: String::from("storage.googleapis.com"),
            port: 443,
            address: None,
            wire: Wire::Tls(Arc::new(tls)),
            metadata: GOOGLE_METADATA,
        })
    }
}

/// What the storage server says at each start of a pool volume on a zonal
/// bucket of Google Cloud Storage: not one of the stores measured yet.
#[must_use]
pub fn gcs_at_risk(source: &GcsSource) -> String {
    format!(
        "the bucket pool volume's store, the zonal bucket {} of Google Cloud Storage, is not one of the stores measured: it passed the probe and is served at its operator's own risk",
        source.bucket
    )
}

/// A zonal pool volume's prefix as its keys begin: without its trailing
/// slashes.
///
/// # Errors
///
/// When nothing is left (a prefix empty, or only slashes), or when it begins
/// with a slash or has two together: on a bucket with a hierarchical
/// namespace each would make a folder with an empty name.
pub fn gcs_prefix(given: &str) -> Result<&str, String> {
    const MAY: &str = "a zonal bucket's prefix is one or more names joined by single slashes, as cluster/data, with no slash before it";
    match given.trim_end_matches('/') {
        "" => Err(format!(
            "the prefix {given:?} names none: it needs a prefix of its own"
        )),
        prefix if prefix.starts_with('/') => Err(format!(
            "the prefix {given:?} begins with a slash, which would make a folder with an empty name: {MAY}"
        )),
        prefix if prefix.contains("//") => Err(format!(
            "the prefix {given:?} has two slashes together, which would make a folder with an empty name: {MAY}"
        )),
        prefix => Ok(prefix),
    }
}

/// Opens the pool volume `source` says on Google's store, whose segments are
/// `segment` bytes.
///
/// # Errors
///
/// When the VM has no token that writes to storage, the bucket is not zonal,
/// or the probe or the layout refuses it.
pub fn open_gcs(source: &GcsSource, segment: u64) -> Result<BucketPool, String> {
    open_gcs_at(source, segment, &Reach::google()?)
}

/// As [`open_gcs`], the store and the metadata server where `reach` says.
///
/// # Errors
///
/// As [`open_gcs`].
pub fn open_gcs_at(source: &GcsSource, segment: u64, reach: &Reach) -> Result<BucketPool, String> {
    // A prefix's trailing slashes are not part of it: `p/` is `p`, its
    // keys `p/00000000/00`, never `p//…`, which a bucket with a
    // hierarchical namespace keeps as a folder with an empty name. One that
    // is nothing but slashes, or empty, names no prefix; one that begins with
    // a slash or has two together is refused.
    let prefix = gcs_prefix(&source.prefix)?;
    let token = MetadataToken::start(reach.metadata)
        .map_err(|refused| format!("the VM's token for the bucket: {refused}"))?;
    let zonal = Zonal::start(
        zonal::Config {
            bucket: source.bucket.clone(),
            host: reach.host.clone(),
            port: reach.port,
            address: reach.address,
            wire: reach.wire.clone(),
            bearer: token,
            settings: zonal::Settings::default(),
        },
        NonZeroUsize::new(THREADS).expect("not zero"),
    )
    .map_err(|error| format!("the bucket's client cannot start: {error}"))?;
    let kind = zonal
        .location_type(Instant::now() + ASKED)
        .map_err(|failure| {
            format!(
                "the bucket {} cannot be asked what it is: {failure}",
                source.bucket
            )
        })?;
    if kind != "zone" {
        return Err(format!(
            "the bucket {} is a {kind:?} bucket of Google Cloud Storage: a pool volume needs a zonal one, in its workers' zone",
            source.bucket
        ));
    }
    let probed = crate::probe(&zonal, prefix).map_err(|refused| refused.to_string())?;
    tracing::info!(bucket = source.bucket, tags = %probed.tags, "the store gives {}", probed.tags);
    let swept = zonal
        .sweep_scratches(prefix, SCRATCH_LEFT, Instant::now() + ASKED)
        .map_err(|failure| {
            format!(
                "the scratch objects under {} cannot be swept: {failure}",
                prefix
            )
        })?;
    if swept > 0 {
        tracing::info!(
            bucket = source.bucket,
            prefix,
            swept,
            "scratch objects whole writes left (a process that stopped before its move) deleted"
        );
    }
    let found = crate::layout(&zonal, prefix).map_err(|refused| refused.to_string())?;
    tracing::info!(
        bucket = source.bucket,
        prefix,
        marker = match found {
            crate::Found::Marked => "found",
            crate::Found::Written => "written now, the pool being new",
        },
        "the pool volume's layout: {}",
        crate::LAYOUT_LINE.trim_end()
    );
    tracing::warn!(bucket = source.bucket, "{}", gcs_at_risk(source));
    let mut settings = Settings::new(prefix.to_owned(), source.size, segment);
    settings.conditional = probed.conditional;
    Ok(BucketPool::new(Arc::new(zonal), settings))
}
