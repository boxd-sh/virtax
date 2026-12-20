//! The object store client against real stores, a table for each, in Markdown
//! for notes/s3-pool.md.
//!
//! `bucket-real [OUT]` reads:
//! - `VIRTAX_REAL_STORES`: the stores' names, apart by spaces (`express general`);
//! - for each NAME, upper-cased: `VIRTAX_REAL_<NAME>_BUCKET`, `_REGION`, `_PREFIX`
//!   (where its objects go, every one deleted after), and optionally `_ENDPOINT`
//!   (host; a directory bucket's zonal endpoint, else `s3.<region>.amazonaws.com`),
//!   `_ADDRESS` (ip:port to connect to in its place) and `_PLAIN` (no TLS);
//! - `VIRTAX_REAL_KEY`: `host` (the host's own role, through IMDSv2, at
//!   `VIRTAX_REAL_METADATA` or the instance's) or `env` (`AWS_ACCESS_KEY_ID`,
//!   `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`).
//!
//! A bucket named `base--zone--x-s3` is a directory bucket of S3 Express One Zone.
//!
//! `bucket-real dry [OUT]` runs it all against a directory store and a general
//! one of its own on the loopback, reached by AWS's names.

use std::fmt::Write as _;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use rustls_platform_verifier::BuilderVerifierExt as _;
use tokio::time::Instant;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Credentials, Deadlines, ETag, Endpoint, Error, Failed,
    FetchSettings, Fetcher, Hedge, InFlight, Key, METADATA, Provider, Secret, Service, Token,
    Traffic, Want, Wire,
};
use virtax_bucket_harness::{Faults, Front, Proxy, Share, Upstream};

type Failure = Box<dyn std::error::Error + Send + Sync>;

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const SEGMENT: u64 = 64 * MIB;
const PIECE: u64 = 4 * MIB;
const TAIL_STEP: u64 = 64 * KIB;
const DEADLINE: Duration = Duration::from_secs(60);

struct Store {
    name: String,
    config: Config,
    prefix: String,
    wire_tls: Option<Arc<rustls::ClientConfig>>,
    /// One client for every table of the store, so that its traffic is
    /// counted in one place; and what the proxied ones sent beside it.
    shared: tokio::sync::OnceCell<Client>,
    beside: std::sync::Mutex<Traffic>,
}

impl Store {
    fn key(&self, name: &str) -> Result<Key, Failure> {
        Ok(Key::new(format!("{}{name}", self.prefix))?)
    }

    fn appends(&self) -> bool {
        self.config.service == Service::S3Express
    }

    fn kind(&self) -> &'static str {
        match self.config.service {
            Service::S3Express => "S3 Express One Zone directory bucket",
            Service::S3 => "general purpose bucket",
        }
    }

    async fn client(&self) -> Result<Client, Failure> {
        Ok(self
            .shared
            .get_or_try_init(|| Client::connect(self.config.clone()))
            .await?
            .clone())
    }

    fn add_beside(&self, traffic: Traffic) {
        let mut beside = self
            .beside
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        beside.requests += traffic.requests;
        beside.sent += traffic.sent;
        beside.received += traffic.received;
    }

    fn traffic(&self) -> Traffic {
        let own = self.shared.get().map(Client::traffic).unwrap_or_default();
        let beside = *self
            .beside
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Traffic {
            requests: own.requests + beside.requests,
            sent: own.sent + beside.sent,
            received: own.received + beside.received,
            opened: own.opened + beside.opened,
        }
    }

    async fn fetcher(&self, settings: FetchSettings) -> Result<Fetcher, Failure> {
        Ok(Fetcher::new(self.client().await?, settings))
    }
}

fn variable(name: &str) -> Result<String, Failure> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

fn platform_tls() -> Result<Arc<rustls::ClientConfig>, Failure> {
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth(),
    ))
}

fn credentials() -> Result<Provider, Failure> {
    match variable("VIRTAX_REAL_KEY")?.as_str() {
        "host" => {
            let at = match std::env::var("VIRTAX_REAL_METADATA") {
                Ok(at) => at.parse()?,
                Err(_) => METADATA,
            };
            Ok(Provider::host(at))
        }
        "env" => Ok(Provider::new(|| {
            Ok(Credentials {
                access_key: std::env::var("AWS_ACCESS_KEY_ID")
                    .map_err(|_| "AWS_ACCESS_KEY_ID is not set".to_owned())?,
                secret: Secret::new(
                    std::env::var("AWS_SECRET_ACCESS_KEY")
                        .map_err(|_| "AWS_SECRET_ACCESS_KEY is not set".to_owned())?,
                ),
                token: std::env::var("AWS_SESSION_TOKEN")
                    .ok()
                    .map(|token| Token::Security(Secret::new(token))),
            })
        })),
        other => Err(format!("VIRTAX_REAL_KEY is host or env, not {other}").into()),
    }
}

fn stores_from_env() -> Result<Vec<Store>, Failure> {
    let credentials = credentials()?;
    let mut stores = Vec::new();
    for name in variable("VIRTAX_REAL_STORES")?.split_whitespace() {
        let var = |field: &str| variable(&format!("VIRTAX_REAL_{}_{field}", name.to_uppercase()));
        let bucket = var("BUCKET")?;
        let region = var("REGION")?;
        let service = match bucket.ends_with("--x-s3") {
            true => Service::S3Express,
            false => Service::S3,
        };
        let mut endpoint = match (var("ENDPOINT"), service) {
            (Ok(host), _) => Endpoint {
                host,
                port: 443,
                address: None,
            },
            (Err(_), Service::S3Express) => Endpoint::zonal(&bucket, &region)?,
            (Err(_), Service::S3) => Endpoint {
                host: format!("s3.{region}.amazonaws.com"),
                port: 443,
                address: None,
            },
        };
        endpoint.address = var("ADDRESS").ok().map(|at| at.parse()).transpose()?;
        let plain = var("PLAIN").is_ok();
        if plain {
            endpoint.port = 80;
        }
        let tls = (!plain).then(platform_tls).transpose()?;
        stores.push(Store {
            name: name.to_owned(),
            config: Config {
                endpoint,
                bucket,
                region,
                addressing: Addressing::VirtualHosted,
                service,
                credentials: credentials.clone(),
                wire: tls.clone().map_or(Wire::Plain, Wire::Tls),
                deadlines: Deadlines::default(),
            },
            prefix: var("PREFIX")?,
            wire_tls: tls,
            shared: tokio::sync::OnceCell::new(),
            beside: std::sync::Mutex::new(Traffic::default()),
        });
    }
    Ok(stores)
}

fn ms(took: Duration) -> f64 {
    took.as_secs_f64() * 1000.0
}

fn quantiles(mut took: Vec<Duration>) -> (f64, f64, f64) {
    took.sort_unstable();
    match took.len() {
        0 => (0.0, 0.0, 0.0),
        n => (
            ms(took[n / 2]),
            ms(took[(n * 99 / 100).min(n - 1)]),
            ms(took[n - 1]),
        ),
    }
}

/// The first bytes' times as `p50 | p90 | p99 | worst`, in ms.
fn heads(mut took: Vec<Duration>) -> String {
    took.sort_unstable();
    match took.len() {
        0 => "| | | |".to_owned(),
        n => format!(
            "{:.1} | {:.1} | {:.1} | {:.1}",
            ms(took[n / 2]),
            ms(took[(n * 9 / 10).min(n - 1)]),
            ms(took[(n * 99 / 100).min(n - 1)]),
            ms(took[n - 1])
        ),
    }
}

const HEADS: &str = "first byte p50 | p90 | p99 | worst ms";
const HEADS_RULE: &str = "---|---|---|---";

fn pattern(len: u64) -> Bytes {
    Bytes::from((0..len).map(|n| (n % 251) as u8).collect::<Vec<_>>())
}

fn fixed(in_flight: usize, hedge: Hedge) -> FetchSettings {
    FetchSettings {
        part: NonZeroU64::new(PIECE).unwrap_or(NonZeroU64::MIN),
        in_flight: InFlight::Fixed(NonZeroUsize::new(in_flight).unwrap_or(NonZeroUsize::MIN)),
        hedge,
        // The store itself, as many in flight as asked: the knee is what this
        // measures, not the bound set from it.
        bytes_in_flight: u64::MAX,
        ..FetchSettings::default()
    }
}

/// `count` reads of `size` bytes at spread offsets of the segment, `at_once` at
/// a time: how long each took.
async fn reads(
    fetcher: &Fetcher,
    segment: &Key,
    size: u64,
    count: u64,
    at_once: u64,
) -> Result<Vec<Duration>, Failure> {
    let slots = (SEGMENT / size).max(1);
    let tasks: Vec<_> = (0..at_once)
        .map(|lane| {
            let (fetcher, segment) = (fetcher.clone(), segment.clone());
            tokio::spawn(async move {
                let mut into = vec![0; usize::try_from(size).unwrap_or(0)];
                let mut took = Vec::new();
                let mut n = lane;
                while n < count {
                    let at = (n.wrapping_mul(0x9e37_79b9) % slots) * size;
                    let started = Instant::now();
                    fetcher
                        .fetch(
                            &mut [Want {
                                key: &segment,
                                at,
                                into: &mut into,
                            }],
                            started + DEADLINE,
                        )
                        .await?;
                    took.push(started.elapsed());
                    n += at_once;
                }
                Ok::<_, Failed>(took)
            })
        })
        .collect();
    let mut all = Vec::new();
    for task in tasks {
        all.extend(task.await??);
    }
    Ok(all)
}

async fn by_size(store: &Store, segment: &Key, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### Reads by size, one at a time\n\n| size | reads | whole p50 ms | whole p99 ms | {HEADS} | MiB/s |\n|---|---|---|---|{HEADS_RULE}|---|"
    )?;
    let fetcher = store.fetcher(fixed(1, Hedge::Off)).await?;
    let client = store.client().await?;
    for (size, count) in [
        (4 * KIB, 200),
        (64 * KIB, 200),
        (MIB, 100),
        (4 * MIB, 50),
        (16 * MIB, 20),
    ] {
        client.record_first_bytes();
        let took = reads(&fetcher, segment, size, count, 1).await?;
        let first = heads(client.first_bytes());
        let total: f64 = took.iter().map(Duration::as_secs_f64).sum();
        let (p50, p99, _) = quantiles(took);
        writeln!(
            out,
            "| {} | {count} | {p50:.1} | {p99:.1} | {first} | {:.0} |",
            size_name(size),
            (size * count) as f64 / MIB as f64 / total
        )?;
    }
    Ok(())
}

fn size_name(size: u64) -> String {
    match size {
        _ if size >= MIB => format!("{} MiB", size / MIB),
        _ => format!("{} KiB", size / KIB),
    }
}

async fn by_in_flight(store: &Store, segment: &Key, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### Reads of 4 KiB by requests in flight, as many connections opened ahead\n\n| in flight | reads/s | {HEADS} | 4 MiB pieces GiB/s | their {HEADS} |\n|---|---|{HEADS_RULE}|---|{HEADS_RULE}|"
    )?;
    for in_flight in [1_u64, 16, 64, 96, 128, 192, 256] {
        let fetcher = store
            .fetcher(fixed(usize::try_from(in_flight).unwrap_or(1), Hedge::Off))
            .await?;
        let _opened = fetcher
            .client()
            .warm(usize::try_from(in_flight).unwrap_or(1))
            .await;
        let client = store.client().await?;
        let count = (in_flight * 20).max(200);
        client.record_first_bytes();
        let started = Instant::now();
        reads(&fetcher, segment, 4 * KIB, count, in_flight).await?;
        let rate = count as f64 / started.elapsed().as_secs_f64();
        let small = heads(client.first_bytes());
        let pieces = (in_flight * 4).max(64);
        let started = Instant::now();
        reads(&fetcher, segment, PIECE, pieces, in_flight).await?;
        let gib = (pieces * PIECE) as f64 / GIB as f64 / started.elapsed().as_secs_f64();
        let large = heads(client.first_bytes());
        writeln!(
            out,
            "| {in_flight} | {rate:.0} | {small} | {gib:.2} | {large} |"
        )?;
    }
    Ok(())
}

async fn ranged(store: &Store, segment: &Key, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### A 64 MiB segment read whole, 4 times\n\n| read as | ms a segment | MiB/s | {HEADS} |\n|---|---|---|{HEADS_RULE}|"
    )?;
    for part in [64 * MIB, 16 * MIB, 8 * MIB, 4 * MIB] {
        let fetcher = store
            .fetcher(FetchSettings {
                part: NonZeroU64::new(part).unwrap_or(NonZeroU64::MIN),
                in_flight: InFlight::Fixed(NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN)),
                hedge: Hedge::Off,
                ..FetchSettings::default()
            })
            .await?;
        let mut into = vec![0; usize::try_from(SEGMENT).unwrap_or(0)];
        let client = store.client().await?;
        client.record_first_bytes();
        let started = Instant::now();
        for _ in 0..4 {
            fetcher
                .fetch(
                    &mut [Want {
                        key: segment,
                        at: 0,
                        into: &mut into,
                    }],
                    Instant::now() + DEADLINE,
                )
                .await?;
        }
        let each = started.elapsed().as_secs_f64() / 4.0;
        let first = heads(client.first_bytes());
        writeln!(
            out,
            "| {} | {:.0} | {:.0} | {first} |",
            match part {
                _ if part == SEGMENT => "one GET".to_owned(),
                part => format!("{} GETs of {} MiB", SEGMENT / part, part / MIB),
            },
            each * 1000.0,
            SEGMENT as f64 / MIB as f64 / each
        )?;
    }
    Ok(())
}

/// A 4 MiB tail grown 64 KiB at a time: written again whole each time, or
/// appended to.
async fn tail(store: &Store, written: &mut Vec<Key>, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### The tail: a 4 MiB piece grown 64 KiB at a time, 64 writes\n\n| written as | p50 ms | p99 ms | worst ms | all, s | MiB sent |\n|---|---|---|---|---|---|"
    )?;
    let fetcher = store.fetcher(fixed(16, Hedge::Off)).await?;
    let whole = pattern(PIECE);
    let steps = PIECE / TAIL_STEP;
    let key = store.key("tail/whole")?;
    written.push(key.clone());
    let mut took = Vec::new();
    let started = Instant::now();
    let mut tag: Option<ETag> = None;
    for step in 1..=steps {
        let body = whole.slice(..usize::try_from(step * TAIL_STEP).unwrap_or(0));
        let condition = tag.take().map_or(Condition::Always, Condition::IfMatch);
        let at = Instant::now();
        tag = Some(
            fetcher
                .store(
                    &key,
                    body,
                    &condition,
                    virtax_bucket::Tried::First,
                    at + DEADLINE,
                )
                .await?,
        );
        took.push(at.elapsed());
    }
    let all = started.elapsed().as_secs_f64();
    let (p50, p99, worst) = quantiles(took);
    let sent = (1..=steps).map(|step| step * TAIL_STEP).sum::<u64>() / MIB;
    writeln!(
        out,
        "| written again whole, If-Match | {p50:.1} | {p99:.1} | {worst:.1} | {all:.2} | {sent} |"
    )?;
    match store.appends() {
        false => writeln!(out, "| appended | not taken by this store | | | | |")?,
        true => {
            let key = store.key("tail/appended")?;
            written.push(key.clone());
            let mut took = Vec::new();
            let mut last: Option<ETag> = None;
            let started = Instant::now();
            for step in 0..steps {
                let body = whole.slice(
                    usize::try_from(step * TAIL_STEP).unwrap_or(0)
                        ..usize::try_from((step + 1) * TAIL_STEP).unwrap_or(0),
                );
                let at = Instant::now();
                let tag = match step {
                    0 => {
                        fetcher
                            .store(
                                &key,
                                body,
                                &Condition::Always,
                                virtax_bucket::Tried::First,
                                at + DEADLINE,
                            )
                            .await?
                    }
                    _ => {
                        fetcher
                            .append(
                                &key,
                                step * TAIL_STEP,
                                body,
                                last.as_ref(),
                                virtax_bucket::Tried::First,
                                at + DEADLINE,
                            )
                            .await?
                    }
                };
                last = Some(tag);
                took.push(at.elapsed());
            }
            let all = started.elapsed().as_secs_f64();
            let (p50, p99, worst) = quantiles(took);
            writeln!(
                out,
                "| appended, If-Match | {p50:.1} | {p99:.1} | {worst:.1} | {all:.2} | {} |",
                PIECE / MIB
            )?;
            let mut back = vec![0; usize::try_from(PIECE).unwrap_or(0)];
            fetcher
                .fetch(
                    &mut [Want {
                        key: &key,
                        at: 0,
                        into: &mut back,
                    }],
                    Instant::now() + DEADLINE,
                )
                .await?;
            if back != whole[..] {
                writeln!(
                    out,
                    "\n**The appended tail does not read back as written.**"
                )?;
            }
        }
    }
    Ok(())
}

/// What a directory bucket answers to the appends its documents leave open.
async fn appends_asked(
    store: &Store,
    written: &mut Vec<Key>,
    out: &mut String,
) -> Result<(), Failure> {
    if !store.appends() {
        return Ok(());
    }
    let client = store.client().await?;
    let told = |answer: Result<ETag, Error>| match answer {
        Ok(_) => "taken".to_owned(),
        Err(Error::Status {
            status,
            code,
            message,
        }) => format!("{status} {code:?} {message:?}"),
        Err(error) => format!("refused: {error}"),
    };
    let absent = store.key("asked/absent")?;
    written.push(absent.clone());
    let at_zero = told(
        client
            .append(&absent, 0, Bytes::from_static(b"first"))
            .await,
    );
    let present = store.key("asked/present")?;
    written.push(present.clone());
    let first = client
        .put(&present, Bytes::from_static(b"12345"), &Condition::Always)
        .await?;
    let wrong = told(client.append(&present, 3, Bytes::from_static(b"x")).await);
    let matching = client
        .append_if(&present, 5, Bytes::from_static(b"6"), &first)
        .await;
    let next = matching.as_ref().ok().cloned();
    let matched = told(matching);
    let stale = told(
        client
            .append_if(&present, 6, Bytes::from_static(b"7"), &first)
            .await,
    );
    let tag_moved = match next {
        Some(next) if next != first => "a new tag",
        Some(_) => "the same tag",
        None => "no tag",
    };
    let empty = told(client.append(&present, 5, Bytes::new()).await);
    let absent_past = store.key("asked/absent-past")?;
    written.push(absent_past.clone());
    let past = told(
        client
            .append(&absent_past, 5, Bytes::from_static(b"x"))
            .await,
    );
    writeln!(
        out,
        "\n#### Appends the documents leave open\n\n| asked | answer |\n|---|---|\n| append at 0 to an absent object | {at_zero} |\n| append at 5 to an absent object | {past} |\n| append at 3 to an object of 5 bytes | {wrong} |\n| an empty append | {empty} |\n| append on If-Match of the tag there | {matched}, {tag_moved} |\n| append on If-Match of an older tag | {stale} |"
    )?;
    Ok(())
}

/// What a follower reads of a tail while it is appended to: readers GET the
/// whole object again and again while 64 KiB is appended at a time; each read
/// must be the object as of a completed append, never a part of one.
async fn reads_during_appends(
    store: &Store,
    written: &mut Vec<Key>,
    out: &mut String,
) -> Result<(), Failure> {
    if !store.appends() {
        return Ok(());
    }
    let client = store.client().await?;
    let key = store.key("tail/followed")?;
    written.push(key.clone());
    let whole = pattern(PIECE);
    let step = usize::try_from(TAIL_STEP).unwrap_or(0);
    client
        .put(&key, whole.slice(..step), &Condition::Always)
        .await?;
    let appending = {
        let (client, key, whole) = (client.clone(), key.clone(), whole.clone());
        tokio::spawn(async move {
            let mut at = step;
            while at < whole.len() {
                client
                    .append(&key, at as u64, whole.slice(at..at + step))
                    .await?;
                at += step;
            }
            Ok::<(), Error>(())
        })
    };
    let readers: Vec<_> = (0..8)
        .map(|_| {
            let (client, key, whole) = (client.clone(), key.clone(), whole.clone());
            tokio::spawn(async move {
                let (mut reads, mut torn, mut sizes) =
                    (0_u64, 0_u64, std::collections::BTreeSet::new());
                let mut into = vec![0; whole.len()];
                loop {
                    let size = match client.head(&key).await? {
                        Some(head) => head.size,
                        None => continue,
                    };
                    let got = client
                        .get_pieces(
                            &key,
                            &mut [virtax_bucket::Piece {
                                at: 0,
                                into: &mut into,
                            }],
                        )
                        .await?;
                    let len = usize::try_from(got).unwrap_or(0);
                    reads += 1;
                    sizes.insert(len);
                    torn += u64::from(len % step != 0 || into[..len] != whole[..len]);
                    if size == whole.len() as u64 && len == whole.len() {
                        return Ok::<_, Error>((reads, torn, sizes.len()));
                    }
                }
            })
        })
        .collect();
    appending.await??;
    let (mut reads, mut torn, mut sizes) = (0, 0, 0);
    for reader in readers {
        let (r, t, s) = reader.await??;
        reads += r;
        torn += t;
        sizes = sizes.max(s);
    }
    writeln!(
        out,
        "\n#### A tail read while it is appended to\n\n8 readers read the whole object again and again while 64 appends of 64 KiB went on: {reads} reads, {sizes} sizes seen by one reader at most, **{torn} reads that were not the object as of a completed append**."
    )?;
    Ok(())
}

async fn conditional(
    store: &Store,
    written: &mut Vec<Key>,
    out: &mut String,
) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### Conditional writes of 4 KiB, 50 each\n\n| write | kept | p50 ms | p99 ms |\n|---|---|---|---|"
    )?;
    let client = store.client().await?;
    let writings = AtomicU64::new(0);
    // Each writing's bytes its own: a general purpose bucket's ETag is the
    // MD5 of the bytes, so the same bytes again would keep the same tag.
    let fresh_body = || {
        let mut body = pattern(4 * KIB).to_vec();
        body[..8].copy_from_slice(&writings.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        Bytes::from(body)
    };
    let mut created = Vec::new();
    let (mut took, mut kept) = (Vec::new(), 0);
    for n in 0..50 {
        let key = store.key(&format!("cond/{n}"))?;
        written.push(key.clone());
        let at = Instant::now();
        let tag = client.put(&key, fresh_body(), &Condition::IfAbsent).await?;
        took.push(at.elapsed());
        kept += 1;
        created.push((key, tag));
    }
    let (p50, p99, _) = quantiles(took);
    writeln!(
        out,
        "| If-None-Match: * where none is | {kept} of 50 written | {p50:.1} | {p99:.1} |"
    )?;
    let (mut took, mut refused) = (Vec::new(), 0);
    for (key, _) in &created {
        let at = Instant::now();
        let again = client.put(key, fresh_body(), &Condition::IfAbsent).await;
        took.push(at.elapsed());
        refused += u32::from(matches!(again, Err(Error::PreconditionFailed)));
    }
    let (p50, p99, _) = quantiles(took);
    writeln!(
        out,
        "| If-None-Match: * where one is | {refused} of 50 refused | {p50:.1} | {p99:.1} |"
    )?;
    let (mut took, mut fresh) = (Vec::new(), Vec::new());
    for (key, tag) in &created {
        let at = Instant::now();
        let new = client
            .put(key, fresh_body(), &Condition::IfMatch(tag.clone()))
            .await?;
        took.push(at.elapsed());
        fresh.push((key.clone(), tag.clone(), new));
    }
    let (p50, p99, _) = quantiles(took);
    writeln!(
        out,
        "| If-Match the tag there | 50 of 50 written | {p50:.1} | {p99:.1} |"
    )?;
    let (mut took, mut refused) = (Vec::new(), 0);
    for (key, old, _) in &fresh {
        let at = Instant::now();
        let stale = client
            .put(key, fresh_body(), &Condition::IfMatch(old.clone()))
            .await;
        took.push(at.elapsed());
        refused += u32::from(matches!(stale, Err(Error::PreconditionFailed)));
    }
    let (p50, p99, _) = quantiles(took);
    writeln!(
        out,
        "| If-Match an older tag | {refused} of 50 refused | {p50:.1} | {p99:.1} |"
    )?;
    let (key, _, tag) = fresh.first().ok_or("no object")?.clone();
    let racers: Vec<_> = (0..16)
        .map(|_| {
            let (client, key, tag, body) = (client.clone(), key.clone(), tag.clone(), fresh_body());
            tokio::spawn(async move { client.put(&key, body, &Condition::IfMatch(tag)).await })
        })
        .collect();
    let (mut won, mut lost, mut raced) = (0, 0, 0);
    for racer in racers {
        match racer.await? {
            Ok(_) => won += 1,
            Err(Error::PreconditionFailed) => lost += 1,
            Err(Error::Conflict) => raced += 1,
            Err(error) => return Err(error.into()),
        }
    }
    writeln!(
        out,
        "\n16 writers at once, each If-Match the same tag: {won} written, {lost} refused (412), {raced} told of a conflict (409)."
    )?;
    Ok(())
}

async fn throttled(store: &Store, segment: &Key, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n#### Through a proxy that answers 5 % SlowDown: 512 MiB of 4 MiB pieces, 64 readers, adaptive in flight\n\n| SlowDown | errors | GiB/s | requests a piece | retries | limit at the end | {HEADS} |\n|---|---|---|---|---|---|{HEADS_RULE}|"
    )?;
    let endpoint = &store.config.endpoint;
    let named = match store.config.addressing {
        Addressing::VirtualHosted => format!("{}.{}", store.config.bucket, endpoint.host),
        Addressing::Path => endpoint.host.clone(),
    };
    let at = match endpoint.address {
        Some(at) => at,
        None => tokio::net::lookup_host((named.as_str(), endpoint.port))
            .await?
            .next()
            .ok_or("the endpoint's name gives no address")?,
    };
    let upstream = match &store.wire_tls {
        None => Upstream::Plain(at),
        Some(config) => Upstream::Tls {
            at,
            name: named,
            config: Arc::clone(config),
        },
    };
    for slow_down in [0_u16, 50] {
        let proxy = Proxy::start_to(
            upstream.clone(),
            Front::Plain,
            Faults {
                slow_down: Share::per_mille(slow_down).ok_or("a share")?,
                ..Faults::default()
            },
            13,
        )
        .await?;
        let mut config = store.config.clone();
        config.endpoint.address = Some(proxy.at());
        config.endpoint.port = 80;
        config.wire = Wire::Plain;
        let proxied = Client::connect(config).await?;
        proxied.record_first_bytes();
        let fetcher = Fetcher::new(
            proxied.clone(),
            FetchSettings {
                part: NonZeroU64::new(PIECE).unwrap_or(NonZeroU64::MIN),
                hedge: Hedge::Off,
                ..FetchSettings::default()
            },
        );
        let total = 512 * MIB;
        let next = Arc::new(AtomicU64::new(0));
        let started = Instant::now();
        let tasks: Vec<_> = (0..64)
            .map(|_| {
                let (fetcher, next, segment) =
                    (fetcher.clone(), Arc::clone(&next), segment.clone());
                tokio::spawn(async move {
                    let mut into = vec![0; usize::try_from(PIECE).unwrap_or(0)];
                    loop {
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        if n >= total / PIECE {
                            return Ok::<(), Failed>(());
                        }
                        fetcher
                            .fetch(
                                &mut [Want {
                                    key: &segment,
                                    at: (n * PIECE) % SEGMENT,
                                    into: &mut into,
                                }],
                                Instant::now() + DEADLINE,
                            )
                            .await?;
                    }
                })
            })
            .collect();
        let mut errors = 0;
        for task in tasks {
            errors += u32::from(task.await?.is_err());
        }
        let counts = fetcher.counts();
        store.add_beside(proxied.traffic());
        let first = heads(proxied.first_bytes());
        writeln!(
            out,
            "| {:.0} % | {errors} | {:.2} | {:.2} | {} | {} | {first} |",
            f64::from(slow_down) / 10.0,
            total as f64 / GIB as f64 / started.elapsed().as_secs_f64(),
            counts.requests as f64 / (total / PIECE) as f64,
            counts.retries,
            counts.in_flight_limit
        )?;
    }
    Ok(())
}

async fn one(store: &Store, out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### {}: {}, {}",
        store.name,
        store.kind(),
        store.config.region
    )?;
    let started = Instant::now();
    let segment = store.key("segment")?;
    let mut written = vec![segment.clone()];
    let fetcher = store.fetcher(fixed(16, Hedge::Off)).await?;
    fetcher
        .store(
            &segment,
            pattern(SEGMENT),
            &Condition::Always,
            virtax_bucket::Tried::First,
            Instant::now() + DEADLINE,
        )
        .await?;
    let measured = async {
        by_size(store, &segment, out).await?;
        by_in_flight(store, &segment, out).await?;
        ranged(store, &segment, out).await?;
        tail(store, &mut written, out).await?;
        appends_asked(store, &mut written, out).await?;
        reads_during_appends(store, &mut written, out).await?;
        conditional(store, &mut written, out).await?;
        throttled(store, &segment, out).await
    }
    .await;
    let failed = store.client().await?.delete_many(&written).await?;
    let traffic = store.traffic();
    writeln!(
        out,
        "\n{} objects written and deleted{}; {:.0} s; {} requests, {:.0} MiB sent, {:.0} MiB read.",
        written.len(),
        match failed.len() {
            0 => String::new(),
            n => format!(", {n} not deleted"),
        },
        started.elapsed().as_secs_f64(),
        traffic.requests,
        traffic.sent as f64 / MIB as f64,
        traffic.received as f64 / MIB as f64
    )?;
    measured
}

async fn run(stores: Vec<Store>) -> Result<String, Failure> {
    let mut out = String::from("## The object store client against its stores\n");
    for store in &stores {
        if let Err(error) = one(store, &mut out).await {
            writeln!(out, "\n**{} stopped: {error}**", store.name)?;
        }
    }
    Ok(out)
}

/// The same run against a directory store and a general one of this
/// process, by AWS's names, on the loopback.
async fn dry() -> Result<Vec<Store>, Failure> {
    let region = "eu-central-1";
    let mut stores = Vec::new();
    for (name, bucket, store) in [
        (
            "express",
            "pool--euc1-az1--x-s3",
            virtax_bucket_store::Store::directory(Duration::from_secs(300)),
        ),
        ("general", "pool", virtax_bucket_store::Store::new()),
    ] {
        let mut endpoint = match store.kind() {
            virtax_bucket_store::Kind::Directory { .. } => Endpoint::zonal(bucket, region)?,
            virtax_bucket_store::Kind::General => Endpoint {
                host: format!("s3.{region}.amazonaws.com"),
                port: 443,
                address: None,
            },
        };
        let (at, task) = store.serve_named(Some(&endpoint.host)).await?;
        std::mem::forget(task);
        endpoint.port = 80;
        endpoint.address = Some(at);
        stores.push(Store {
            name: name.to_owned(),
            config: Config {
                endpoint,
                bucket: bucket.to_owned(),
                region: region.to_owned(),
                addressing: Addressing::VirtualHosted,
                service: match bucket.ends_with("--x-s3") {
                    true => Service::S3Express,
                    false => Service::S3,
                },
                credentials: Provider::fixed(Credentials {
                    access_key: virtax_bucket_store::ACCESS_KEY.to_owned(),
                    secret: Secret::new(virtax_bucket_store::SECRET_KEY.to_owned()),
                    token: None,
                }),
                wire: Wire::Plain,
                deadlines: Deadlines::default(),
            },
            prefix: "virtax-real/".to_owned(),
            wire_tls: None,
            shared: tokio::sync::OnceCell::new(),
            beside: std::sync::Mutex::new(Traffic::default()),
        });
    }
    Ok(stores)
}

/// Serves a store under AWS's names on the loopback until killed: `general`
/// (s3.eu-central-1.amazonaws.com) or `express` (a directory bucket in
/// euc1-az1), for a dry run of what reaches real stores.
async fn serve(kind: Option<&str>) -> Result<(), Failure> {
    let (store, domain) = match kind {
        Some("express") => (
            virtax_bucket_store::Store::directory(Duration::from_secs(300)),
            Endpoint::zonal("pool--euc1-az1--x-s3", "eu-central-1")?.host,
        ),
        _ => (
            virtax_bucket_store::Store::new(),
            "s3.eu-central-1.amazonaws.com".to_owned(),
        ),
    };
    let (at, task) = store.serve_named(Some(&domain)).await?;
    println!("serving {domain} at {at}");
    task.await?;
    Ok(())
}

fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some("nightly") = args.first().map(String::as_str) {
        let (endpoint, bucket, prefix, region) = virtax_bucket_harness::nightly::flags(&args)?;
        let config = virtax_bucket_harness::nightly::config(endpoint.as_deref(), &bucket, &region)?;
        for (name, value) in virtax_bucket_harness::nightly::run(config, &prefix) {
            println!("{name}={value}");
        }
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if let Some("serve") = args.first().map(String::as_str) {
        return runtime.block_on(serve(args.get(1).map(String::as_str)));
    }
    let (stores, out) = match args.first().map(String::as_str) {
        Some("dry") => (runtime.block_on(dry())?, args.get(1)),
        _ => (stores_from_env()?, args.first()),
    };
    let table = runtime.block_on(run(stores))?;
    println!("{table}");
    if let Some(out) = out {
        std::fs::write(out, table)?;
    }
    Ok(())
}
