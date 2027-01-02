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
