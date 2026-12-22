//! The zonal stand-in answers as the real zonal bucket was seen to answer on
//! 20 December 2026, through the client generated from Google's protocol.

use std::net::SocketAddr;
use std::time::Duration;

use prost::Message;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::codegen::InterceptedService;
use tonic::transport::Channel;
use tonic::{Code, Status, Streaming};
use virtax_bucket::google::rpc::{ErrorInfo, Status as Detailed};
use virtax_bucket::google::storage::v2::{
    self as storage, AppendObjectSpec, BidiReadObjectRequest, BidiReadObjectSpec,
    BidiWriteObjectRequest, BidiWriteObjectResponse, ChecksummedData, ObjectChecksums, ReadRange,
    WriteObjectSpec, bidi_write_object_request::Data, bidi_write_object_request::FirstMessage,
    bidi_write_object_response::WriteStatus, storage_client::StorageClient,
};
use virtax_bucket_store::zonal::{BUCKET, Cut, ROUTE, Zonal};

/// A client of the store's protocol that sends the routing header on every
/// request that does not carry its own, as every client of the store does.
type Client = StorageClient<InterceptedService<Channel, Params>>;
type Params = fn(tonic::Request<()>) -> Result<tonic::Request<()>, Status>;

fn params(mut request: tonic::Request<()>) -> Result<tonic::Request<()>, Status> {
    if request.metadata().get("x-goog-request-params").is_none() {
        let value = format!("bucket={BUCKET}")
            .parse()
            .map_err(|_| Status::internal("a header"))?;
        request
            .metadata_mut()
            .insert("x-goog-request-params", value);
    }
    Ok(request)
}

async fn served(zonal: &Zonal) -> Client {
    let (at, task): (SocketAddr, _) = zonal.serve().await.expect("the stand-in serves");
    std::mem::forget(task);
    let channel = Channel::from_shared(format!("http://{at}"))
        .expect("an address")
        .connect()
        .await
        .expect("a connection");
    StorageClient::with_interceptor(channel, params as Params)
}

fn reason(status: &Status) -> Option<String> {
    Detailed::decode(status.details())
        .ok()?
        .details
        .iter()
        .find_map(|detail| ErrorInfo::decode(detail.value.as_slice()).ok())
        .map(|info| info.reason)
}

/// One write stream, as a client keeps it.
struct Writer {
    sent: mpsc::Sender<BidiWriteObjectRequest>,
    answers: Streaming<BidiWriteObjectResponse>,
}

fn data(content: &[u8]) -> Option<Data> {
    Some(Data::ChecksummedData(ChecksummedData {
        content: content.to_vec(),
        crc32c: Some(crc32c::crc32c(content)),
    }))
}

impl Writer {
    async fn begin(
        client: &mut Client,
        first: FirstMessage,
        routed: bool,
    ) -> Result<(Self, storage::Object), Status> {
        let (sent, asked) = mpsc::channel(16);
        sent.send(BidiWriteObjectRequest {
            first_message: Some(first),
            ..BidiWriteObjectRequest::default()
        })
        .await
        .expect("the stream takes it");
        let mut request = tonic::Request::new(ReceiverStream::new(asked));
        let params = match routed {
            true => format!("bucket={BUCKET}&routing_token={ROUTE}"),
            false => format!("bucket={BUCKET}"),
        };
        request.metadata_mut().insert(
            "x-goog-request-params",
            params.parse().expect("a header value"),
        );
        let mut answers = client.bidi_write_object(request).await?.into_inner();
        let answer = answers.message().await?.expect("an answer to the open");
        match answer.write_status {
            Some(WriteStatus::Resource(object)) => Ok((Self { sent, answers }, object)),
            other => panic!("an open answers its object, not {other:?}"),
        }
    }

    async fn create(
        client: &mut Client,
        key: &str,
        if_generation_match: Option<i64>,
    ) -> Result<(Self, storage::Object), Status> {
        let spec = WriteObjectSpec {
            resource: Some(storage::Object {
                name: key.to_owned(),
                bucket: BUCKET.to_owned(),
                ..storage::Object::default()
            }),
            if_generation_match,
            appendable: Some(true),
            ..WriteObjectSpec::default()
        };
        Self::begin(client, FirstMessage::WriteObjectSpec(spec), false).await
    }

    async fn open(
        client: &mut Client,
        key: &str,
        generation: i64,
    ) -> Result<(Self, storage::Object), Status> {
        let spec = AppendObjectSpec {
            bucket: BUCKET.to_owned(),
            object: key.to_owned(),
            generation,
            ..AppendObjectSpec::default()
        };
        Self::begin(client, FirstMessage::AppendObjectSpec(spec), false).await
    }

    /// Sends `content` at `offset`, unflushed.
    async fn send(&self, offset: u64, content: &[u8]) {
        let _ = self
            .sent
            .send(BidiWriteObjectRequest {
                write_offset: offset as i64,
                data: data(content),
                ..BidiWriteObjectRequest::default()
            })
            .await;
    }

    /// Sends `content` at `offset`, flushed, and answers what the store has.
    async fn append(&mut self, offset: u64, content: &[u8]) -> Result<i64, Status> {
        let _ = self
            .sent
            .send(BidiWriteObjectRequest {
                write_offset: offset as i64,
                data: data(content),
                flush: true,
                state_lookup: true,
                ..BidiWriteObjectRequest::default()
            })
            .await;
        self.persisted().await
    }

    async fn lookup(&mut self) -> Result<i64, Status> {
        let _ = self
            .sent
            .send(BidiWriteObjectRequest {
                state_lookup: true,
                ..BidiWriteObjectRequest::default()
            })
            .await;
        self.persisted().await
    }

    async fn persisted(&mut self) -> Result<i64, Status> {
        match self
            .answers
            .message()
            .await?
            .and_then(|answer| answer.write_status)
        {
            Some(WriteStatus::PersistedSize(size)) => Ok(size),
            other => Err(Status::unknown(format!("no size: {other:?}"))),
        }
    }

    async fn finish(
        &mut self,
        offset: u64,
        crc32c: Option<u32>,
    ) -> Result<storage::Object, Status> {
        let _ = self
            .sent
            .send(BidiWriteObjectRequest {
                write_offset: offset as i64,
                finish_write: true,
                object_checksums: Some(ObjectChecksums {
                    crc32c,
                    ..ObjectChecksums::default()
                }),
                ..BidiWriteObjectRequest::default()
            })
            .await;
        match self
            .answers
            .message()
            .await?
            .and_then(|answer| answer.write_status)
        {
            Some(WriteStatus::Resource(object)) => Ok(object),
            other => Err(Status::unknown(format!("no object: {other:?}"))),
        }
    }
}

/// The object's size and its bytes `[from, from + len)` by a new read stream.
async fn read(
    client: &mut Client,
    key: &str,
    generation: i64,
    from: i64,
    len: i64,
) -> Result<(i64, Vec<u8>), Status> {
    let first = BidiReadObjectRequest {
        read_object_spec: Some(BidiReadObjectSpec {
            bucket: BUCKET.to_owned(),
            object: key.to_owned(),
            generation,
            ..BidiReadObjectSpec::default()
        }),
        read_ranges: vec![ReadRange {
            read_offset: from,
            read_length: len,
            read_id: 1,
        }],
    };
    let mut answers = client
        .bidi_read_object(tokio_stream::iter(vec![first]))
        .await?
        .into_inner();
    let answer = answers.message().await?.expect("an answer");
    let size = answer.metadata.map_or(-1, |object| object.size);
    let bytes = answer
        .object_data_ranges
        .into_iter()
        .flat_map(|range| {
            range
                .checksummed_data
                .map(|data| data.content.to_vec())
                .unwrap_or_default()
        })
        .collect();
    Ok((size, bytes))
}

fn block(seed: u8) -> Vec<u8> {
    vec![seed; 4096]
}

#[tokio::test]
async fn a_create_on_none_is_taken_once_and_its_object_is_there_empty_until_a_flush() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut first, made) = Writer::create(&mut client, "a", Some(0))
        .await
        .expect("made");
    assert_eq!(made.size, 0);
    let again = Writer::create(&mut client, "a", Some(0))
        .await
        .map(drop)
        .expect_err("refused");
    assert_eq!(again.code(), Code::FailedPrecondition);
    assert_eq!(read(&mut client, "a", 0, 0, 0).await.expect("read").0, 0);
    first.send(0, &block(1)).await;
    assert_eq!(
        first.lookup().await.expect("a lookup"),
        0,
        "not flushed: not there"
    );
    assert_eq!(first.append(4096, &block(2)).await.expect("flushed"), 8192);
    let (size, bytes) = read(&mut client, "a", made.generation, 0, 0)
        .await
        .expect("read");
    assert_eq!(size, 8192);
    assert_eq!(bytes, [block(1), block(2)].concat());
    let mut racing = Vec::new();
    for _ in 0..16 {
        let mut client = client.clone();
        racing.push(tokio::spawn(async move {
            Writer::create(&mut client, "race", Some(0)).await.is_ok()
        }));
    }
    let mut taken = 0;
    for racer in racing {
        taken += usize::from(racer.await.expect("a racer"));
    }
    assert_eq!(taken, 1, "one of sixteen creators");
}

#[tokio::test]
async fn a_second_opener_takes_the_stream_and_the_first_one_s_unflushed_bytes_never_land() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "t", Some(0))
        .await
        .expect("made");
    assert_eq!(a.append(0, &block(1)).await.expect("appended"), 4096);
    a.send(4096, &block(2)).await;
    let (mut b, opened) = Writer::open(&mut client, "t", made.generation)
        .await
        .expect("taken");
    assert_eq!(opened.size, 4096);
    let refused = a
        .append(8192, &block(3))
        .await
        .map(drop)
        .expect_err("refused");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert_eq!(
        reason(&refused).as_deref(),
        Some("GRPC_APPENDABLE_OBJECT_NOT_EXCLUSIVE_WRITER")
    );
    assert_eq!(b.append(4096, &block(4)).await.expect("appended"), 8192);
    assert_eq!(
        zonal.object("t").expect("there").data,
        [block(1), block(4)].concat()
    );
    // And back: the reopen is always taken, and the other is refused in turn.
    let (mut a, _) = Writer::open(&mut client, "t", made.generation)
        .await
        .expect("taken back");
    assert!(b.append(8192, &block(5)).await.is_err());
    assert_eq!(a.append(8192, &block(6)).await.expect("appended"), 12288);
}

#[tokio::test]
async fn a_stream_opened_on_a_generation_writes_first_at_exactly_the_object_s_size() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "o", Some(0))
        .await
        .expect("made");
    for at in 0..3u8 {
        a.append(u64::from(at) * 4096, &block(at))
            .await
            .expect("appended");
    }
    for (offset, content) in [(16384, block(9)), (8192, block(9)), (8192, block(2))] {
        let (mut b, _) = Writer::open(&mut client, "o", made.generation)
            .await
            .expect("open");
        let refused = b
            .append(offset, &content)
            .await
            .map(drop)
            .expect_err("refused");
        assert_eq!(refused.code(), Code::OutOfRange, "at {offset}");
        assert_eq!(
            reason(&refused).as_deref(),
            Some("GRPC_APPENDABLE_OBJECT_INVALID_WRITE_OFFSET")
        );
        assert!(refused.message().contains("current size '12288'"));
    }
    let (mut b, _) = Writer::open(&mut client, "o", made.generation)
        .await
        .expect("open");
    assert_eq!(b.append(12288, &block(3)).await.expect("at the end"), 16384);
    let refused = b
        .append(12288, &block(3))
        .await
        .map(drop)
        .expect_err("the same again");
    assert_eq!(refused.code(), Code::OutOfRange);
}

#[tokio::test]
async fn a_write_handle_is_refused_and_said() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (_, made) = Writer::create(&mut client, "h", Some(0))
        .await
        .expect("made");
    let spec = AppendObjectSpec {
        bucket: BUCKET.to_owned(),
        object: String::from("h"),
        generation: made.generation,
        write_handle: Some(storage::BidiWriteHandle {
            handle: b"any".to_vec(),
        }),
        ..AppendObjectSpec::default()
    };
    assert!(
        Writer::begin(&mut client, FirstMessage::AppendObjectSpec(spec), false)
            .await
            .is_err()
    );
    assert_eq!(zonal.violations().len(), 1);
}

#[tokio::test]
async fn a_create_or_a_delete_on_the_generation_is_taken_while_another_appends_to_it() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "w", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    let stale = Writer::create(&mut client, "w", Some(made.generation + 7)).await;
    assert_eq!(
        stale.map(drop).expect_err("refused").code(),
        Code::FailedPrecondition
    );
    let (_, again) = Writer::create(&mut client, "w", Some(made.generation))
        .await
        .expect("taken over the appender");
    assert_ne!(again.generation, made.generation);
    assert_eq!(again.size, 0, "there, empty, from its open");
    assert_eq!(
        a.append(4096, &block(2))
            .await
            .map(drop)
            .expect_err("refused")
            .code(),
        Code::Internal
    );
    let gone = Writer::open(&mut client, "w", made.generation)
        .await
        .map(drop)
        .expect_err("gone");
    assert_eq!(gone.code(), Code::NotFound);
    let (mut b, _) = Writer::open(&mut client, "w", again.generation)
        .await
        .expect("open");
    b.append(0, &block(3)).await.expect("appended");
    let delete = |generation| storage::DeleteObjectRequest {
        bucket: BUCKET.to_owned(),
        object: String::from("w"),
        if_generation_match: Some(generation),
        ..storage::DeleteObjectRequest::default()
    };
    let stale = client.delete_object(delete(made.generation)).await;
    assert_eq!(
        stale.map(drop).expect_err("refused").code(),
        Code::FailedPrecondition
    );
    client
        .delete_object(delete(again.generation))
        .await
        .expect("deleted under the appender");
    assert_eq!(
        b.append(4096, &block(4))
            .await
            .map(drop)
            .expect_err("refused")
            .code(),
        Code::Internal
    );
    assert!(zonal.object("w").is_none());
}

#[tokio::test]
async fn a_finish_ends_the_object_at_its_size_checked_by_its_crc_alone() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "f", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    let wrong = a
        .finish(4096, Some(1))
        .await
        .map(drop)
        .expect_err("refused");
    assert_eq!(wrong.code(), Code::InvalidArgument);
    assert!(wrong.message().contains("Object crc32c mismatch"));
    let (b, opened) = Writer::open(&mut client, "f", made.generation)
        .await
        .expect("still open to a stream");
    assert_eq!(
        opened.checksums.and_then(|sums| sums.crc32c),
        Some(crc32c::crc32c(&block(1))),
        "an open answers the whole object's crc32c"
    );
    drop(b);
    // The offset is not looked at: a finish at 0 ends it at 4096.
    let (mut c, _) = Writer::open(&mut client, "f", made.generation)
        .await
        .expect("open");
    let done = c
        .finish(0, Some(crc32c::crc32c(&block(1))))
        .await
        .expect("finalized");
    assert!(done.finalize_time.is_some());
    assert_eq!(done.size, 4096);
    let refused = Writer::open(&mut client, "f", made.generation)
        .await
        .map(drop)
        .expect_err("refused");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert!(refused.message().contains("already been finalized"));
}

#[tokio::test]
async fn ten_opens_of_an_object_a_window_beside_its_create_and_other_names_go_on() {
    let zonal = Zonal::new();
    // A window no test straddles by chance.
    zonal.switch(|switches| switches.mutations = Some((10, Duration::from_secs(3600))));
    let mut client = served(&zonal).await;
    let (_, made) = Writer::create(&mut client, "n", Some(0))
        .await
        .expect("made");
    for _ in 0..10 {
        Writer::open(&mut client, "n", made.generation)
            .await
            .expect("open");
    }
    let refused = Writer::open(&mut client, "n", made.generation)
        .await
        .map(drop)
        .expect_err("limited");
    assert_eq!(refused.code(), Code::ResourceExhausted);
    assert!(
        refused
            .message()
            .contains("rate limit for object mutation operations")
    );
    Writer::create(&mut client, "other", Some(0))
        .await
        .expect("another name");
    zonal.advance(Duration::from_secs(3600));
    Writer::open(&mut client, "n", made.generation)
        .await
        .expect("the next window");
}

#[tokio::test]
async fn a_first_open_is_redirected_and_taken_with_the_routing_token() {
    let zonal = Zonal::new();
    zonal.switch(|switches| switches.redirect = true);
    let mut client = served(&zonal).await;
    let spec = WriteObjectSpec {
        resource: Some(storage::Object {
            name: String::from("r"),
            bucket: BUCKET.to_owned(),
            ..storage::Object::default()
        }),
        if_generation_match: Some(0),
        appendable: Some(true),
        ..WriteObjectSpec::default()
    };
    let redirected = Writer::begin(
        &mut client,
        FirstMessage::WriteObjectSpec(spec.clone()),
        false,
    )
    .await
    .map(drop)
    .expect_err("redirected");
    assert_eq!(redirected.code(), Code::Aborted);
    let detail = Detailed::decode(redirected.details()).expect("details");
    let redirect =
        storage::BidiWriteObjectRedirectedError::decode(detail.details[0].value.as_slice())
            .expect("a redirect");
    assert_eq!(redirect.routing_token.as_deref(), Some(ROUTE));
    // As the store gave every redirect: a token alone.
    assert_eq!((redirect.write_handle, redirect.generation), (None, None));
    assert_eq!(
        redirected.message(),
        "The object is not available from this location."
    );
    let (_, made) = Writer::begin(&mut client, FirstMessage::WriteObjectSpec(spec), true)
        .await
        .expect("routed");
    let spec = AppendObjectSpec {
        bucket: BUCKET.to_owned(),
        object: String::from("r"),
        generation: made.generation,
        routing_token: Some(ROUTE.to_owned()),
        ..AppendObjectSpec::default()
    };
    Writer::begin(&mut client, FirstMessage::AppendObjectSpec(spec), false)
        .await
        .expect("routed by the spec's token");
}

#[tokio::test]
async fn a_cut_stream_s_flush_lands_or_not_and_a_reopen_says_which() {
    for flush_lands in [true, false] {
        let zonal = Zonal::new();
        let mut client = served(&zonal).await;
        let (mut a, made) = Writer::create(&mut client, "c", Some(0))
            .await
            .expect("made");
        a.append(0, &block(1)).await.expect("appended");
        zonal.switch(|switches| {
            switches.cut = Some(Cut {
                after: 2,
                flush_lands,
            });
        });
        let cut = a.append(4096, &block(2)).await.map(drop).expect_err("cut");
        assert_eq!(cut.code(), Code::Unavailable);
        zonal.switch(|switches| switches.cut = None);
        let (_, opened) = Writer::open(&mut client, "c", made.generation)
            .await
            .expect("open");
        assert_eq!(opened.size, if flush_lands { 8192 } else { 4096 });
    }
}

#[tokio::test]
async fn an_idle_stream_is_gone_at_its_next_message() {
    let zonal = Zonal::new();
    zonal.switch(|switches| switches.idle = Some(Duration::from_millis(50)));
    let mut client = served(&zonal).await;
    let (mut a, _) = Writer::create(&mut client, "i", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let gone = a.append(4096, &block(2)).await.map(drop).expect_err("gone");
    assert_eq!(gone.code(), Code::Internal);
    assert!(gone.message().contains("Stream removed"));
}

#[tokio::test]
async fn reads_by_range_by_generation_and_past_the_end() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "r", Some(0))
        .await
        .expect("made");
    a.append(0, &[block(1), block(2)].concat())
        .await
        .expect("appended");
    let (_, part) = read(&mut client, "r", made.generation, 4000, 200)
        .await
        .expect("a range");
    assert_eq!(part, [vec![1; 96], vec![2; 104]].concat());
    let (_, tail) = read(&mut client, "r", 0, 8000, 1000)
        .await
        .expect("across the end");
    assert_eq!(tail, vec![2; 192]);
    let past = read(&mut client, "r", 0, 8193, 1)
        .await
        .map(drop)
        .expect_err("past the end");
    assert_eq!(past.code(), Code::OutOfRange);
    let stale = read(&mut client, "r", made.generation + 1, 0, 1)
        .await
        .map(drop)
        .expect_err("stale");
    assert_eq!(stale.code(), Code::NotFound);
    let none = read(&mut client, "none", 0, 0, 1)
        .await
        .map(drop)
        .expect_err("none there");
    assert_eq!(none.code(), Code::NotFound);
    let bad = a.sent.send(BidiWriteObjectRequest {
        write_offset: 8192,
        data: Some(Data::ChecksummedData(ChecksummedData {
            content: block(3),
            crc32c: Some(7),
        })),
        flush: true,
        state_lookup: true,
        ..BidiWriteObjectRequest::default()
    });
    let _ = bad.await;
    let refused = a.persisted().await.map(drop).expect_err("a wrong checksum");
    assert_eq!(refused.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn a_listing_gives_an_open_object_as_empty_and_the_bucket_says_it_is_zonal() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, _) = Writer::create(&mut client, "p/a", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    let (mut b, made) = Writer::create(&mut client, "p/b", Some(0))
        .await
        .expect("made");
    b.append(0, &block(2)).await.expect("appended");
    b.finish(4096, None).await.expect("finalized");
    Writer::create(&mut client, "q", Some(0))
        .await
        .expect("made");
    let listed = client
        .list_objects(storage::ListObjectsRequest {
            parent: BUCKET.to_owned(),
            prefix: String::from("p/"),
            ..storage::ListObjectsRequest::default()
        })
        .await
        .expect("listed")
        .into_inner();
    let names: Vec<(String, i64)> = listed
        .objects
        .into_iter()
        .map(|object| (object.name, object.size))
        .collect();
    assert_eq!(
        names,
        [(String::from("p/a"), 0), (String::from("p/b"), 4096)]
    );
    assert!(made.generation > 0);
    let bucket = client
        .get_bucket(storage::GetBucketRequest {
            name: BUCKET.to_owned(),
            ..storage::GetBucketRequest::default()
        })
        .await
        .expect("the bucket")
        .into_inner();
    assert_eq!(bucket.location_type, "zone");
    zonal.switch(|switches| switches.location_type = String::from("region"));
    let regional = client
        .get_bucket(storage::GetBucketRequest {
            name: BUCKET.to_owned(),
            ..storage::GetBucketRequest::default()
        })
        .await
        .expect("the bucket")
        .into_inner();
    assert_eq!(regional.location_type, "region");
}

#[tokio::test]
async fn a_token_asked_for_is_needed() {
    let zonal = Zonal::new();
    zonal.switch(|switches| switches.token = Some(String::from("t0k")));
    let mut client = served(&zonal).await;
    let refused = Writer::create(&mut client, "k", Some(0))
        .await
        .map(drop)
        .expect_err("refused");
    assert_eq!(refused.code(), Code::Unauthenticated);
    let mut request = tonic::Request::new(storage::GetBucketRequest {
        name: BUCKET.to_owned(),
        ..storage::GetBucketRequest::default()
    });
    request
        .metadata_mut()
        .insert("authorization", "Bearer t0k".parse().expect("a value"));
    client.get_bucket(request).await.expect("with the token");
}

#[tokio::test]
async fn each_full_mib_not_flushed_is_in_the_object_though_the_writer_s_lookup_counts_it_not() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "u", Some(0))
        .await
        .expect("made");
    for at in 0..255u64 {
        a.send(at * 4096, &block(1)).await;
    }
    assert_eq!(a.lookup().await.expect("a lookup"), 0);
    assert_eq!(
        read(&mut client, "u", 0, 0, 1).await.expect("read").0,
        0,
        "under a MiB: hidden"
    );
    a.send(255 * 4096, &block(2)).await;
    assert_eq!(
        a.lookup().await.expect("a lookup"),
        0,
        "the writer is told nothing flushed"
    );
    let (size, _) = read(&mut client, "u", made.generation, 0, 1)
        .await
        .expect("read");
    assert_eq!(size, 1 << 20, "a full MiB is shown");
    drop(a);
    let (_, opened) = Writer::open(&mut client, "u", made.generation)
        .await
        .expect("open");
    assert_eq!(opened.size, 1 << 20, "and left by a writer that went");
}

#[tokio::test]
async fn opens_are_counted_per_generation_and_what_is_refused_is_not_counted() {
    let zonal = Zonal::new();
    zonal.switch(|switches| switches.mutations = Some((10, Duration::from_secs(3600))));
    let mut client = served(&zonal).await;
    let (_, first) = Writer::create(&mut client, "g", Some(0))
        .await
        .expect("made");
    for _ in 0..20 {
        let stale = Writer::open(&mut client, "g", first.generation + 1).await;
        assert_eq!(
            stale.map(drop).expect_err("none such").code(),
            Code::NotFound
        );
    }
    for _ in 0..10 {
        Writer::open(&mut client, "g", first.generation)
            .await
            .expect("open");
    }
    let spent = Writer::open(&mut client, "g", first.generation)
        .await
        .map(drop)
        .expect_err("spent");
    assert_eq!(spent.code(), Code::ResourceExhausted);
    // A new generation of the name has opens of its own.
    let (_, second) = Writer::create(&mut client, "g", Some(first.generation))
        .await
        .expect("made again");
    Writer::open(&mut client, "g", second.generation)
        .await
        .expect("an open of the new object");
}

#[tokio::test]
async fn a_move_replaces_the_key_on_its_generation_and_breaks_the_streams_on_both() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, key) = Writer::create(&mut client, "k", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    let (mut scratch, made) = Writer::create(&mut client, "scratch/k", Some(0))
        .await
        .expect("made");
    scratch
        .append(0, &[block(2), block(3)].concat())
        .await
        .expect("appended");
    let asked = |generation| storage::MoveObjectRequest {
        bucket: BUCKET.to_owned(),
        source_object: String::from("scratch/k"),
        destination_object: String::from("k"),
        if_generation_match: Some(generation),
        ..storage::MoveObjectRequest::default()
    };
    let stale = client.move_object(asked(key.generation + 1)).await;
    assert_eq!(
        stale.map(drop).expect_err("refused").code(),
        Code::FailedPrecondition
    );
    assert_eq!(
        scratch
            .append(8192, &block(4))
            .await
            .map(drop)
            .expect_err("broken")
            .code(),
        Code::Internal,
        "a move refused on the key's condition breaks the source's stream"
    );
    let moved = client
        .move_object(asked(key.generation))
        .await
        .expect("moved")
        .into_inner();
    assert_ne!(moved.generation, key.generation);
    assert_ne!(moved.generation, made.generation);
    assert!(
        moved.finalize_time.is_none(),
        "an unfinalized source stays unfinalized"
    );
    assert_eq!(
        a.append(4096, &block(5))
            .await
            .map(drop)
            .expect_err("gone")
            .code(),
        Code::Internal
    );
    let (mut b, opened) = Writer::open(&mut client, "k", moved.generation)
        .await
        .expect("open the moved object");
    assert_eq!(opened.size, 8192);
    assert_eq!(b.append(8192, &block(6)).await.expect("appended"), 12288);
    assert!(zonal.object("scratch/k").is_none());
}

#[tokio::test]
async fn a_unary_read_of_an_open_object_s_metadata_gives_size_0() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut a, made) = Writer::create(&mut client, "s", Some(0))
        .await
        .expect("made");
    a.append(0, &block(1)).await.expect("appended");
    let asked = || storage::GetObjectRequest {
        bucket: BUCKET.to_owned(),
        object: String::from("s"),
        ..storage::GetObjectRequest::default()
    };
    let stale = client
        .get_object(asked())
        .await
        .expect("an answer")
        .into_inner();
    assert_eq!(stale.size, 0);
    assert_eq!(
        read(&mut client, "s", made.generation, 0, 1)
            .await
            .expect("read")
            .0,
        4096
    );
    drop(a);
    // The writer's close is seen when the store takes its end of stream.
    let mut size = 0;
    for _ in 0..50 {
        size = client
            .get_object(asked())
            .await
            .expect("an answer")
            .into_inner()
            .size;
        if size == 4096 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(size, 4096, "right once its writer closed");
    let (_, tail) = read(&mut client, "s", 0, -8, 0)
        .await
        .expect("from the end");
    assert_eq!(tail, vec![1; 8]);
    let (_, none) = read(&mut client, "s", 0, 4096, 16)
        .await
        .expect("at the size");
    assert!(none.is_empty());
}

/// A request with no routing header is refused as the store refused each
/// call of it on 21 December 2026, a read stream and a listing alike.
#[tokio::test]
async fn a_request_without_the_routing_header_is_refused_as_the_store_refuses_it() {
    let zonal = Zonal::new();
    let (at, task): (SocketAddr, _) = zonal.serve().await.expect("the stand-in serves");
    std::mem::forget(task);
    let channel = Channel::from_shared(format!("http://{at}"))
        .expect("an address")
        .connect()
        .await
        .expect("a connection");
    let mut bare = StorageClient::new(channel);
    let listed = bare
        .list_objects(storage::ListObjectsRequest {
            parent: BUCKET.to_owned(),
            ..storage::ListObjectsRequest::default()
        })
        .await
        .map(drop)
        .expect_err("refused");
    let first = BidiReadObjectRequest {
        read_object_spec: Some(BidiReadObjectSpec {
            bucket: BUCKET.to_owned(),
            object: String::from("a"),
            ..BidiReadObjectSpec::default()
        }),
        read_ranges: Vec::new(),
    };
    let read = bare
        .bidi_read_object(tokio_stream::iter(vec![first]))
        .await
        .map(drop)
        .expect_err("refused");
    for status in [listed, read] {
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(
            reason(&status).as_deref(),
            Some("GRPC_INVALID_X_GOOG_REQUEST_PARAMS")
        );
    }
}

/// Moves onto one key: ten at once, then two and a half a second, as
/// measured; past that, refused with no RetryInfo, and nothing moved.
#[tokio::test]
async fn moves_onto_a_key_are_held_to_ten_at_once_then_two_and_a_half_a_second() {
    let zonal = Zonal::new();
    zonal.switch(|switches| switches.mutations = Some((1000, Duration::from_secs(10))));
    let mut client = served(&zonal).await;
    // The scratches made first, so that the moves come back to back.
    let mut made = Vec::new();
    for n in 0..12 {
        let scratch = format!("scratch-{n}");
        let (mut writer, object) = Writer::create(&mut client, &scratch, Some(0))
            .await
            .expect("made");
        writer.append(0, &block(1)).await.expect("appended");
        made.push((scratch, object.generation));
    }
    let moved = |n: usize| {
        let mut client = client.clone();
        let (scratch, generation) = made[n].clone();
        async move {
            client
                .move_object(storage::MoveObjectRequest {
                    bucket: BUCKET.to_owned(),
                    source_object: scratch,
                    destination_object: String::from("k"),
                    if_source_generation_match: Some(generation),
                    ..storage::MoveObjectRequest::default()
                })
                .await
        }
    };
    for n in 0..10 {
        moved(n).await.expect("within the first ten");
    }
    let refused = moved(10).await.map(drop).expect_err("the eleventh");
    assert_eq!(refused.code(), Code::ResourceExhausted);
    assert!(
        Detailed::decode(refused.details()).map_or(true, |detail| detail.details.is_empty()),
        "no RetryInfo"
    );
    tokio::time::sleep(Duration::from_millis(450)).await;
    moved(11).await.expect("one more after 0.4 s");
}

/// A read stream answered INTERNAL, as a read by name was at about one move
/// in four: once, then read.
#[tokio::test]
async fn a_read_stream_may_be_answered_internal_once() {
    let zonal = Zonal::new();
    let mut client = served(&zonal).await;
    let (mut writer, _) = Writer::create(&mut client, "a", Some(0))
        .await
        .expect("made");
    writer.append(0, &block(1)).await.expect("appended");
    zonal.switch(|switches| switches.internal_reads = 1);
    let failed = read(&mut client, "a", 0, 0, 4096)
        .await
        .map(drop)
        .expect_err("internal");
    assert_eq!(failed.code(), Code::Internal);
    assert_eq!(
        read(&mut client, "a", 0, 0, 4096).await.expect("read").1,
        block(1)
    );
}
