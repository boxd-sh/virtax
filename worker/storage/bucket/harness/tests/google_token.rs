//! A Google Cloud VM's token, from its metadata server: sent with every call
//! of the zonal client, renewed at half its life and at once when the store
//! refuses it; a VM whose scopes do not write to storage is refused in words.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use virtax_bucket::zonal::{Bearer, Config, Settings, Zonal};
use virtax_bucket::{MetadataToken, NoGoogleToken, Objects, Wire};
use virtax_bucket_harness::{GoogleMetadata, google_token};
use virtax_bucket_store::zonal::Zonal as StandIn;

struct Rig {
    stand_in: StandIn,
    at: SocketAddr,
    metadata: GoogleMetadata,
    _runtime: tokio::runtime::Runtime,
}

fn rig(lasting: Duration) -> Rig {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    let (at, metadata) = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        (
            at,
            GoogleMetadata::start(lasting)
                .await
                .expect("a metadata server"),
        )
    });
    Rig {
        stand_in,
        at,
        metadata,
        _runtime: runtime,
    }
}

impl Rig {
    fn client(&self, bearer: Arc<dyn Bearer>) -> Zonal {
        Zonal::start(
            Config {
                bucket: String::from("bucket"),
                host: String::from("127.0.0.1"),
                port: self.at.port(),
                address: Some(self.at),
                wire: Wire::Plain,
                bearer,
                settings: Settings::default(),
            },
            NonZeroUsize::MIN,
        )
        .expect("started")
    }

    /// The store takes only the token of the `n`th read from now on.
    fn takes(&self, n: u64) {
        self.stand_in
            .switch(|switches| switches.token = Some(google_token(n)));
    }
}

fn head(
    zonal: &Zonal,
) -> Result<Option<(u64, Option<virtax_bucket::ETag>)>, virtax_bucket::Failure> {
    let (sent, came) = mpsc::channel();
    zonal.head(
        "p/a",
        Instant::now() + Duration::from_secs(10),
        Box::new(move |answer| {
            let _ = sent.send(answer);
        }),
    );
    came.recv_timeout(Duration::from_secs(30))
        .expect("answered")
}

/// The VM's token goes with every call, and a new one is asked for at half
/// the old one's life, off the calls' way.
#[test]
fn the_vm_s_token_goes_with_every_call_and_is_renewed_at_half_its_life() {
    let rig = rig(Duration::from_secs(4));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    let zonal = rig.client(Arc::clone(&token) as Arc<dyn Bearer>);
    rig.takes(1);
    assert_eq!(head(&zonal), Ok(None));
    std::thread::sleep(Duration::from_millis(2600));
    assert_eq!(
        rig.metadata.counts(),
        (2, 0),
        "renewed once, at half its life"
    );
    rig.takes(2);
    assert_eq!(head(&zonal), Ok(None), "the new one sent");
}

/// A token the store refuses is renewed at once, and the call asked again
/// with the new one is taken.
#[test]
fn a_token_the_store_refuses_is_renewed_at_once() {
    let rig = rig(Duration::from_secs(3600));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    let zonal = rig.client(Arc::clone(&token) as Arc<dyn Bearer>);
    rig.takes(2);
    let asked = Instant::now();
    assert_eq!(head(&zonal), Ok(None));
    assert!(asked.elapsed() < Duration::from_secs(2));
    assert_eq!(rig.metadata.counts(), (2, 0));
    assert_eq!(token.token(), Ok(Some(google_token(2))));
}

/// A VM whose scopes do not let it write to storage is refused at start,
/// saying what it has and what it needs; a VM with no metadata server is
/// refused as out of reach.
#[test]
fn a_vm_that_cannot_write_to_storage_is_refused_in_words() {
    let rig = rig(Duration::from_secs(3600));
    rig.metadata.scopes(
        "https://www.googleapis.com/auth/devstorage.read_only\nhttps://www.googleapis.com/auth/logging.write\n",
    );
    let refused = MetadataToken::start(rig.metadata.at()).map(drop);
    let Err(NoGoogleToken::Scopes { has }) = &refused else {
        panic!("{refused:?}");
    };
    assert!(has.contains("devstorage.read_only"), "{has}");
    assert!(
        refused
            .as_ref()
            .err()
            .is_some_and(|why| why.to_string().contains("devstorage.read_write")),
        "{refused:?}"
    );
    let nowhere = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("its address");
    assert!(matches!(
        MetadataToken::start(nowhere).map(drop),
        Err(NoGoogleToken::Reach(_))
    ));
}

/// Once no client holds the token, it is no longer renewed.
#[test]
fn a_token_no_one_holds_is_no_longer_renewed() {
    let rig = rig(Duration::from_secs(2));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    drop(token);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(rig.metadata.counts(), (1, 0));
}

type Head = Result<Option<(u64, Option<virtax_bucket::ETag>)>, virtax_bucket::Failure>;

/// Head calls at once, each answered: the time they all took.
fn heads_at_once(zonal: &Arc<Zonal>, count: usize) -> (Vec<Head>, Duration) {
    let asked = Instant::now();
    let (sent, came) = mpsc::channel();
    for _ in 0..count {
        let sent = sent.clone();
        zonal.head(
            "p/a",
            Instant::now() + Duration::from_secs(30),
            Box::new(move |answer| {
                let _ = sent.send(answer);
            }),
        );
    }
    let answers = (0..count)
        .map(|_| {
            came.recv_timeout(Duration::from_secs(60))
                .expect("answered")
        })
        .collect();
    (answers, asked.elapsed())
}

/// A token the store refuses while the metadata server is down: fifty calls
/// at once on a client of one thread are each refused, waiting for a renewal
/// on the runtime, not blocking it; they all end within the wait, not one
/// wait each.
#[test]
fn a_refused_token_blocks_no_thread_of_the_client() {
    let rig = rig(Duration::from_secs(3600));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    rig.metadata.down(true);
    let zonal = Arc::new(rig.client(Arc::clone(&token) as Arc<dyn Bearer>));
    rig.takes(2);
    let (answers, took) = heads_at_once(&zonal, 50);
    assert!(
        answers
            .iter()
            .all(|answer| matches!(answer, Err(virtax_bucket::Failure::Denied(_)))),
        "{:?}",
        answers.first()
    );
    assert!(
        took < Duration::from_secs(5),
        "the waits overlapped: {took:?}"
    );
}

/// Past its end with the metadata server down, the token is none: calls
/// fail at once as unsent, saying so, and none is sent dead; it comes back once the
/// server does.
#[test]
fn past_its_end_a_token_is_none_and_calls_fail_at_once() {
    let rig = rig(Duration::from_secs(2));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    rig.metadata.down(true);
    let zonal = Arc::new(rig.client(Arc::clone(&token) as Arc<dyn Bearer>));
    rig.takes(1);
    std::thread::sleep(Duration::from_millis(2300));
    assert!(token.token().is_err_and(|why| why.contains("ended")));
    let (answers, took) = heads_at_once(&zonal, 50);
    assert!(
        answers.iter().all(|answer| matches!(answer, Err(virtax_bucket::Failure::Unsent(why)) if why.contains("ended"))),
        "{:?}",
        answers.first()
    );
    assert!(took < Duration::from_secs(1), "{took:?}");
    rig.metadata.down(false);
    let back = Instant::now();
    let live = loop {
        if let Ok(Some(live)) = token.token() {
            break live;
        }
        assert!(back.elapsed() < Duration::from_secs(15), "no new token");
        std::thread::sleep(Duration::from_millis(100));
    };
    rig.stand_in.switch(|switches| switches.token = Some(live));
    assert_eq!(
        head(&zonal),
        Ok(None),
        "a live token once the server is back"
    );
}

/// Start waits out a metadata server that answers 503 a while, and may be
/// called from inside a runtime.
#[test]
fn start_waits_out_a_slow_metadata_server_and_is_safe_in_a_runtime() {
    let rig = rig(Duration::from_secs(3600));
    rig.metadata.down(true);
    let metadata = Arc::new(rig.metadata);
    let up = {
        let metadata = Arc::clone(&metadata);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            metadata.down(false);
        })
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let at = metadata.at();
    let asked = Instant::now();
    let token = runtime.block_on(async move { MetadataToken::start(at) });
    up.join().expect("up");
    assert!(token.is_ok_and(|token| token.token() == Ok(Some(google_token(1)))));
    assert!(
        asked.elapsed() >= Duration::from_millis(1500),
        "waited it out"
    );
}

/// Refusals of a token the server keeps giving back unchanged: the renewer
/// asks no sooner than a second apart, longer each time, and wakes no one.
#[test]
fn refusals_of_an_unchanged_token_ask_ever_more_slowly() {
    let rig = rig(Duration::from_secs(3600));
    let token = MetadataToken::start(rig.metadata.at()).expect("a token");
    rig.metadata.same(true);
    let renewals = token.renewals().expect("renewals");
    let asked = rig.metadata.asked();
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(3500) {
        token.refused(&google_token(1));
        std::thread::sleep(Duration::from_millis(50));
    }
    let more = rig.metadata.asked() - asked;
    assert!((1..=3).contains(&more), "asked {more} times in 3.5 s");
    assert!(!renewals.has_changed().expect("open"), "no one woken");
}
