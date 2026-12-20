//! `bucket-real nightly`: the bucket figures the nightly stage says for each
//! store, the same for an S3 Express One Zone directory bucket and a general
//! purpose one. Each is measured through the client and the pool at their
//! defaults, under a prefix of its own that is deleted at the end; standard
//! output has only `name=value` lines.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt as _;
use virtax_bucket::{
    BucketPool, Client, Condition, Config, FetchSettings, Fetcher, Key, Objects, PIECE, Remote,
    Settings, Tried, Want,
};

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// One phase of the run, by its name.
type Phase<'a> = (&'a str, &'a dyn Fn(&mut Said) -> Result<(), Failure>);

const MIB: u64 = 1 << 20;
/// The run's bound: past it, what is left is skipped and the prefix deleted.
const BOUND: Duration = Duration::from_secs(170);
/// Pieces put and got for the throughputs.
const PIECES: usize = 128;
/// Sequential requests of one piece for the latencies.
const ONE_BY_ONE: usize = 40;
const SAVE: u64 = 256 * MIB;
const WAKE: u64 = 4096 * MIB;
/// A save writes in the engine's own steps.
const STEP: u64 = MIB;
const SEGMENT: u64 = 64 * MIB;

/// The figures, in the order said.
#[derive(Default)]
struct Said(Vec<(String, String)>);

impl Said {
    fn say(&mut self, name: &str, value: impl std::fmt::Display) {
        self.0.push((name.to_owned(), value.to_string()));
    }

    fn ms(&mut self, name: &str, took: Duration) {
        self.say(name, format!("{:.1}", took.as_secs_f64() * 1000.0));
    }
}

/// `--endpoint E --bucket B --prefix P --region R`; the endpoint may be a URL
/// or a host, with or without the bucket's name before it.
pub fn flags(args: &[String]) -> Result<(Option<String>, String, String, String), Failure> {
    let value = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let required = |flag: &str| value(flag).ok_or_else(|| format!("{flag} is needed"));
    Ok((
        value("--endpoint"),
        required("--bucket")?,
        required("--prefix")?,
        required("--region")?,
    ))
}

/// Measures the bucket and deletes what it wrote; the figures, said by the
/// caller as `name=value`, even when a phase failed or was skipped.
pub fn run(config: Config, prefix: &str) -> Vec<(String, String)> {
    let mut said = Said::default();
    let started = Instant::now();
    let prefix = format!("{}/", prefix.trim_end_matches('/'));
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            said.say("error", format!("{error}").replace('\n', " "));
            return said.0;
        }
    };
    let service = config.service;
    let client = match runtime.block_on(Client::connect(config)) {
        Ok(client) => client,
        Err(error) => {
            said.say("error", format!("the store: {error}").replace('\n', " "));
            return said.0;
        }
    };
    said.say("piece_mib", PIECE / MIB);
    let fetcher = Fetcher::new(client.clone(), FetchSettings::for_service(service));
    let phases: [Phase<'_>; 4] = [
        ("throughput", &|said| {
            runtime.block_on(throughput(&fetcher, &prefix, said))
        }),
        ("one_by_one", &|said| {
            runtime.block_on(one_by_one(&fetcher, &client, &prefix, said))
        }),
        ("save", &|said| {
            save(&fetcher, &runtime, &client, &prefix, said)
        }),
        ("wake", &|said| {
            wake(&fetcher, &runtime, &client, &prefix, said)
        }),
    ];
    for (name, phase) in phases {
        if started.elapsed() > BOUND {
            said.say(&format!("skipped_{name}"), 1);
            continue;
        }
        if let Err(error) = phase(&mut said) {
            said.say(
                &format!("failed_{name}"),
                format!("{error}").replace('\n', " "),
            );
        }
    }
    said.say("requests", client.traffic().requests);
    let (deleted, left) = runtime.block_on(delete_all(&client, &prefix));
    said.say("deleted", deleted);
    said.say("left", left);
    said.say("seconds", format!("{:.1}", started.elapsed().as_secs_f64()));
    said.0
}

fn deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(60)
}

fn key(prefix: &str, rest: &str) -> Result<Key, Failure> {
    Ok(Key::new(format!("{prefix}{rest}"))?)
}

fn body(seed: u64) -> Bytes {
    Bytes::from(
        (0..PIECE)
            .map(|at| (at.wrapping_mul(31).wrapping_add(seed) % 251) as u8)
            .collect::<Vec<_>>(),
    )
}

/// Pieces put 64 at once, the pool's writes in flight, then got at the
/// fetcher's own in-flight.
async fn throughput(fetcher: &Fetcher, prefix: &str, said: &mut Said) -> Result<(), Failure> {
    let keys = (0..PIECES)
        .map(|n| key(prefix, &format!("throughput/{n:04}")))
        .collect::<Result<Vec<_>, _>>()?;
    let piece = body(1);
    let at_once =
        usize::try_from(Settings::new("", 0, PIECE).writes_in_flight / PIECE).unwrap_or(64);
    let started = Instant::now();
    let puts: Vec<_> = futures_util::stream::iter(&keys)
        .map(|key| {
            fetcher.store(
                key,
                piece.clone(),
                &Condition::Always,
                Tried::First,
                deadline(),
            )
        })
        .buffer_unordered(at_once)
        .collect()
        .await;
    let took = started.elapsed();
    for put in puts {
        put?;
    }
    let bytes = (PIECES as u64 * PIECE) as f64 / MIB as f64;
    said.say("put_mib_s", format!("{:.0}", bytes / took.as_secs_f64()));
    let started = Instant::now();
    let gets: Vec<_> = futures_util::future::join_all(keys.iter().map(|key| async move {
        let mut into = vec![0; usize::try_from(PIECE).unwrap_or(0)];
        fetcher
            .fetch(
                &mut [Want {
                    key,
                    at: 0,
                    into: &mut into,
                }],
                deadline(),
            )
            .await
            .map(|()| into)
    }))
    .await;
    let took = started.elapsed();
    for got in gets {
        if got? != piece {
            return Err("a piece read back is not the piece put".into());
        }
    }
    said.say("get_mib_s", format!("{:.0}", bytes / took.as_secs_f64()));
    Ok(())
}

/// One piece at a time: a put's whole time, and a get's first byte and whole
/// time, at the median and the 99th percentile.
async fn one_by_one(
    fetcher: &Fetcher,
    client: &Client,
    prefix: &str,
    said: &mut Said,
) -> Result<(), Failure> {
    let piece = body(2);
    let mut puts = Vec::new();
    let mut keys = Vec::new();
    for n in 0..ONE_BY_ONE {
        let key = key(prefix, &format!("one/{n:03}"))?;
        let started = Instant::now();
        fetcher
            .store(
                &key,
                piece.clone(),
                &Condition::Always,
                Tried::First,
                deadline(),
            )
            .await?;
        puts.push(started.elapsed());
        keys.push(key);
    }
    let (p50, p99) = quantiles(puts);
    said.ms("put_piece_ms_p50", p50);
    said.ms("put_piece_ms_p99", p99);
    client.record_first_bytes();
    let mut gets = Vec::new();
    for key in &keys {
        let mut into = vec![0; piece.len()];
        let started = Instant::now();
        fetcher
            .fetch(
                &mut [Want {
                    key,
                    at: 0,
                    into: &mut into,
                }],
                deadline(),
            )
            .await?;
        gets.push(started.elapsed());
    }
    let (first_p50, first_p99) = quantiles(client.first_bytes());
    said.ms("get_first_byte_ms_p50", first_p50);
    said.ms("get_first_byte_ms_p99", first_p99);
    let (p50, p99) = quantiles(gets);
    said.ms("get_piece_ms_p50", p50);
    said.ms("get_piece_ms_p99", p99);
    Ok(())
}

fn quantiles(mut took: Vec<Duration>) -> (Duration, Duration) {
    took.sort_unstable();
    let at = |q: f64| {
        took.get(((took.len().max(1) - 1) as f64 * q) as usize)
            .copied()
            .unwrap_or_default()
    };
    (at(0.5), at(0.99))
}

/// A pool on the store under `prefix`/`name`/, as a worker opens one.
fn pool(
    fetcher: &Fetcher,
    runtime: &tokio::runtime::Runtime,
    prefix: &str,
    name: &str,
) -> BucketPool {
    let objects: Arc<dyn Objects> =
        Arc::new(Remote::on(fetcher.clone(), runtime.handle().clone(), false));
    BucketPool::new(
        objects,
        Settings::new(format!("{prefix}{name}"), 2 * WAKE, SEGMENT),
    )
}

/// `size` bytes written as a save writes them: steps of 1 MiB from one
/// thread, as many on their way as the pool wants, then a flush.
fn written(pool: &BucketPool, size: u64) -> Result<Duration, Failure> {
    let in_flight = usize::try_from(pool.writes_in_flight() / STEP).unwrap_or(256);
    let (sent, came) = mpsc::channel();
    let mut on_their_way = 0usize;
    let step: Vec<u8> = (0..STEP).map(|at| (at % 253) as u8).collect();
    let started = Instant::now();
    for at in (0..size).step_by(usize::try_from(STEP).unwrap_or(1)) {
        let sent = sent.clone();
        pool.write_then(
            at,
            &step,
            Box::new(move |written| {
                let _ = sent.send(written);
            }),
        );
        on_their_way += 1;
        while on_their_way >= in_flight {
            came.recv()??;
            on_their_way -= 1;
        }
    }
    while on_their_way > 0 {
        came.recv()??;
        on_their_way -= 1;
    }
    pool.flush()?;
    Ok(started.elapsed())
}

fn save(
    fetcher: &Fetcher,
    runtime: &tokio::runtime::Runtime,
    client: &Client,
    prefix: &str,
    said: &mut Said,
) -> Result<(), Failure> {
    let before = client.traffic().requests;
    let pool = pool(fetcher, runtime, prefix, "save");
    let took = std::thread::scope(|scope| scope.spawn(|| written(&pool, SAVE)).join())
        .map_err(|_| "the save's thread failed")??;
    said.say("save_256mib_s", format!("{:.2}", took.as_secs_f64()));
    said.say(
        "save_mib_s",
        format!("{:.0}", (SAVE / MIB) as f64 / took.as_secs_f64()),
    );
    said.say("save_requests", client.traffic().requests - before);
    Ok(())
}

/// 4 GiB written as a save, then read whole by another pool, as a wake
/// brings a layer of memory: every piece asked for at once.
fn wake(
    fetcher: &Fetcher,
    runtime: &tokio::runtime::Runtime,
    client: &Client,
    prefix: &str,
    said: &mut Said,
) -> Result<(), Failure> {
    let saver = pool(fetcher, runtime, prefix, "wake");
    let saved = std::thread::scope(|scope| scope.spawn(|| written(&saver, WAKE)).join())
        .map_err(|_| "the wake's save failed")??;
    said.say("wake_saved_s", format!("{:.2}", saved.as_secs_f64()));
    drop(saver);
    let waker = pool(fetcher, runtime, prefix, "wake");
    let before = client.traffic().requests;
    client.record_first_bytes();
    let pieces = WAKE / PIECE;
    let (sent, came) = mpsc::channel();
    let wrong = Arc::new(Mutex::new(None::<String>));
    let started = Instant::now();
    for n in 0..pieces {
        let (sent, wrong) = (sent.clone(), Arc::clone(&wrong));
        waker.read_into_then(
            n * PIECE,
            vec![0; usize::try_from(PIECE).unwrap_or(0)],
            Box::new(move |read| {
                match read {
                    Ok(bytes)
                        if bytes
                            .iter()
                            .enumerate()
                            .all(|(at, byte)| *byte == ((at as u64 % STEP) % 253) as u8) => {}
                    Ok(_) => {
                        *wrong
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(String::from("a piece woken is not the piece saved"));
                    }
                    Err(error) => {
                        *wrong
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(error.to_string());
                    }
                }
                let _ = sent.send(());
            }),
        );
    }
    for _ in 0..pieces {
        came.recv_timeout(Duration::from_secs(120))?;
    }
    let took = started.elapsed();
    let wrong = wrong
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(wrong) = wrong {
        return Err(wrong.into());
    }
    said.say("wake_4gib_s", format!("{:.2}", took.as_secs_f64()));
    said.say(
        "wake_mib_s",
        format!("{:.0}", (WAKE / MIB) as f64 / took.as_secs_f64()),
    );
    let (p50, p99) = quantiles(client.first_bytes());
    said.ms("wake_first_byte_ms_p50", p50);
    said.ms("wake_first_byte_ms_p99", p99);
    said.say("wake_requests", client.traffic().requests - before);
    Ok(())
}

/// Every object under the prefix deleted; how many were, and how many are
/// left.
async fn delete_all(client: &Client, prefix: &str) -> (u64, u64) {
    let mut deleted = 0u64;
    for _ in 0..3 {
        let mut keys = Vec::new();
        let mut after: Option<String> = None;
        while let Ok(page) = client.list(prefix, after.as_deref()).await {
            keys.extend(page.objects.into_iter().map(|listed| listed.key));
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        if keys.is_empty() {
            return (deleted, 0);
        }
        let gone: Vec<_> = futures_util::stream::iter(&keys)
            .map(|key| client.delete(key))
            .buffer_unordered(64)
            .collect()
            .await;
        deleted += gone.iter().filter(|gone| gone.is_ok()).count() as u64;
    }
    let left = client
        .list(prefix, None)
        .await
        .map_or(u64::MAX, |page| page.objects.len() as u64);
    (deleted, left)
}

/// The store's configuration from the stage's flags: the host's role for its
/// key. For a dry run against a local store, `VIRTAX_REAL_ADDRESS`,
/// `VIRTAX_REAL_PLAIN` and `VIRTAX_REAL_ACCESS_KEY` with `_SECRET_KEY` stand in.
pub fn config(endpoint: Option<&str>, bucket: &str, region: &str) -> Result<Config, Failure> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    use virtax_bucket::{Addressing, Deadlines, Endpoint, METADATA, Provider, Service, Wire};
    let service = match bucket.ends_with("--x-s3") {
        true => Service::S3Express,
        false => Service::S3,
    };
    let host = match endpoint {
        Some(given) => {
            let host = given
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .split('/')
                .next()
                .unwrap_or_default();
            host.strip_prefix(&format!("{bucket}."))
                .unwrap_or(host)
                .to_owned()
        }
        None => match service {
            Service::S3Express => Endpoint::zonal(bucket, region)?.host,
            _ => format!("s3.{region}.amazonaws.com"),
        },
    };
    let plain = std::env::var_os("VIRTAX_REAL_PLAIN").is_some();
    let endpoint = Endpoint {
        host,
        port: if plain { 80 } else { 443 },
        address: std::env::var("VIRTAX_REAL_ADDRESS")
            .ok()
            .map(|at| at.parse())
            .transpose()?,
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_platform_verifier()?
    .with_no_client_auth();
    Ok(Config {
        endpoint,
        bucket: bucket.to_owned(),
        region: region.to_owned(),
        addressing: Addressing::VirtualHosted,
        service,
        credentials: match (
            std::env::var("VIRTAX_REAL_ACCESS_KEY"),
            std::env::var("VIRTAX_REAL_SECRET_KEY"),
        ) {
            (Ok(access_key), Ok(secret)) => Provider::fixed(virtax_bucket::Credentials {
                access_key,
                secret: virtax_bucket::Secret::new(secret),
                token: None,
            }),
            _ => Provider::host(METADATA),
        },
        wire: match plain {
            true => Wire::Plain,
            false => Wire::Tls(Arc::new(tls)),
        },
        deadlines: Deadlines::default(),
    })
}
