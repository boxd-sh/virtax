use std::net::SocketAddr;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

use bytes::Bytes;
use tokio::time::Instant;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Credentials, Deadlines, Endpoint, Failed, FetchSettings,
    Fetcher, Hedge, InFlight, Key, Provider, Secret, Service, Want, Wire,
};
use virtax_bucket_harness::{Faults, Front, Latency, Proxy, Share};
use virtax_bucket_store::{ACCESS_KEY, BUCKET, SECRET_KEY, Store};

const MIB: usize = 1 << 20;

async fn client_at(at: SocketAddr) -> Client {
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
        wire: Wire::Plain,
        deadlines: Deadlines {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stall: Duration::from_secs(1),
            ..Deadlines::default()
        },
    })
    .await
    .expect("connected")
}

struct Rig {
    store: Store,
    proxy: Proxy,
    fetcher: Fetcher,
}

async fn rig(faults: Faults, settings: FetchSettings) -> Rig {
    let store = Store::new();
    let (upstream, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let proxy = Proxy::start(upstream, Front::Plain, faults, 3)
        .await
        .expect("proxied");
    let fetcher = Fetcher::new(client_at(proxy.at()).await, settings);
    Rig {
        store,
        proxy,
        fetcher,
    }
}

fn key(text: &str) -> Key {
    Key::new(text).expect("a key")
}

fn pattern(len: usize) -> Bytes {
    Bytes::from(
        (0..len)
            .map(|n| u8::try_from(n % 251).unwrap_or(0))
            .collect::<Vec<_>>(),
    )
}

fn soon(seconds: u64) -> Instant {
    Instant::now() + Duration::from_secs(seconds)
}

#[tokio::test]
async fn a_long_want_is_read_in_parts_and_near_small_ones_together() {
    let rig = rig(
        Faults::default(),
        FetchSettings {
            part: NonZeroU64::new(4 << 20).expect("not 0"),
            ..FetchSettings::default()
        },
    )
    .await;
    let object = pattern(64 * MIB);
    rig.store.insert("p/segment", object.clone());
    let segment = key("p/segment");
    let mut whole = vec![0; 32 * MIB];
    let (mut a, mut b, mut c) = (vec![0; 4096], vec![0; 4096], vec![0; 4096]);
    let mut wants = [
        Want {
            key: &segment,
            at: 16 << 20,
            into: &mut whole,
        },
        Want {
            key: &segment,
            at: 60 << 20,
            into: &mut a,
        },
        Want {
            key: &segment,
            at: (60 << 20) + 8192,
            into: &mut b,
        },
        Want {
            key: &segment,
            at: 1 << 20,
            into: &mut c,
        },
    ];
    rig.fetcher.fetch(&mut wants, soon(10)).await.expect("read");
    assert_eq!(whole, object[16 * MIB..48 * MIB]);
    assert_eq!(a, object[60 * MIB..60 * MIB + 4096]);
    assert_eq!(b, object[60 * MIB + 8192..60 * MIB + 12_288]);
    assert_eq!(c, object[MIB..MIB + 4096]);
    assert_eq!(rig.proxy.counts().requests, 8 + 1 + 1);
}

#[tokio::test]
async fn slow_downs_and_resets_are_ridden_out_before_the_deadline() {
    let rig = rig(
        Faults {
            slow_down: Share::per_mille(300).expect("a share"),
            reset: Share::per_mille(100).expect("a share"),
            ..Faults::default()
        },
        FetchSettings {
            part: NonZeroU64::new(1 << 20).expect("not 0"),
            ..FetchSettings::default()
        },
    )
    .await;
    let object = pattern(32 * MIB);
    rig.store.insert("p/a", object.clone());
    let a = key("p/a");
    let mut into = vec![0; 32 * MIB];
    rig.fetcher
        .fetch(
            &mut [Want {
                key: &a,
                at: 0,
                into: &mut into,
            }],
            soon(20),
        )
        .await
        .expect("read");
    assert_eq!(into, object);
    let counts = rig.fetcher.counts();
    assert!(counts.retries > 0 && counts.slowed > 0, "{counts:?}");
    assert!(
        rig.proxy.counts().requests < 32 * 4,
        "{:?}",
        rig.proxy.counts()
    );
}

#[tokio::test]
async fn a_store_that_only_slows_down_gets_the_deadline_and_no_storm() {
    let rig = rig(
        Faults {
            slow_down: Share::ALL,
            ..Faults::default()
        },
        FetchSettings {
            part: NonZeroU64::new(1 << 20).expect("not 0"),
            ..FetchSettings::default()
        },
    )
    .await;
    let a = key("p/a");
    let mut into = vec![0; 16 * MIB];
    let started = Instant::now();
    let read = rig
        .fetcher
        .fetch(
            &mut [Want {
                key: &a,
                at: 0,
                into: &mut into,
            }],
            started + Duration::from_millis(800),
        )
        .await;
    assert!(
        matches!(read, Err(Failed::Deadline { tries, .. }) if tries > 1),
        "{read:?}"
    );
    assert!(
        started.elapsed() <= Duration::from_millis(850),
        "a wait that would pass the deadline is not slept: {:?}",
        started.elapsed()
    );
    let counts = rig.fetcher.counts();
    assert_eq!(counts.in_flight_limit, 1, "{counts:?}");
    assert!(
        rig.proxy.counts().requests < 16 * 8,
        "{:?}",
        rig.proxy.counts()
    );
}

#[tokio::test]
async fn requests_that_time_out_lower_the_requests_in_flight() {
    let rig = rig(
        Faults {
            first_byte: Latency::Fixed(Duration::from_millis(1500)),
            ..Faults::default()
        },
        FetchSettings {
            part: NonZeroU64::new(1 << 20).expect("not 0"),
            hedge: Hedge::Off,
            ..FetchSettings::default()
        },
    )
    .await;
    rig.store.insert("p/a", pattern(16 * MIB));
    let a = key("p/a");
    let mut into = vec![0; 16 * MIB];
    let read = rig
        .fetcher
        .fetch(
            &mut [Want {
                key: &a,
                at: 0,
                into: &mut into,
            }],
            soon(3),
        )
        .await;
    assert!(matches!(read, Err(Failed::Deadline { .. })), "{read:?}");
    let counts = rig.fetcher.counts();
    assert!(
        counts.slowed > 0 && counts.in_flight_limit < 16,
        "a timeout counts as slowed: {counts:?}"
    );
}

#[tokio::test]
async fn a_slow_read_is_hedged_after_the_learned_delay() {
    let rig = rig(
        Faults {
            first_byte: Latency::Tailed {
                median: Duration::from_millis(2),
                p99: Duration::from_millis(60),
            },
            ..Faults::default()
        },
        FetchSettings {
            in_flight: InFlight::Fixed(NonZeroUsize::new(4).expect("not 0")),
            hedge: Hedge::After {
                quantile: 0.9,
                times: 1.0,
                least: Duration::from_millis(1),
                most_size: 1 << 20,
                drain_up_to: 0,
            },
            ..FetchSettings::default()
        },
    )
    .await;
    let object = pattern(MIB);
    rig.store.insert("p/a", object.clone());
    let a = key("p/a");
    for n in 0..200_usize {
        let at = n * 4096;
        let mut into = vec![0; 4096];
        rig.fetcher
            .fetch(
                &mut [Want {
                    key: &a,
                    at: u64::try_from(at).expect("fits"),
                    into: &mut into,
                }],
                soon(5),
            )
            .await
            .expect("read");
        assert_eq!(into, object[at..at + 4096]);
    }
    let counts = rig.fetcher.counts();
    assert!(
        (1..60).contains(&counts.hedges) && counts.hedges_won > 0,
        "{counts:?}"
    );
}

/// 200 reads of 4 KiB from a store with a long tail, hedged after p90; the
/// fetcher's counts and how many connections the client opened.
async fn hedged_reads(drain_up_to: u64) -> (virtax_bucket::Counts, u64) {
    let rig = rig(
        Faults {
            first_byte: Latency::Tailed {
                median: Duration::from_millis(2),
                p99: Duration::from_millis(60),
            },
            ..Faults::default()
        },
        FetchSettings {
            in_flight: InFlight::Fixed(NonZeroUsize::new(4).expect("not 0")),
            hedge: Hedge::After {
                quantile: 0.9,
                times: 1.0,
                least: Duration::from_millis(1),
                most_size: 1 << 20,
                drain_up_to,
            },
            ..FetchSettings::default()
        },
    )
    .await;
    let object = pattern(MIB);
    rig.store.insert("p/a", object.clone());
    let a = key("p/a");
    for n in 0..200_usize {
        let at = n * 4096;
        let mut into = vec![0; 4096];
        rig.fetcher
            .fetch(
                &mut [Want {
                    key: &a,
                    at: u64::try_from(at).expect("fits"),
                    into: &mut into,
                }],
                soon(5),
            )
            .await
            .expect("read");
        assert_eq!(into, object[at..at + 4096], "the winner's bytes, at {at}");
    }
    // The losers left to finish are given the time to.
    tokio::time::sleep(Duration::from_millis(300)).await;
    (rig.fetcher.counts(), rig.fetcher.client().traffic().opened)
}

#[tokio::test]
async fn a_hedge_that_loses_a_small_read_keeps_its_connection() {
    let (dropped, opened_dropping) = hedged_reads(0).await;
    let (drained, opened_draining) = hedged_reads(1 << 20).await;
    assert!(
        dropped.hedges >= 5 && drained.hedges >= 5,
        "{dropped:?} {drained:?}"
    );
    assert!(drained.hedges_won > 0, "{drained:?}");
    assert!(
        opened_dropping >= dropped.hedges / 2,
        "a loser dropped mid-answer takes its connection with it: {opened_dropping} opened, {dropped:?}"
    );
    assert!(
        opened_draining <= 12,
        "a loser read to its end gives its connection back: {opened_draining} opened, {drained:?}"
    );
}

#[tokio::test]
async fn a_store_that_answers_before_the_floor_is_never_hedged() {
    let rig = rig(
        Faults {
            first_byte: Latency::Fixed(Duration::from_millis(4)),
            ..Faults::default()
        },
        FetchSettings::default(),
    )
    .await;
    rig.store.insert("p/a", pattern(MIB));
    let a = key("p/a");
    for n in 0..100_u64 {
        let mut into = vec![0; 4096];
        rig.fetcher
            .fetch(
                &mut [Want {
                    key: &a,
                    at: n * 4096,
                    into: &mut into,
                }],
                soon(5),
            )
            .await
            .expect("read");
    }
    assert_eq!(rig.fetcher.counts().hedges, 0, "{:?}", rig.fetcher.counts());
}

#[tokio::test]
async fn a_conditional_write_retried_after_a_reset_is_unsure() {
    let rig = rig(
        Faults {
            reset: Share::ALL,
            ..Faults::default()
        },
        FetchSettings::default(),
    )
    .await;
    let written = {
        let fetcher = rig.fetcher.clone();
        tokio::spawn(async move {
            fetcher
                .store(
                    &key("p/a"),
                    pattern(4096),
                    &Condition::IfAbsent,
                    virtax_bucket::Tried::First,
                    soon(10),
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.proxy.set(Faults::default());
    let written = written.await.expect("joined");
    assert!(matches!(written, Err(Failed::Unsure)), "{written:?}");
    assert_eq!(rig.store.object("p/a"), Some(pattern(4096)));
    let again = rig
        .fetcher
        .store(
            &key("p/a"),
            pattern(4096),
            &Condition::IfAbsent,
            virtax_bucket::Tried::First,
            soon(5),
        )
        .await;
    assert!(
        matches!(
            again,
            Err(Failed::Refused(virtax_bucket::Error::PreconditionFailed))
        ),
        "{again:?}"
    );
}

#[tokio::test]
async fn reads_are_held_to_the_bytes_in_flight_and_small_ones_are_not() {
    let rig = rig(
        Faults {
            first_byte: Latency::Fixed(Duration::from_millis(20)),
            ..Faults::default()
        },
        FetchSettings {
            part: NonZeroU64::new(MIB as u64).expect("not 0"),
            in_flight: InFlight::Fixed(NonZeroUsize::new(64).expect("not 0")),
            hedge: Hedge::Off,
            bytes_in_flight: 8 << 20,
            ..FetchSettings::default()
        },
    )
    .await;
    let object = pattern(32 * MIB);
    rig.store.insert("p/a", object.clone());
    let a = key("p/a");
    let reads = (0..32).map(|n| {
        let (a, object) = (&a, &object);
        let fetcher = &rig.fetcher;
        async move {
            let mut into = vec![0; MIB];
            fetcher
                .fetch(
                    &mut [Want {
                        key: a,
                        at: (n * MIB) as u64,
                        into: &mut into,
                    }],
                    soon(10),
                )
                .await
                .expect("read");
            assert_eq!(into, object[n * MIB..(n + 1) * MIB]);
        }
    });
    futures_util::future::join_all(reads).await;
    let most = rig.fetcher.counts().bytes_in_flight_most;
    assert!(
        most > 0 && most <= 8 << 20,
        "32 reads of 1 MiB at once, 64 allowed in flight: at most 8 MiB on their way, {most}"
    );
    // Small reads take nothing of the bound: 64 of them go at once.
    let started = std::time::Instant::now();
    let small = (0..64).map(|n| {
        let a = &a;
        let fetcher = &rig.fetcher;
        async move {
            let mut into = vec![0; 4096];
            fetcher
                .fetch(
                    &mut [Want {
                        key: a,
                        at: (n * 4096) as u64,
                        into: &mut into,
                    }],
                    soon(10),
                )
                .await
                .expect("a small read");
        }
    });
    futures_util::future::join_all(small).await;
    assert_eq!(
        rig.fetcher.counts().bytes_in_flight_most,
        most,
        "small reads are not counted"
    );
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "64 small reads of 20 ms each went at once, not in turn: {:?}",
        started.elapsed()
    );
}

#[test]
fn each_store_kind_has_the_bytes_in_flight_measured_for_it() {
    assert_eq!(
        FetchSettings::for_service(virtax_bucket::Service::S3Express).bytes_in_flight,
        256 << 20,
        "S3 Express One Zone: its knee, 64 pieces of 4 MiB"
    );
    assert_eq!(
        FetchSettings::for_service(virtax_bucket::Service::S3).bytes_in_flight,
        1 << 30,
        "a general purpose bucket: still faster at 256 pieces"
    );
}

#[tokio::test]
async fn a_write_cut_by_its_deadline_is_said_to_land_until_later() {
    let rig = rig(
        Faults {
            first_byte: Latency::Fixed(Duration::from_millis(400)),
            ..Faults::default()
        },
        FetchSettings::default(),
    )
    .await;
    let a = key("p/a");
    assert_eq!(rig.fetcher.settled_by(&a), None, "nothing asked yet");
    let cut = rig
        .fetcher
        .store(
            &a,
            pattern(4096),
            &Condition::Always,
            virtax_bucket::Tried::First,
            Instant::now() + Duration::from_millis(100),
        )
        .await;
    assert!(matches!(cut, Err(Failed::Deadline { .. })), "{cut:?}");
    let until = rig.fetcher.settled_by(&a).expect("it may still land");
    assert!(
        until > std::time::Instant::now() + Duration::from_secs(20),
        "for the store's own time to apply it: {until:?}"
    );
    assert_eq!(
        rig.fetcher.settled_by(&key("p/b")),
        None,
        "another key is settled"
    );
}
