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
    _proxy: Option<virtax_bucket_harness::Proxy>,
    _runtime: tokio::runtime::Runtime,
}

/// A client of the stand-in store: a general purpose bucket by path, or a
/// directory bucket by its zonal name, in its sessions.
fn rig(directory: bool) -> Rig {
    rig_slowed(directory, None)
}

/// As [`rig`], each answer's first byte held `slowed` by a proxy between.
fn rig_slowed(directory: bool, slowed: Option<Duration>) -> Rig {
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
    let proxy = slowed.map(|slowed| {
        runtime
            .block_on(virtax_bucket_harness::Proxy::start(
                at,
                virtax_bucket_harness::Front::Plain,
                virtax_bucket_harness::Faults {
                    first_byte: virtax_bucket_harness::Latency::Fixed(slowed),
                    ..virtax_bucket_harness::Faults::default()
                },
                7,
            ))
            .expect("proxied")
    });
    let at = proxy.as_ref().map_or(at, virtax_bucket_harness::Proxy::at);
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
        _proxy: proxy,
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
                    virtax_bucket::Shape::Grows,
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

/// An append asked again for the holder after the record said so is asked
/// as for the first time: refused at an offset no longer the object's end,
/// even where its own bytes are there, where one asked again after a lost
/// answer is settled by reading back.
#[test]
fn an_append_asked_as_held_is_refused_as_a_first_one_is() {
    let rig = rig(true);
    let by = || Instant::now() + Duration::from_secs(5);
    let first = wait(|done| {
        rig.objects.write(
            "p/x",
            Bytes::from_static(b"head"),
            Condition::IfAbsent,
            virtax_bucket::Tried::First,
            virtax_bucket::Shape::Grows,
            by(),
            done,
        )
    })
    .expect("written");
    let append = |tried| {
        wait(|done| {
            rig.objects.append(
                "p/x",
                4,
                Bytes::from_static(b"more"),
                Condition::IfMatch(first.clone()),
                tried,
                by(),
                done,
            )
        })
    };
    let grown = append(virtax_bucket::Tried::First).expect("appended");
    assert_eq!(append(virtax_bucket::Tried::Held), Err(Failure::Refused));
    assert_eq!(
        append(virtax_bucket::Tried::Again),
        Ok(grown),
        "asked again after a lost answer, its bytes there: taken"
    );
}

/// An append asked again after a lost answer, carrying more than the try
/// that landed (the next flush's bytes after it), is settled by what the
/// directory bucket holds from its offset: the landed bytes are its first,
/// the rest is appended after them, each byte once.
#[test]
fn an_append_asked_again_with_more_than_landed_appends_the_rest() {
    let rig = rig(true);
    let by = || Instant::now() + Duration::from_secs(5);
    let first = wait(|done| {
        rig.objects.write(
            "p/y",
            Bytes::from_static(b"head"),
            Condition::IfAbsent,
            virtax_bucket::Tried::First,
            virtax_bucket::Shape::Grows,
            by(),
            done,
        )
    })
    .expect("written");
    let append = |data: &'static [u8], tried| {
        wait(|done| {
            rig.objects.append(
                "p/y",
                4,
                Bytes::from_static(data),
                Condition::IfMatch(first.clone()),
                tried,
                by(),
                done,
            )
        })
    };
    append(b"more", virtax_bucket::Tried::First).expect("the try that landed");
    append(b"moreover", virtax_bucket::Tried::Again).expect("settled, the rest appended");
    assert_eq!(
        rig.store.object("p/y").as_deref(),
        Some(&b"headmoreover"[..])
    );
    assert_eq!(
        append(b"mxreover", virtax_bucket::Tried::Again),
        Err(Failure::Refused),
        "other bytes there than these' first"
    );
}

/// A directory bucket that refuses an append though the tail is still the
/// writing it was asked on: the holder's HEAD gives the same tag, the same
/// append is asked again and taken; the tail is put whole only once, at its
/// first writing, and nothing is fenced.
#[test]
fn a_refusal_on_the_tag_still_there_is_appended_again_not_put_whole() {
    let rig = rig(true);
    let key = "p/00000000/00";
    let first = pool(&rig, Holding::Holds);
    first.fresh(0, SEGMENT);
    first.write(0, &pattern(1, 8192)).expect("written");
    first.flush().expect("put whole");
    first.write(8192, &pattern(2, 8192)).expect("written");
    rig.store.refuse_next(1);
    first.flush().expect("appended, not fenced");
    let whole = rig
        .store
        .landings()
        .iter()
        .filter(|landing| landing.key == key && landing.what == "put")
        .filter(|landing| !landing.condition.contains("append@"))
        .count();
    assert_eq!(
        whole,
        1,
        "put whole only at first: {:?}",
        rig.store.landings()
    );
    let grown = rig.store.object(key).expect("the tail");
    assert!(grown[virtax_bucket::HEADER..][..8192] == pattern(1, 8192)[..]);
    assert!(grown[virtax_bucket::HEADER..][8192..] == pattern(2, 8192)[..]);
}

/// A piece let go whose tag the worker kept, which the directory bucket
/// answers 404 a while as while an object is moved onto its key, is filled
/// once it is there again: what the bucket had is kept, not put over from
/// zeroes.
#[test]
fn a_fill_under_a_known_tag_answered_missing_waits_through_the_store() {
    let rig = rig(true);
    let key = "p/00000000/00";
    let mut settings = Settings::new("p", 4 * SEGMENT, SEGMENT);
    settings.patience = Duration::from_secs(3);
    settings.tails_kept = 0;
    let pool = BucketPool::new(Arc::clone(&rig.objects) as Arc<dyn Objects>, settings);
    pool.held_by(Arc::new(|_| Holding::Holds));
    pool.fresh(0, SEGMENT);
    pool.write(0, &pattern(1, 8192)).expect("written");
    pool.flush().expect("put and let go");
    rig.store.missing_next(1);
    pool.write(8192, &pattern(2, 8192))
        .expect("filled, then written");
    pool.flush().expect("put");
    let grown = rig.store.object(key).expect("the tail");
    assert!(grown[virtax_bucket::HEADER..][..8192] == pattern(1, 8192)[..]);
    assert!(grown[virtax_bucket::HEADER..][8192..16384] == pattern(2, 8192)[..]);
}

/// A read through the store of a piece whose tag the pool knows, answered
/// 404 a while as while an object is moved onto its key, is asked again and
/// reads the bytes; never zeroes.
#[test]
fn a_read_on_a_known_tag_answered_missing_is_asked_again_through_the_store() {
    let rig = rig(true);
    let mut settings = Settings::new("p", 4 * SEGMENT, SEGMENT);
    settings.patience = Duration::from_secs(3);
    settings.tails_kept = 0;
    let pool = BucketPool::new(Arc::clone(&rig.objects) as Arc<dyn Objects>, settings);
    pool.held_by(Arc::new(|_| Holding::Holds));
    pool.fresh(0, SEGMENT);
    pool.write(0, &pattern(1, 8192)).expect("written");
    pool.flush().expect("put and let go");
    rig.store.missing_next(1);
    let mut read = vec![0; 8192];
    pool.read(0, &mut read).expect("asked again");
    assert!(read == pattern(1, 8192), "the bytes, not zeroes");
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

/// A listing of two pages whose second the store answers SlowDown twice, on
/// both kinds: the continuation is asked again within the deadline, and the
/// keys come whole, none twice.
#[test]
fn a_listing_s_second_page_slowed_down_is_asked_again_and_lists_every_key_once() {
    for directory in [false, true] {
        let rig = rig(directory);
        let keys: Vec<String> = (0..1001).map(|n| format!("l/{n:05}")).collect();
        for key in &keys {
            rig.store.insert(key, Bytes::from_static(b"x"));
        }
        rig.store.slow_next_listings_after(1, 2);
        let listed = wait(|done| {
            rig.objects
                .list("l/", Instant::now() + Duration::from_secs(30), done)
        })
        .expect("listed");
        let mut sorted = listed.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            listed.len(),
            "directory {directory}: a key twice"
        );
        assert_eq!(sorted, keys, "directory {directory}: every key");
    }
}

/// A conditional put the store takes but answers 408, asked again and
/// refused 412 (Unsure), is settled by HEADs and a read of what is there;
/// its first HEAD answered SlowDown is asked again, and the write is ours,
/// on both kinds.
#[test]
fn an_unsure_put_whose_settling_head_is_slowed_is_still_settled_as_ours() {
    for directory in [false, true] {
        let rig = rig(directory);
        rig.store.take_then_time_out_next(1);
        rig.store.slow_next_heads(1);
        let data = Bytes::from(pattern(3, 4096));
        let written = wait(|done| {
            rig.objects.write(
                "u/x",
                data.clone(),
                Condition::IfAbsent,
                virtax_bucket::Tried::First,
                virtax_bucket::Shape::Whole,
                Instant::now() + Duration::from_secs(30),
                done,
            )
        });
        assert!(written.is_ok(), "directory {directory}: {written:?}");
        assert_eq!(rig.store.object("u/x"), Some(data), "directory {directory}");
    }
}

/// A HEAD the store answers SlowDown twice, on both kinds: asked again
/// within its deadline, it says what the object is.
#[test]
fn a_head_the_store_slows_down_is_asked_again_within_its_deadline() {
    for directory in [false, true] {
        let rig = rig(directory);
        rig.store.insert("h/x", Bytes::from(pattern(7, 4096)));
        rig.store.slow_next_heads(2);
        let head = wait(|done| {
            rig.objects
                .head("h/x", Instant::now() + Duration::from_secs(30), done)
        });
        assert!(
            matches!(head, Ok(Some((4096, _)))),
            "directory {directory}: {head:?}"
        );
    }
}

/// A new pool's first open on a store that answers its next two listings
/// SlowDown, on both kinds: the listing is asked again within its deadline,
/// and the pool is marked, not refused as unreachable.
#[test]
fn a_new_pool_is_marked_though_the_store_slows_its_first_listings_down() {
    for directory in [false, true] {
        let rig = rig(directory);
        rig.store.slow_next_listings(2);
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
    }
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

/// A directory bucket's tail, through the client: put whole with its header,
/// grown by an append at 16 + its length (the header kept), a HEAD that says
/// 16 + the piece's length, a fill of it by another worker, and a write
/// below its end put whole again with a header of its own, read back.
#[test]
fn an_express_tail_is_appended_after_its_header_filled_and_put_whole_again() {
    let rig = rig(true);
    let key = "p/00000000/00";
    let first = pool(&rig, Holding::Holds);
    first.fresh(0, SEGMENT);
    first.write(0, &pattern(1, 8192)).expect("written");
    first.flush().expect("put whole");
    let put = rig.store.object(key).expect("the tail");
    assert!(virtax_bucket::of_layout(&put), "a piece header");
    assert_eq!(put.len(), virtax_bucket::HEADER + 8192);
    first.write(8192, &pattern(2, 8192)).expect("written");
    first.flush().expect("appended");
    let grown = rig.store.object(key).expect("the tail");
    assert_eq!(grown.len(), virtax_bucket::HEADER + 16384);
    assert_eq!(
        grown[..virtax_bucket::HEADER],
        put[..virtax_bucket::HEADER],
        "an append leaves the header"
    );
    assert!(grown[virtax_bucket::HEADER..][..8192] == pattern(1, 8192)[..]);
    assert!(grown[virtax_bucket::HEADER..][8192..] == pattern(2, 8192)[..]);
    let at = format!("append@{}", virtax_bucket::HEADER + 8192);
    assert!(
        rig.store
            .landings()
            .iter()
            .any(|landing| landing.key == key && landing.condition.ends_with(&at)),
        "appended at the header and the piece's 8 KiB: {:?}",
        rig.store.landings()
    );
    let by = || Instant::now() + Duration::from_secs(5);
    let head = wait(|done| rig.objects.head(key, by(), done)).expect("a HEAD");
    assert_eq!(
        head.map(|(len, _)| len),
        Some((virtax_bucket::HEADER + 16384) as u64),
        "the store's length: the header and the piece's 16 KiB"
    );
    // Another worker: a write below the tail's end fills it from the bucket
    // (the header read and checked), and puts it whole again.
    let second = pool(&rig, Holding::Holds);
    second
        .write(4096, &pattern(3, 4096))
        .expect("filled and written");
    second.flush().expect("put whole again");
    let again = rig.store.object(key).expect("the tail");
    assert!(virtax_bucket::of_layout(&again), "a piece header");
    assert_ne!(
        again[..virtax_bucket::HEADER],
        grown[..virtax_bucket::HEADER],
        "a whole writing's header of its own"
    );
    let mut expected = pattern(1, 8192);
    expected.extend_from_slice(&pattern(2, 8192));
    expected[4096..8192].copy_from_slice(&pattern(3, 4096));
    assert!(
        again[virtax_bucket::HEADER..] == expected[..],
        "read back whole"
    );
    let mut read = vec![0; 8192];
    second.read(6144, &mut read).expect("a ranged read");
    assert!(
        read[..] == expected[6144..14336],
        "a ranged read after the header"
    );
}

/// Two workers open a new pool at once through the client, each answer held
/// long enough that both have read no marker and listed no piece before
/// either writes the marker: one writes it, the other is refused by the
/// store, reads it, and goes on.
#[test]
fn two_opens_of_a_new_pool_at_once_through_the_store_both_go_on() {
    for directory in [false, true] {
        let rig = rig_slowed(directory, Some(Duration::from_millis(150)));
        let found = std::thread::scope(|scope| {
            let opened: Vec<_> = (0..2)
                .map(|_| scope.spawn(|| virtax_bucket::layout(rig.objects.as_ref(), "p")))
                .collect();
            let mut found: Vec<_> = opened
                .into_iter()
                .map(|opened| opened.join().expect("joined").expect("opened"))
                .collect();
            found.sort_by_key(|found| *found == virtax_bucket::Found::Marked);
            found
        });
        assert_eq!(
            found,
            vec![virtax_bucket::Found::Written, virtax_bucket::Found::Marked],
            "directory {directory}"
        );
        let marker: Vec<&'static str> = rig
            .store
            .landings()
            .iter()
            .filter(|landing| landing.key == "p/layout")
            .map(|landing| landing.what)
            .collect();
        assert_eq!(
            marker,
            vec!["put", "refused: there"],
            "written once, the other refused by the store: directory {directory}"
        );
    }
}
