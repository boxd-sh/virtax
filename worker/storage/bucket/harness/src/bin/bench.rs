//! Measures the object store client against the test store behind the proxy, in
//! a process of their own so each side's processor time is its own, and prints
//! the tables in Markdown. `bucket-bench serve …` is that other process.
//!
//! `bucket-bench real [OUT] [SECTION…]` runs it against a real endpoint instead:
//! `VIRTAX_BENCH_ENDPOINT` (host[:port], https; `http://` before it for a local
//! store), `VIRTAX_BENCH_BUCKET`,
//! `VIRTAX_BENCH_REGION`, `VIRTAX_BENCH_PREFIX` (where its objects go, all
//! deleted after), optionally `VIRTAX_BENCH_SERVICE` (s3 or s3express) and
//! `VIRTAX_BENCH_ADDRESSING` (virtual or path), and the key in
//! `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use rustls::pki_types::CertificateDer;
use rustls_platform_verifier::BuilderVerifierExt as _;
use sha2::Digest as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::Instant;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Credentials, Deadlines, Endpoint, Failed, Fetcher,
    Hedge, InFlight, Key, Provider, Secret, Service, Settings, Token, Want, Wire,
};
use virtax_bucket_harness::{Faults, Front, Latency, Proxy, Rate, Share, certified, trusting};
use virtax_bucket_store::{ACCESS_KEY, BUCKET, SECRET_KEY, Store};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const PIECE: u64 = 4 * MIB;
const SEGMENT: &str = "bench/segment";
/// Linux reports processor time in these ticks a second in `/proc/<pid>/stat`.
const TICKS: f64 = 100.0;

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, Default)]
struct Spec {
    median_us: u64,
    p99_us: u64,
    slow_down: u16,
    reset: u16,
    per_connection_mibps: u64,
    in_all_mibps: u64,
    object_mib: u64,
    tls: bool,
}

impl Spec {
    fn object(object_mib: u64) -> Self {
        Self {
            object_mib,
            ..Self::default()
        }
    }

    fn latency(self, median_ms: u64) -> Self {
        Self {
            median_us: median_ms * 1000,
            p99_us: median_ms * 4000,
            ..self
        }
    }

    fn args(self) -> Vec<String> {
        let mut args = vec![
            "serve".to_owned(),
            self.median_us.to_string(),
            self.p99_us.to_string(),
            self.slow_down.to_string(),
            self.reset.to_string(),
            self.per_connection_mibps.to_string(),
            self.in_all_mibps.to_string(),
            self.object_mib.to_string(),
        ];
        if self.tls {
            args.push("tls".to_owned());
        }
        args
    }

    fn parse(args: &[String]) -> Result<Self, Failure> {
        let number = |at: usize| -> Result<u64, Failure> {
            Ok(args.get(at).ok_or("too few arguments")?.parse()?)
        };
        Ok(Self {
            median_us: number(0)?,
            p99_us: number(1)?,
            slow_down: u16::try_from(number(2)?)?,
            reset: u16::try_from(number(3)?)?,
            per_connection_mibps: number(4)?,
            in_all_mibps: number(5)?,
            object_mib: number(6)?,
            tls: args.get(7).is_some_and(|word| word == "tls"),
        })
    }

    fn faults(self) -> Result<Faults, Failure> {
        let rate = |mibps: u64| NonZeroU64::new(mibps).map(Rate::mib_per_second);
        Ok(Faults {
            first_byte: match (self.median_us, self.p99_us) {
                (0, _) => Latency::None,
                (median, p99) => Latency::Tailed {
                    median: Duration::from_micros(median),
                    p99: Duration::from_micros(p99),
                },
            },
            per_connection: rate(self.per_connection_mibps),
            in_all: rate(self.in_all_mibps),
            slow_down: Share::per_mille(self.slow_down).ok_or("a share is at most 1000")?,
            reset: Share::per_mille(self.reset).ok_or("a share is at most 1000")?,
        })
    }
}

fn pattern(len: u64) -> Bytes {
    Bytes::from(
        (0..len)
            .map(|n| u8::try_from(n % 251).unwrap_or(0))
            .collect::<Vec<_>>(),
    )
}

async fn serve(spec: Spec) -> Result<(), Failure> {
    let store = Store::new();
    store.insert(SEGMENT, pattern(spec.object_mib * MIB));
    let (upstream, _task) = store.serve().await?;
    let front = match spec.tls {
        true => {
            let made = certified()?;
            println!("certificate {}", hex(&made.certificate));
            Front::Tls(made.server)
        }
        false => Front::Plain,
    };
    let proxy = Proxy::start(upstream, front, spec.faults()?, 11).await?;
    println!("ready {}", proxy.at());
    let mut stdin = tokio::io::stdin();
    let mut sink = Vec::new();
    let _ = stdin.read_to_end(&mut sink).await;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(text: &str) -> Result<Vec<u8>, Failure> {
    (0..text.len())
        .step_by(2)
        .map(|at| {
            Ok(u8::from_str_radix(
                text.get(at..at + 2).ok_or("odd hex")?,
                16,
            )?)
        })
        .collect()
}

/// A real endpoint, from the environment, for `bucket-bench real`: the
/// harness's faults do not apply and only the rows that make sense there run.
struct Real {
    host: String,
    port: u16,
    bucket: String,
    region: String,
    prefix: String,
    service: Service,
    addressing: Addressing,
    wire: Wire,
}

static REAL: std::sync::OnceLock<Real> = std::sync::OnceLock::new();

fn variable(name: &str) -> Result<String, Failure> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

impl Real {
    fn from_env() -> Result<Self, Failure> {
        let endpoint = variable("VIRTAX_BENCH_ENDPOINT")?;
        let (endpoint, plain) = match endpoint.strip_prefix("http://") {
            Some(local) => (local.to_owned(), true),
            None => (endpoint, false),
        };
        let (host, port) = match endpoint.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), port.parse()?),
            None => (endpoint, 443),
        };
        let service = match variable("VIRTAX_BENCH_SERVICE").as_deref() {
            Ok("s3express") => Service::S3Express,
            Ok("s3") | Err(_) => Service::S3,
            Ok(other) => {
                return Err(format!("VIRTAX_BENCH_SERVICE is s3 or s3express, not {other}").into());
            }
        };
        let addressing = match variable("VIRTAX_BENCH_ADDRESSING").as_deref() {
            Ok("path") => Addressing::Path,
            Ok("virtual") | Err(_) => Addressing::VirtualHosted,
            Ok(other) => {
                return Err(
                    format!("VIRTAX_BENCH_ADDRESSING is path or virtual, not {other}").into(),
                );
            }
        };
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
        Ok(Self {
            host,
            port,
            bucket: variable("VIRTAX_BENCH_BUCKET")?,
            region: variable("VIRTAX_BENCH_REGION")?,
            prefix: variable("VIRTAX_BENCH_PREFIX")?,
            service,
            addressing,
            wire: match plain {
                true => Wire::Plain,
                false => Wire::Tls(Arc::new(tls)),
            },
        })
    }

    fn config(&self) -> Config {
        Config {
            endpoint: Endpoint {
                host: self.host.clone(),
                port: self.port,
            },
            bucket: self.bucket.clone(),
            region: self.region.clone(),
            addressing: self.addressing,
            service: self.service,
            credentials: Provider::new(|| {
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
            }),
            wire: self.wire.clone(),
            deadlines: Deadlines::default(),
        }
    }
}

fn real() -> bool {
    REAL.get().is_some()
}

fn key(name: &str) -> Result<Key, Failure> {
    let prefix = REAL.get().map_or("", |real| real.prefix.as_str());
    Ok(Key::new(format!("{prefix}{name}"))?)
}

enum Server {
    Local {
        child: Box<Child>,
        at: SocketAddr,
        wire: Wire,
    },
    Real(&'static Real),
}

impl Server {
    async fn start(spec: Spec) -> Result<Self, Failure> {
        if let Some(real) = REAL.get() {
            return Ok(Self::Real(real));
        }
        let mut child = Command::new(std::env::current_exe()?)
            .args(spec.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
        let mut wire = Wire::Plain;
        loop {
            let line = lines.next_line().await?.ok_or("the server ended")?;
            match line.split_once(' ') {
                Some(("certificate", der)) => {
                    wire = Wire::Tls(trusting(CertificateDer::from(unhex(der)?))?);
                }
                Some(("ready", at)) => {
                    return Ok(Self::Local {
                        child: Box::new(child),
                        at: at.parse()?,
                        wire,
                    });
                }
                _ => return Err(format!("the server said {line:?}").into()),
            }
        }
    }

    fn cpu(&self) -> f64 {
        match self {
            Self::Local { child, .. } => child
                .id()
                .map_or(0.0, |pid| cpu_of(&format!("/proc/{pid}/stat"))),
            Self::Real(_) => 0.0,
        }
    }

    async fn client(&self) -> Result<Client, Failure> {
        let config = match self {
            Self::Real(real) => real.config(),
            Self::Local { at, wire, .. } => Config {
                endpoint: Endpoint {
                    host: at.ip().to_string(),
                    port: at.port(),
                },
                bucket: BUCKET.to_owned(),
                region: "us-east-1".to_owned(),
                addressing: Addressing::Path,
                service: Service::S3,
                credentials: Provider::fixed(Credentials {
                    access_key: ACCESS_KEY.to_owned(),
                    secret: Secret::new(SECRET_KEY.to_owned()),
                    token: None,
                }),
                wire: wire.clone(),
                deadlines: Deadlines::default(),
            },
        };
        Ok(Client::connect(config).await?)
    }
}

/// On a real endpoint the segment is written first and everything the run
/// wrote is deleted after it.
async fn stage(object_mib: u64) -> Result<(), Failure> {
    if let Some(real) = REAL.get() {
        let client = Client::connect(real.config()).await?;
        client
            .put(
                &key(SEGMENT)?,
                pattern(object_mib * MIB),
                &Condition::Always,
            )
            .await?;
    }
    Ok(())
}

async fn clean() -> Result<(), Failure> {
    if let Some(real) = REAL.get() {
        let client = Client::connect(real.config()).await?;
        let mut keys = vec![key(SEGMENT)?];
        for n in 0..PUT_KEYS {
            keys.push(key(&format!("bench/put/{n}"))?);
        }
        let failed = client.delete_many(&keys).await?;
        if !failed.is_empty() {
            return Err(format!("{} keys were not deleted", failed.len()).into());
        }
    }
    Ok(())
}

#[expect(clippy::cast_precision_loss, reason = "ticks far below 2^53")]
fn cpu_of(path: &str) -> f64 {
    let Ok(stat) = std::fs::read_to_string(path) else {
        return 0.0;
    };
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map_or(Vec::new(), |(_, rest)| rest.split_whitespace().collect());
    let tick = |at: usize| fields.get(at).and_then(|field| field.parse::<u64>().ok());
    match (tick(11), tick(12)) {
        (Some(user), Some(system)) => (user + system) as f64 / TICKS,
        _ => 0.0,
    }
}

fn own_cpu() -> f64 {
    cpu_of("/proc/self/stat")
}

struct Took {
    wall: f64,
    client_cpu: f64,
    server_cpu: f64,
}

impl Took {
    #[expect(clippy::cast_precision_loss, reason = "byte counts far below 2^53")]
    fn row(&self, bytes: u64) -> String {
        let gib = bytes as f64 / GIB as f64;
        format!(
            "{:.2} | {:.2} | {:.2}",
            gib / self.wall,
            self.client_cpu / gib,
            self.server_cpu / gib
        )
    }
}

async fn measured<F: Future<Output = Result<(), Failure>>>(
    server: &Server,
    work: F,
) -> Result<Took, Failure> {
    let (client_cpu, server_cpu, started) = (own_cpu(), server.cpu(), Instant::now());
    work.await?;
    Ok(Took {
        wall: started.elapsed().as_secs_f64(),
        client_cpu: own_cpu() - client_cpu,
        server_cpu: server.cpu() - server_cpu,
    })
}

fn settings(in_flight: usize, hedge: Hedge) -> Settings {
    Settings {
        part: NonZeroU64::new(PIECE).unwrap_or(NonZeroU64::MIN),
        in_flight: InFlight::Fixed(NonZeroUsize::new(in_flight).unwrap_or(NonZeroUsize::MIN)),
        hedge,
        ..Settings::default()
    }
}

fn hedged() -> Hedge {
    Hedge::After {
        quantile: 0.95,
        least: Duration::from_millis(1),
        most_size: MIB,
    }
}

fn segment() -> Key {
    key(SEGMENT).unwrap_or_else(|_| unreachable!("a short key"))
}

const PUT_KEYS: u64 = 16;

/// `total` bytes of 4 MiB pieces of the segment, `readers` at a time, each
/// into its own buffer.
async fn bring(fetcher: &Fetcher, object: u64, total: u64, readers: usize) -> Result<(), Failure> {
    let next = Arc::new(AtomicU64::new(0));
    let pieces = total / PIECE;
    let tasks: Vec<_> = (0..readers)
        .map(|_| {
            let (fetcher, next) = (fetcher.clone(), Arc::clone(&next));
            tokio::spawn(async move {
                let key = segment();
                let mut into = vec![0; usize::try_from(PIECE).unwrap_or(0)];
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= pieces {
                        return Ok::<(), Failed>(());
                    }
                    let at = (n * PIECE) % object;
                    fetcher
                        .fetch(
                            &mut [Want {
                                key: &key,
                                at,
                                into: &mut into,
                            }],
                            Instant::now() + Duration::from_secs(60),
                        )
                        .await?;
                }
            })
        })
        .collect();
    for task in tasks {
        task.await??;
    }
    Ok(())
}

async fn throughput(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### Ranged GETs of 4 MiB pieces\n\n| first byte | in flight | moved | GiB/s | client cpu s/GiB | store+proxy cpu s/GiB |\n|---|---|---|---|---|---|"
    )?;
    for (median_ms, in_flight, total) in [
        (0, 1, 8 * GIB),
        (0, 16, 8 * GIB),
        (0, 64, 8 * GIB),
        (0, 256, 8 * GIB),
        (20, 1, GIB),
        (20, 16, 8 * GIB),
        (20, 64, 8 * GIB),
        (20, 256, 8 * GIB),
    ] {
        if real() && median_ms > 0 {
            continue;
        }
        let server = Server::start(Spec::object(256).latency(median_ms)).await?;
        let fetcher = Fetcher::new(server.client().await?, settings(in_flight, Hedge::Off));
        let took = measured(&server, bring(&fetcher, 256 * MIB, total, in_flight)).await?;
        writeln!(
            out,
            "| {} | {in_flight} | {} GiB | {} |",
            first_byte(median_ms),
            total / GIB,
            took.row(total)
        )?;
    }
    Ok(())
}

fn first_byte(median_ms: u64) -> String {
    if real() {
        return "the store's own".to_owned();
    }
    match median_ms {
        0 => "none".to_owned(),
        ms => format!("{ms} ms (p99 {} ms)", ms * 4),
    }
}

#[expect(clippy::cast_precision_loss, reason = "durations far below 2^53 µs")]
fn ms(took: Duration) -> f64 {
    took.as_micros() as f64 / 1000.0
}

async fn cold(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### Cold 4 KiB reads, 16 at a time, 2000 of them\n\n| first byte | hedging | p50 ms | p99 ms | worst ms | extra requests |\n|---|---|---|---|---|---|"
    )?;
    let medians: &[u64] = match real() {
        true => &[0],
        false => &[5, 20, 100],
    };
    for &median_ms in medians {
        for hedge in [Hedge::Off, hedged()] {
            let server = Server::start(Spec::object(256).latency(median_ms)).await?;
            let fetcher = Fetcher::new(server.client().await?, settings(16, hedge));
            let mut took = small_reads(&fetcher, 2000, 16).await?;
            took.sort_unstable();
            let counts = fetcher.counts();
            #[expect(clippy::cast_precision_loss, reason = "small counts")]
            let extra = counts.hedges as f64 / 2000.0 * 100.0;
            writeln!(
                out,
                "| {} | {} | {:.1} | {:.1} | {:.1} | {extra:.1} % |",
                first_byte(median_ms),
                match hedge {
                    Hedge::Off => "off",
                    Hedge::After { .. } => "after p95",
                },
                ms(took[took.len() / 2]),
                ms(took[took.len() * 99 / 100]),
                ms(took[took.len() - 1]),
            )?;
        }
    }
    Ok(())
}

async fn small_reads(
    fetcher: &Fetcher,
    count: u64,
    at_once: u64,
) -> Result<Vec<Duration>, Failure> {
    let tasks: Vec<_> = (0..at_once)
        .map(|lane| {
            let fetcher = fetcher.clone();
            tokio::spawn(async move {
                let key = segment();
                let mut into = vec![0; 4096];
                let mut took = Vec::new();
                let mut n = lane;
                while n < count {
                    let at = (n.wrapping_mul(0x9e37_79b9) % (256 * 256)) * 4096;
                    let started = Instant::now();
                    fetcher
                        .fetch(
                            &mut [Want {
                                key: &key,
                                at,
                                into: &mut into,
                            }],
                            started + Duration::from_secs(30),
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

async fn puts(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### PUTs (unsigned payload, CRC32C)\n\n| object | in flight | moved | GiB/s | client cpu s/GiB | store+proxy cpu s/GiB |\n|---|---|---|---|---|---|"
    )?;
    for (size, in_flight) in [(4 * MIB, 16), (4 * MIB, 64), (64 * MIB, 16)] {
        let server = Server::start(Spec::object(1)).await?;
        let fetcher = Fetcher::new(server.client().await?, settings(in_flight, Hedge::Off));
        let total = 4 * GIB;
        let body = pattern(size);
        let took = measured(&server, async {
            let next = Arc::new(AtomicU64::new(0));
            let tasks: Vec<_> = (0..in_flight)
                .map(|_| {
                    let (fetcher, next, body) = (fetcher.clone(), Arc::clone(&next), body.clone());
                    tokio::spawn(async move {
                        loop {
                            let n = next.fetch_add(1, Ordering::Relaxed);
                            if n >= total / size {
                                return Ok::<(), Failure>(());
                            }
                            let key = key(&format!("bench/put/{}", n % PUT_KEYS))?;
                            fetcher
                                .store(
                                    &key,
                                    body.clone(),
                                    &Condition::Always,
                                    Instant::now() + Duration::from_secs(60),
                                )
                                .await?;
                        }
                    })
                })
                .collect();
            for task in tasks {
                task.await??;
            }
            Ok(())
        })
        .await?;
        writeln!(
            out,
            "| {} MiB | {in_flight} | {} GiB | {} |",
            size / MIB,
            total / GIB,
            took.row(total)
        )?;
    }
    Ok(())
}

async fn segments(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### A 64 MiB segment, first byte {}, {}, 8 times\n\n| read as | ms a segment | MiB/s |\n|---|---|---|",
        first_byte(20),
        match real() {
            true => "the store's own bandwidth",
            false => "each connection capped at 96 MiB/s",
        }
    )?;
    let spec = Spec {
        per_connection_mibps: 96,
        ..Spec::object(64).latency(20)
    };
    for part_mib in [64, 16, 8, 4] {
        let server = Server::start(spec).await?;
        let fetcher = Fetcher::new(
            server.client().await?,
            Settings {
                part: NonZeroU64::new(part_mib * MIB).unwrap_or(NonZeroU64::MIN),
                in_flight: InFlight::Fixed(NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN)),
                hedge: Hedge::Off,
                ..Settings::default()
            },
        );
        let key = segment();
        let mut into = vec![0; usize::try_from(64 * MIB).unwrap_or(0)];
        let started = Instant::now();
        for _ in 0..8 {
            fetcher
                .fetch(
                    &mut [Want {
                        key: &key,
                        at: 0,
                        into: &mut into,
                    }],
                    Instant::now() + Duration::from_secs(60),
                )
                .await?;
        }
        let each = started.elapsed().as_secs_f64() / 8.0;
        writeln!(
            out,
            "| {} | {:.0} | {:.0} |",
            match part_mib {
                64 => "one GET".to_owned(),
                part => format!("{} GETs of {part} MiB", 64 / part),
            },
            each * 1000.0,
            64.0 / each
        )?;
    }
    Ok(())
}

async fn joins(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### 256 wants of 4 KiB inside one 4 MiB piece, first byte {}, 16 in flight\n\n| joined when apart by at most | requests | ms |\n|---|---|---|",
        first_byte(20)
    )?;
    for gap in [0, 64 << 10, MIB] {
        let server = Server::start(Spec::object(64).latency(20)).await?;
        let fetcher = Fetcher::new(
            server.client().await?,
            Settings {
                join_gap: gap,
                ..settings(16, Hedge::Off)
            },
        );
        let key = segment();
        let mut bufs = vec![vec![0_u8; 4096]; 256];
        let mut wants: Vec<Want<'_>> = bufs
            .iter_mut()
            .enumerate()
            .map(|(n, into)| Want {
                key: &key,
                at: (u64::try_from(n).unwrap_or(0).wrapping_mul(0x9e37) % 1024) * 4096,
                into,
            })
            .collect();
        wants.sort_by_key(|want| want.at);
        wants.dedup_by_key(|want| want.at);
        let started = Instant::now();
        fetcher
            .fetch(&mut wants, Instant::now() + Duration::from_secs(60))
            .await?;
        writeln!(
            out,
            "| {} | {} | {:.0} |",
            match gap {
                0 => "touching only".to_owned(),
                gap => format!("{} KiB", gap >> 10),
            },
            fetcher.counts().requests,
            ms(started.elapsed())
        )?;
    }
    Ok(())
}

async fn faults(out: &mut String) -> Result<(), Failure> {
    if real() {
        return Ok(());
    }
    writeln!(
        out,
        "\n### Under faults: 2 GiB of 4 MiB pieces, 64 readers, adaptive in flight, 60 s deadline\n\n| faults | errors | GiB/s | requests a piece | retries | limit at the end |\n|---|---|---|---|---|---|"
    )?;
    for (slow_down, reset) in [(0, 0), (50, 0), (0, 20), (50, 20)] {
        let server = Server::start(Spec {
            slow_down,
            reset,
            ..Spec::object(256)
        })
        .await?;
        let fetcher = Fetcher::new(
            server.client().await?,
            Settings {
                part: NonZeroU64::new(PIECE).unwrap_or(NonZeroU64::MIN),
                hedge: Hedge::Off,
                ..Settings::default()
            },
        );
        let total = 2 * GIB;
        let started = Instant::now();
        let errors = match bring(&fetcher, 256 * MIB, total, 64).await {
            Ok(()) => "none".to_owned(),
            Err(error) => error.to_string(),
        };
        let counts = fetcher.counts();
        #[expect(clippy::cast_precision_loss, reason = "small counts")]
        let per_piece = counts.requests as f64 / (total / PIECE) as f64;
        writeln!(
            out,
            "| SlowDown {:.0} %, resets {:.0} % | {errors} | {:.2} | {per_piece:.2} | {} | {} |",
            f64::from(slow_down) / 10.0,
            f64::from(reset) / 10.0,
            2.0 / started.elapsed().as_secs_f64(),
            counts.retries,
            counts.in_flight_limit
        )?;
    }
    let server = Server::start(Spec {
        slow_down: 1000,
        ..Spec::object(256)
    })
    .await?;
    let fetcher = Fetcher::new(
        server.client().await?,
        Settings {
            part: NonZeroU64::new(PIECE).unwrap_or(NonZeroU64::MIN),
            hedge: Hedge::Off,
            ..Settings::default()
        },
    );
    let started = Instant::now();
    let by = started + Duration::from_secs(3);
    let key = segment();
    let mut into = vec![0; usize::try_from(64 * PIECE).unwrap_or(0)];
    let read = fetcher
        .fetch(
            &mut [Want {
                key: &key,
                at: 0,
                into: &mut into,
            }],
            by,
        )
        .await;
    let counts = fetcher.counts();
    writeln!(
        out,
        "\nEvery request answered SlowDown for 3 s, 64 pieces wanted: {} after {:.2} s, {} requests in all ({:.0} a second), the limit down to {}.",
        match read {
            Err(Failed::Deadline { .. }) => "the deadline",
            Err(_) => "another error",
            Ok(()) => "done",
        },
        started.elapsed().as_secs_f64(),
        counts.requests,
        f64::from(u32::try_from(counts.requests).unwrap_or(u32::MAX)) / 3.0,
        counts.in_flight_limit
    )?;
    Ok(())
}

async fn warm(out: &mut String) -> Result<(), Failure> {
    writeln!(
        out,
        "\n### 64 cold 4 KiB reads at once over TLS, 5 ms first byte\n\n| connections | ms until all are in |\n|---|---|"
    )?;
    for warmed in [false, true] {
        let server = Server::start(Spec {
            tls: true,
            ..Spec::object(256).latency(5)
        })
        .await?;
        let client = server.client().await?;
        let opened = match warmed {
            true => client.warm(64).await,
            false => 0,
        };
        let fetcher = Fetcher::new(client, settings(64, Hedge::Off));
        let started = Instant::now();
        small_reads(&fetcher, 64, 64).await?;
        writeln!(
            out,
            "| {} | {:.1} |",
            match opened {
                0 => "opened on demand".to_owned(),
                opened => format!("{opened} opened ahead"),
            },
            ms(started.elapsed())
        )?;
    }
    Ok(())
}

fn hashing(out: &mut String) {
    let data = vec![7_u8; usize::try_from(GIB).unwrap_or(0)];
    let started = std::time::Instant::now();
    let digest = sha2::Sha256::digest(&data);
    let sha = started.elapsed().as_secs_f64();
    let started = std::time::Instant::now();
    let crc = crc32c::crc32c(&data);
    let crc_took = started.elapsed().as_secs_f64();
    let mut copy = vec![0_u8; data.len()];
    let started = std::time::Instant::now();
    copy.copy_from_slice(&data);
    let copied = started.elapsed().as_secs_f64();
    std::hint::black_box((digest, crc, &copy));
    let _ = writeln!(
        out,
        "\n### One core over 1 GiB\n\n| work | s/GiB |\n|---|---|\n| SHA-256 (a signed payload) | {sha:.3} |\n| CRC32C (unsigned payload, checksum) | {crc_took:.3} |\n| one more copy of the bytes | {copied:.3} |",
    );
}

async fn bench(only: &[String]) -> Result<String, Failure> {
    let mut out = String::from(match real() {
        true => "## Object store client against a real endpoint\n",
        false => "## Object store client on loopback\n",
    });
    let started = Instant::now();
    stage(256).await?;
    let runs = |name: &str| only.is_empty() || only.iter().any(|asked| asked == name);
    if runs("throughput") {
        throughput(&mut out).await?;
    }
    if runs("cold") {
        cold(&mut out).await?;
    }
    if runs("puts") {
        puts(&mut out).await?;
    }
    if runs("segments") {
        segments(&mut out).await?;
    }
    if runs("joins") {
        joins(&mut out).await?;
    }
    if runs("faults") {
        faults(&mut out).await?;
    }
    if runs("warm") {
        warm(&mut out).await?;
    }
    if runs("hashing") {
        hashing(&mut out);
    }
    clean().await?;
    writeln!(
        out,
        "\n{} cores; the whole run took {:.0} s.",
        std::thread::available_parallelism().map_or(0, NonZeroUsize::get),
        started.elapsed().as_secs_f64()
    )?;
    Ok(out)
}

fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match args.first().map(String::as_str) {
        Some("serve") => runtime.block_on(serve(Spec::parse(&args[1..])?)),
        Some("real") => {
            REAL.set(Real::from_env()?)
                .map_err(|_| "the endpoint is set once")?;
            let (path, only) = args[1..]
                .split_first()
                .map_or((None, &[][..]), |(path, only)| (Some(path), only));
            let out = runtime.block_on(bench(only))?;
            println!("{out}");
            if let Some(path) = path {
                std::fs::write(PathBuf::from(path), out)?;
            }
            Ok(())
        }
        _ => {
            let (path, only) = args
                .split_first()
                .map_or((None, &[][..]), |(path, only)| (Some(path), only));
            let out = runtime.block_on(bench(only))?;
            println!("{out}");
            if let Some(path) = path {
                std::fs::write(PathBuf::from(path), out)?;
            }
            Ok(())
        }
    }
}
