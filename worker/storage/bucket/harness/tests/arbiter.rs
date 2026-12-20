//! The arbiter against the stand-in store's own answers, through the client:
//! a refused first put written over by its holder, a delete refused by its
//! tag, and the probe, on both kinds of store.

use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use virtax_bucket::{
    Addressing, BucketPool, Condition, Config, Credentials, Deadlines, Endpoint, Failure,
    FetchSettings, Holding, Objects, PIECE, Probed, Provider, Remote, Secret, Service, Settings,
    Tags, Wire, probe,
};
use virtax_bucket_store::{ACCESS_KEY, SECRET_KEY, Store};

const DIRECTORY: &str = "pool--euc1-az1--x-s3";
const REGION: &str = "eu-central-1";
const SEGMENT: u64 = 4 * PIECE;

struct Rig {
    store: Store,
    objects: Arc<Remote>,
    _runtime: tokio::runtime::Runtime,
}

/// A client of the stand-in store: a general purpose bucket by path, or a
/// directory bucket by its zonal name, in its sessions.
fn rig(directory: bool) -> Rig {
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store = match directory {
        true => Store::directory(Duration::from_secs(300)),
        false => Store::new(),
    };
    let named = directory.then(|| {
        Endpoint::zonal(DIRECTORY, REGION)
            .expect("a directory bucket's name")
            .host
    });
    let at = runtime.block_on(async {
        let (at, task) = store.serve_named(named.as_deref()).await.expect("served");
        std::mem::forget(task);
        at
    });
    let (endpoint, addressing, bucket, service) = match directory {
        true => (
            Endpoint {
                port: 80,
                address: Some(at),
                ..Endpoint::zonal(DIRECTORY, REGION).expect("a directory bucket's name")
            },
            Addressing::VirtualHosted,
            DIRECTORY,
            Service::S3Express,
        ),
        false => (
            Endpoint {
                host: at.ip().to_string(),
                port: at.port(),
                address: None,
            },
            Addressing::Path,
            virtax_bucket_store::BUCKET,
            Service::S3,
        ),
    };
    let objects = Remote::start(
        Config {
            endpoint,
            bucket: bucket.to_owned(),
            region: REGION.to_owned(),
            addressing,
            service,
            credentials: Provider::fixed(Credentials {
                access_key: ACCESS_KEY.to_owned(),
                secret: Secret::new(SECRET_KEY.to_owned()),
                token: None,
            }),
            wire: Wire::Plain,
            deadlines: Deadlines {
                connect: Duration::from_secs(1),
                first_byte: Duration::from_secs(5),
                stall: Duration::from_secs(1),
                ..Deadlines::default()
            },
        },
        FetchSettings::default(),
        NonZeroUsize::new(2).expect("not 0"),
    )
    .expect("started");
    Rig {
        store,
        objects: Arc::new(objects),
        _runtime: runtime,
    }
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv().expect("answered")
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| (at as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn pool(rig: &Rig, holding: Holding) -> BucketPool {
    let mut settings = Settings::new("p", 4 * SEGMENT, SEGMENT);
    settings.patience = Duration::from_secs(2);
    let pool = BucketPool::new(Arc::clone(&rig.objects) as Arc<dyn Objects>, settings);
    pool.held_by(Arc::new(move |_| holding.clone()));
    pool
}

/// A fresh place where a life before was never deleted: the store refuses
/// the first put on If-None-Match, and the holder writes over it on the tag
/// a HEAD gives. One the record says lost it writes nothing over, and is
/// fenced.
#[test]
fn a_refused_first_put_is_written_over_by_its_holder_only() {
    let piece = usize::try_from(PIECE).expect("fits");
    let key = "p/00000000/00";
    for directory in [false, true] {
        for holding in [Holding::Holds, Holding::Lost] {
            let rig = rig(directory);
            let before = virtax_bucket::object_of(&pattern(9, piece));
            rig.store.insert(key, before.clone());
            let pool = pool(&rig, holding.clone());
            pool.fresh(0, SEGMENT);
            let written = pool
                .write(0, &pattern(1, piece))
                .and_then(|()| pool.flush());
            let kept = rig.store.object(key).expect("the piece");
            match holding {
                Holding::Holds => {
                    assert_eq!(written, Ok(()), "directory {directory}");
                    assert!(virtax_bucket::of_layout(&kept), "a piece header");
                    assert!(
                        kept[virtax_bucket::HEADER..] == pattern(1, piece)[..],
                        "the holder's bytes"
                    );
                }
                _ => {
                    assert!(
                        written
                            .as_ref()
                            .is_err_and(|why| why.to_string().contains("writes no more of it")),
                        "fenced: {written:?}"
                    );
                    assert_eq!(kept, before, "nothing written over");
                }
            }
        }
    }
}

/// A delete on a tag no longer the object's is refused and leaves it; one
/// on its own tag deletes it.
#[test]
fn a_delete_on_a_tag_no_longer_the_objects_is_refused() {
    for directory in [false, true] {
        let rig = rig(directory);
        let by = || Instant::now() + Duration::from_secs(5);
        let write = |data: &'static [u8], condition| {
            wait(|done| {
                rig.objects.write(
                    "p/d",
                    Bytes::from_static(data),
                    condition,
                    virtax_bucket::Tried::First,
                    by(),
                    done,
                )
            })
            .expect("written")
        };
        let old = write(b"first", Condition::IfAbsent);
        let new = write(b"second", Condition::IfMatch(old.clone()));
        let stale = wait(|done| rig.objects.delete("p/d", Some(old), by(), done));
        assert_eq!(stale, Err(Failure::Refused), "directory {directory}");
        assert!(rig.store.object("p/d").is_some(), "left as it is");
        let right = wait(|done| rig.objects.delete("p/d", Some(new), by(), done));
        assert_eq!(right, Ok(()), "directory {directory}");
        assert!(rig.store.object("p/d").is_none(), "deleted");
    }
}

/// The probe serves both kinds of store, and says the kind of tags each
/// gives.
#[test]
fn the_probe_serves_both_kinds_of_store_and_says_their_tags() {
    for directory in [false, true] {
        let rig = rig(directory);
        assert_eq!(
            probe(rig.objects.as_ref(), "p"),
            Ok(Probed {
                conditional: true,
                tags: Tags::PerWriting
            }),
            "directory {directory}"
        );
    }
    let rig = rig(false);
    rig.store.tag_by_content(true);
    assert_eq!(
        probe(rig.objects.as_ref(), "p").map(|probed| probed.tags),
        Ok(Tags::ByContent)
    );
}

/// The layout through the store, on both kinds: a new pool marked at its
/// first open and found at the next, and a pool of pieces with no marker (an
/// earlier build's) refused in words, found by the store's own listing.
#[test]
fn the_layout_is_marked_found_and_an_earlier_builds_pool_refused_through_the_store() {
    for directory in [false, true] {
        let rig = rig(directory);
        assert_eq!(
            virtax_bucket::layout(rig.objects.as_ref(), "p"),
            Ok(virtax_bucket::Found::Written),
            "directory {directory}"
        );
        assert_eq!(
            virtax_bucket::layout(rig.objects.as_ref(), "p"),
            Ok(virtax_bucket::Found::Marked),
            "directory {directory}"
        );
        rig.store
            .insert("q/00000003/02", Bytes::from(pattern(1, 4096)));
        let refused =
            virtax_bucket::layout(rig.objects.as_ref(), "q").expect_err("an earlier build's pool");
        assert!(
            refused.to_string().contains("made by an earlier build"),
            "directory {directory}: {refused}"
        );
    }
}
