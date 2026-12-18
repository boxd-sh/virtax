use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig};

/// A self-signed certificate for `127.0.0.1`: the proxy's side, and a client's
/// side that trusts only it.
pub struct Certified {
    pub server: Arc<ServerConfig>,
    pub client: Arc<ClientConfig>,
    pub certificate: CertificateDer<'static>,
}

#[derive(Debug, thiserror::Error)]
pub enum NotCertified {
    #[error("no certificate could be made: {0}")]
    Make(#[from] rcgen::Error),
    #[error("the certificate cannot be used: {0}")]
    Use(#[from] rustls::Error),
}

/// # Errors
///
/// When the certificate cannot be made or taken by rustls.
pub fn certified() -> Result<Certified, NotCertified> {
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])?;
    let der = made.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)?;
    Ok(Certified {
        server: Arc::new(server),
        client: trusting(der.clone())?,
        certificate: der,
    })
}

/// A client's side that trusts only `certificate`, made in another process.
///
/// # Errors
///
/// When rustls cannot take the certificate.
pub fn trusting(certificate: CertificateDer<'static>) -> Result<Arc<ClientConfig>, NotCertified> {
    let mut roots = RootCertStore::empty();
    roots.add(certificate)?;
    let client =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(Arc::new(client))
}
