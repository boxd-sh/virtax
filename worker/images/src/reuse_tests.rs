//! Fetches under the very same policy share the connections it judged; a fetch under another policy dials, and is
//! judged, anew.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::tests::Memory;
use super::*;

const PUBLIC_HERE: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);

/// A server that keeps each connection open across requests and counts the connections it was given.
fn keeping() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((PUBLIC_HERE, 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let connected = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connected);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("the stream"));
                let mut stream = stream;
                loop {
                    let mut line = String::new();
                    let mut read = 0;
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        read += 1;
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    if read == 0 {
                        return;
                    }
                    let body = "kept";
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if stream.write_all(answer.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, connected)
}

fn policy(cluster: &[&str]) -> Public {
    Public::new(
        Vec::new(),
        cluster.iter().map(|address| (*address).to_owned()),
    )
    .treating_as_public(IpAddr::V4(PUBLIC_HERE))
}

#[test]
fn fetches_under_one_policy_share_a_connection_and_another_policy_is_judged_anew() {
    let (port, connected) = keeping();
    let url = format!("http://{PUBLIC_HERE}:{port}/disk");
    let one = policy(&["192.0.2.0/24"]);
    for _ in 0..3 {
        assert_eq!(
            from_url(&url, &one, &mut Memory(Vec::new())).expect("fetched"),
            4
        );
    }
    assert_eq!(
        connected.load(Ordering::SeqCst),
        1,
        "one connection for three fetches under one policy"
    );
    let other = policy(&["198.51.100.0/24"]);
    assert_eq!(
        from_url(&url, &other, &mut Memory(Vec::new())).expect("fetched"),
        4
    );
    assert_eq!(
        connected.load(Ordering::SeqCst),
        2,
        "another policy dials anew"
    );
    let denying = policy(&[&PUBLIC_HERE.to_string()]);
    let refused = from_url(&url, &denying, &mut Memory(Vec::new()));
    assert!(
        matches!(&refused, Err(UrlError::Unreadable { reason, .. }) if reason.contains("is not a public address")),
        "a policy that denies the address is refused though a connection to it is kept for another: {refused:?}"
    );
    assert_eq!(connected.load(Ordering::SeqCst), 2);
}
