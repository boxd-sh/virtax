use std::time::Duration;

use super::*;
use crate::proxy::while_waking::{self, CALLER, Counted};
use virtax_machine::Phase;

use crate::state::{CertificateId, Mode};

/// A connection whose host goes while its machine wakes, the node then
/// learning the host gone and the machine running at once: the waiting side
/// alone is driven, as when its waiter is woken first, and opens no
/// connection to the machine (public 3354).
async fn removed_while_its_machine_wakes(mode: Mode) {
    let machine = Counted::new().await;
    let host = while_waking::host(mode, &machine);
    let (tell, learned) =
        tokio::sync::watch::channel(while_waking::view(vec![host.clone()], Phase::Hibernated));
    let (wakes, asked) = while_waking::wakes();
    let standing = Standing::new(learned.clone(), while_waking::name(), CALLER, &host);
    let holds = Holds::Target(host.to.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port for the caller");
    let caller = TcpStream::connect(listener.local_addr().expect("its address"))
        .await
        .expect("the caller's connection");
    let _theirs = listener.accept().await.expect("the node's end");
    let dialing = dialed(
        &wakes,
        &learned,
        &host,
        &caller,
        &standing,
        &holds,
        Preface::Nothing,
    );
    tokio::pin!(dialing);
    tokio::select! {
        done = &mut dialing => panic!("reached before its machine runs: {done:?}"),
        () = asked.notified() => {}
    }
    tell.send_replace(while_waking::view(Vec::new(), Phase::Running));
    let done = tokio::time::timeout(Duration::from_secs(5), dialing)
        .await
        .expect("the connection is answered");
    assert!(
        matches!(done, Err(Refused::Lost(Lost::Removed(_)))),
        "its host is gone: {done:?}"
    );
    assert_eq!(machine.dialed().await, 0, "the machine was never dialed");
}

#[tokio::test]
async fn a_pass_host_removed_while_its_machine_wakes_opens_no_connection_to_it() {
    removed_while_its_machine_wakes(Mode::Pass).await;
}

#[tokio::test]
async fn a_tls_host_removed_while_its_machine_wakes_opens_no_connection_to_it() {
    removed_while_its_machine_wakes(Mode::Tls {
        certificate: CertificateId::from("crt_one"),
    })
    .await;
}
