use std::num::NonZeroUsize;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use virtax_bucket::{
    Addressing, Condition, Config, Credentials, Deadlines, ETag, Endpoint, Failure, FetchSettings,
    Objects, Probed, Provider, Read, Refusal, Remote, Secret, Service, Tags, Wire, probe,
};
use virtax_bucket_harness::{Faults, Front, Latency, Proxy, Share};
use virtax_bucket_store::{ACCESS_KEY, BUCKET, SECRET_KEY, Store, Wrong};

struct Rig {
    store: Store,
    proxy: Proxy,
    objects: Remote,
    _runtime: tokio::runtime::Runtime,
}

fn rig_with(faults: Faults, secret: &str) -> Rig {
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store = Store::new();
    let proxy = runtime.block_on(async {
        let (upstream, task) = store.serve().await.expect("served");
        std::mem::forget(task);
        Proxy::start(upstream, Front::Plain, faults, 5)
            .await
            .expect("proxied")
    });
    let secret = secret.to_owned();
    let objects = Remote::start(
        Config {
            endpoint: Endpoint {
                host: proxy.at().ip().to_string(),
                port: proxy.at().port(),
                address: None,
            },
            bucket: BUCKET.to_owned(),
            region: "us-east-1".to_owned(),
            addressing: Addressing::Path,
            service: Service::S3,
            credentials: Provider::new(move || {
                Ok(Credentials {
                    access_key: ACCESS_KEY.to_owned(),
                    secret: Secret::new(secret.clone()),
                    token: None,
                })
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
        proxy,
        objects,
        _runtime: runtime,
    }
}

fn rig(faults: Faults) -> Rig {
    rig_with(faults, SECRET_KEY)
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (send, receive) = mpsc::sync_channel(1);
    ask(Box::new(move |answer| {
        let _ = send.send(answer);
    }));
    receive.recv().expect("answered")
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

impl Rig {
    fn read(&self, key: &str, from: u64, len: usize) -> Result<(Vec<u8>, Read), Failure> {
        wait(|done| self.objects.read(key, from, vec![0; len], soon(), done))
    }

    fn write(&self, key: &str, data: &'static [u8], condition: Condition) -> Result<ETag, Failure> {
        self.write_by(key, data, condition, soon())
    }

    fn write_by(
        &self,
        key: &str,
        data: &'static [u8],
        condition: Condition,
        by: Instant,
    ) -> Result<ETag, Failure> {
        wait(|done| {
            self.objects.write(
                key,
                Bytes::from_static(data),
                condition,
                virtax_bucket::Tried::First,
                virtax_bucket::Shape::Grows,
                by,
                done,
            )
        })
    }
}

#[test]
fn a_read_gives_its_bytes_fewer_at_the_end_and_absent_when_there_is_none() {
    let rig = rig(Faults::default());
    rig.store.insert("p/a", Bytes::from_static(b"0123456789"));
    let (bytes, read) = rig.read("p/a", 2, 4).expect("read");
    assert_eq!((&bytes[..], read), (&b"2345"[..], Read::Bytes(4)));
    let (bytes, read) = rig.read("p/a", 6, 8).expect("read");
    assert_eq!((&bytes[..4], read), (&b"6789"[..], Read::Bytes(4)));
    assert_eq!(rig.read("p/a", 10, 8).expect("read").1, Read::Bytes(0));
    assert_eq!(rig.read("p/b", 0, 8).expect("read").1, Read::Absent);
}

#[test]
fn writes_keep_their_conditions_and_a_delete_of_nothing_is_done() {
    let rig = rig(Faults::default());
    let first = rig
        .write("p/a", b"one", Condition::IfAbsent)
        .expect("created");
    assert_eq!(
        rig.write("p/a", b"two", Condition::IfAbsent),
        Err(Failure::Refused)
    );
    let second = rig
        .write("p/a", b"two", Condition::IfMatch(first.clone()))
        .expect("written over its tag");
    assert_eq!(
        rig.write("p/a", b"three", Condition::IfMatch(first.clone())),
        Err(Failure::Refused)
    );
    assert_eq!(rig.store.object("p/a").as_deref(), Some(&b"two"[..]));
    assert_ne!(second.0, "");
    // A delete on a tag no longer the object's is refused; one on its own
    // tag is taken, and again, of no object, is done.
    assert_eq!(
        wait(|done| rig.objects.delete("p/a", Some(first), soon(), done)),
        Err(Failure::Refused)
    );
    assert_eq!(rig.store.object("p/a").as_deref(), Some(&b"two"[..]));
    for _ in 0..2 {
        assert_eq!(
            wait(|done| rig
                .objects
                .delete("p/a", Some(second.clone()), soon(), done)),
            Ok(())
        );
    }
    assert_eq!(rig.store.object("p/a"), None);
    rig.write("p/a", b"four", Condition::IfAbsent)
        .expect("created again");
    assert_eq!(
        wait(|done| rig.objects.delete("p/a", None, soon(), done)),
        Ok(())
    );
    assert_eq!(rig.store.object("p/a"), None);
}

#[test]
fn a_wrong_key_is_denied_at_once() {
    let rig = rig_with(Faults::default(), "not-the-secret");
    let started = Instant::now();
    let read = rig.read("p/a", 0, 4);
    assert!(matches!(read, Err(Failure::Denied(_))), "{read:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_store_that_keeps_slowing_down_is_throttled_by_the_deadline() {
    let rig = rig(Faults {
        slow_down: Share::ALL,
        ..Faults::default()
    });
    let by = Instant::now() + Duration::from_millis(400);
    let read = wait(|done| rig.objects.read("p/a", 0, vec![0; 4], by, done));
    assert!(matches!(read, Err(Failure::Throttled)), "{read:?}");
    assert!(Instant::now() <= by + Duration::from_millis(100));
}

#[test]
fn a_store_too_slow_for_the_deadline_is_late() {
    let rig = rig(Faults {
        first_byte: Latency::Fixed(Duration::from_secs(2)),
        ..Faults::default()
    });
    let by = Instant::now() + Duration::from_millis(300);
    let read = wait(|done| rig.objects.read("p/a", 0, vec![0; 4], by, done));
    assert!(matches!(read, Err(Failure::Late)), "{read:?}");
}

#[test]
fn a_create_that_went_through_before_its_answer_was_cut_is_ours() {
    let rig = rig(Faults {
        reset: Share::ALL,
        ..Faults::default()
    });
    let by = Instant::now() + Duration::from_secs(5);
    let (send, receive) = mpsc::sync_channel(1);
    rig.objects.write(
        "p/a",
        Bytes::from_static(b"ours"),
        Condition::IfAbsent,
        virtax_bucket::Tried::First,
        virtax_bucket::Shape::Grows,
        by,
        Box::new(move |written| {
            let _ = send.send(written);
        }),
    );
    std::thread::sleep(Duration::from_millis(150));
    rig.proxy.set(Faults::default());
    let written = receive.recv().expect("answered");
    assert!(written.is_ok(), "{written:?}");
    rig.store.insert("p/b", Bytes::from_static(b"theirs"));
    rig.proxy.set(Faults {
        reset: Share::ALL,
        ..Faults::default()
    });
    let (send, receive) = mpsc::sync_channel(1);
    rig.objects.write(
        "p/b",
        Bytes::from_static(b"ours"),
        Condition::IfAbsent,
        virtax_bucket::Tried::First,
        virtax_bucket::Shape::Grows,
        by,
        Box::new(move |written| {
            let _ = send.send(written);
        }),
    );
    std::thread::sleep(Duration::from_millis(150));
    rig.proxy.set(Faults::default());
    assert_eq!(receive.recv().expect("answered"), Err(Failure::Refused));
}

fn probed(wrong: Option<Wrong>) -> Result<Probed, Refusal> {
    let rig = rig(Faults::default());
    if let Some(wrong) = wrong {
        rig.store.answer_wrongly(wrong, true);
    }
    let probed = probe(&rig.objects, "p");
    assert!(
        rig.store
            .keys()
            .iter()
            .all(|key| !key.starts_with("p/probe-")),
        "the probe cleans up"
    );
    probed
}

#[test]
fn the_probe_says_whether_the_store_tags_each_writing_or_its_bytes() {
    let rig = rig(Faults::default());
    rig.store.tag_by_content(true);
    assert_eq!(
        probe(&rig.objects, "p").map(|probed| probed.tags),
        Ok(Tags::ByContent)
    );
    rig.store.tag_by_content(false);
    assert_eq!(
        probe(&rig.objects, "p").map(|probed| probed.tags),
        Ok(Tags::PerWriting)
    );
}

#[test]
fn the_probe_finds_each_question_a_store_answers_wrongly() {
    assert_eq!(
        probed(None),
        Ok(Probed {
            conditional: true,
            tags: Tags::PerWriting
        })
    );
    assert!(matches!(
        probed(Some(Wrong::Ranges)),
        Err(Refusal::RangedRead(_))
    ));
    assert!(matches!(
        probed(Some(Wrong::StaleReads)),
        Err(Refusal::ReadAfterOverwrite(_))
    ));
    // A store that does not keep conditional writes is refused: the pool's
    // fence is its conditional writes.
    assert!(matches!(
        probed(Some(Wrong::IfAbsent)),
        Err(Refusal::NoConditions { .. })
    ));
    assert!(matches!(
        probed(Some(Wrong::IfMatch)),
        Err(Refusal::NoConditions { .. })
    ));
    // Nor one that deletes on a tag no longer the object's: a delete that
    // lands late would take a writing made after it.
    assert_eq!(
        probed(Some(Wrong::DeleteIfMatch)),
        Err(Refusal::NoConditionalDelete {
            stale: true,
            right: false
        })
    );
}

#[test]
fn a_store_out_of_reach_is_gone_by_the_deadline() {
    let Rig {
        proxy,
        objects,
        _runtime,
        ..
    } = rig(Faults::default());
    let at = proxy.at();
    drop(proxy);
    let closing = Instant::now() + Duration::from_secs(5);
    while std::net::TcpStream::connect(at).is_ok() && Instant::now() < closing {
        std::thread::sleep(Duration::from_millis(5));
    }
    let by = Instant::now() + Duration::from_millis(400);
    let written = wait(|done| {
        objects.write(
            "p/a",
            Bytes::from_static(b"x"),
            Condition::Always,
            virtax_bucket::Tried::First,
            virtax_bucket::Shape::Grows,
            by,
            done,
        )
    });
    assert!(matches!(written, Err(Failure::Gone(_))), "{written:?}");
    assert!(
        Instant::now() <= by + Duration::from_millis(100),
        "a retry that could not end in time is not waited for"
    );
}

#[test]
fn a_write_asked_again_is_settled_by_reading_back() {
    let rig = rig(Faults::default());
    let again = |data: &'static [u8]| {
        wait(|done| {
            rig.objects.write(
                "p/a",
                Bytes::from_static(data),
                Condition::IfAbsent,
                virtax_bucket::Tried::Again,
                virtax_bucket::Shape::Grows,
                soon(),
                done,
            )
        })
    };
    let first = rig
        .write("p/a", b"ours", Condition::IfAbsent)
        .expect("written");
    assert_eq!(
        rig.write("p/a", b"ours", Condition::IfAbsent),
        Err(Failure::Refused),
        "asked for the first time, the 412 refuses it"
    );
    assert_eq!(
        again(b"ours"),
        Ok(first),
        "asked again, the object holds these bytes: taken"
    );
    assert_eq!(
        again(b"other"),
        Err(Failure::Refused),
        "another writer's bytes: refused"
    );
}

/// A put asked again for the holder after the record said so is asked as
/// for the first time: a refused condition refuses it, even over its own
/// bytes, and is never settled by reading back.
#[test]
fn a_write_asked_as_held_is_refused_as_a_first_one_is() {
    let rig = rig(Faults::default());
    rig.write("p/h", b"ours", Condition::IfAbsent)
        .expect("written");
    let held = wait(|done| {
        rig.objects.write(
            "p/h",
            Bytes::from_static(b"ours"),
            Condition::IfAbsent,
            virtax_bucket::Tried::Held,
            virtax_bucket::Shape::Grows,
            soon(),
            done,
        )
    });
    assert_eq!(held, Err(Failure::Refused));
}

#[test]
fn a_read_on_a_tag_gives_that_writing_or_is_refused() {
    let rig = rig(Faults::default());
    let first = rig
        .write("p/r", b"first", Condition::Always)
        .expect("written");
    let second = rig
        .write("p/r", b"second", Condition::Always)
        .expect("written again");
    let stale = wait(|done| {
        rig.objects
            .read_if("p/r", 0, vec![0; 16], first, soon(), done)
    });
    assert_eq!(stale, Err(Failure::Refused));
    let (bytes, read) = wait(|done| {
        rig.objects
            .read_if("p/r", 0, vec![0; 16], second.clone(), soon(), done)
    })
    .expect("read on its own tag");
    assert_eq!((&bytes[..6], read), (&b"second"[..], Read::Bytes(6)));
    let gone = wait(|done| {
        rig.objects
            .read_if("p/gone", 0, vec![0; 16], second, soon(), done)
    });
    assert!(matches!(gone, Ok((_, Read::Absent))), "{gone:?}");
}

/// Tries asked again are counted by why the one before failed: a connection
/// cut under the request apart from a SlowDown, neither failing anything
/// once the store answers.
#[test]
fn the_tries_asked_again_are_counted_by_why() {
    let rig = rig(Faults {
        reset: Share::ALL,
        ..Faults::default()
    });
    let by = Instant::now() + Duration::from_millis(400);
    let read = wait(|done| rig.objects.read("p/a", 0, vec![0; 4], by, done));
    assert!(read.is_err(), "{read:?}");
    let cut = rig.objects.retried().expect("a client of its own");
    assert!(cut.connection > 0, "{cut:?}");
    assert_eq!(cut.slowed, 0, "{cut:?}");
    rig.proxy.set(Faults {
        slow_down: Share::ALL,
        ..Faults::default()
    });
    let by = Instant::now() + Duration::from_millis(400);
    let read = wait(|done| rig.objects.read("p/a", 0, vec![0; 4], by, done));
    assert!(matches!(read, Err(Failure::Throttled)), "{read:?}");
    let slowed = rig.objects.retried().expect("a client of its own");
    assert!(slowed.slowed > 0, "{slowed:?}");
    assert_eq!(slowed.connection, cut.connection, "{slowed:?}");
}
