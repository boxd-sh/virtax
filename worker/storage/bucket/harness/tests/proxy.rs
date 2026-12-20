use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use bytes::Bytes;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Credentials, Deadlines, Endpoint, Error, Key, Provider,
    Range, Secret, Service, Wire,
};
use virtax_bucket_harness::{Faults, Front, Latency, Proxy, Rate, Share, certified};
use virtax_bucket_store::{ACCESS_KEY, BUCKET, SECRET_KEY, Store};

const MIB: usize = 1 << 20;

async fn client_at(at: SocketAddr, wire: Wire) -> Client {
    Client::connect(Config {
        endpoint: Endpoint {
            host: at.ip().to_string(),
            port: at.port(),
            address: None,
        },
        bucket: BUCKET.to_owned(),
        region: "us-east-1".to_owned(),
        addressing: Addressing::Path,
        service: Service::S3,
        credentials: Provider::fixed(Credentials {
            access_key: ACCESS_KEY.to_owned(),
            secret: Secret::new(SECRET_KEY.to_owned()),
            token: None,
        }),
        wire,
        deadlines: Deadlines {
            connect: Duration::from_secs(2),
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(2),
            ..Deadlines::default()
        },
    })
    .await
    .expect("connected")
}

struct Rig {
    store: Store,
    proxy: Proxy,
    client: Client,
}

async fn rig(faults: Faults) -> Rig {
    let store = Store::new();
    let (upstream, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let proxy = Proxy::start(upstream, Front::Plain, faults, 1)
        .await
        .expect("proxied");
    let client = client_at(proxy.at(), Wire::Plain).await;
    Rig {
        store,
        proxy,
        client,
    }
}

fn key(text: &str) -> Key {
    Key::new(text).expect("a key")
}

fn whole(len: usize) -> Range {
    Range::new(
        0,
        NonZeroU64::new(u64::try_from(len).expect("fits")).expect("not empty"),
    )
}

fn pattern(len: usize) -> Bytes {
    Bytes::from(
        (0..len)
            .map(|n| u8::try_from(n % 251).unwrap_or(0))
            .collect::<Vec<_>>(),
    )
}

const fn mib_per_second(mib: u64) -> Rate {
    Rate::mib_per_second(NonZeroU64::new(mib).expect("not 0"))
}

#[tokio::test]
async fn an_answer_waits_the_first_byte_latency_and_comes_whole() {
    let rig = rig(Faults {
        first_byte: Latency::Fixed(Duration::from_millis(40)),
        ..Faults::default()
    })
    .await;
    rig.store.insert("p/a", pattern(MIB));
    let mut into = vec![0; MIB];
    let started = Instant::now();
    rig.client
        .get(&key("p/a"), whole(MIB), &mut into)
        .await
        .expect("read");
    assert!(started.elapsed() >= Duration::from_millis(40));
    assert_eq!(into, pattern(MIB));
    assert_eq!(rig.proxy.counts().requests, 1);
}

#[tokio::test]
async fn a_connection_keeps_to_its_cap() {
    let rig = rig(Faults {
        per_connection: Some(mib_per_second(8)),
        ..Faults::default()
    })
    .await;
    rig.store.insert("p/a", pattern(2 * MIB));
    let mut into = vec![0; 2 * MIB];
    let started = Instant::now();
    rig.client
        .get(&key("p/a"), whole(2 * MIB), &mut into)
        .await
        .expect("read");
    let took = started.elapsed();
    assert!(
        (Duration::from_millis(200)..Duration::from_secs(2)).contains(&took),
        "{took:?}"
    );
    assert!(rig.proxy.counts().sent >= 2 << 20);
}

#[tokio::test]
async fn connections_together_keep_to_the_cap_in_all() {
    let rig = rig(Faults {
        in_all: Some(mib_per_second(8)),
        ..Faults::default()
    })
    .await;
    rig.store.insert("p/a", pattern(MIB));
    let started = Instant::now();
    let reads = (0..4).map(|_| {
        let client = rig.client.clone();
        tokio::spawn(async move {
            let mut into = vec![0; MIB];
            client.get(&key("p/a"), whole(MIB), &mut into).await
        })
    });
    for read in reads.collect::<Vec<_>>() {
        read.await.expect("joined").expect("read");
    }
    let took = started.elapsed();
    assert!(
        (Duration::from_millis(400)..Duration::from_secs(3)).contains(&took),
        "{took:?}"
    );
    assert!(rig.proxy.counts().connections >= 2);
}

#[tokio::test]
async fn slow_down_is_answered_by_the_proxy_and_never_reaches_the_store() {
    let rig = rig(Faults {
        slow_down: Share::ALL,
        ..Faults::default()
    })
    .await;
    let before = rig.store.requests();
    let mut into = vec![0; 16];
    let read = rig.client.get(&key("p/a"), whole(16), &mut into).await;
    assert!(matches!(read, Err(Error::SlowDown { .. })), "{read:?}");
    assert_eq!(rig.store.requests(), before);
    assert_eq!(rig.proxy.counts().slowed, 1);
    rig.proxy.set(Faults::default());
    let read = rig.client.get(&key("p/a"), whole(16), &mut into).await;
    assert!(matches!(read, Err(Error::NotFound)), "{read:?}");
}

#[tokio::test]
async fn a_reset_cuts_a_body_and_leaves_a_write_done_but_unanswered() {
    let rig = rig(Faults {
        reset: Share::ALL,
        ..Faults::default()
    })
    .await;
    rig.store.insert("p/a", pattern(MIB));
    let mut into = vec![0; MIB];
    let read = rig.client.get(&key("p/a"), whole(MIB), &mut into).await;
    assert!(read.as_ref().is_err_and(Error::retryable), "{read:?}");
    let written = rig
        .client
        .put(&key("p/b"), pattern(4096), &Condition::Always)
        .await;
    assert!(written.as_ref().is_err_and(Error::retryable), "{written:?}");
    assert_eq!(rig.store.object("p/b"), Some(pattern(4096)));
    assert_eq!(rig.proxy.counts().reset, 2);
}

#[tokio::test]
async fn the_client_reaches_the_store_over_tls() {
    let store = Store::new();
    let (upstream, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let certified = certified().expect("certified");
    let proxy = Proxy::start(upstream, Front::Tls(certified.server), Faults::default(), 1)
        .await
        .expect("proxied");
    let client = client_at(proxy.at(), Wire::Tls(certified.client)).await;
    client
        .put(&key("p/a"), pattern(MIB), &Condition::IfAbsent)
        .await
        .expect("written");
    let mut into = vec![0; MIB];
    client
        .get(&key("p/a"), whole(MIB), &mut into)
        .await
        .expect("read");
    assert_eq!(into, pattern(MIB));
    assert!(proxy.counts().sent > 1 << 20);
}

#[tokio::test]
async fn warm_connections_serve_the_first_reads_without_opening_more() {
    let rig = rig(Faults::default()).await;
    rig.store.insert("p/a", pattern(4096));
    assert_eq!(rig.client.warm(8).await, 8);
    assert_eq!(rig.client.idle(), 8);
    let reads = (0..8).map(|_| {
        let client = rig.client.clone();
        tokio::spawn(async move {
            let mut into = vec![0; 4096];
            client.get(&key("p/a"), whole(4096), &mut into).await
        })
    });
    for read in reads.collect::<Vec<_>>() {
        read.await.expect("joined").expect("read");
    }
    assert_eq!(rig.proxy.counts().connections, 8);
}
