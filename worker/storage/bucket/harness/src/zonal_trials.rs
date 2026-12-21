//! The questions a zonal bucket answers that its stand-in can only guess,
//! asked of a real one: one line per answer, with a monotonic time.
//!
//! - Q0: the zonal client's own calls (a first writing of each shape,
//!   appends, a whole write over a Whole, a HEAD, a read, deletes), with
//!   what each answered and how long it took.
//! - Q1: the routing header, sent percent-encoded (as this client sends
//!   it), raw, and not at all, on a create, an open, a read stream, a
//!   listing and a delete.
//! - Q2: a key read by name while scratch objects are moved onto it every
//!   100 ms: every answer that is not the data, and the longest run of
//!   them.
//! - Q3: whether a read stream's description carries its crc32c: at size 0
//!   after a create, after bytes are flushed, while a flush is on its way,
//!   after a take-over.
//! - Q4: a 2 MiB first write in messages of 512 KiB, each flushed, the last
//!   asking the size held: every response.
//! - Q5: the same, the last finishing the object: every response.
//!
//! The asks of Q1 to Q5 go by the store's protocol on a connection made as
//! the zonal client makes its own (its TLS, its HTTP/2), with its token;
//! Q0 by the client itself. Everything made goes under the prefix and is
//! deleted at the end, a failure's end too; what cannot be deleted is said.
//! The token is never written anywhere.

use std::collections::BTreeSet;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use prost::Message;
use tokio::sync::mpsc;
use tonic::transport::Channel;
use tonic::{Code, Status, Streaming};
use virtax_bucket::google::rpc::{ErrorInfo, RetryInfo, Status as Detailed};
use virtax_bucket::google::storage::v2::{
    self as storage, AppendObjectSpec, BidiReadObjectRedirectedError, BidiReadObjectRequest,
    BidiReadObjectSpec, BidiWriteObjectRedirectedError, BidiWriteObjectRequest,
    BidiWriteObjectResponse, ChecksummedData, ObjectChecksums, ReadRange, WriteObjectSpec,
    bidi_write_object_request::{Data, FirstMessage},
    bidi_write_object_response::WriteStatus,
    storage_client::StorageClient,
};
use virtax_bucket::zonal::Zonal;
use virtax_bucket::{Condition, ETag, Objects, Shape, Tried};

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;
const MESSAGE: usize = 512 * KIB;
/// The longest an answer is waited for before it is said to be missing.
const SILENT: Duration = Duration::from_secs(10);

/// What to ask, and of which bucket.
pub struct Trials {
    /// The bucket's name alone.
    pub bucket: String,
    /// Where everything made goes: `{prefix}/…`.
    pub prefix: String,
    /// The bearer token, never written anywhere.
    pub token: Option<String>,
    /// How long Q2's two loops run.
    pub moving: Duration,
    /// Which questions, of "q0" to "q5".
    pub questions: Vec<String>,
}

/// How the routing header goes with a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Percent-encoded, as this client sends it.
    Encoded,
    /// As the bucket's path is written.
    Raw,
    /// Not at all.
    Absent,
}

impl Form {
    const ALL: [Self; 3] = [Self::Encoded, Self::Raw, Self::Absent];

    const fn name(self) -> &'static str {
        match self {
            Self::Encoded => "encoded",
            Self::Raw => "raw",
            Self::Absent => "absent",
        }
    }
}

/// One line per answer, after the time since the start.
pub struct Log {
    start: Instant,
    out: Mutex<Box<dyn Write + Send>>,
}

impl Log {
    #[must_use]
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            start: Instant::now(),
            out: Mutex::new(out),
        }
    }

    pub fn line(&self, question: &str, text: &str) {
        let at = self.start.elapsed().as_secs_f64();
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(out, "{at:>11.6} {question} {text}");
        let _ = out.flush();
    }
}

/// A status as the store gave it: its code, its words, and each detail.
#[must_use]
pub fn said(status: &Status) -> String {
    let mut text = format!("status={:?} message={:?}", status.code(), status.message());
    if let Ok(detailed) = Detailed::decode(status.details()) {
        for detail in detailed.details {
            let kind = detail
                .type_url
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned();
            let value = detail.value.as_slice();
            let read = match kind.as_str() {
                "google.rpc.ErrorInfo" => ErrorInfo::decode(value)
                    .map(|info| {
                        format!(
                            "reason={:?} domain={:?} metadata={:?}",
                            info.reason, info.domain, info.metadata
                        )
                    })
                    .ok(),
                "google.rpc.RetryInfo" => RetryInfo::decode(value)
                    .ok()
                    .and_then(|info| info.retry_delay)
                    .map(|delay| format!("retry_delay={}.{:09}s", delay.seconds, delay.nanos)),
                "google.storage.v2.BidiWriteObjectRedirectedError" => {
                    BidiWriteObjectRedirectedError::decode(value)
                        .map(|redirect| {
                            format!(
                                "routing_token={:?} generation={:?} write_handle={}",
                                redirect.routing_token,
                                redirect.generation,
                                redirect.write_handle.is_some()
                            )
                        })
                        .ok()
                }
                "google.storage.v2.BidiReadObjectRedirectedError" => {
                    BidiReadObjectRedirectedError::decode(value)
                        .map(|redirect| {
                            format!(
                                "routing_token={:?} read_handle={}",
                                redirect.routing_token,
                                redirect.read_handle.is_some()
                            )
                        })
                        .ok()
                }
                _ => None,
            };
            text.push_str(&format!(
                " detail={kind}[{}]",
                read.unwrap_or_else(|| format!("{} bytes", value.len()))
            ));
        }
    }
    text
}

fn object(object: &storage::Object) -> String {
    let crc = object.checksums.as_ref().and_then(|sums| sums.crc32c);
    format!(
        "generation={} size={} crc32c={} finalized={}",
        object.generation,
        object.size,
        crc.map_or_else(|| String::from("absent"), |crc| format!("{crc:08x}")),
        object.finalize_time.is_some()
    )
}

fn response(answer: &BidiWriteObjectResponse) -> String {
    match &answer.write_status {
        Some(WriteStatus::PersistedSize(size)) => format!("persisted_size={size}"),
        Some(WriteStatus::Resource(made)) => format!("resource {}", object(made)),
        None => String::from("no status"),
    }
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| seed.wrapping_add((at / 7) as u8))
        .collect()
}

fn data(offset: usize, content: &[u8], flush: bool, lookup: bool) -> BidiWriteObjectRequest {
    BidiWriteObjectRequest {
        write_offset: offset as i64,
        data: Some(Data::ChecksummedData(ChecksummedData {
            content: content.to_vec(),
            crc32c: Some(crc32c::crc32c(content)),
        })),
        flush,
        state_lookup: lookup,
        ..BidiWriteObjectRequest::default()
    }
}

/// An answer of a stream, or why there was none.
enum Next<T> {
    Answer(T),
    Failed(Status),
    Ended,
    Silent,
}

async fn next<T>(answers: &mut Streaming<T>, within: Duration) -> Next<T> {
    match tokio::time::timeout(within, answers.message()).await {
        Ok(Ok(Some(answer))) => Next::Answer(answer),
        Ok(Ok(None)) => Next::Ended,
        Ok(Err(status)) => Next::Failed(status),
        Err(_) => Next::Silent,
    }
}

/// A write stream of the store's, as the trials keep it.
struct Writer {
    sent: mpsc::Sender<BidiWriteObjectRequest>,
    answers: Streaming<BidiWriteObjectResponse>,
}

/// The asking side: the connection, the bucket, the token, the log, and
/// every key made.
pub struct Asker {
    client: StorageClient<Channel>,
    bucket: String,
    path: String,
    prefix: String,
    token: Option<String>,
    log: Arc<Log>,
    made: Mutex<BTreeSet<String>>,
}

impl Asker {
    /// # Errors
    ///
    /// When the token cannot go in a header.
    pub fn new(channel: Channel, trials: &Trials, log: Arc<Log>) -> Result<Self, String> {
        if let Some(token) = &trials.token {
            tonic::metadata::MetadataValue::<tonic::metadata::Ascii>::try_from(format!(
                "Bearer {token}"
            ))
            .map_err(|_| String::from("the token cannot go in a header"))?;
        }
        Ok(Self {
            client: StorageClient::new(channel)
                .max_decoding_message_size(usize::MAX)
                .max_encoding_message_size(usize::MAX),
            bucket: trials.bucket.clone(),
            path: format!("projects/_/buckets/{}", trials.bucket),
            prefix: trials.prefix.trim_end_matches('/').to_owned(),
            token: trials.token.clone(),
            log,
            made: Mutex::new(BTreeSet::new()),
        })
    }

    fn key(&self, name: &str) -> String {
        let key = format!("{}/{name}", self.prefix);
        self.made
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone());
        key
    }

    fn request<T>(&self, message: T, form: Form) -> tonic::Request<T> {
        let mut request = tonic::Request::new(message);
        let params = match form {
            Form::Encoded => Some(virtax_bucket::zonal::routing(&self.bucket)),
            Form::Raw => Some(format!("bucket={}", self.path)),
            Form::Absent => None,
        };
        if let Some(params) = params.and_then(|params| params.parse().ok()) {
            request
                .metadata_mut()
                .insert("x-goog-request-params", params);
        }
        if let Some(token) = &self.token
            && let Ok(value) = format!("Bearer {token}").parse()
        {
            request.metadata_mut().insert("authorization", value);
        }
        request
    }

    pub fn line(&self, question: &str, text: &str) {
        self.log.line(question, text);
    }

    async fn write_stream(&self, first: FirstMessage, form: Form) -> Result<Writer, Status> {
        let (sent, asking) = mpsc::channel(16);
        sent.send(BidiWriteObjectRequest {
            first_message: Some(first),
            ..BidiWriteObjectRequest::default()
        })
        .await
        .map_err(|_| Status::internal("the stream took no first message"))?;
        let outgoing = futures_util::stream::unfold(asking, |mut asking| async move {
            asking.recv().await.map(|message| (message, asking))
        });
        let answers = self
            .client
            .clone()
            .bidi_write_object(self.request(outgoing, form))
            .await?
            .into_inner();
        Ok(Writer { sent, answers })
    }

    fn create_spec(&self, key: &str) -> FirstMessage {
        FirstMessage::WriteObjectSpec(WriteObjectSpec {
            resource: Some(storage::Object {
                name: key.to_owned(),
                bucket: self.path.clone(),
                ..storage::Object::default()
            }),
            if_generation_match: Some(0),
            appendable: Some(true),
            ..WriteObjectSpec::default()
        })
    }

    fn open_spec(&self, key: &str, generation: i64) -> FirstMessage {
        FirstMessage::AppendObjectSpec(AppendObjectSpec {
            bucket: self.path.clone(),
            object: key.to_owned(),
            generation,
            ..AppendObjectSpec::default()
        })
    }

    /// Logs every answer of `writer` until one says `until`, it ends, fails
    /// or goes silent for `within`; the last of them.
    async fn answers(
        &self,
        question: &str,
        what: &str,
        writer: &mut Writer,
        within: Duration,
        until: impl Fn(&BidiWriteObjectResponse) -> bool,
    ) -> Option<BidiWriteObjectResponse> {
        let mut last = None;
        loop {
            match next(&mut writer.answers, within).await {
                Next::Answer(answer) => {
                    self.line(question, &format!("{what} answer {}", response(&answer)));
                    let done = until(&answer);
                    last = Some(answer);
                    if done {
                        return last;
                    }
                }
                Next::Failed(status) => {
                    self.line(question, &format!("{what} failed {}", said(&status)));
                    return last;
                }
                Next::Ended => {
                    self.line(question, &format!("{what} ended"));
                    return last;
                }
                Next::Silent => {
                    self.line(question, &format!("{what} silent for {within:?}"));
                    return last;
                }
            }
        }
    }

    /// Creates `key` with `content` flushed, by the encoded form: its
    /// generation.
    async fn made(&self, question: &str, key: &str, content: &[u8]) -> Option<(i64, Writer)> {
        let mut writer = match self
            .write_stream(self.create_spec(key), Form::Encoded)
            .await
        {
            Ok(writer) => writer,
            Err(status) => {
                self.line(question, &format!("create {key} failed {}", said(&status)));
                return None;
            }
        };
        let made = self
            .answers(
                question,
                &format!("create {key}"),
                &mut writer,
                SILENT,
                |_| true,
            )
            .await;
        let generation = match made.and_then(|answer| answer.write_status) {
            Some(WriteStatus::Resource(made)) => made.generation,
            _ => return None,
        };
        if !content.is_empty() {
            let _ = writer.sent.send(data(0, content, true, true)).await;
            self.answers(question, &format!("flush {key}"), &mut writer, SILENT, |answer| {
                matches!(answer.write_status, Some(WriteStatus::PersistedSize(size)) if size as usize == content.len())
            })
            .await;
        }
        Some((generation, writer))
    }

    /// One read stream of `key` by name (or `generation`), its range or its
    /// description alone: what came, as a line's words, and whether it was
    /// the data asked.
    async fn read(
        &self,
        key: &str,
        generation: i64,
        range: Option<usize>,
        form: Form,
    ) -> (String, bool, Option<storage::Object>) {
        let first = BidiReadObjectRequest {
            read_object_spec: Some(BidiReadObjectSpec {
                bucket: self.path.clone(),
                object: key.to_owned(),
                generation,
                ..BidiReadObjectSpec::default()
            }),
            read_ranges: range
                .map(|len| ReadRange {
                    read_offset: 0,
                    read_length: len as i64,
                    read_id: 1,
                })
                .into_iter()
                .collect(),
        };
        let mut client = self.client.clone();
        let asked =
            client.bidi_read_object(self.request(futures_util::stream::iter([first]), form));
        let mut answers = match tokio::time::timeout(SILENT, asked).await {
            Ok(Ok(answers)) => answers.into_inner(),
            Ok(Err(status)) => return (said(&status), false, None),
            Err(_) => return (format!("silent for {SILENT:?}"), false, None),
        };
        let mut described = None;
        let mut got = 0;
        loop {
            match next(&mut answers, SILENT).await {
                Next::Answer(answer) => {
                    if let Some(object) = answer.metadata {
                        described = Some(object);
                    }
                    let mut end = range.is_none();
                    for part in answer.object_data_ranges {
                        got += part.checksummed_data.map_or(0, |data| data.content.len());
                        end |= part.range_end;
                    }
                    if end && described.is_some() {
                        break;
                    }
                }
                Next::Failed(status) => return (said(&status), false, described),
                Next::Ended => break,
                Next::Silent => return (format!("silent for {SILENT:?}"), false, described),
            }
        }
        let text = format!(
            "{} bytes={got}",
            described
                .as_ref()
                .map_or_else(|| String::from("no description"), object)
        );
        (text, range.is_none_or(|len| got == len), described)
    }

    /// Every key under the prefix, by listings of the encoded form.
    async fn listed(&self) -> Result<Vec<String>, Status> {
        let mut keys = Vec::new();
        let mut token = String::new();
        loop {
            let page = self
                .client
                .clone()
                .list_objects(self.request(
                    storage::ListObjectsRequest {
                        parent: self.path.clone(),
                        prefix: format!("{}/", self.prefix),
                        page_size: 1000,
                        page_token: token.clone(),
                        ..storage::ListObjectsRequest::default()
                    },
                    Form::Encoded,
                ))
                .await?
                .into_inner();
            keys.extend(page.objects.into_iter().map(|object| object.name));
            if page.next_page_token.is_empty() {
                return Ok(keys);
            }
            token = page.next_page_token;
        }
    }

    async fn delete(&self, key: &str, form: Form) -> Result<(), Status> {
        self.client
            .clone()
            .delete_object(self.request(
                storage::DeleteObjectRequest {
                    bucket: self.path.clone(),
                    object: key.to_owned(),
                    ..storage::DeleteObjectRequest::default()
                },
                form,
            ))
            .await
            .map(drop)
    }

    /// Deletes everything under the prefix, and says what is left: the
    /// keys it could not delete.
    pub async fn clean(&self) -> Vec<String> {
        let mut keys: BTreeSet<String> = self
            .made
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match self.listed().await {
            Ok(listed) => keys.extend(listed),
            Err(status) => self.line(
                "end",
                &format!(
                    "list failed {}: the keys asked for are deleted, but what is left cannot be known, and a key said left may never have been made",
                    said(&status)
                ),
            ),
        }
        let mut left = Vec::new();
        for key in keys {
            match self.delete(&key, Form::Encoded).await {
                Ok(()) => self.line("end", &format!("deleted {key}")),
                Err(status) if status.code() == Code::NotFound => {}
                Err(status) => {
                    self.line("end", &format!("delete {key} refused {}", said(&status)));
                    left.push(key);
                }
            }
        }
        if let Ok(listed) = self.listed().await {
            for key in listed {
                if !left.contains(&key) {
                    left.push(key);
                }
            }
        }
        match left.is_empty() {
            true => self.line("end", "nothing left under the prefix"),
            false => self.line("end", &format!("left under the prefix: {left:?}")),
        }
        left
    }

    /// Q1: each call with the routing header in each form.
    pub async fn q1(&self) {
        let q = "q1";
        let base = self.key("q1-base");
        let Some((generation, _base)) = self.made(q, &base, &pattern(1, 4 * KIB)).await else {
            self.line(q, "no base object: the encoded form's create failed");
            return;
        };
        for form in Form::ALL {
            let f = form.name();
            let key = self.key(&format!("q1-{f}"));
            match self.write_stream(self.create_spec(&key), form).await {
                Ok(mut writer) => {
                    self.answers(q, &format!("{f} create"), &mut writer, SILENT, |_| true)
                        .await;
                }
                Err(status) => self.line(q, &format!("{f} create failed {}", said(&status))),
            }
            match self
                .write_stream(self.open_spec(&base, generation), form)
                .await
            {
                Ok(mut writer) => {
                    self.answers(q, &format!("{f} open"), &mut writer, SILENT, |_| true)
                        .await;
                }
                Err(status) => self.line(q, &format!("{f} open failed {}", said(&status))),
            }
            let (read, _, _) = self.read(&base, 0, Some(4 * KIB), form).await;
            self.line(q, &format!("{f} read {read}"));
            let listed = self
                .client
                .clone()
                .list_objects(self.request(
                    storage::ListObjectsRequest {
                        parent: self.path.clone(),
                        prefix: format!("{}/", self.prefix),
                        ..storage::ListObjectsRequest::default()
                    },
                    form,
                ))
                .await;
            match listed {
                Ok(page) => self.line(
                    q,
                    &format!("{f} list objects={}", page.into_inner().objects.len()),
                ),
                Err(status) => self.line(q, &format!("{f} list failed {}", said(&status))),
            }
            match self.delete(&key, form).await {
                Ok(()) => self.line(q, &format!("{f} delete ok")),
                Err(status) => self.line(q, &format!("{f} delete failed {}", said(&status))),
            }
        }
    }

    /// Q2: scratch objects moved onto a key every 100 ms while it is read by
    /// name as fast as answers come; every answer not the data, and the
    /// longest run of them.
    pub async fn q2(&self, moving: Duration) {
        let q = "q2";
        let key = self.key("q2-key");
        if self.made(q, &key, &pattern(1, 4 * KIB)).await.is_none() {
            return;
        }
        let until = Instant::now() + moving;
        let mover = async {
            let (mut moved, mut refused, mut n) = (0u64, 0u64, 0u64);
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            while Instant::now() < until {
                tick.tick().await;
                n += 1;
                let scratch = self.key(&format!("q2-scratch-{n}"));
                let Some((generation, writer)) =
                    self.made(q, &scratch, &pattern(n as u8, 4 * KIB)).await
                else {
                    continue;
                };
                drop(writer);
                let asked = Instant::now();
                let answer = self
                    .client
                    .clone()
                    .move_object(self.request(
                        storage::MoveObjectRequest {
                            bucket: self.path.clone(),
                            source_object: scratch.clone(),
                            destination_object: key.clone(),
                            if_source_generation_match: Some(generation),
                            ..storage::MoveObjectRequest::default()
                        },
                        Form::Encoded,
                    ))
                    .await;
                let took = asked.elapsed();
                match answer {
                    Ok(made) => {
                        moved += 1;
                        self.line(
                            q,
                            &format!("move {n} ok in {took:?} {}", object(made.get_ref())),
                        );
                    }
                    Err(status) => {
                        refused += 1;
                        self.line(q, &format!("move {n} failed in {took:?} {}", said(&status)));
                    }
                }
            }
            (moved, refused)
        };
        let reader = async {
            let (mut reads, mut other, mut run, mut longest) = (0u64, 0u64, 0u64, 0u64);
            let (mut run_from, mut longest_for) = (Instant::now(), Duration::ZERO);
            while Instant::now() < until {
                let asked = Instant::now();
                let (text, whole, _) = self.read(&key, 0, Some(4 * KIB), Form::Encoded).await;
                reads += 1;
                match whole {
                    true => run = 0,
                    false => {
                        other += 1;
                        if run == 0 {
                            run_from = asked;
                        }
                        run += 1;
                        if run > longest {
                            longest = run;
                            longest_for = run_from.elapsed();
                        }
                        self.line(q, &format!("read {reads} not the data: {text}"));
                    }
                }
            }
            (reads, other, longest, longest_for)
        };
        let ((moved, refused), (reads, other, longest, longest_for)) = tokio::join!(mover, reader);
        self.line(
            q,
            &format!(
                "summary moves ok={moved} failed={refused} reads={reads} not-data={other} longest run={longest} over {longest_for:?}"
            ),
        );
    }

    async fn described(&self, question: &str, what: &str, key: &str) {
        let (text, _, _) = self.read(key, 0, None, Form::Encoded).await;
        self.line(question, &format!("{what}: {text}"));
    }

    /// Q3: a description's crc32c at size 0, after a flush, during one,
    /// after a take-over.
    pub async fn q3(&self) {
        let q = "q3";
        let empty = self.key("q3-empty");
        if let Some((_, _writer)) = self.made(q, &empty, &[]).await {
            self.described(q, "at size 0 after a create", &empty).await;
        }
        let key = self.key("q3-data");
        let Some((generation, mut writer)) = self.made(q, &key, &pattern(2, 4 * KIB)).await else {
            return;
        };
        self.described(q, "after a flush", &key).await;
        let big = pattern(3, 8 * MIB);
        let sending = async {
            for (at, part) in big.chunks(MESSAGE).enumerate() {
                let last = (at + 1) * MESSAGE >= big.len();
                let _ = writer
                    .sent
                    .send(data(4 * KIB + at * MESSAGE, part, last, last))
                    .await;
            }
            self.answers(q, "big flush", &mut writer, SILENT, |answer| {
                matches!(answer.write_status, Some(WriteStatus::PersistedSize(size)) if size as usize == 4 * KIB + 8 * MIB)
            })
            .await;
        };
        let describing = async {
            for at in 0..5 {
                self.described(q, &format!("during a flush, look {at}"), &key)
                    .await;
            }
        };
        tokio::join!(sending, describing);
        match self
            .write_stream(self.open_spec(&key, generation), Form::Encoded)
            .await
        {
            Ok(mut taker) => {
                self.answers(q, "take-over open", &mut taker, SILENT, |_| true)
                    .await;
                self.described(q, "after a take-over", &key).await;
            }
            Err(status) => self.line(q, &format!("take-over open failed {}", said(&status))),
        }
    }

    /// Q4 (no finish) and Q5 (a finish): a 2 MiB first write in messages of
    /// 512 KiB, each flushed, the last asking the size held: every response.
    pub async fn q4_q5(&self, finish: bool) {
        let q = match finish {
            true => "q5",
            false => "q4",
        };
        let key = self.key(q);
        let mut writer = match self
            .write_stream(self.create_spec(&key), Form::Encoded)
            .await
        {
            Ok(writer) => writer,
            Err(status) => {
                self.line(q, &format!("create failed {}", said(&status)));
                return;
            }
        };
        self.answers(q, "create", &mut writer, SILENT, |_| true)
            .await;
        let content = pattern(4, 2 * MIB);
        let parts = content.chunks(MESSAGE).count();
        for (at, part) in content.chunks(MESSAGE).enumerate() {
            let last = at + 1 == parts;
            let mut asked = data(at * MESSAGE, part, true, last);
            if last && finish {
                asked.finish_write = true;
                asked.object_checksums = Some(ObjectChecksums {
                    crc32c: Some(crc32c::crc32c(&content)),
                    ..ObjectChecksums::default()
                });
            }
            let _ = writer.sent.send(asked).await;
            self.line(
                q,
                &format!(
                    "sent message {at} offset={} len={} flush=true lookup={last} finish={}",
                    at * MESSAGE,
                    part.len(),
                    last && finish
                ),
            );
        }
        // Every response, until the stream ends or is silent a while.
        self.answers(q, "write", &mut writer, Duration::from_secs(3), |_| false)
            .await;
    }
}

async fn call<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = tokio::sync::oneshot::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    match came.await {
        Ok(answer) => answer,
        Err(_) => unreachable!("every call of the client answers"),
    }
}

/// Q0: the zonal client's own calls, each answer and its time.
pub async fn q0(asker: &Asker, zonal: &Zonal) {
    let q = "q0";
    let by = || std::time::Instant::now() + Duration::from_secs(60);
    let timed = |what: &str, asked: Instant, answer: String| {
        asker.line(q, &format!("{what} {answer} in {:?}", asked.elapsed()));
    };
    let mut tags: Vec<(String, ETag)> = Vec::new();
    for (name, shape) in [
        ("q0-slot", Shape::Slot),
        ("q0-whole", Shape::Whole),
        ("q0-grows", Shape::Grows),
    ] {
        let key = asker.key(name);
        let asked = Instant::now();
        let written = call(|done| {
            zonal.write(
                &key,
                bytes::Bytes::from(pattern(5, 2 * MIB)),
                Condition::IfAbsent,
                Tried::First,
                shape,
                by(),
                done,
            );
        })
        .await;
        timed(
            &format!("first write {name} {shape:?} 2 MiB"),
            asked,
            format!("{written:?}"),
        );
        if let Ok(tag) = written {
            tags.push((key, tag));
        }
    }
    let mut grown = Vec::new();
    for (key, tag) in &tags {
        if key.ends_with("q0-slot") {
            grown.push((key.clone(), tag.clone()));
            continue;
        }
        let asked = Instant::now();
        let appended = call(|done| {
            zonal.append(
                key,
                2 * MIB as u64,
                bytes::Bytes::from(pattern(6, MIB)),
                Condition::IfMatch(tag.clone()),
                Tried::First,
                by(),
                done,
            );
        })
        .await;
        timed(
            &format!("append {key} 1 MiB"),
            asked,
            format!("{appended:?}"),
        );
        grown.push((key.clone(), appended.unwrap_or_else(|_| tag.clone())));
    }
    for (key, tag) in &mut grown {
        let shape = match key.as_str() {
            k if k.ends_with("q0-slot") => Shape::Slot,
            k if k.ends_with("q0-whole") => Shape::Whole,
            _ => continue,
        };
        let asked = Instant::now();
        let written = call(|done| {
            zonal.write(
                key,
                bytes::Bytes::from(pattern(7, MIB)),
                Condition::IfMatch(tag.clone()),
                Tried::First,
                shape,
                by(),
                done,
            );
        })
        .await;
        timed(
            &format!("whole write over {key} {shape:?} 1 MiB"),
            asked,
            format!("{written:?}"),
        );
        if let Ok(written) = written {
            *tag = written;
        }
    }
    for (key, tag) in &grown {
        let asked = Instant::now();
        let head = call(|done| zonal.head(key, by(), done)).await;
        timed(
            &format!("head {key} (tag held {})", tag.as_str()),
            asked,
            format!("{head:?}"),
        );
        let asked = Instant::now();
        let read = call(|done| zonal.read(key, 0, vec![0; 64 * KIB], by(), done)).await;
        timed(
            &format!("read {key} 64 KiB"),
            asked,
            format!("{:?}", read.map(|(_, found)| found)),
        );
    }
    for (key, tag) in &grown {
        let asked = Instant::now();
        let deleted = call(|done| zonal.delete(key, Some(tag.clone()), by(), done)).await;
        timed(
            &format!("delete {key} on its tag"),
            asked,
            format!("{deleted:?}"),
        );
    }
    asker.line(
        q,
        &format!(
            "client traffic {:?} retried {:?}",
            zonal.traffic(),
            zonal.retried()
        ),
    );
}

/// Asks what `trials` says, each question in turn; the cleanup is the
/// caller's, after, whatever became of this.
pub async fn questions(asker: Arc<Asker>, zonal: Arc<Zonal>, trials: Arc<Trials>) {
    let asked = |question: &str| trials.questions.iter().any(|asked| asked == question);
    asker.line(
        "start",
        &format!(
            "bucket={} prefix={} questions={:?}",
            trials.bucket, asker.prefix, trials.questions
        ),
    );
    if asked("q0") {
        q0(&asker, &zonal).await;
    }
    if asked("q1") {
        asker.q1().await;
    }
    if asked("q2") {
        asker.q2(trials.moving).await;
    }
    if asked("q3") {
        asker.q3().await;
    }
    if asked("q4") {
        asker.q4_q5(false).await;
    }
    if asked("q5") {
        asker.q4_q5(true).await;
    }
}

/// Every question, in the order they are asked.
pub const QUESTIONS: [&str; 6] = ["q0", "q1", "q2", "q3", "q4", "q5"];

/// Runs the questions as a task of their own, then cleans up: after them,
/// after one of them fails or panics, or after an interrupt. What is left
/// under the prefix.
pub async fn run(asker: Arc<Asker>, zonal: Arc<Zonal>, trials: Arc<Trials>) -> Vec<String> {
    let task = tokio::spawn(questions(Arc::clone(&asker), zonal, trials));
    let abort = task.abort_handle();
    tokio::select! {
        ended = task => {
            if let Err(error) = ended {
                asker.line("end", &format!("the questions ended early: {error}"));
            }
        }
        _ = tokio::signal::ctrl_c() => {
            abort.abort();
            asker.line("end", "interrupted");
        }
    }
    asker.clean().await
}
