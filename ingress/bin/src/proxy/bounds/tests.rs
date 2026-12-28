use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use super::*;

fn v4(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))
}

fn v6(text: &str) -> IpAddr {
    IpAddr::V6(text.parse::<Ipv6Addr>().unwrap())
}

/// One more connection than the node holds, or than one address may have,
/// is closed at once; one that ends gives its place back.
#[test]
fn one_more_than_the_node_or_one_address_may_hold_is_refused_at_once() {
    let bounds = Bounds::new(3, 2);
    let first = bounds.admit(v4(1)).unwrap();
    let _second = bounds.admit(v4(1)).unwrap();
    assert!(
        bounds.admit(v4(1)).is_none(),
        "one address holds two at most"
    );
    let _third = bounds.admit(v4(2)).unwrap();
    assert!(
        bounds.admit(v4(3)).is_none(),
        "the node holds three at most"
    );
    drop(first);
    assert!(bounds.admit(v4(3)).is_some(), "a place given back is taken");
}

/// An IPv6 caller is counted by its /64, and an IPv4 one in IPv6 form as
/// the IPv4 address it is.
#[test]
fn an_ipv6_caller_is_counted_by_its_64_and_a_mapped_one_as_ipv4() {
    let bounds = Bounds::new(100, 2);
    let _one = bounds.admit(v6("2001:db8:1:2::1")).unwrap();
    let _two = bounds.admit(v6("2001:db8:1:2:ffff::9")).unwrap();
    assert!(
        bounds.admit(v6("2001:db8:1:2::77")).is_none(),
        "the same /64"
    );
    assert!(bounds.admit(v6("2001:db8:1:3::1")).is_some(), "another /64");
    let _mapped = bounds.admit(v6("::ffff:192.0.2.9")).unwrap();
    let _again = bounds.admit(v4(9)).unwrap();
    assert!(bounds.admit(v4(9)).is_none(), "the same IPv4 address");
}

#[test]
fn the_node_holds_a_quarter_of_its_hosts_memory_at_32_kib_a_connection_and_never_under_1024() {
    assert_eq!(most_at_once(512 << 20), 4096);
    assert_eq!(most_at_once(64 << 20), 1024);
    assert_eq!(most_at_once(16 << 30), 131_072);
}

/// A connection is idle only while no request is under way, and only for
/// as long as it has been so.
#[tokio::test(start_paused = true)]
async fn a_connection_is_idle_only_after_the_while_with_no_request_under_way() {
    let under = UnderWay::new();
    let started = tokio::time::Instant::now();
    let answering = under.begin();
    let watching = tokio::spawn({
        let under = under.clone();
        async move { under.idle(Duration::from_secs(60)).await }
    });
    tokio::time::sleep(Duration::from_secs(200)).await;
    assert!(
        !watching.is_finished(),
        "a response under way is never idle"
    );
    drop(answering);
    tokio::time::sleep(Duration::from_secs(30)).await;
    drop(under.begin());
    tokio::time::sleep(Duration::from_secs(59)).await;
    assert!(
        !watching.is_finished(),
        "a request meanwhile starts the while again"
    );
    watching.await.unwrap();
    assert_eq!(started.elapsed(), Duration::from_secs(290));
}

/// A write to a caller that does not read waits, and the connection is not
/// idle while it does, however long; once the caller has taken it, the while
/// is counted from then (#2848).
#[tokio::test(start_paused = true)]
async fn a_connection_is_not_idle_while_a_write_to_its_caller_waits() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let between = Duration::from_secs(60);
    let under = UnderWay::new();
    let (ours, mut caller) = tokio::io::duplex(1024);
    let mut writing = under.writing(ours);
    let tail = vec![7u8; 4096];
    let written = tokio::spawn(async move {
        writing.write_all(&tail).await.unwrap();
        writing.flush().await.unwrap();
        writing
    });
    tokio::task::yield_now().await;
    let idle = {
        let under = under.clone();
        tokio::spawn(async move { under.idle(between).await })
    };
    tokio::time::sleep(Duration::from_secs(63)).await;
    assert!(
        !idle.is_finished(),
        "closed while the end waits for its caller"
    );
    let mut taken = vec![0u8; 4096];
    caller.read_exact(&mut taken).await.unwrap();
    let _writing = written.await.unwrap();
    tokio::time::sleep(Duration::from_secs(59)).await;
    assert!(
        !idle.is_finished(),
        "the while is counted from the last write"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        idle.is_finished(),
        "idle once nothing waits and nothing is asked"
    );
}
