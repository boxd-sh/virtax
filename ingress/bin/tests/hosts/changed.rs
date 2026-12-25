use std::future::Future;

use tokio::io::AsyncRead;

use super::*;

/// How long a connection may go on once its node has learned that it is no
/// longer to: a moment, not until it is next used.
const ENDING: Duration = Duration::from_secs(5);

async fn learned<F, Seen>(what: &str, mut seen: F)
where
    F: FnMut() -> Seen,
    Seen: Future<Output = bool>,
{
    let started = Instant::now();
    while !seen().await {
        assert!(started.elapsed() < PATIENCE, "{what} was never learned");
        tokio::time::sleep(PAUSE).await;
    }
}

async fn ends<S: AsyncRead + Unpin>(stream: &mut S, what: &str) {
    let mut byte = [0u8; 1];
    match tokio::time::timeout(ENDING, stream.read(&mut byte)).await {
        Ok(Ok(0) | Err(_)) => {}
        Ok(Ok(_)) => panic!("{what} sent a byte instead of ending"),
        Err(_) => panic!("{what} went on"),
    }
}

async fn http_ends(send: &mut SendRequest<Empty<Bytes>>, what: &str) {
    match tokio::time::timeout(ENDING, async {
        while !send.is_closed() {
            tokio::time::sleep(PAUSE).await;
        }
    })
    .await
    {
        Ok(()) => {}
        Err(_) => panic!("{what} went on"),
    }
}

async fn fresh_get(at: Ipv4Addr, name: &str) -> Option<(StatusCode, String)> {
    let stream = tls(at, name, &[]).await.ok()?;
    let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .ok()?;
    tokio::spawn(connection);
    let request = Request::get("/")
        .header("host", name)
        .body(Empty::<Bytes>::new())
        .ok()?;
    let response = send.send_request(request).await.ok()?;
    let status = response.status();
    let body = response.into_body().collect().await.ok()?.to_bytes();
    Some((status, String::from_utf8_lossy(&body).into_owned()))
}

async fn fresh_refused(at: Ipv4Addr, name: &str) -> bool {
    match tls(at, name, &[]).await {
        Err(_) => true,
        Ok(mut stream) => {
            let mut byte = [0u8; 1];
            matches!(
                tokio::time::timeout(ENDING, stream.read(&mut byte)).await,
                Ok(Ok(0) | Err(_))
            )
        }
    }
}

/// A machine that says who it is to every connection, then echoes.
async fn labelled_raw(at: Ipv4Addr, label: &'static [u8; 3]) -> u16 {
    let listener = TcpListener::bind((at, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                if stream.write_all(label).await.is_err() {
                    return;
                }
                let (mut read, mut write) = stream.into_split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    port
}

async fn said<S: AsyncRead + Unpin>(stream: &mut S) -> [u8; 3] {
    let mut label = [0u8; 3];
    stream.read_exact(&mut label).await.unwrap();
    label
}

fn at_nothing(id: &str, hostname: &str) -> String {
    format!(
        r#"
        [[hosts]]
        id = "{id}"
        hostname = "{hostname}"
        mode = "http"
        certificate = "c1"
        "#
    )
}

#[tokio::test]
async fn an_http_connections_next_request_goes_where_its_host_points_then() {
    let at = address(71);
    let made = certificate(&["*.example.test"]);
    let one = echo_http(at, "one").await;
    let two = echo_http(at, "two").await;
    let name = "a.example.test";
    let ingress = Ingress::start(
        at,
        &[
            host("a", name, Mode::Http, "running", one, ""),
            certificate_entry(&made),
        ]
        .concat(),
    )
    .await;
    let mut kept = http(tls(at, name, &[]).await.unwrap()).await;
    assert!(get(&mut kept, name, "/").await.1.starts_with("one\n"));

    ingress.change(
        &[
            host("a", name, Mode::Http, "running", two, ""),
            certificate_entry(&made),
        ]
        .concat(),
    );
    learned("the host pointed elsewhere", || async {
        fresh_get(at, name)
            .await
            .is_some_and(|(_, body)| body.starts_with("two\n"))
    })
    .await;
    let (status, body) = get(&mut kept, name, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with("two\n"), "{body}");

    ingress.change(&[at_nothing("a", name), certificate_entry(&made)].concat());
    learned("the host pointed at nothing", || async {
        fresh_get(at, name)
            .await
            .is_some_and(|(status, _)| status == StatusCode::BAD_GATEWAY)
    })
    .await;
    assert_eq!(get(&mut kept, name, "/").await.0, StatusCode::BAD_GATEWAY);
    ingress.stop().await;
}

#[tokio::test]
async fn an_http_connection_ends_when_its_caller_is_let_in_no_longer_or_its_host_is_removed() {
    let at = address(72);
    let made = certificate(&["*.example.test"]);
    let port = echo_http(at, "machine").await;
    let others = host("b", "b.example.test", Mode::Http, "running", port, "");
    let ingress = Ingress::start(
        at,
        &[
            host("a", "a.example.test", Mode::Http, "running", port, ""),
            others.clone(),
            certificate_entry(&made),
        ]
        .concat(),
    )
    .await;
    let mut narrowed = http(tls(at, "a.example.test", &[]).await.unwrap()).await;
    assert_eq!(
        get(&mut narrowed, "a.example.test", "/").await.0,
        StatusCode::OK
    );
    let mut removed = http(tls(at, "b.example.test", &[]).await.unwrap()).await;
    assert_eq!(
        get(&mut removed, "b.example.test", "/").await.0,
        StatusCode::OK
    );

    ingress.change(
        &[
            host(
                "a",
                "a.example.test",
                Mode::Http,
                "running",
                port,
                "from = [\"192.0.2.0/24\"]",
            ),
            others,
            certificate_entry(&made),
        ]
        .concat(),
    );
    learned("the narrowed from", || fresh_refused(at, "a.example.test")).await;
    http_ends(
        &mut narrowed,
        "a connection whose caller is let in no longer",
    )
    .await;

    ingress.change(&certificate_entry(&made));
    learned("the removed host", || fresh_refused(at, "b.example.test")).await;
    http_ends(&mut removed, "a connection whose host was removed").await;
    ingress.stop().await;
}

#[tokio::test]
async fn a_tls_connection_ends_when_its_host_points_elsewhere_or_is_removed() {
    let at = address(73);
    let made = certificate(&["*.example.test"]);
    let one = labelled_raw(at, b"one").await;
    let two = labelled_raw(at, b"two").await;
    let name = "t.example.test";
    let ingress = Ingress::start(
        at,
        &[
            host("t", name, Mode::Tls, "running", one, ""),
            certificate_entry(&made),
        ]
        .concat(),
    )
    .await;
    let mut kept = tls(at, name, &[]).await.unwrap();
    assert_eq!(&said(&mut kept).await, b"one");

    ingress.change(
        &[
            host("t", name, Mode::Tls, "running", two, ""),
            certificate_entry(&made),
        ]
        .concat(),
    );
    learned("the host pointed elsewhere", || async {
        match tls(at, name, &[]).await {
            Ok(mut fresh) => &said(&mut fresh).await == b"two",
            Err(_) => false,
        }
    })
    .await;
    ends(&mut kept, "a tls connection whose host points elsewhere").await;

    let mut kept = tls(at, name, &[]).await.unwrap();
    assert_eq!(&said(&mut kept).await, b"two");
    ingress.change(&certificate_entry(&made));
    learned("the removed host", || fresh_refused(at, name)).await;
    ends(&mut kept, "a tls connection whose host was removed").await;
    ingress.stop().await;
}

#[tokio::test]
async fn a_pass_connection_ends_when_its_host_points_elsewhere() {
    let at = address(74);
    let ingress_certificate = certificate(&["*.example.test"]);
    let first = certificate(&["p.example.test"]);
    let second = certificate(&["p.example.test"]);
    let one = echo_tls(at, &first).await;
    let two = echo_tls(at, &second).await;
    let name = "p.example.test";
    let ingress = Ingress::start(
        at,
        &[
            host("p", name, Mode::Pass, "running", one, ""),
            certificate_entry(&ingress_certificate),
        ]
        .concat(),
    )
    .await;
    let mut kept = tls(at, name, &[]).await.unwrap();
    assert_eq!(shown(&kept), first.der);
    kept.write_all(b"x").await.unwrap();
    let mut back = [0u8; 1];
    kept.read_exact(&mut back).await.unwrap();

    ingress.change(
        &[
            host("p", name, Mode::Pass, "running", two, ""),
            certificate_entry(&ingress_certificate),
        ]
        .concat(),
    );
    learned("the host pointed elsewhere", || async {
        tls(at, name, &[])
            .await
            .is_ok_and(|fresh| shown(&fresh) == second.der)
    })
    .await;
    ends(&mut kept, "a pass connection whose host points elsewhere").await;
    ingress.stop().await;
}

#[tokio::test]
async fn an_upgraded_connection_ends_when_its_host_points_elsewhere() {
    let at = address(75);
    let made = certificate(&["a.example.test"]);
    let sockets = echo_upgraded(at).await;
    let two = echo_http(at, "two").await;
    let name = "a.example.test";
    let ingress = Ingress::start(
        at,
        &[
            host("a", name, Mode::Http, "running", sockets, ""),
            certificate_entry(&made),
        ]
        .concat(),
    )
    .await;
    let stream = tls(at, name, &[]).await.unwrap();
    let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection.with_upgrades());
    let request = Request::get("/socket")
        .header("host", name)
        .header("connection", "upgrade")
        .header("upgrade", "echo")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let response = send.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let mut upgraded = TokioIo::new(hyper::upgrade::on(response).await.unwrap());
    upgraded.write_all(b"up").await.unwrap();
    let mut back = [0u8; 2];
    upgraded.read_exact(&mut back).await.unwrap();

    ingress.change(
        &[
            host("a", name, Mode::Http, "running", two, ""),
            certificate_entry(&made),
        ]
        .concat(),
    );
    learned("the host pointed elsewhere", || async {
        fresh_get(at, name)
            .await
            .is_some_and(|(_, body)| body.starts_with("two\n"))
    })
    .await;
    ends(
        &mut upgraded,
        "an upgraded connection whose host points elsewhere",
    )
    .await;
    ingress.stop().await;
}

async fn slow_http(at: Ipv4Addr, label: &'static str, takes: Duration) -> u16 {
    let listener = TcpListener::bind((at, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_: Request<Incoming>| async move {
                    tokio::time::sleep(takes).await;
                    Ok::<_, hyper::Error>(Response::new(Full::new(Bytes::from(label))))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    port
}

#[tokio::test]
async fn a_request_in_flight_as_its_host_points_elsewhere_is_answered_by_its_machine() {
    let at = address(76);
    let made = certificate(&["*.example.test"]);
    let slow = slow_http(at, "slow", Duration::from_secs(3)).await;
    let two = echo_http(at, "two").await;
    let name = "a.example.test";
    let ingress = Ingress::start(
        at,
        &[
            host("a", name, Mode::Http, "running", slow, ""),
            certificate_entry(&made),
        ]
        .concat(),
    )
    .await;
    let mut kept = http(tls(at, name, &[]).await.unwrap()).await;
    let request = Request::get("/")
        .header("host", name)
        .body(Empty::<Bytes>::new())
        .unwrap();
    let answered = kept.send_request(request);
    let (answered, ()) = tokio::join!(answered, async {
        tokio::time::sleep(PAUSE).await;
        ingress.change(
            &[
                host("a", name, Mode::Http, "running", two, ""),
                certificate_entry(&made),
            ]
            .concat(),
        );
        learned("the host pointed elsewhere", || async {
            fresh_get(at, name)
                .await
                .is_some_and(|(_, body)| body.starts_with("two\n"))
        })
        .await;
    });
    let body = answered
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert_eq!(&body[..], b"slow");
    assert!(get(&mut kept, name, "/").await.1.starts_with("two\n"));
    ingress.stop().await;
}
