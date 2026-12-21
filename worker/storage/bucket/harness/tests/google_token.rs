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
    assert_eq!(token.token(), Some(google_token(2)));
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
