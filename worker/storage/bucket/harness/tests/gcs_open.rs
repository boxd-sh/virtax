//! A bucket pool volume on a zonal bucket of Google Cloud Storage, opened as
//! the storage server opens it (`store = "gcs"`): against the zonal stand-in,
//! which asks the VM's token and redirects every new stream once, and the
//! metadata server in Google mode.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use virtax_bucket::zonal::{Config, FixedToken, Settings, Zonal};
use virtax_bucket::{Condition, GcsSource, Objects, PIECE, Reach, Shape, Tried, Wire, open_gcs_at};
use virtax_bucket_harness::{GoogleMetadata, google_token};
use virtax_bucket_store::zonal::Zonal as StandIn;

const SEGMENT: u64 = 4 * PIECE;

struct Rig {
    stand_in: StandIn,
    at: SocketAddr,
    metadata: GoogleMetadata,
    _runtime: tokio::runtime::Runtime,
}

fn rig() -> Rig {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    stand_in.switch(|switches| {
        switches.redirect = true;
        switches.token = Some(google_token(1));
    });
    let (at, metadata) = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        let metadata = GoogleMetadata::start(Duration::from_secs(3600))
            .await
            .expect("a metadata server");
        (at, metadata)
    });
    Rig {
        stand_in,
        at,
        metadata,
        _runtime: runtime,
    }
}

impl Rig {
    fn reach(&self) -> Reach {
        Reach {
            host: String::from("127.0.0.1"),
            port: self.at.port(),
            address: Some(self.at),
            wire: Wire::Plain,
            metadata: self.metadata.at(),
        }
    }

    fn source(&self) -> GcsSource {
        GcsSource {
            bucket: String::from("bucket"),
            prefix: String::from("cluster/g"),
            size: 4 * SEGMENT,
        }
    }

    /// Writes `key` as a scratch object a whole write left, by a client of
    /// the test's own.
    fn leave(&self, key: &str) {
        let zonal = Zonal::start(
            Config {
                bucket: String::from("bucket"),
                host: String::from("127.0.0.1"),
                port: self.at.port(),
                address: Some(self.at),
                wire: Wire::Plain,
                bearer: Arc::new(FixedToken(google_token(1))),
                settings: Settings::default(),
            },
            NonZeroUsize::MIN,
        )
        .expect("started");
        let (sent, came) = mpsc::channel();
        zonal.write(
            key,
            bytes::Bytes::from_static(b"left by a process that stopped"),
            Condition::IfAbsent,
            Tried::First,
            Shape::Whole,
            Instant::now() + Duration::from_secs(10),
            Box::new(move |written| {
                let _ = sent.send(written);
            }),
        );
        came.recv().expect("answered").expect("left");
    }
}

/// Opened from its source as the storage server opens it: the VM's token,
/// the bucket said zonal, the probe, the layout marked; then a pool that
/// writes, appends and reads back.
#[test]
fn a_zonal_pool_volume_opens_and_serves() {
    let rig = rig();
    let pool = open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).expect("opened");
    pool.fresh(0, SEGMENT);
    pool.shaped(0, SEGMENT, Shape::Grows);
    let mut written = Vec::new();
    for seed in 1..=3u8 {
        let more = vec![seed; 64 << 10];
        pool.write(written.len() as u64, &more).expect("written");
        pool.flush().expect("put");
        written.extend_from_slice(&more);
    }
    let mut read = vec![0; written.len()];
    pool.read(0, &mut read).expect("read");
    assert!(read == written);
    assert!(
        rig.stand_in
            .keys()
            .contains(&String::from("cluster/g/layout")),
        "{:?}",
        rig.stand_in.keys()
    );
    assert_eq!(rig.stand_in.violations(), Vec::<String>::new());
}

/// A zonal bucket is one of the stores measured: its open says its layout
/// and nothing of an operator's own risk. The lines are caught by a subscriber
/// set for the whole binary, each thread's into its own buffer: one set for
/// this thread alone may find a line's interest already settled as never by
/// another test.
#[test]
fn a_zonal_pool_volume_s_open_says_it_is_no_store_at_risk() {
    thread_local! {
        static SAID: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    struct Said;
    impl std::io::Write for Said {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            SAID.with_borrow_mut(|said| said.extend_from_slice(bytes));
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_writer(|| Said)
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish(),
    )
    .expect("this test alone sets the binary's subscriber");
    let rig = rig();
    SAID.with_borrow_mut(Vec::clear);
    open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).expect("opened");
    let said = String::from_utf8(SAID.with_borrow(Clone::clone)).expect("text");
    assert!(said.contains("the pool volume's layout"), "{said}");
    assert!(
        !said.contains("own risk") && !said.contains(" WARN "),
        "{said}"
    );
}

/// A bucket that is not zonal is refused, saying what it is and what a pool
/// volume needs.
#[test]
fn a_bucket_not_zonal_is_refused_in_words() {
    let rig = rig();
    rig.stand_in
        .switch(|switches| switches.location_type = String::from("region"));
    let refused = open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).map(drop);
    let Err(why) = refused else {
        panic!("opened");
    };
    assert!(why.contains("\"region\" bucket"), "{why}");
    assert!(why.contains("a pool volume needs a zonal one"), "{why}");
    assert!(rig.stand_in.keys().is_empty(), "nothing written");
}

/// A VM whose scopes do not let it write to storage is refused before
/// anything is asked of the bucket.
#[test]
fn a_vm_that_cannot_write_to_storage_is_refused_before_the_bucket_is_asked() {
    let rig = rig();
    rig.metadata
        .scopes("https://www.googleapis.com/auth/devstorage.read_only\n");
    let refused = open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).map(drop);
    let Err(why) = refused else {
        panic!("opened");
    };
    assert!(why.contains("the VM's token for the bucket"), "{why}");
    assert!(why.contains("devstorage.read_write"), "{why}");
    assert!(rig.stand_in.keys().is_empty(), "nothing asked");
}

/// Scratch objects whole writes left under the prefix long since (a
/// process that stopped before its move) are deleted at the open; one made
/// a moment ago (another worker's, before its move) is left, and nothing
/// else is touched.
#[test]
fn scratch_objects_left_under_the_prefix_are_swept_at_the_open() {
    let rig = rig();
    rig.leave("cluster/g/00000000/00.scratch");
    rig.leave("cluster/g/00000003/02.scratch");
    rig.leave("cluster/g/00000004/01.scratch");
    rig.leave("cluster/other/00000000/00.scratch");
    for old in [
        "cluster/g/00000000/00.scratch",
        "cluster/g/00000003/02.scratch",
        "cluster/other/00000000/00.scratch",
    ] {
        rig.stand_in
            .age(old, std::time::Duration::from_secs(60 * 60));
    }
    open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).expect("opened");
    let keys = rig.stand_in.keys();
    let scratches: Vec<&String> = keys
        .iter()
        .filter(|key| key.starts_with("cluster/g/") && key.ends_with(".scratch"))
        .collect();
    assert_eq!(
        scratches,
        ["cluster/g/00000004/01.scratch"],
        "the fresh one left: {keys:?}"
    );
    assert!(
        keys.contains(&String::from("cluster/other/00000000/00.scratch")),
        "another prefix's: {keys:?}"
    );
}

/// A pool volume whose prefix is given as `cluster/g/` is the pool under
/// `cluster/g`: the same keys, its marker found, its bytes read back, and no
/// key with an empty-named folder (`cluster/g//…`).
#[test]
fn a_prefix_given_with_a_trailing_slash_is_the_same_prefix() {
    let rig = rig();
    let written = vec![7; 64 << 10];
    {
        let pool = open_gcs_at(&rig.source(), SEGMENT, &rig.reach()).expect("opened");
        pool.fresh(0, SEGMENT);
        pool.shaped(0, SEGMENT, Shape::Grows);
        pool.write(0, &written).expect("written");
        pool.flush().expect("put");
    }
    let before = rig.stand_in.keys();
    // Each open asks the metadata server a token of its own, which the
    // stand-in, holding to the first, would refuse: the token is not what
    // this asks.
    rig.stand_in.switch(|switches| switches.token = None);
    for slashed in ["cluster/g/", "cluster/g//"] {
        let source = GcsSource {
            prefix: String::from(slashed),
            ..rig.source()
        };
        let pool = open_gcs_at(&source, SEGMENT, &rig.reach()).expect("opened");
        let mut read = vec![0; written.len()];
        pool.read(0, &mut read).expect("read");
        assert!(read == written, "{slashed:?} reads what cluster/g wrote");
        assert_eq!(pool.key(0), "cluster/g/00000000/00");
    }
    let keys = rig.stand_in.keys();
    assert!(
        keys.iter().all(|key| !key.contains("//")),
        "no empty-named folder: {keys:?}"
    );
    assert_eq!(keys, before, "no key made under another prefix");
    for (refused_prefix, why) in [
        ("/", "needs a prefix of its own"),
        ("", "needs a prefix of its own"),
        ("/cluster/g", "begins with a slash"),
        ("cluster//g", "has two slashes together"),
    ] {
        let source = GcsSource {
            prefix: String::from(refused_prefix),
            ..rig.source()
        };
        let refused = open_gcs_at(&source, SEGMENT, &rig.reach()).map(drop);
        assert!(
            refused.is_err_and(|said| said.contains(why)),
            "{refused_prefix:?}"
        );
    }
    assert_eq!(rig.stand_in.keys(), before, "a refused prefix makes no key");
}
