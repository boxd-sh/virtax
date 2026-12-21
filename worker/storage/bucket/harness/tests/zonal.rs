//! The zonal client reaches the stand-in over TLS, as it reaches Google:
//! HTTP/2 chosen by ALPN on rustls, the endpoint's name checked.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use virtax_bucket::Wire;
use virtax_bucket::zonal::{Config, NoToken, Settings, Zonal};
use virtax_bucket::{Objects, Read};
use virtax_bucket_harness::certified;
use virtax_bucket_store::zonal::Zonal as StandIn;

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv_timeout(Duration::from_secs(30))
        .expect("answered")
}

/// From a plain thread, over TLS that offers HTTP/2 alone: a listing, a
/// HEAD and a read of the bucket, answered.
#[test]
fn the_client_reaches_the_bucket_over_tls_with_http2() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let made = certified().expect("a certificate");
    let mut server = (*made.server).clone();
    server.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let at = runtime.block_on(async {
        let (plain, task) = StandIn::new().serve().await.expect("served");
        std::mem::forget(task);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let at = listener.local_addr().expect("an address");
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    assert_eq!(
                        tls.get_ref().1.alpn_protocol(),
                        Some(&b"h2"[..]),
                        "HTTP/2 by ALPN"
                    );
                    if let Ok(mut to) = TcpStream::connect(plain).await {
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
            wire: Wire::Tls(made.client),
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
