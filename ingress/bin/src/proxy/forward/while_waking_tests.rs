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

/// A listener on this host whose queue is full, made sure of: a connection
/// of the test's own to it is seen still waiting for its answer a while after
/// it began, and is then given up. The ones queued are kept with it. None on
/// a host that resets a connection to a full queue, as one with
/// `tcp_abort_on_overflow` does: there is nothing to wait on there. A test
/// then says "cannot fill the queue here" and passes without having run, so
/// a runner whose host resets a full queue never runs it.
async fn full() -> Option<(std::net::TcpListener, Vec<std::net::TcpStream>)> {
    use nix::sys::socket::{Backlog, listen};
    if std::fs::read_to_string("/proc/sys/net/ipv4/tcp_abort_on_overflow")
        .is_ok_and(|set| set.trim() != "0")
    {
        return None;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listen(&listener, Backlog::new(0).expect("a backlog")).expect("listening");
    let at = listener.local_addr().expect("its address");
    let mut queued = Vec::new();
    loop {
        assert!(queued.len() < 64, "the queue never fills");
        let probe = tokio::spawn(tokio::net::TcpStream::connect(at));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut waited = 0;
        while !probe.is_finished() && waited < 2 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            waited = if dialing(at.port()) { waited + 1 } else { 0 };
            assert!(
                std::time::Instant::now() < deadline,
                "the probe is answered or waits"
            );
        }
        if waited == 2 && !probe.is_finished() {
            probe.abort();
            let _ = probe.await;
            assert!(
                !queued.is_empty(),
                "a connection is queued before the queue is full"
            );
            return Some((listener, queued));
        }
        match probe.await.expect("the probe") {
            Ok(one) => queued.push(one.into_std().expect("a connection")),
            Err(reset)
                if matches!(
                    reset.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                return None;
            }
            Err(error) => panic!("a connection to the queue: {error}"),
        }
    }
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

/// An http host whose machine answers at `port`, named `hostname`.
fn http(id: &str, hostname: &str, port: u16) -> crate::state::Host {
    crate::state::Host {
        id: crate::state::HostId::from(id),
        hostname: crate::state::HostName::try_from(hostname.to_owned()).expect("a host's name"),
        mode: Mode::Http {
            certificate: CertificateId::from("crt_one"),
        },
        to: Some(crate::state::HostTarget {
            machine: virtax_machine::MachineId::from("m"),
            port,
        }),
        from: None,
        proxy_protocol: false,
        wakes: false,
    }
}

/// A request for `asked` on a connection for `own`, to `hosts`' machine whose
/// queue is full: while its machine is dialed, the view becomes what
/// `changed` makes of the port another machine answers at. What the old
/// machine heard once its queue is let go, and the request's answer; none
/// where this host cannot fill a queue.
async fn while_dialed(
    own: &str,
    asked: &str,
    hosts: impl FnOnce(u16) -> Vec<crate::state::Host>,
    changed: impl FnOnce(u16, u16) -> Vec<crate::state::Host>,
) -> Option<(String, Result<Response<Incoming>, hyper::Error>)> {
    let (slow, queued) = full().await?;
    let port = slow.local_addr().expect("its address").port();
    let other = Counted::new().await;
    let hosts = hosts(port);
    let (tell, learned) =
        tokio::sync::watch::channel(while_waking::view(hosts.clone(), Phase::Running));
    let own: DnsName = own.parse().expect("a name");
    let (wakes, _asked) = while_waking::wakes();
    let host = learned
        .borrow()
        .host_for(&own)
        .cloned()
        .expect("the connection's host");
    let standing = Standing::new(learned.clone(), own.clone(), CALLER, &host);
    let bounds = crate::proxy::bounds::Bounds::new(1, 1);
    let forwarding = Forwarding::new(
        learned,
        Upstream::Machine { standing, wakes },
        Preface::Nothing,
        CALLER,
        own,
        bounds.admit(CALLER).expect("a place"),
    );
    let (outside, caller) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve(outside, forwarding));
    let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(caller))
        .await
        .expect("the caller's connection");
    tokio::spawn(connection);
    let asked = asked.to_owned();
    let answered = tokio::spawn(async move {
        let request = Request::get("/")
            .header(header::HOST, asked)
            .body(http_body_util::Empty::<Bytes>::new())
            .expect("a request");
        send.send_request(request).await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dialing(port) {
        assert!(
            std::time::Instant::now() < deadline,
            "the machine is dialed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tell.send_replace(while_waking::view(
        changed(port, other.at.port()),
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
    let answer = tokio::time::timeout(Duration::from_secs(5), answered)
        .await
        .expect("the request is answered")
        .expect("its task");
    Some((String::from_utf8_lossy(&heard).into_owned(), answer))
}

fn sent_to_none(dialed: Option<(String, Result<Response<Incoming>, hyper::Error>)>) {
    let Some((heard, answer)) = dialed else {
        eprintln!("cannot fill the queue here: this host resets a connection to a full queue");
        return;
    };
    assert!(
        !heard.contains("GET"),
        "the old machine was sent the request: {heard:?}"
    );
    assert_eq!(answer.expect("an answer").status(), StatusCode::BAD_GATEWAY);
}

/// An http host pointed elsewhere while its machine is being dialed has none
/// of the request sent to that machine once the connect is made: the
/// request is answered as one whose machine cannot be reached.
#[tokio::test]
async fn an_http_hosts_request_whose_host_is_pointed_elsewhere_while_its_machine_is_dialed_is_sent_to_none()
 {
    sent_to_none(
        while_dialed(
            while_waking::NAME,
            while_waking::NAME,
            |port| vec![http("hst_one", while_waking::NAME, port)],
            |_, other| vec![http("hst_one", while_waking::NAME, other)],
        )
        .await,
    );
}

/// A request for another name under its host's wildcard, that name given to
/// another host while the machine is dialed, has none of it sent to the
/// first host's machine, though the connection's own name stays as it was.
#[tokio::test]
async fn a_request_for_a_wildcards_other_name_given_to_another_host_while_its_machine_is_dialed_is_sent_to_none()
 {
    sent_to_none(
        while_dialed(
            "a.example.test",
            "b.example.test",
            |port| vec![http("hst_all", "*.example.test", port)],
            |port, other| {
                vec![
                    http("hst_all", "*.example.test", port),
                    http("hst_b", "b.example.test", other),
                ]
            },
        )
        .await,
    );
}

/// The ends of a caller's connection, named to a machine in a PROXY header.
fn ends() -> crate::proxy::preface::Ends {
    crate::proxy::preface::Ends {
        caller: std::net::SocketAddr::new(CALLER, 40000),
        local: "192.0.2.1:443".parse().expect("the node's end"),
    }
}

/// A connector for the connection of `host`'s name, as the view `learned`
/// has it, that opens with a PROXY header.
fn connector(learned: &crate::state::Learned, host: &crate::state::Host) -> Connector {
    Connector {
        preface: Preface::Proxy(ends()),
        controls: None,
        standing: Some(Standing::new(
            learned.clone(),
            while_waking::name(),
            CALLER,
            host,
        )),
        learned: learned.clone(),
    }
}

/// What reaches `listener` for 3 s from anything but `fillers`: the bytes,
/// and how many connections brought them.
fn heard_by(
    listener: std::net::TcpListener,
    fillers: Vec<std::net::SocketAddr>,
) -> tokio::task::JoinHandle<(usize, Vec<u8>)> {
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        listener
            .set_nonblocking(true)
            .expect("a listener that does not wait");
        let until = std::time::Instant::now() + Duration::from_secs(3);
        let mut taken = Vec::new();
        let mut heard = Vec::new();
        while std::time::Instant::now() < until {
            if let Ok((one, from)) = listener.accept()
                && !fillers.contains(&from)
            {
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
        (taken.len(), heard)
    })
}

/// Every connect a caller connection makes to its host's machine, not only a
/// request's first (one a request is sent again over after a kept connection
/// was closed under it, one made in the background), is given up once the
/// host points elsewhere while it waits: nothing of the caller reaches the old
/// machine, not even the PROXY header.
///
/// This and the test after it stand in for a request sent again end to end:
/// hyper-util sends a request again only when its pool has not yet seen a
/// kept connection closed under a request it gave it, a race inside hyper
/// that no test can force from outside. What is sent again goes through this
/// connector, and these drive it as a retry would.
#[tokio::test]
async fn a_connect_to_the_machine_is_given_up_once_its_host_points_elsewhere() {
    use tower::Service as _;
    let Some((slow, queued)) = full().await else {
        eprintln!("cannot fill the queue here: this host resets a connection to a full queue");
        return;
    };
    let port = slow.local_addr().expect("its address").port();
    let other = Counted::new().await;
    let (tell, learned) = tokio::sync::watch::channel(while_waking::view(
        vec![http("hst_one", while_waking::NAME, port)],
        Phase::Running,
    ));
    let host = learned
        .borrow()
        .host_for(&while_waking::name())
        .cloned()
        .expect("the host");
    let mut connector = connector(&learned, &host);
    let dialed = tokio::spawn(
        connector.call(
            format!("http://127.0.0.1:{port}/")
                .parse()
                .expect("the machine's address"),
        ),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dialing(port) {
        assert!(
            std::time::Instant::now() < deadline,
            "the machine is dialed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tell.send_replace(while_waking::view(
        vec![http("hst_one", while_waking::NAME, other.at.port())],
        Phase::Running,
    ));
    let fillers: Vec<_> = queued
        .iter()
        .map(|one| one.local_addr().expect("a filler's address"))
        .collect();
    drop(queued);
    let heard = heard_by(slow, fillers);
    let given_up = tokio::time::timeout(Duration::from_secs(5), dialed)
        .await
        .expect("the connect ends")
        .expect("its task");
    assert!(
        given_up.is_err(),
        "the connect was given up: {:?}",
        given_up.as_ref().map(|_| "connected")
    );
    let (_, heard) = heard.await.expect("the old machine listens");
    assert!(
        heard.is_empty(),
        "nothing of the caller reached the old machine: {:?}",
        String::from_utf8_lossy(&heard)
    );
}

/// A request sent again over a new connection, after a kept one was closed
/// under it, dials the address its check found: once the host points
/// elsewhere, that dial is refused, though the host's own target is read
/// afresh, and the old machine is sent nothing.
#[tokio::test]
async fn a_connect_to_where_its_host_no_longer_points_is_refused() {
    use tower::Service as _;
    let old = std::net::TcpListener::bind("127.0.0.1:0").expect("the old machine");
    let port = old.local_addr().expect("its address").port();
    let other = Counted::new().await;
    let (tell, learned) = tokio::sync::watch::channel(while_waking::view(
        vec![http("hst_one", while_waking::NAME, port)],
        Phase::Running,
    ));
    let host = learned
        .borrow()
        .host_for(&while_waking::name())
        .cloned()
        .expect("the host");
    let mut connector = connector(&learned, &host);
    tell.send_replace(while_waking::view(
        vec![http("hst_one", while_waking::NAME, other.at.port())],
        Phase::Running,
    ));
    let heard = heard_by(old, Vec::new());
    let dialed = tokio::time::timeout(
        Duration::from_secs(5),
        connector.call(
            format!("http://127.0.0.1:{port}/")
                .parse()
                .expect("the old machine's address"),
        ),
    )
    .await
    .expect("the connect ends");
    assert!(
        dialed.is_err(),
        "the old address was dialed: {:?}",
        dialed.as_ref().map(|_| "connected")
    );
    let (reached, heard) = heard.await.expect("the old machine listens");
    assert_eq!(reached, 0, "no connection reached the old machine");
    assert!(heard.is_empty(), "{:?}", String::from_utf8_lossy(&heard));
    assert_eq!(
        other.dialed().await,
        0,
        "the new machine was not dialed for it"
    );
}
