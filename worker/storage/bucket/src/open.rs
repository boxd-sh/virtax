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
}
