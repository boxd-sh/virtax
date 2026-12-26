use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use tokio::time::Instant;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Deadlines, Endpoint, Error, FetchSettings, Fetcher, Key,
    Provider, Service, Wire,
};
use virtax_bucket_harness::{Faults, Front, Metadata, Proxy, Share, key_of};
use virtax_bucket_store::Store;

const BUCKET: &str = "pool--euc1-az1--x-s3";
const REGION: &str = "eu-central-1";

fn key(text: &str) -> Key {
    Key::new(text).expect("a key")
}

fn taking_host_keys(store: &Store) {
    for generation in 0..64 {
        let (access, secret) = key_of(generation);
        store.accept_key(&access, &secret);
    }
}

async fn client(at: SocketAddr, service: Service, credentials: Provider) -> Result<Client, Error> {
    let (endpoint, addressing, bucket) = match service {
        Service::S3Express => (
            Endpoint {
                port: 80,
                address: Some(at),
                ..Endpoint::zonal(BUCKET, REGION).expect("a directory bucket's name")
            },
            Addressing::VirtualHosted,
            BUCKET,
        ),
        Service::S3 => (
            Endpoint {
                host: at.ip().to_string(),
                port: at.port(),
                address: None,
            },
            Addressing::Path,
            "bucket",
        ),
    };
    Client::connect(Config {
        endpoint,
        bucket: bucket.to_owned(),
        region: REGION.to_owned(),
        addressing,
        service,
        credentials,
        wire: Wire::Plain,
        deadlines: Deadlines {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stall: Duration::from_secs(1),
            ..Deadlines::default()
        },
    })
    .await
}

#[tokio::test]
async fn the_host_s_credentials_are_taken_with_imdsv2_and_renewed_before_they_end() {
    let metadata = Metadata::start(Duration::from_secs(5))
        .await
        .expect("metadata");
    metadata.rotate(true);
    let store = Store::new();
    taking_host_keys(&store);
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let client = client(at, Service::S3, Provider::host(metadata.at()))
        .await
        .expect("connected with the host's credentials");
    let started = std::time::Instant::now();
    let mut n = 0;
    // Asked again at most once each ten seconds: three reads in 21.
    while started.elapsed() < Duration::from_secs(21) {
        client
            .put(
                &key(&format!("k/{n}")),
                Bytes::from_static(b"x"),
                &Condition::Always,
            )
            .await
            .expect("written with the host's key");
        n += 1;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (read, refused) = metadata.counts();
    assert!(read >= 3, "the credentials read {read} times");
    assert_eq!(refused, 0, "every question carried the token");
    let host_keys = store
        .keys_seen()
        .into_iter()
        .filter(|access| access.starts_with("ASIAHOST"))
        .count();
    assert!(host_keys >= 2, "the renewed keys were used: {host_keys}");
}

#[tokio::test]
async fn a_host_without_a_metadata_service_has_no_key() {
    let nothing = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let gone = nothing.local_addr().expect("its address");
    drop(nothing);
    let store = Store::new();
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let started = std::time::Instant::now();
    let connected = client(at, Service::S3, Provider::host(gone)).await;
    assert!(
        matches!(connected, Err(Error::NoHostKey(_))),
        "{:?}",
        connected.err()
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_directory_bucket_s_session_is_asked_for_with_the_host_s_key() {
    let metadata = Metadata::start(Duration::from_secs(3600))
        .await
        .expect("metadata");
    let store = Store::directory(Duration::from_secs(300));
    taking_host_keys(&store);
    let domain = Endpoint::zonal(BUCKET, REGION).expect("a name").host;
    let (at, task) = store.serve_named(Some(&domain)).await.expect("served");
    std::mem::forget(task);
    let client = client(at, Service::S3Express, Provider::host(metadata.at()))
        .await
        .expect("a session asked for with the host's key");
    client
        .put(&key("x"), Bytes::from_static(b"x"), &Condition::IfAbsent)
        .await
        .expect("written in the session");
    assert_eq!(store.sessions_made(), 1);
    assert!(
        store
            .keys_seen()
            .iter()
            .any(|access| access == &key_of(0).0)
    );
}

#[tokio::test]
async fn an_append_cut_after_the_store_took_it_is_ours() {
    let store = Store::directory(Duration::from_secs(300));
    let domain = Endpoint::zonal(BUCKET, REGION).expect("a name").host;
    let (upstream, task) = store.serve_named(Some(&domain)).await.expect("served");
    std::mem::forget(task);
    let proxy = Proxy::start(upstream, Front::Plain, Faults::default(), 9)
        .await
        .expect("proxied");
    let fetcher = Fetcher::new(
        client(
            proxy.at(),
            Service::S3Express,
            Provider::fixed(virtax_bucket::Credentials {
                access_key: virtax_bucket_store::ACCESS_KEY.to_owned(),
                secret: virtax_bucket::Secret::new(virtax_bucket_store::SECRET_KEY.to_owned()),
                token: None,
            }),
        )
        .await
        .expect("a session"),
        FetchSettings::default(),
    );
    let by = Instant::now() + Duration::from_secs(10);
    fetcher
        .store(
            &key("tail"),
            Bytes::from_static(b"abc"),
            &Condition::Always,
            virtax_bucket::Tried::First,
            by,
        )
        .await
        .expect("the tail's first writing");
    proxy.set(Faults {
        reset: Share::ALL,
        ..Faults::default()
    });
    let appending = {
        let fetcher = fetcher.clone();
        tokio::spawn(async move {
            fetcher
                .append(
                    &key("tail"),
                    3,
                    Bytes::from_static(b"def"),
                    None,
                    virtax_bucket::Tried::First,
                    by,
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    proxy.set(Faults::default());
    let appended = appending.await.expect("joined");
    assert!(appended.is_ok(), "{appended:?}");
    assert_eq!(store.object("tail").as_deref(), Some(&b"abcdef"[..]));
    let again = fetcher
        .append(
            &key("tail"),
            3,
            Bytes::from_static(b"zzz"),
            None,
            virtax_bucket::Tried::First,
            by,
        )
        .await;
    assert!(
        matches!(
            again,
            Err(virtax_bucket::Failed::Refused(Error::WrongOffset))
        ),
        "{again:?}"
    );
}

/// A host's key a store refuses as ended is asked for again then, within
/// the pause between two asks, not at its end by this host's clock.
#[tokio::test]
async fn a_host_key_a_store_refuses_as_ended_is_asked_for_again_then() {
    let metadata = Metadata::start(Duration::from_secs(3600))
        .await
        .expect("metadata");
    metadata.rotate(true);
    let store = Store::new();
    taking_host_keys(&store);
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let client = client(at, Service::S3, Provider::host(metadata.at()))
        .await
        .expect("connected with the host's credentials");
    let put = async |n: u32| {
        client
            .put(
                &key(&format!("k/{n}")),
                Bytes::from_static(b"x"),
                &Condition::Always,
            )
            .await
    };
    put(0).await.expect("written with the host's first key");
    let first = store.keys_seen();
    let [first] = first.as_slice() else {
        panic!("one key: {first:?}");
    };
    store.end_key(first);
    let ended = Instant::now();
    assert!(
        matches!(put(1).await, Err(Error::NoSession(_))),
        "refused as ended"
    );
    let mut n = 2;
    while put(n).await.is_err() {
        assert!(
            ended.elapsed() < Duration::from_secs(15),
            "still refused after {:?}",
            ended.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        n += 1;
    }
    assert!(
        store.keys_seen().iter().any(|access| access != first),
        "a new key"
    );
}

/// A host's credentials whose end is already past by this host's clock are
/// asked for again at most once each ten seconds: twelve seconds ask the
/// metadata service twice (at the connect, and once since).
#[tokio::test]
async fn credentials_ended_by_the_host_s_clock_are_asked_for_once_each_ten_seconds() {
    let metadata = Metadata::start(Duration::ZERO).await.expect("metadata");
    metadata.rotate(true);
    let store = Store::new();
    taking_host_keys(&store);
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let _client = client(at, Service::S3, Provider::host(metadata.at()))
        .await
        .expect("connected with the host's credentials");
    tokio::time::sleep(Duration::from_secs(12)).await;
    let (read, _) = metadata.counts();
    assert_eq!(read, 2, "asked {read} times in twelve seconds");
}

/// Every key a store refuses as ended, without end: twelve seconds of
/// writes, each refused, ask the metadata service twice.
#[tokio::test]
async fn a_host_key_refused_without_end_is_asked_for_once_each_ten_seconds() {
    let metadata = Metadata::start(Duration::from_secs(3600))
        .await
        .expect("metadata");
    metadata.rotate(true);
    let store = Store::new();
    taking_host_keys(&store);
    for generation in 0..64 {
        store.end_key(&key_of(generation).0);
    }
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let client = client(at, Service::S3, Provider::host(metadata.at()))
        .await
        .expect("connected with the host's credentials");
    let started = Instant::now();
    let mut n = 0;
    while started.elapsed() < Duration::from_secs(12) {
        let refused = client
            .put(
                &key(&format!("k/{n}")),
                Bytes::from_static(b"x"),
                &Condition::Always,
            )
            .await;
        assert!(matches!(refused, Err(Error::NoSession(_))), "{refused:?}");
        n += 1;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (read, _) = metadata.counts();
    assert_eq!(read, 2, "asked {read} times in twelve seconds");
}
