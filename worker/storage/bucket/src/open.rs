//! A bucket pool volume opened from what the storage server's configuration
//! says of it: the store's kind told from the bucket's name, its client
//! started, the bucket probed, and the pool made on what the probe found.

use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::client::{Addressing, Config, Endpoint};
use crate::credentials::{BucketKey, provider};
use crate::fetch::FetchSettings;
use crate::pool::{BucketPool, Settings};
use crate::remote::Remote;
use crate::sign::Service;
use crate::transport::Wire;

/// What the configuration says of a bucket pool volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The store's address, an https URL.
    pub endpoint: String,
    pub bucket: String,
    pub prefix: String,
    pub region: String,
    pub size: u64,
    pub key: Option<BucketKey>,
}

/// How many threads a bucket pool volume's client runs on.
const THREADS: usize = 4;

/// The store's kind, from the bucket's name: a directory bucket of S3 Express
/// One Zone is named `base--zone--x-s3`, and is the only kind that appends.
#[must_use]
pub fn service(bucket: &str) -> Service {
    match bucket.ends_with("--x-s3") {
        true => Service::S3Express,
        false => Service::S3,
    }
}

/// The host and port of an https URL.
fn endpoint(url: &str) -> Result<Endpoint, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("the endpoint must be an https:// URL (got {url:?})"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host,
            port.parse()
                .map_err(|_| format!("the endpoint's port is not a number (got {url:?})"))?,
        ),
        None => (authority, 443),
    };
    if host.is_empty() {
        return Err(format!("the endpoint names no host (got {url:?})"));
    }
    Ok(Endpoint {
        host: host.to_owned(),
        port,
        address: None,
    })
}

/// Whether `host` is AWS S3, general purpose (`s3.<region>.amazonaws.com`,
/// with or without the bucket's name before it) or S3 Express One Zone
/// (`s3express-<zone>.<region>.amazonaws.com`): with a zonal bucket of
/// Google Cloud Storage opened as `store = "gcs"` (by `open_gcs`, never
/// here), the stores measured.
fn measured(host: &str) -> bool {
    let Some(name) = host.strip_suffix(".amazonaws.com") else {
        return false;
    };
    name.split('.')
        .any(|label| label == "s3" || label.starts_with("s3express-"))
}

/// What the storage server says at each start of a bucket pool volume on a
/// store that passed the probe but is not one of those measured.
#[must_use]
pub fn at_risk(source: &Source) -> Option<String> {
    let host = endpoint(&source.endpoint).ok()?.host;
    (!measured(&host)).then(|| {
        format!(
            "the bucket pool volume's store at {} is not AWS S3 (general purpose or Express One Zone) or a zonal bucket of Google Cloud Storage opened as store = \"gcs\", the stores measured: it passed the probe and is served at its operator's own risk",
            source.endpoint
        )
    })
}

/// Opens the bucket pool volume `source` says, whose segments are `segment`
/// bytes: refused when the bucket fails the probe.
///
/// # Errors
///
/// When the endpoint cannot be read, the client cannot start, or the probe
/// refuses the bucket.
pub fn open(source: &Source, segment: u64) -> Result<BucketPool, String> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|error| format!("TLS cannot be set up: {error}"))?
    .with_platform_verifier()
    .map_err(|error| format!("the host's certificates cannot be used: {error}"))?
    .with_no_client_auth();
    let config = Config {
        endpoint: endpoint(&source.endpoint)?,
        bucket: source.bucket.clone(),
        region: source.region.clone(),
        addressing: Addressing::VirtualHosted,
        service: service(&source.bucket),
        credentials: provider(source.key.clone(), crate::METADATA),
        wire: Wire::Tls(Arc::new(tls)),
        deadlines: crate::Deadlines::default(),
    };
    let settings = FetchSettings::for_service(config.service);
    let remote = Remote::start(
        config,
        settings,
        NonZeroUsize::new(THREADS).expect("not zero"),
    )
    .map_err(|error| format!("the bucket's client cannot start: {error}"))?;
    let probed = crate::probe(&remote, &source.prefix).map_err(|refused| refused.to_string())?;
    // A fact about the store: each writing's own header keeps a request on a
    // tag to that writing whichever kind it gives.
    tracing::info!(
        endpoint = source.endpoint,
        bucket = source.bucket,
        tags = %probed.tags,
        "the store gives {}",
        probed.tags
    );
    // Before any piece of it is read or written: the marker comes first.
    let found = crate::layout(&remote, &source.prefix).map_err(|refused| refused.to_string())?;
    tracing::info!(
        endpoint = source.endpoint,
        bucket = source.bucket,
        prefix = source.prefix,
        marker = match found {
            crate::Found::Marked => "found",
            crate::Found::Written => "written now, the pool being new",
        },
        "the pool volume's layout: {}",
        crate::LAYOUT_LINE.trim_end()
    );
    if let Some(said) = at_risk(source) {
        tracing::warn!(endpoint = source.endpoint, bucket = source.bucket, "{said}");
    }
    let mut settings = Settings::new(source.prefix.clone(), source.size, segment);
    settings.conditional = probed.conditional;
    Ok(BucketPool::new(Arc::new(remote), settings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stores_kind_is_told_from_the_buckets_name_and_the_endpoint_from_its_url() {
        assert_eq!(service("pool--euc1-az1--x-s3"), Service::S3Express);
        assert_eq!(service("pool"), Service::S3);
        let at = endpoint("https://store.example:9443/").expect("an endpoint");
        assert_eq!((at.host.as_str(), at.port), ("store.example", 9443));
        assert_eq!(
            endpoint("https://store.example").expect("an endpoint").port,
            443
        );
        assert!(endpoint("http://store.example").is_err());
    }

    #[test]
    fn a_store_not_aws_s3_is_said_at_its_operators_own_risk() {
        let at = |endpoint: &str| Source {
            endpoint: endpoint.to_owned(),
            bucket: String::from("pool"),
            prefix: String::from("cluster/pool-a"),
            region: String::from("eu-central-1"),
            size: 1 << 30,
            key: None,
        };
        for aws in [
            "https://s3.eu-central-1.amazonaws.com",
            "https://pool.s3.eu-central-1.amazonaws.com/",
            "https://s3express-euc1-az1.eu-central-1.amazonaws.com",
            "https://pool--euc1-az1--x-s3.s3express-euc1-az1.eu-central-1.amazonaws.com",
        ] {
            assert_eq!(at_risk(&at(aws)), None, "{aws} is a store measured");
        }
        for other in [
            "https://store.example:9443",
            "https://hp.latitude.sh",
            "https://s3.eu-central-1.amazonaws.com.example",
            "https://storage.googleapis.com",
        ] {
            let said = at_risk(&at(other)).expect("said");
            assert!(
                said.contains(other) && said.contains("operator's own risk"),
                "{said}"
            );
        }
    }
}
