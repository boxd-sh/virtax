use std::io;
use std::net::IpAddr;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::StartHandshake;

use super::forward::{self, Forwarding};
use super::hello::{self, Hello, NoHello};
use super::machine::{self, Preface, Unanswered};
use super::preface::Ends;
use crate::addresses;
use crate::state::{Certificate, CertificateId, DnsName, Learned, Mode, NotAName};

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error(transparent)]
    NoHello(#[from] NoHello),
    #[error("the caller asked for no name")]
    NoName,
    #[error(transparent)]
    NotAName(#[from] NotAName),
    #[error("no host is called {0}")]
    NoHost(DnsName),
    #[error("{caller} may not connect to {name}")]
    NotFrom { caller: IpAddr, name: DnsName },
    #[error("certificate {0} is not in the state")]
    NoCertificate(CertificateId),
    #[error("certificate {id} cannot be used")]
    Unusable {
        id: CertificateId,
        #[source]
        why: Unusable,
    },
    #[error(transparent)]
    Unanswered(#[from] Unanswered),
    #[error("the TLS handshake failed")]
    Handshake(#[source] io::Error),
    #[error("the connection broke")]
    Broken(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
enum Unusable {
    #[error(transparent)]
    Pem(#[from] rustls::pki_types::pem::Error),
    #[error(transparent)]
    Tls(#[from] rustls::Error),
}

#[derive(Debug, Clone, Copy)]
enum Inside {
    Http,
    Bytes,
}

pub async fn connection(stream: TcpStream, ends: Ends, learned: Learned) {
    if let Err(refused) = handle(stream, ends, learned).await {
        tracing::debug!(caller = %ends.caller, error = ?anyhow::Error::from(refused), "a connection to port 443 ended");
    }
}

async fn handle(mut stream: TcpStream, ends: Ends, learned: Learned) -> Result<(), Refused> {
    let Hello { accepted, seen } = hello::read(&mut stream).await?;
    let name: DnsName = accepted
        .client_hello()
        .server_name()
        .ok_or(Refused::NoName)?
        .parse()?;
    let view = learned.borrow().clone();
    let host = view
        .host_for(&name)
        .ok_or_else(|| Refused::NoHost(name.clone()))?
        .clone();
    if !addresses::allowed(host.from.as_deref(), ends.caller.ip()) {
        return Err(Refused::NotFrom {
            caller: ends.caller.ip().to_canonical(),
            name,
        });
    }
    let preface = Preface::of(host.proxy_protocol, ends);
    match &host.mode {
        Mode::Pass => {
            let at = machine::reach(&view, &host.to).map_err(Unanswered::from)?;
            let mut machine = machine::dial(at, preface).await?;
            machine.write_all(&seen).await.map_err(Refused::Broken)?;
            copy(&mut stream, &mut machine).await?;
        }
        Mode::Tls { certificate } => {
            let config = server_config(view.certificate(certificate), certificate, Inside::Bytes)?;
            let at = machine::reach(&view, &host.to).map_err(Unanswered::from)?;
            let mut machine = machine::dial(at, preface).await?;
            let mut tls = StartHandshake::from_parts(accepted, stream)
                .into_stream(config)
                .await
                .map_err(Refused::Handshake)?;
            copy(&mut tls, &mut machine).await?;
        }
        Mode::Http { certificate } => {
            let config = server_config(view.certificate(certificate), certificate, Inside::Http)?;
            drop(view);
            let tls = StartHandshake::from_parts(accepted, stream)
                .into_stream(config)
                .await
                .map_err(Refused::Handshake)?;
            forward::serve(
                tls,
                Forwarding::new(learned, host.to, preface, ends.caller.ip(), name),
            )
            .await;
        }
    }
    Ok(())
}

async fn copy<A, B>(outside: &mut A, machine: &mut B) -> Result<(), Refused>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    tokio::io::copy_bidirectional(outside, machine)
        .await
        .map(drop)
        .map_err(Refused::Broken)
}

fn server_config(
    certificate: Option<&Certificate>,
    id: &CertificateId,
    inside: Inside,
) -> Result<Arc<ServerConfig>, Refused> {
    let certificate = certificate.ok_or_else(|| Refused::NoCertificate(id.clone()))?;
    build(certificate, inside).map_err(|why| Refused::Unusable {
        id: id.clone(),
        why,
    })
}

fn build(certificate: &Certificate, inside: Inside) -> Result<Arc<ServerConfig>, Unusable> {
    let chain = CertificateDer::pem_slice_iter(certificate.chain.as_bytes())
        .collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(certificate.key.as_bytes())?;
    let mut config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
    config.alpn_protocols = match inside {
        Inside::Http => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        Inside::Bytes => Vec::new(),
    };
    Ok(Arc::new(config))
}
