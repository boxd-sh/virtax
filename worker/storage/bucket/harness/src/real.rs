use std::sync::Arc;

use rustls_platform_verifier::BuilderVerifierExt as _;
use virtax_bucket::{Addressing, Config, Deadlines, Endpoint, METADATA, Provider, Service, Wire};

/// A real store from the environment, as `bucket-real` reads it, for the
/// engine's suite and its bench: `VIRTAX_REAL_<NAME>_BUCKET`, `_REGION` and
/// `_PREFIX`, the key from the host's role (`VIRTAX_REAL_METADATA` or the
/// instance's). A bucket named `base--zone--x-s3` is a directory bucket.
/// For a local store: `_ADDRESS` (ip:port), `_PLAIN`, and `_ACCESS_KEY` with
/// `_SECRET_KEY` in place of the host's role.
///
/// # Errors
///
/// When a variable is not set or TLS cannot be set up.
pub fn store_from_env(
    name: &str,
) -> Result<(Config, String), Box<dyn std::error::Error + Send + Sync>> {
    let var = |field: &str| {
        std::env::var(format!("VIRTAX_REAL_{}_{field}", name.to_uppercase()))
            .map_err(|_| format!("VIRTAX_REAL_{}_{field} is not set", name.to_uppercase()))
    };
    let bucket = var("BUCKET")?;
    let region = var("REGION")?;
    let (service, endpoint) = match bucket.ends_with("--x-s3") {
        true => (Service::S3Express, Endpoint::zonal(&bucket, &region)?),
        false => (
            Service::S3,
            Endpoint {
                host: format!("s3.{region}.amazonaws.com"),
                port: 443,
                address: None,
            },
        ),
    };
    let mut endpoint = endpoint;
    endpoint.address = var("ADDRESS").ok().map(|at| at.parse()).transpose()?;
    let plain = var("PLAIN").is_ok();
    if plain {
        endpoint.port = 80;
    }
    let metadata = match std::env::var("VIRTAX_REAL_METADATA") {
        Ok(at) => at.parse()?,
        Err(_) => METADATA,
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_platform_verifier()?
    .with_no_client_auth();
    Ok((
        Config {
            endpoint,
            bucket,
            region,
            addressing: Addressing::VirtualHosted,
            service,
            credentials: match var("ACCESS_KEY") {
                Ok(access) => Provider::fixed(virtax_bucket::Credentials {
                    access_key: access,
                    secret: virtax_bucket::Secret::new(var("SECRET_KEY")?),
                    token: None,
                }),
                Err(_) => Provider::host(metadata),
            },
            wire: match plain {
                true => Wire::Plain,
                false => Wire::Tls(Arc::new(tls)),
            },
            deadlines: Deadlines::default(),
        },
        var("PREFIX")?,
    ))
}
