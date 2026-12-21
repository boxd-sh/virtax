use std::sync::Mutex;
use std::sync::mpsc;

use tokio::sync::mpsc as channel;
use tokio_stream::wrappers::ReceiverStream;
use virtax_bucket_store::zonal::{BUCKET, Zonal as StandIn};

use super::*;
use crate::google::storage::v2::{
    AppendObjectSpec, BidiWriteObjectRequest, ChecksummedData, ObjectChecksums, WriteObjectSpec,
    bidi_write_object_request::{Data, FirstMessage},
    bidi_write_object_response::WriteStatus,
};

/// A stand-in served on a runtime of the test's, and what the test writes
/// into it by the store's own protocol.
struct Rig {
    stand_in: StandIn,
    runtime: Runtime,
    at: SocketAddr,
    raw: StorageClient<Channel>,
}

fn rig() -> Rig {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    let (at, raw) = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        let channel = Channel::from_shared(format!("http://{at}"))
            .expect("an address")
            .connect()
            .await
            .expect("connected");
        (at, StorageClient::new(channel))
    });
    Rig {
        stand_in,
        runtime,
        at,
        raw,
    }
}

fn config(rig: &Rig, bearer: Arc<dyn Bearer>) -> Config {
    Config {
        bucket: BUCKET.trim_start_matches("projects/_/buckets/").to_owned(),
        host: String::from("127.0.0.1"),
        port: rig.at.port(),
        address: Some(rig.at),
        wire: Wire::Plain,
        bearer,
        settings: Settings {
            try_for: Duration::from_secs(2),
            ..Settings::default()
        },
    }
}

fn client(rig: &Rig) -> Zonal {
    Zonal::start(config(rig, Arc::new(NoToken)), NonZeroUsize::MIN).expect("started")
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

/// What a call answers, waited for on this thread.
fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv_timeout(Duration::from_secs(30))
        .expect("answered")
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| seed.wrapping_add((at / 7) as u8))
        .collect()
}

impl Rig {
    /// Writes `key` anew by a write stream, `content` flushed, finalized if
    /// `finish`: the object as the store has it.
    fn put(&self, key: &str, content: &[u8], finish: bool) -> storage::Object {
        self.runtime.block_on(async {
            let (sent, asked) = channel::channel(4);
            let first = BidiWriteObjectRequest {
                first_message: Some(FirstMessage::WriteObjectSpec(WriteObjectSpec {
                    resource: Some(storage::Object {
                        name: key.to_owned(),
                        bucket: BUCKET.to_owned(),
                        ..storage::Object::default()
                    }),
                    appendable: Some(true),
                    ..WriteObjectSpec::default()
                })),
                ..BidiWriteObjectRequest::default()
            };
            sent.send(first).await.expect("taken");
            sent.send(written(0, content, finish)).await.expect("taken");
            let mut answers = self
                .raw
                .clone()
                .bidi_write_object(ReceiverStream::new(asked))
                .await
                .expect("opened")
                .into_inner();
            let mut object = None;
            while let Some(answer) = answers.message().await.expect("answered") {
                match answer.write_status {
                    Some(WriteStatus::Resource(made)) => object = Some(made),
                    Some(WriteStatus::PersistedSize(size)) if !finish => {
                        assert_eq!(size as usize, content.len(), "flushed");
                        break;
                    }
                    Some(WriteStatus::PersistedSize(_)) => {}
                    None => {}
                }
                if finish
                    && object
                        .as_ref()
                        .is_some_and(|made| made.finalize_time.is_some())
                {
                    break;
                }
            }
            drop(sent);
            let object = object.expect("its object");
            match finish {
                true => object,
                false => storage::Object {
                    size: content.len() as i64,
                    checksums: Some(ObjectChecksums {
                        crc32c: Some(crc32c::crc32c(content)),
                        ..ObjectChecksums::default()
                    }),
                    ..object
                },
            }
        })
    }

    /// Appends `content` to `key`'s generation at `offset`, flushed.
    fn append(&self, key: &str, generation: i64, offset: u64, content: &[u8]) {
        self.runtime.block_on(async {
            let (sent, asked) = channel::channel(4);
            let first = BidiWriteObjectRequest {
                first_message: Some(FirstMessage::AppendObjectSpec(AppendObjectSpec {
                    bucket: BUCKET.to_owned(),
                    object: key.to_owned(),
                    generation,
                    ..AppendObjectSpec::default()
                })),
                ..BidiWriteObjectRequest::default()
            };
            sent.send(first).await.expect("taken");
            sent.send(written(offset, content, false))
                .await
                .expect("taken");
            let mut answers = self
                .raw
                .clone()
                .bidi_write_object(ReceiverStream::new(asked))
                .await
                .expect("opened")
                .into_inner();
            while let Some(answer) = answers.message().await.expect("answered") {
                if let Some(WriteStatus::PersistedSize(_)) = answer.write_status {
                    break;
                }
            }
        });
    }
}

fn written(offset: u64, content: &[u8], finish: bool) -> BidiWriteObjectRequest {
    BidiWriteObjectRequest {
        write_offset: offset as i64,
        data: Some(Data::ChecksummedData(ChecksummedData {
            content: content.to_vec(),
            crc32c: Some(crc32c::crc32c(content)),
        })),
        flush: true,
        state_lookup: true,
        finish_write: finish,
        object_checksums: finish.then(|| ObjectChecksums {
            crc32c: Some(crc32c::crc32c(content)),
            ..ObjectChecksums::default()
        }),
        ..BidiWriteObjectRequest::default()
    }
}

fn tag_of(object: &storage::Object) -> ETag {
    Tag::described(object).expect("a crc32c").etag()
}

/// A tag says the writing's generation, length and crc32c, and whether it
/// is finalized; it is read back as it was written, and nothing else is
/// taken for one.
#[test]
fn a_tag_says_its_writing_and_is_read_back_as_written() {
    let tag = Tag {
        generation: 1_797_776_800_000_001,
        size: 8192,
        crc32c: 0x0a0b_0c0d,
        finalized: false,
    };
    assert_eq!(tag.etag().as_str(), "1797776800000001.8192.0a0b0c0d");
    assert_eq!(Tag::of(&tag.etag()), Some(tag));
    let finalized = Tag {
        finalized: true,
        ..tag
    };
    assert_eq!(
        finalized.etag().as_str(),
        "1797776800000001.8192.0a0b0c0d.f"
    );
    assert_eq!(Tag::of(&finalized.etag()), Some(finalized));
    for other in [
        "\"d41d8cd98f00b204e9800998ecf8427e\"",
        "1.2",
        "1.2.abc",
        "1.2.0a0b0c0d.g",
        "1.2.0a0b0c0d.f.f",
        "x.2.0a0b0c0d",
    ] {
        assert_eq!(Tag::of(&ETag::new(other)), None, "{other}");
    }
}

/// Asked from a plain thread: a range of an object being written reads as
/// flushed; past its end, nothing; longer than it, what there is; an absent
/// key and one created with no bytes yet are absent.
#[test]
fn reads_of_an_object_being_written_give_what_was_flushed() {
    let rig = rig();
    let zonal = client(&rig);
    let content = pattern(1, 12288);
    rig.put("p/a", &content, false);
    let (read, found) =
        wait(|done| zonal.read("p/a", 4096, vec![0; 4096], soon(), done)).expect("read");
    assert_eq!(found, Read::Bytes(4096));
    assert!(read == content[4096..8192]);
    let (read, found) =
        wait(|done| zonal.read("p/a", 8192, vec![9; 8192], soon(), done)).expect("read");
    assert_eq!(found, Read::Bytes(4096), "what there is");
    assert!(read[..4096] == content[8192..]);
    let (_, found) =
        wait(|done| zonal.read("p/a", 20_000, vec![0; 16], soon(), done)).expect("read");
    assert_eq!(found, Read::Bytes(0), "past the end");
    let (_, found) = wait(|done| zonal.read("p/none", 0, vec![0; 16], soon(), done)).expect("read");
    assert_eq!(found, Read::Absent);
    rig.put("p/empty", &[], false);
    let (_, found) =
        wait(|done| zonal.read("p/empty", 0, vec![0; 16], soon(), done)).expect("read");
    assert_eq!(found, Read::Absent, "made, no bytes yet");
}

/// A HEAD gives the length and tag of the writing by a read stream, as its
/// writer left it; a finalized one says so; an absent key, none.
#[test]
fn a_head_gives_the_writing_as_its_writer_left_it() {
    let rig = rig();
    let zonal = client(&rig);
    let made = rig.put("p/a", &pattern(1, 8192), false);
    let head = wait(|done| zonal.head("p/a", soon(), done)).expect("a head");
    assert_eq!(head, Some((8192, Some(tag_of(&made)))));
    let done_writing = rig.put("p/b", &pattern(2, 4096), true);
    let head = wait(|done| zonal.head("p/b", soon(), done)).expect("a head");
    let tag = head.and_then(|(_, tag)| tag).expect("a tag");
    assert_eq!(tag, tag_of(&done_writing));
    assert!(Tag::of(&tag).is_some_and(|tag| tag.finalized));
    assert_eq!(wait(|done| zonal.head("p/none", soon(), done)), Ok(None));
}

/// A read on a tag reads that writing; once it has grown, or another
/// generation is there, it is refused, so that bytes read and the tag a write
/// goes on are of one writing. Past the tag's end it reads nothing.
#[test]
fn a_read_on_a_tag_is_refused_once_the_writing_is_another() {
    let rig = rig();
    let zonal = client(&rig);
    let content = pattern(1, 8192);
    let made = rig.put("p/a", &content, false);
    let tag = tag_of(&made);
    let (read, found) =
        wait(|done| zonal.read_if("p/a", 0, vec![0; 8192], tag.clone(), soon(), done))
            .expect("read");
    assert_eq!(found, Read::Bytes(8192));
    assert!(read == content);
    let (_, found) =
        wait(|done| zonal.read_if("p/a", 8192, vec![0; 4096], tag.clone(), soon(), done))
            .expect("read");
    assert_eq!(found, Read::Bytes(0), "past the tag's end");
    rig.append("p/a", made.generation, 8192, &pattern(2, 4096));
    assert_eq!(
        wait(|done| zonal.read_if("p/a", 0, vec![0; 4096], tag.clone(), soon(), done))
            .map(|(_, found)| found),
        Err(Failure::Refused),
        "grown since"
    );
    let again = rig.put("p/b", &content, true);
    let other = tag_of(&again);
    let stale = ETag::new(other.as_str().replace(
        &again.generation.to_string(),
        &(again.generation - 1).to_string(),
    ));
    assert_eq!(
        wait(|done| zonal.read_if("p/b", 0, vec![0; 4096], stale, soon(), done))
            .map(|(_, found)| found),
        Err(Failure::Refused),
        "another generation"
    );
    assert_eq!(
        wait(|done| zonal.read_if("p/b", 0, vec![0; 16], ETag::new("\"s3\""), soon(), done))
            .map(|(_, found)| found),
        Err(Failure::Refused),
        "no tag of this client's"
    );
}

/// A delete on a finalized tag deletes that generation alone; on another,
/// refused; an absent key counts as deleted. On a tag not finalized it is
/// not asked of the store at all yet, and a write or an append neither.
#[test]
fn a_delete_goes_on_a_finalized_generation_and_writes_wait_for_their_streams() {
    let rig = rig();
    let zonal = client(&rig);
    let first = rig.put("p/a", &pattern(1, 4096), true);
    let stale = tag_of(&first);
    rig.put("p/a", &pattern(2, 4096), true);
    assert_eq!(
        wait(|done| zonal.delete("p/a", Some(stale), soon(), done)),
        Err(Failure::Refused)
    );
    let now = wait(|done| zonal.head("p/a", soon(), done))
        .expect("a head")
        .and_then(|(_, tag)| tag)
        .expect("a tag");
    assert_eq!(
        wait(|done| zonal.delete("p/a", Some(now.clone()), soon(), done)),
        Ok(())
    );
    assert_eq!(rig.stand_in.object("p/a"), None);
    assert_eq!(
        wait(|done| zonal.delete("p/a", Some(now), soon(), done)),
        Ok(()),
        "absent"
    );
    let open = rig.put("p/b", &pattern(3, 4096), false);
    assert!(matches!(
        wait(|done| zonal.delete("p/b", Some(tag_of(&open)), soon(), done)),
        Err(Failure::Denied(_))
    ));
    assert!(rig.stand_in.object("p/b").is_some());
    assert_eq!(wait(|done| zonal.delete("p/b", None, soon(), done)), Ok(()));
    assert_eq!(rig.stand_in.object("p/b"), None);
    assert!(matches!(
        wait(|done| zonal.write(
            "p/c",
            bytes::Bytes::from_static(b"x"),
            Condition::IfAbsent,
            Tried::First,
            Shape::Grows,
            soon(),
            done
        )),
        Err(Failure::Denied(_))
    ));
    assert!(matches!(
        wait(|done| zonal.append(
            "p/c",
            0,
            bytes::Bytes::from_static(b"x"),
            Condition::IfAbsent,
            Tried::First,
            soon(),
            done
        )),
        Err(Failure::Denied(_))
    ));
    assert_eq!(rig.stand_in.object("p/c"), None);
}

/// A listing gives the names under the prefix, objects being written among
/// them.
#[test]
fn a_listing_gives_the_names_under_its_prefix() {
    let rig = rig();
    let zonal = client(&rig);
    rig.put("p/00000000/00", &pattern(1, 4096), true);
    rig.put("p/00000000/01", &pattern(1, 4096), false);
    rig.put("q/00000000/00", &pattern(1, 4096), true);
    assert_eq!(
        wait(|done| zonal.list("p/", soon(), done)),
        Ok(vec![
            String::from("p/00000000/00"),
            String::from("p/00000000/01")
        ])
    );
}

/// The token the store asks for goes with every call; one it refuses is
/// renewed once and the call asked again; one it keeps refusing is a
/// refusal of the key, not tried again until the deadline.
#[test]
fn a_refused_token_is_renewed_once_then_the_call_is_denied() {
    struct Renewing {
        given: Mutex<Vec<String>>,
    }
    impl Bearer for Renewing {
        fn token(&self) -> Option<String> {
            self.given.lock().expect("tokens").last().cloned()
        }
        fn refused(&self, token: &str) {
            let mut given = self.given.lock().expect("tokens");
            if given.last().map(String::as_str) == Some(token) {
                given.push(String::from("fresh"));
            }
        }
    }
    let rig = rig();
    rig.stand_in
        .switch(|switches| switches.token = Some(String::from("fresh")));
    rig.put_with_token("fresh");
    let renewing = Arc::new(Renewing {
        given: Mutex::new(vec![String::from("expired")]),
    });
    let zonal = Zonal::start(
        config(&rig, Arc::clone(&renewing) as Arc<dyn Bearer>),
        NonZeroUsize::MIN,
    )
    .expect("started");
    assert!(
        wait(|done| zonal.head("p/a", soon(), done))
            .expect("a head")
            .is_some()
    );
    assert_eq!(
        renewing.given.lock().expect("tokens").len(),
        2,
        "renewed once"
    );
    let wrong = Zonal::start(
        config(&rig, Arc::new(FixedToken(String::from("wrong")))),
        NonZeroUsize::MIN,
    )
    .expect("started");
    let asked = Instant::now();
    assert!(matches!(
        wait(|done| wrong.head("p/a", asked + Duration::from_secs(20), done)),
        Err(Failure::Denied(_))
    ));
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "not tried until the deadline"
    );
}

/// A store that keeps asking to slow down is Throttled by the deadline; one
/// that refuses a share of calls as unavailable answers all the same.
#[test]
fn a_call_is_asked_again_within_its_deadline_and_says_why_it_failed() {
    let rig = rig();
    let zonal = client(&rig);
    rig.put("p/a", &pattern(1, 4096), false);
    rig.stand_in.switch(|switches| switches.unavailable = 500);
    for _ in 0..8 {
        assert!(
            wait(|done| zonal.head("p/a", soon(), done))
                .expect("answered")
                .is_some()
        );
    }
    rig.stand_in.switch(|switches| {
        switches.unavailable = 0;
        switches.exhausted = 1000;
    });
    let asked = Instant::now();
    assert_eq!(
        wait(|done| zonal.head("p/a", asked + Duration::from_millis(600), done)),
        Err(Failure::Throttled)
    );
    assert!(asked.elapsed() < Duration::from_secs(2), "by the deadline");
}

impl Rig {
    /// Writes `p/a` with `token`, as the store asks.
    fn put_with_token(&self, token: &str) {
        let zonal = StandIn::clone(&self.stand_in);
        zonal.switch(|switches| switches.token = None);
        self.put("p/a", &pattern(1, 4096), false);
        let token = token.to_owned();
        zonal.switch(move |switches| switches.token = Some(token));
    }
}
