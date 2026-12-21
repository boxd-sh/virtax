use std::sync::Mutex;
use std::sync::mpsc;

use tokio::sync::mpsc as channel;
use tokio_stream::wrappers::ReceiverStream;
use virtax_bucket_store::zonal::{BUCKET, Cut, Zonal as StandIn};

use super::streams::MESSAGE;
use super::*;
use crate::google::storage::v2::storage_client::StorageClient;
use crate::google::storage::v2::{
    AppendObjectSpec, BidiWriteObjectRequest, ChecksummedData, ObjectChecksums, WriteObjectSpec,
    bidi_write_object_request::{Data, FirstMessage},
    bidi_write_object_response::WriteStatus,
};
use tonic::transport::Channel;

/// A stand-in served on a runtime of the test's, and what the test writes
/// into it by the store's own protocol.
struct Rig {
    stand_in: StandIn,
    runtime: Runtime,
    at: SocketAddr,
    raw: StorageClient<Channel>,
}

fn rig() -> Rig {
    rig_with(|_| {})
}

/// A stand-in switched as `switch` asks before it is served.
fn rig_with(switch: impl FnOnce(&mut virtax_bucket_store::zonal::Switches)) -> Rig {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    stand_in.switch(switch);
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
/// not asked of the store at all yet, and a whole write on a tag neither.
#[test]
fn a_delete_goes_on_a_finalized_generation_and_whole_writes_on_a_tag_wait() {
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
    let there = rig.put("p/c", &pattern(4, 4096), false);
    assert!(matches!(
        wait(|done| zonal.write(
            "p/c",
            bytes::Bytes::from_static(b"x"),
            Condition::IfMatch(tag_of(&there)),
            Tried::First,
            Shape::Whole,
            soon(),
            done
        )),
        Err(Failure::Denied(_))
    ));
    assert!(
        rig.stand_in
            .object("p/c")
            .is_some_and(|kept| kept.data == pattern(4, 4096))
    );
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

fn client_with(rig: &Rig, settings: Settings) -> Zonal {
    Zonal::start(
        Config {
            settings,
            ..config(rig, Arc::new(NoToken))
        },
        NonZeroUsize::MIN,
    )
    .expect("started")
}

fn first(
    zonal: &Zonal,
    key: &str,
    data: &[u8],
    shape: Shape,
    tried: Tried,
) -> Result<ETag, Failure> {
    let data = bytes::Bytes::copy_from_slice(data);
    wait(|done| zonal.write(key, data, Condition::IfAbsent, tried, shape, soon(), done))
}

fn grow(zonal: &Zonal, key: &str, tag: &ETag, data: &[u8], tried: Tried) -> Result<ETag, Failure> {
    grow_by(zonal, key, tag, data, tried, soon())
}

fn grow_by(
    zonal: &Zonal,
    key: &str,
    tag: &ETag,
    data: &[u8],
    tried: Tried,
    by: Instant,
) -> Result<ETag, Failure> {
    let offset = Tag::of(tag).map_or(0, |tag| tag.size);
    let data = bytes::Bytes::copy_from_slice(data);
    let condition = Condition::IfMatch(tag.clone());
    wait(|done| zonal.append(key, offset, data, condition, tried, by, done))
}

impl Rig {
    fn count(&self, key: &str, what: &str) -> usize {
        self.stand_in
            .landings()
            .iter()
            .filter(|landing| landing.key == key && landing.what == what)
            .count()
    }

    fn data(&self, key: &str) -> Vec<u8> {
        self.stand_in.object(key).expect("the object").data
    }

    fn clean(&self) {
        assert_eq!(self.stand_in.violations(), Vec::<String>::new());
    }
}

/// A first writing is a create on there being none: a Grows left open for
/// its appends, a Slot or a Whole finalized with its crc32c in its last
/// message; refused where an object is.
#[test]
fn a_first_writing_is_created_and_a_slot_or_whole_finalized() {
    let rig = rig();
    let zonal = client(&rig);
    for (key, shape) in [
        ("p/g", Shape::Grows),
        ("p/s", Shape::Slot),
        ("p/w", Shape::Whole),
    ] {
        let data = pattern(1, 3 * MESSAGE / 2);
        let tag = first(&zonal, key, &data, shape, Tried::First).expect("created");
        let tag = Tag::of(&tag).expect("a tag");
        let kept = rig.stand_in.object(key).expect("there");
        assert_eq!(kept.data, data);
        assert_eq!(
            (tag.size, tag.crc32c),
            (data.len() as u64, crc32c::crc32c(&data))
        );
        assert_eq!(tag.generation, kept.generation);
        assert_eq!(tag.finalized, shape != Shape::Grows, "{shape:?}");
        assert_eq!(kept.finalized, shape != Shape::Grows, "{shape:?}");
    }
    assert_eq!(
        first(&zonal, "p/g", &pattern(2, 16), Shape::Grows, Tried::First),
        Err(Failure::Refused)
    );
    assert_eq!(rig.count("p/g", "create"), 1);
    rig.clean();
}

/// Appends go on the stream the create left open, each answered once the
/// store holds it, with no open; a long one in messages each flushed.
#[test]
fn appends_go_on_the_kept_stream_and_are_answered_at_their_flush() {
    let rig = rig();
    let zonal = client(&rig);
    let mut whole = pattern(1, 8192);
    let mut tag = first(&zonal, "p/a", &whole, Shape::Grows, Tried::First).expect("created");
    for (seed, len) in [(2, 4096), (3, 3 * MESSAGE), (4, 1)] {
        let more = pattern(seed, len);
        tag = grow(&zonal, "p/a", &tag, &more, Tried::First).expect("appended");
        whole.extend_from_slice(&more);
        assert!(rig.data("p/a") == whole);
        let read = Tag::of(&tag).expect("a tag");
        assert_eq!(
            (read.size, read.crc32c),
            (whole.len() as u64, crc32c::crc32c(&whole))
        );
    }
    assert_eq!(rig.count("p/a", "open"), 0, "no open: the kept stream");
    let head = wait(|done| zonal.head("p/a", soon(), done)).expect("a head");
    assert_eq!(head, Some((whole.len() as u64, Some(tag))));
    rig.clean();
}

/// Another client appends on the tag by reading it first, then opening the
/// generation: the stream it takes is refused to the one before, whose
/// writing is lost to it from then on, unless held; a holder held reopens
/// on the tag there and goes on.
#[test]
fn a_take_over_refuses_the_writer_before_once_and_a_holder_goes_on() {
    let rig = rig();
    let before = client(&rig);
    let after = client(&rig);
    let tag = first(
        &before,
        "p/a",
        &pattern(1, 4096),
        Shape::Grows,
        Tried::First,
    )
    .expect("created");
    let taken = grow(&after, "p/a", &tag, &pattern(2, 4096), Tried::First).expect("taken over");
    assert_eq!(rig.count("p/a", "open"), 1);
    assert_eq!(
        grow(&before, "p/a", &tag, &pattern(3, 4096), Tried::First),
        Err(Failure::Refused),
        "its own stream, refused"
    );
    assert_eq!(
        grow(&before, "p/a", &taken, &pattern(3, 4096), Tried::Again),
        Err(Failure::Refused),
        "lost: refused without an open"
    );
    assert_eq!(rig.count("p/a", "open"), 1);
    let held = grow(&before, "p/a", &taken, &pattern(3, 4096), Tried::Held).expect("held");
    assert_eq!(rig.count("p/a", "open"), 2);
    assert!(rig.data("p/a") == [pattern(1, 4096), pattern(2, 4096), pattern(3, 4096)].concat());
    assert_eq!(Tag::of(&held).map(|tag| tag.size), Some(12288));
    rig.clean();
}

/// A tag no longer the writing's costs a read, not the holder's stream: no
/// open is asked, and the holder goes on. A first try never takes another's
/// bytes for its own, even the same ones.
#[test]
fn a_stale_tag_costs_a_read_not_the_holders_stream() {
    let rig = rig();
    let holder = client(&rig);
    let stale_one = client(&rig);
    let stale = first(
        &holder,
        "p/a",
        &pattern(1, 4096),
        Shape::Grows,
        Tried::First,
    )
    .expect("created");
    let now = grow(&holder, "p/a", &stale, &pattern(2, 4096), Tried::First).expect("appended");
    assert_eq!(
        grow(&stale_one, "p/a", &stale, &pattern(9, 4096), Tried::First),
        Err(Failure::Refused)
    );
    let other = client(&rig);
    assert_eq!(
        grow(&other, "p/a", &stale, &pattern(2, 4096), Tried::First),
        Err(Failure::Refused),
        "the same bytes another wrote are not this first try's"
    );
    assert_eq!(rig.count("p/a", "open"), 0, "no open");
    grow(&holder, "p/a", &now, &pattern(3, 4096), Tried::First).expect("the holder goes on");
    assert_eq!(rig.count("p/a", "open"), 0);
    rig.clean();
}

/// A stream cut after a flush: what landed is read back and found to be the
/// start of the bytes; the rest is written on a stream opened again, or
/// nothing more is asked where all of it landed.
#[test]
fn a_cut_stream_is_settled_by_reading_back_and_written_once() {
    for flush_lands in [false, true] {
        let rig = rig();
        let zonal = client(&rig);
        rig.stand_in.switch(|switches| {
            switches.cut = Some(Cut {
                after: 2,
                flush_lands,
            });
        });
        let data = pattern(1, MESSAGE + 4096);
        let tag = first(&zonal, "p/a", &data, Shape::Grows, Tried::First).expect("written");
        assert!(rig.data("p/a") == data, "once");
        assert_eq!(Tag::of(&tag).map(|tag| tag.size), Some(data.len() as u64));
        assert_eq!(
            rig.count("p/a", "open"),
            usize::from(!flush_lands),
            "{flush_lands}"
        );
        assert_eq!(rig.count("p/a", "create"), 1);
        assert_eq!(
            wait(|done| zonal.head("p/a", soon(), done)).expect("a head"),
            Some((data.len() as u64, Some(tag)))
        );
        rig.clean();
    }
}

/// Asked again after a try that may have landed: an object holding these
/// bytes is taken as this write's, answered with its tag; one holding others
/// is refused.
#[test]
fn a_try_asked_again_is_settled_as_ours_only_on_its_bytes() {
    let rig = rig();
    let zonal = client(&rig);
    let created = rig.put("p/a", &pattern(1, 4096), false);
    let tag = first(&zonal, "p/a", &pattern(1, 4096), Shape::Grows, Tried::Again).expect("ours");
    assert_eq!(tag, tag_of(&created));
    rig.put("p/b", &pattern(1, 4096), false);
    assert_eq!(
        first(&zonal, "p/b", &pattern(2, 4096), Shape::Grows, Tried::Again),
        Err(Failure::Refused)
    );
    rig.append("p/a", created.generation, 4096, &pattern(2, 4096));
    let grown = grow(&zonal, "p/a", &tag, &pattern(2, 4096), Tried::Again).expect("landed: ours");
    assert_eq!(Tag::of(&grown).map(|tag| tag.size), Some(8192));
    assert!(rig.data("p/a") == [pattern(1, 4096), pattern(2, 4096)].concat());
    rig.append("p/a", created.generation, 8192, &pattern(3, 4096));
    assert_eq!(
        grow(&zonal, "p/a", &grown, &pattern(4, 4096), Tried::Again),
        Err(Failure::Refused),
        "another's bytes"
    );
    rig.clean();
}

/// Opens of a writing spent for the window: the open is asked again until
/// the deadline, Throttled, and nothing lands.
#[test]
fn an_open_past_the_window_s_count_is_throttled_and_lands_nothing() {
    let rig = rig();
    let holder = client(&rig);
    let tag = first(
        &holder,
        "p/a",
        &pattern(1, 4096),
        Shape::Grows,
        Tried::First,
    )
    .expect("created");
    rig.stand_in
        .switch(|switches| switches.mutations = Some((1, Duration::from_secs(60))));
    let other = client(&rig);
    let taken = grow(&other, "p/a", &tag, &pattern(2, 4096), Tried::First).expect("one open");
    let third = client(&rig);
    let asked = Instant::now();
    assert_eq!(
        grow_by(
            &third,
            "p/a",
            &taken,
            &pattern(3, 4096),
            Tried::First,
            asked + Duration::from_millis(800)
        ),
        Err(Failure::Throttled)
    );
    assert!(asked.elapsed() < Duration::from_secs(3));
    assert_eq!(rig.data("p/a").len(), 8192, "nothing landed");
    rig.clean();
}

/// A stream the store dropped idle: the append on it is cut, settled by
/// reading back, and written on a stream opened again.
#[test]
fn an_append_on_a_stream_dropped_idle_goes_on_a_new_one() {
    let rig = rig();
    let zonal = client(&rig);
    rig.stand_in
        .switch(|switches| switches.idle = Some(Duration::from_millis(100)));
    let tag = first(&zonal, "p/a", &pattern(1, 4096), Shape::Grows, Tried::First).expect("created");
    std::thread::sleep(Duration::from_millis(300));
    grow(&zonal, "p/a", &tag, &pattern(2, 4096), Tried::First).expect("appended");
    assert!(rig.data("p/a") == [pattern(1, 4096), pattern(2, 4096)].concat());
    assert_eq!(rig.count("p/a", "open"), 1);
    rig.clean();
}

/// A client closes its own streams idle past `stream_idle`: the next append
/// opens the writing again.
#[test]
fn a_stream_idle_past_its_time_is_closed_by_the_client() {
    let rig = rig();
    let zonal = client_with(
        &rig,
        Settings {
            stream_idle: Duration::from_millis(200),
            ..Settings::default()
        },
    );
    let tag = first(&zonal, "p/a", &pattern(1, 4096), Shape::Grows, Tried::First).expect("created");
    std::thread::sleep(Duration::from_millis(500));
    grow(&zonal, "p/a", &tag, &pattern(2, 4096), Tried::First).expect("appended");
    assert_eq!(rig.count("p/a", "open"), 1, "opened again");
    rig.clean();
}

/// A store that redirects a first open: asked again once with its routing
/// token, kept for every open after.
#[test]
fn a_redirected_open_is_asked_again_with_its_routing_token() {
    let rig = rig();
    rig.stand_in.switch(|switches| switches.redirect = true);
    let zonal = client(&rig);
    let tag = first(&zonal, "p/a", &pattern(1, 4096), Shape::Grows, Tried::First).expect("created");
    let other = client(&rig);
    grow(&other, "p/a", &tag, &pattern(2, 4096), Tried::First).expect("appended");
    assert!(rig.data("p/a") == [pattern(1, 4096), pattern(2, 4096)].concat());
    rig.clean();
}

/// A write cut on every try until its deadline fails, and its key is not
/// settled until what it sent can no longer land; one that is answered
/// settles it.
#[test]
fn a_write_cut_to_its_deadline_leaves_its_key_unsettled_a_while() {
    let rig = rig();
    let zonal = client(&rig);
    rig.stand_in.switch(|switches| {
        switches.cut = Some(Cut {
            after: 1,
            flush_lands: false,
        });
    });
    let data = bytes::Bytes::from(pattern(1, 4096));
    let failed = wait(|done| {
        zonal.write(
            "p/a",
            data,
            Condition::IfAbsent,
            Tried::First,
            Shape::Grows,
            Instant::now() + Duration::from_millis(600),
            done,
        )
    });
    assert!(
        matches!(failed, Err(Failure::Gone(_) | Failure::Late)),
        "{failed:?}"
    );
    let settled = zonal.settled_by("p/a").expect("not settled yet");
    assert!(settled > Instant::now() + Duration::from_secs(4));
    rig.stand_in.switch(|switches| switches.cut = None);
    first(&zonal, "p/a", &pattern(1, 4096), Shape::Grows, Tried::Again).expect("settled as ours");
    assert_eq!(zonal.settled_by("p/a"), None);
    rig.clean();
}

/// A connection carries about 100 streams and makes the rest wait without a
/// word: kept write streams past that go on connections opened beside it,
/// and reads on connections of their own, so that none waits.
#[test]
fn streams_past_a_connection_s_share_go_on_another_and_reads_apart() {
    let rig = rig_with(|switches| switches.streams = Some(100));
    let zonal = client(&rig);
    let kept = 2 * lanes::STREAMS + 20;
    for at in 0..kept {
        let key = format!("p/{at:04}");
        let by = Instant::now() + Duration::from_secs(3);
        let data = bytes::Bytes::from(pattern(1, 16));
        let written = wait(|done| {
            zonal.write(
                &key,
                data,
                Condition::IfAbsent,
                Tried::First,
                Shape::Grows,
                by,
                done,
            )
        });
        assert!(written.is_ok(), "{key}: {written:?}");
    }
    assert_eq!(zonal.inner.write_lanes.count(), 3, "90 streams each");
    for at in 0..50 {
        let key = format!("p/{at:04}");
        let head = wait(|done| zonal.head(&key, soon(), done)).expect("a head");
        assert!(head.is_some());
    }
    assert_eq!(zonal.inner.reads.count(), 1, "reads apart, none kept");
    let traffic = zonal.traffic().expect("counted");
    assert_eq!(traffic.opened, 4);
    assert_eq!(traffic.sent, 16 * kept as u64);
    assert!(traffic.requests >= (kept + 50) as u64);
    rig.clean();
}

/// A routing parameter's value is sent percent-encoded, as Google's own
/// clients send it.
#[test]
fn a_routing_parameter_is_percent_encoded() {
    assert_eq!(
        encoded("projects/_/buckets/pool-a.b~c"),
        "projects%2F_%2Fbuckets%2Fpool-a.b~c"
    );
    assert_eq!(encoded("a b&c=d"), "a%20b%26c%3Dd");
}

/// A writing finalized since at the same length and crc32c is the same
/// bytes: a read on its tag before the finish reads it.
#[test]
fn a_read_on_a_tag_takes_the_same_bytes_finalized_since() {
    let rig = rig();
    let zonal = client(&rig);
    let content = pattern(1, 4096);
    let tag = first(&zonal, "p/a", &content, Shape::Grows, Tried::First).expect("created");
    let finished = Tag::of(&tag).expect("a tag");
    rig.runtime.block_on(async {
        let (sent, asked) = channel::channel(4);
        sent.send(BidiWriteObjectRequest {
            first_message: Some(FirstMessage::AppendObjectSpec(AppendObjectSpec {
                bucket: BUCKET.to_owned(),
                object: String::from("p/a"),
                generation: finished.generation,
                ..AppendObjectSpec::default()
            })),
            ..BidiWriteObjectRequest::default()
        })
        .await
        .expect("taken");
        sent.send(BidiWriteObjectRequest {
            write_offset: 4096,
            finish_write: true,
            ..BidiWriteObjectRequest::default()
        })
        .await
        .expect("taken");
        let mut answers = rig
            .raw
            .clone()
            .bidi_write_object(ReceiverStream::new(asked))
            .await
            .expect("opened")
            .into_inner();
        while answers.message().await.ok().flatten().is_some() {}
    });
    assert!(
        rig.stand_in
            .object("p/a")
            .is_some_and(|kept| kept.finalized)
    );
    let (read, found) = wait(|done| zonal.read_if("p/a", 0, vec![0; 4096], tag, soon(), done))
        .expect("the same bytes");
    assert_eq!(found, Read::Bytes(4096));
    assert!(read == content);
}

/// The tries asked again are counted by why.
#[test]
fn tries_asked_again_are_counted_by_why() {
    let rig = rig();
    let zonal = client(&rig);
    rig.stand_in.switch(|switches| switches.exhausted = 1000);
    let _ = wait(|done| zonal.head("p/a", Instant::now() + Duration::from_millis(300), done));
    let retried = zonal.retried().expect("counted");
    assert!(retried.slowed >= 2, "{retried:?}");
    assert_eq!(retried.connection, 0);
}
