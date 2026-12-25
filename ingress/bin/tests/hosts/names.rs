use super::*;

async fn get_with(
    send: &mut SendRequest<Empty<Bytes>>,
    headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut request = Request::get("/");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = send
        .send_request(request.body(Empty::new()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn a_request_for_another_name_than_its_connections_reaches_no_machine() {
    let at = address(81);
    let made = certificate(&["*.example.test", "a.example.test"]);
    let public = echo_http(at, "public").await;
    let admin = echo_http(at, "admin").await;
    let wildcard = echo_http(at, "wildcard").await;
    let state = [
        host(
            "p",
            "public.example.test",
            Mode::Http,
            "running",
            public,
            "",
        ),
        host(
            "a",
            "admin.example.test",
            Mode::Http,
            "running",
            admin,
            "from = [\"192.0.2.0/24\"]",
        ),
        host("w", "*.example.test", Mode::Http, "running", wildcard, ""),
        certificate_entry(&made),
    ]
    .concat();
    let ingress = Ingress::start(at, &state).await;

    let mut send = http(tls(at, "public.example.test", &[]).await.unwrap()).await;
    for other in ["admin.example.test", "other.test", "x.example.test"] {
        let (status, body) = get(&mut send, other, "/").await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{other}: {body}");
        assert!(
            !body.starts_with("admin\n") && !body.starts_with("wildcard\n"),
            "{body}"
        );
    }
    let (status, body) = get(&mut send, "PUBLIC.example.test:443", "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with("public\n"), "{body}");

    let mut send = http(tls(at, "x.example.test", &[]).await.unwrap()).await;
    let (status, body) = get(&mut send, "y.example.test", "/").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a name the wildcard covers that no other host has"
    );
    assert!(body.starts_with("wildcard\n"), "{body}");
    for other in [
        "admin.example.test",
        "public.example.test",
        "a.b.example.test",
    ] {
        let (status, body) = get(&mut send, other, "/").await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{other}: {body}");
    }
    ingress.stop().await;
}

#[tokio::test]
async fn x_forwarded_host_is_always_a_name_of_the_machines_own_host() {
    let at = address(82);
    let made = certificate(&["*.example.test", "a.example.test"]);
    let exact = echo_http(at, "exact").await;
    let wildcard = echo_http(at, "wildcard").await;
    let state = [
        host("a", "a.example.test", Mode::Http, "running", exact, ""),
        host("w", "*.example.test", Mode::Http, "running", wildcard, ""),
        certificate_entry(&made),
    ]
    .concat();
    let ingress = Ingress::start(at, &state).await;

    let mut send = http(tls(at, "a.example.test", &[]).await.unwrap()).await;
    let (_, body) = get_with(
        &mut send,
        &[
            ("host", "a.example.test"),
            ("x-forwarded-host", "evil.test"),
        ],
    )
    .await;
    assert!(
        body.contains("\nx-forwarded-host: a.example.test\n"),
        "{body}"
    );
    let (_, body) = get_with(&mut send, &[("host", "evil.test")]).await;
    assert!(!body.contains("x-forwarded-host: evil.test"), "{body}");

    let mut send = http(tls(at, "x.example.test", &[]).await.unwrap()).await;
    let (_, body) = get_with(&mut send, &[("host", "y.example.test")]).await;
    assert!(
        body.contains("\nx-forwarded-host: y.example.test\n"),
        "{body}"
    );
    ingress.stop().await;
}

#[tokio::test]
async fn port_80_redirects_only_a_caller_the_hosts_from_lets_in() {
    let at = address(83);
    let made = certificate(&["*.example.test"]);
    let state = [
        host("o", "open.example.test", Mode::Http, "running", 8080, ""),
        host(
            "c",
            "closed.example.test",
            Mode::Http,
            "running",
            8080,
            "from = [\"192.0.2.0/24\"]",
        ),
        certificate_entry(&made),
    ]
    .concat();
    let ingress = Ingress::start(at, &state).await;
    let open = plain(at, "open.example.test", "/p").await;
    assert_eq!(open.status(), StatusCode::PERMANENT_REDIRECT);
    let closed = plain(at, "closed.example.test", "/p").await;
    let nobody = plain(at, "nobody.test", "/p").await;
    assert_eq!(
        closed.status(),
        nobody.status(),
        "as for a name no host has"
    );
    assert!(closed.headers().get("location").is_none());
    ingress.stop().await;
}

#[tokio::test]
async fn an_http2_request_names_its_host_by_its_authority() {
    let at = address(84);
    let made = certificate(&["*.example.test"]);
    let one = echo_http(at, "one").await;
    let two = echo_http(at, "two").await;
    let state = [
        host("a", "a.example.test", Mode::Http, "running", one, ""),
        host("b", "b.example.test", Mode::Http, "running", two, ""),
        certificate_entry(&made),
    ]
    .concat();
    let ingress = Ingress::start(at, &state).await;
    let stream = tls(at, "a.example.test", &[b"h2"]).await.unwrap();
    let (mut send, connection) = hyper::client::conn::http2::handshake(
        hyper_util::rt::TokioExecutor::new(),
        TokioIo::new(stream),
    )
    .await
    .unwrap();
    tokio::spawn(connection);
    let mut ask = async |uri: &str, host: Option<&str>| {
        let mut request = Request::get(uri);
        if let Some(host) = host {
            request = request.header("host", host);
        }
        let response = send
            .send_request(request.body(Empty::<Bytes>::new()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    };
    let (status, body) = ask("https://b.example.test/", None).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{body}");
    let (status, body) = ask("https://a.example.test/", Some("a.example.test:443")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (authority, host) in [
        ("https://a.example.test/", "b.example.test"),
        ("https://b.example.test/", "a.example.test"),
    ] {
        let (status, body) = ask(authority, Some(host)).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{authority} {host}: {body}"
        );
    }
    ingress.stop().await;
}
