//! The zonal client reaches its bucket by TLS in a build with tonic's own TLS
//! turned on, as the worker's build has it (through its telemetry's
//! exporter): the client's TLS is its own, never tonic's, so no build of it
//! can refuse an https endpoint as "Connecting to HTTPS without TLS enabled".

use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use virtax_bucket::zonal::{Config, NoToken, Settings, Zonal};
use virtax_bucket::{Objects, Read, Wire};
use virtax_bucket_store::zonal::Zonal as StandIn;

/// This build has tonic's TLS on, as the worker's has: without it this does
/// not compile, and the test below would prove nothing.
#[expect(dead_code, reason = "named only to hold the build to tonic's TLS")]
fn tonic_tls_is_on() -> tonic::transport::ClientTlsConfig {
    tonic::transport::ClientTlsConfig::new()
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv_timeout(Duration::from_secs(30))
        .expect("answered")
}

/// A self-signed certificate for 127.0.0.1: the server's side, offering
/// HTTP/2 alone, and a client's side trusting only it.
fn certified() -> (Arc<ServerConfig>, Arc<ClientConfig>) {
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("made");
    let der = made.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .expect("a server");
    server.alpn_protocols = vec![b"h2".to_vec()];
    let mut roots = RootCertStore::empty();
    roots.add(der).expect("a root");
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(server), Arc::new(client))
}

/// Over TLS that offers HTTP/2 alone, in a build with tonic's TLS on: a
/// listing, a HEAD and a read of the bucket, answered.
#[test]
fn the_client_reaches_its_bucket_by_tls_with_tonics_tls_on() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let (server, client) = certified();
    let acceptor = TlsAcceptor::from(server);
    let at = runtime.block_on(async {
        let (plain, task) = StandIn::new().serve().await.expect("served");
        std::mem::forget(task);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let at = listener.local_addr().expect("an address");
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    if let Ok(mut to) = TcpStream::connect(plain).await {
                        let _ = to.set_nodelay(true);
                        let _ = tokio::io::copy_bidirectional(&mut tls, &mut to).await;
                    }
                });
            }
        });
        at
    });
    let zonal = Zonal::start(
        Config {
            bucket: String::from("bucket"),
            host: String::from("127.0.0.1"),
            port: at.port(),
            address: Some(at),
            wire: Wire::Tls(client),
            bearer: Arc::new(NoToken),
            settings: Settings::default(),
        },
        NonZeroUsize::MIN,
    )
    .expect("started");
    let soon = || Instant::now() + Duration::from_secs(10);
    assert_eq!(wait(|done| zonal.list("p/", soon(), done)), Ok(Vec::new()));
    assert_eq!(wait(|done| zonal.head("p/a", soon(), done)), Ok(None));
    let (_, found) = wait(|done| zonal.read("p/a", 0, vec![0; 16], soon(), done)).expect("read");
    assert_eq!(found, Read::Absent);
}
