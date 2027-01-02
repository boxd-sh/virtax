use std::time::Duration;

use virtax_machine::Phase;

use super::*;
use crate::proxy::while_waking::{self, CALLER, Counted};
use crate::state::{CertificateId, Mode};

/// An http host's request whose host goes while its machine wakes, the node
/// then learning the host gone and the machine running at once: the waiting
/// request alone is driven, as when its waiter is woken first, and is refused
/// there, before anything is passed on to the machine (public 3354).
#[tokio::test]
async fn an_http_hosts_request_whose_host_is_removed_while_its_machine_wakes_is_passed_on_to_none()
{
    let machine = Counted::new().await;
    let host = while_waking::host(
        Mode::Http {
            certificate: CertificateId::from("crt_one"),
        },
        &machine,
    );
    let (tell, learned) =
        tokio::sync::watch::channel(while_waking::view(vec![host.clone()], Phase::Hibernated));
    let (wakes, asked) = while_waking::wakes();
    let standing = Standing::new(learned.clone(), while_waking::name(), CALLER, &host);
    let bounds = crate::proxy::bounds::Bounds::new(1, 1);
    let forwarding = Forwarding::new(
        learned,
        Upstream::Machine { standing, wakes },
        Preface::Nothing,
        CALLER,
        while_waking::name(),
        bounds.admit(CALLER).expect("a place"),
    );
    let Upstream::Machine { standing, wakes } = &forwarding.to else {
        unreachable!("a machine's host")
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_static(while_waking::NAME));
    let uri = Uri::from_static("/");
    let toward = forwarding.toward_machine(standing, wakes, &headers, &uri);
    tokio::pin!(toward);
    tokio::select! {
        done = &mut toward => panic!("passed on before its machine runs: {:?}", done.map(|(at, ..)| at)),
        () = asked.notified() => {}
    }
    tell.send_replace(while_waking::view(Vec::new(), Phase::Running));
    let done = tokio::time::timeout(Duration::from_secs(5), toward)
        .await
        .expect("the request is answered");
    match done {
        Ok((at, ..)) => panic!("the request was to be passed on to {at}, its host gone"),
        Err(refused) => assert!(
            matches!(refused, Refusal::Gone(Gone::Nowhere)),
            "refused as a machine that cannot be reached: {refused:?}"
        ),
    }
    assert_eq!(machine.dialed().await, 0, "the machine was never dialed");
}

/// A listener on this host whose queue is full: a connection to it waits
/// until one queued is taken. The ones queued are kept with it.
fn full() -> (std::net::TcpListener, Vec<std::net::TcpStream>) {
    use nix::sys::socket::{Backlog, listen};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listen(&listener, Backlog::new(0).expect("a backlog")).expect("listening");
    let at = listener.local_addr().expect("its address");
    let mut queued = Vec::new();
    while let Ok(one) = std::net::TcpStream::connect_timeout(&at, Duration::from_millis(300)) {
        queued.push(one);
        assert!(queued.len() < 64, "the queue never fills");
    }
    (listener, queued)
}

/// Whether this host has a connection to `port` waiting for its answer.
fn dialing(port: u16) -> bool {
    let to = format!(":{port:04X}");
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().any(|table| {
        std::fs::read_to_string(table).is_ok_and(|table| {
            table.lines().skip(1).any(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                fields.len() > 3 && fields[2].ends_with(&to) && fields[3] == "02"
            })
        })
    })
}

/// An http host pointed elsewhere while its machine is being dialed has none
/// of the request sent to that machine once the connect is made: the
/// request is answered as one whose machine cannot be reached.
#[tokio::test]
async fn an_http_hosts_request_whose_host_is_pointed_elsewhere_while_its_machine_is_dialed_is_sent_to_none()
 {
    let (slow, queued) = full();
    let port = slow.local_addr().expect("its address").port();
    let other = Counted::new().await;
    let pointed = |port: u16| {
        let mut host = while_waking::host(
            Mode::Http {
                certificate: CertificateId::from("crt_one"),
            },
            &other,
        );
        host.to.as_mut().expect("a target").port = port;
        host
    };
    let host = pointed(port);
    let (tell, learned) =
        tokio::sync::watch::channel(while_waking::view(vec![host.clone()], Phase::Running));
    let (wakes, _asked) = while_waking::wakes();
    let standing = Standing::new(learned.clone(), while_waking::name(), CALLER, &host);
    let bounds = crate::proxy::bounds::Bounds::new(1, 1);
    let forwarding = Forwarding::new(
        learned,
        Upstream::Machine { standing, wakes },
        Preface::Nothing,
        CALLER,
        while_waking::name(),
        bounds.admit(CALLER).expect("a place"),
    );
    let (outside, caller) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve(outside, forwarding));
    let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(caller))
        .await
        .expect("the caller's connection");
    tokio::spawn(connection);
    let answered = tokio::spawn(async move {
        let request = Request::get("/")
            .header(header::HOST, while_waking::NAME)
            .body(http_body_util::Empty::<Bytes>::new())
            .expect("a request");
        send.send_request(request).await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !dialing(port) {
        assert!(
            std::time::Instant::now() < deadline,
            "the machine is dialed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tell.send_replace(while_waking::view(
        vec![pointed(other.at.port())],
        Phase::Running,
    ));
    slow.set_nonblocking(true)
        .expect("a listener that does not wait");
    drop(queued);
    let heard = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut heard = Vec::new();
        let until = std::time::Instant::now() + Duration::from_secs(4);
        let mut taken = Vec::new();
        while std::time::Instant::now() < until {
            if let Ok((one, _)) = slow.accept() {
                one.set_read_timeout(Some(Duration::from_millis(50)))
                    .expect("a read that ends");
                taken.push(one);
            }
            for one in &mut taken {
                let mut chunk = [0; 512];
                if let Ok(read) = one.read(&mut chunk) {
                    heard.extend_from_slice(&chunk[..read]);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        heard
    })
    .await
    .expect("the old machine listens");
    assert!(
        !String::from_utf8_lossy(&heard).contains("GET"),
        "the old machine was sent the request: {:?}",
        String::from_utf8_lossy(&heard)
    );
    let answer = tokio::time::timeout(Duration::from_secs(1), answered)
        .await
        .expect("the request is answered")
        .expect("its task")
        .expect("an answer");
    assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
}
