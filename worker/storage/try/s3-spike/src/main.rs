//! The S3 pool's spike: what a bucket of an S3-compatible store answers, and
//! how fast, for the requests a pool in a bucket would make. Run on a host
//! beside the bucket, with its endpoint, its name and a key in the
//! environment; it writes under a prefix of its own, deletes what it wrote,
//! and prints its figures as tables. Nothing of the environment is printed.

mod bucket;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::bail;
use bucket::{Bucket, Style};
use clap::Parser;

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

#[derive(Parser)]
#[command(
    about = "Measures a bucket for the S3 pool: latency by size and in flight, consistency, conditional writes"
)]
struct Arguments {
    /// How the bucket is named in a request's address.
    #[arg(long, value_enum, default_value = "path")]
    style: Style,
    /// The region the request is signed for (else S3_TEST_REGION, else us-east-1).
    #[arg(long)]
    region: Option<String>,
    /// Only these parts: sizes, ranges, overwrite, conditional, delete, list, rewrite.
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// The most bytes one cell of the latency tables writes or reads.
    #[arg(long, default_value_t = 1 << 30)]
    budget: usize,
    /// How long the piece rewritten while read is rewritten.
    #[arg(long, default_value_t = 20)]
    rewrite_seconds: u64,
}

/// Bytes that say which version and which offset they are: a read that
/// mixes two versions shows it.
fn pattern(version: u64, size: usize) -> bytes::Bytes {
    let mut data = vec![0u8; size];
    for (index, word) in data.chunks_mut(16).enumerate() {
        let stamp = [version.to_le_bytes(), (index as u64).to_le_bytes()].concat();
        word.copy_from_slice(&stamp[..word.len()]);
    }
    bytes::Bytes::from(data)
}

/// The versions a read holds, by its 16-byte words.
fn versions_in(data: &[u8]) -> Vec<u64> {
    let (words, _) = data.as_chunks::<16>();
    let mut seen: Vec<u64> = words
        .iter()
        .map(|word| u64::from_le_bytes(word[..8].try_into().expect("eight bytes")))
        .collect();
    seen.sort_unstable();
    seen.dedup();
    seen
}

struct Figures {
    count: usize,
    p50: Duration,
    p99: Duration,
    worst: Duration,
}

fn figures(mut times: Vec<Duration>) -> Figures {
    times.sort_unstable();
    let at = |share: f64| times[((times.len() as f64 * share) as usize).min(times.len() - 1)];
    Figures {
        count: times.len(),
        p50: at(0.50),
        p99: at(0.99),
        worst: *times.last().expect("at least one time"),
    }
}

fn ms(time: Duration) -> String {
    format!("{:.1}", time.as_secs_f64() * 1000.0)
}

fn size_name(size: usize) -> String {
    match size {
        size if size >= MIB => format!("{} MiB", size / MIB),
        size => format!("{} KiB", size / KIB),
    }
}

struct Spike {
    bucket: Arc<Bucket>,
    prefix: String,
    written: std::sync::Mutex<Vec<String>>,
}

impl Spike {
    fn key(&self, name: &str) -> String {
        let key = format!("{}/{name}", self.prefix);
        self.written.lock().expect("not poisoned").push(key.clone());
        key
    }

    async fn ok_put(&self, key: &str, data: bytes::Bytes) -> anyhow::Result<bucket::Answer> {
        let answer = self.bucket.put(key, data, &[]).await?;
        if answer.status != 200 {
            bail!(
                "a PUT was answered {}: {}",
                answer.status,
                String::from_utf8_lossy(&answer.body)
            );
        }
        Ok(answer)
    }

    /// PUT of `size` bytes, `inflight` at once: latency to the answer.
    async fn sizes(&self, budget: usize) -> anyhow::Result<()> {
        println!("\n## PUT and GET of whole objects, by size and in flight\n");
        println!(
            "| size | in flight | requests | PUT p50 ms | PUT p99 | PUT worst | PUT MiB/s | GET first byte p50 | GET p50 | GET p99 | GET worst | GET MiB/s |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
        for size in [4 * KIB, 64 * KIB, MIB, 4 * MIB, 16 * MIB, 64 * MIB] {
            for inflight in [1usize, 4, 16, 64] {
                let requests = (budget / size).clamp(inflight, 512).max(8);
                let keys: Vec<String> = (0..requests)
                    .map(|index| self.key(&format!("size-{size}-{inflight}-{index}")))
                    .collect();
                let data = pattern(1, size);
                let (puts, put_wall) = self
                    .many(&keys, inflight, |bucket, key| {
                        let data = data.clone();
                        async move { bucket.put(&key, data, &[]).await }
                    })
                    .await?;
                let (gets, get_wall) = self
                    .many(&keys, inflight, |bucket, key| async move {
                        bucket.get(&key, None).await
                    })
                    .await?;
                let rate =
                    |wall: Duration| (requests * size) as f64 / MIB as f64 / wall.as_secs_f64();
                let put = figures(puts.iter().map(|answer| answer.whole).collect());
                let first = figures(gets.iter().map(|answer| answer.first).collect());
                let get = figures(gets.iter().map(|answer| answer.whole).collect());
                println!(
                    "| {} | {inflight} | {} | {} | {} | {} | {:.0} | {} | {} | {} | {} | {:.0} |",
                    size_name(size),
                    put.count,
                    ms(put.p50),
                    ms(put.p99),
                    ms(put.worst),
                    rate(put_wall),
                    ms(first.p50),
                    ms(get.p50),
                    ms(get.p99),
                    ms(get.worst),
                    rate(get_wall),
                );
                self.clean(&keys).await;
            }
        }
        Ok(())
    }

    /// Ranged GETs from 4 MiB objects, the pieces a pool in a bucket reads.
    async fn ranges(&self, budget: usize) -> anyhow::Result<()> {
        println!("\n## Ranged GETs from 4 MiB pieces\n");
        println!(
            "| range | in flight | requests | first byte p50 ms | p50 | p99 | worst | MiB/s |"
        );
        println!("|---|---|---|---|---|---|---|---|");
        let pieces: Vec<String> = (0..64)
            .map(|index| self.key(&format!("piece-{index}")))
            .collect();
        for key in &pieces {
            self.ok_put(key, pattern(7, 4 * MIB)).await?;
        }
        for range in [4 * KIB, 64 * KIB, MIB, 4 * MIB] {
            for inflight in [1usize, 4, 16, 64] {
                let requests = (budget / range).clamp(inflight * 4, 1024);
                let asks: Vec<String> = (0..requests)
                    .map(|index| pieces[index % pieces.len()].clone())
                    .collect();
                let (answers, wall) = self
                    .many(&asks, inflight, |bucket, key| async move {
                        let spread = key.bytes().fold(0usize, |sum, byte| {
                            sum.wrapping_mul(31).wrapping_add(usize::from(byte))
                        });
                        let from = (spread % (4 * MIB / range)) * range;
                        bucket.get(&key, Some((from as u64, range as u64))).await
                    })
                    .await?;
                if let Some(wrong) = answers
                    .iter()
                    .find(|answer| answer.status != 206 || answer.body.len() != range)
                {
                    println!(
                        "| {} | {inflight} | ranged GET answered {} with {} bytes | | | | | |",
                        size_name(range),
                        wrong.status,
                        wrong.body.len()
                    );
                    continue;
                }
                let first = figures(answers.iter().map(|answer| answer.first).collect());
                let whole = figures(answers.iter().map(|answer| answer.whole).collect());
                println!(
                    "| {} | {inflight} | {} | {} | {} | {} | {} | {:.0} |",
                    size_name(range),
                    whole.count,
                    ms(first.p50),
                    ms(whole.p50),
                    ms(whole.p99),
                    ms(whole.worst),
                    (requests * range) as f64 / MIB as f64 / wall.as_secs_f64(),
                );
            }
        }
        self.clean(&pieces).await;
        Ok(())
    }

    /// A GET at once after an overwrite: does it see the new object?
    async fn overwrite(&self) -> anyhow::Result<()> {
        println!("\n## GET at once after an overwrite\n");
        let key = self.key("overwritten");
        let (mut stale, mut mixed, tries) = (0, 0, 200u64);
        for version in 1..=tries {
            self.ok_put(&key, pattern(version, 256 * KIB)).await?;
            let answer = self.bucket.get(&key, None).await?;
            match versions_in(&answer.body).as_slice() {
                [only] if *only == version => {}
                [_] => stale += 1,
                _ => mixed += 1,
            }
        }
        println!("| tries | stale | mixed |\n|---|---|---|\n| {tries} | {stale} | {mixed} |");
        Ok(())
    }

    /// If-None-Match and If-Match: are they kept, and how long a refusal takes.
    async fn conditional(&self) -> anyhow::Result<()> {
        println!("\n## Conditional writes\n");
        println!("| request | expected | answered | times (p50 / worst ms of 20) |");
        println!("|---|---|---|---|");
        let mut rows: Vec<(&str, &str, Vec<bucket::Answer>)> = Vec::new();
        let mut created = Vec::new();
        for index in 0..20 {
            let key = self.key(&format!("create-{index}"));
            created.push(
                self.bucket
                    .put(
                        &key,
                        pattern(1, 4 * KIB),
                        &[("if-none-match", "*".to_owned())],
                    )
                    .await?,
            );
        }
        rows.push(("PUT If-None-Match: * of a new key", "200", created));
        let key = self.key("created");
        self.ok_put(&key, pattern(1, 4 * KIB)).await?;
        let mut refused = Vec::new();
        for _ in 0..20 {
            refused.push(
                self.bucket
                    .put(
                        &key,
                        pattern(2, 4 * KIB),
                        &[("if-none-match", "*".to_owned())],
                    )
                    .await?,
            );
        }
        rows.push(("PUT If-None-Match: * of a key that exists", "412", refused));
        let mut matched = Vec::new();
        for version in 3..23 {
            let etag = self.bucket.get(&key, None).await?.etag.unwrap_or_default();
            matched.push(
                self.bucket
                    .put(&key, pattern(version, 4 * KIB), &[("if-match", etag)])
                    .await?,
            );
        }
        rows.push(("PUT If-Match: the current ETag", "200", matched));
        let mut mismatched = Vec::new();
        for _ in 0..20 {
            mismatched.push(
                self.bucket
                    .put(
                        &key,
                        pattern(99, 4 * KIB),
                        &[("if-match", "\"0000\"".to_owned())],
                    )
                    .await?,
            );
        }
        rows.push(("PUT If-Match: another ETag", "412", mismatched));
        for (what, expected, answers) in rows {
            let mut statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
            statuses.sort_unstable();
            statuses.dedup();
            let times = figures(answers.iter().map(|answer| answer.whole).collect());
            println!(
                "| {what} | {expected} | {} | {} / {} |",
                statuses
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                ms(times.p50),
                ms(times.worst)
            );
        }
        Ok(())
    }

    /// DELETE one key at a time, and one DeleteObjects.
    async fn delete(&self) -> anyhow::Result<()> {
        println!("\n## Deletes\n");
        let keys: Vec<String> = (0..64)
            .map(|index| self.key(&format!("deleted-{index}")))
            .collect();
        for key in &keys {
            self.ok_put(key, pattern(1, 4 * KIB)).await?;
        }
        let (answers, _) = self
            .many(
                &keys,
                1,
                |bucket, key| async move { bucket.delete(&key).await },
            )
            .await?;
        let mut statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
        statuses.dedup();
        let times = figures(answers.iter().map(|answer| answer.whole).collect());
        println!("| request | answered | p50 ms | p99 | worst |\n|---|---|---|---|---|");
        println!(
            "| DELETE, one at a time | {statuses:?} | {} | {} | {} |",
            ms(times.p50),
            ms(times.p99),
            ms(times.worst)
        );
        let batch: Vec<String> = (0..64)
            .map(|index| self.key(&format!("batch-{index}")))
            .collect();
        for key in &batch {
            self.ok_put(key, pattern(1, 4 * KIB)).await?;
        }
        let answer = self.bucket.delete_many(&batch).await?;
        let (_, left) = self.bucket.list(&format!("{}/batch-", self.prefix)).await?;
        println!(
            "| DeleteObjects of 64 | {} | {} | | | ({} of 64 left after it) |",
            answer.status,
            ms(answer.whole),
            left.len()
        );
        Ok(())
    }

    /// A key listed at once after its PUT, and gone at once after its DELETE?
    async fn list(&self) -> anyhow::Result<()> {
        println!("\n## Listing after a write and after a delete\n");
        let (mut missing, mut lingering, mut times) = (0, 0, Vec::new());
        let tries = 50;
        for index in 0..tries {
            let key = self.key(&format!("listed/{index}"));
            self.ok_put(&key, pattern(1, 4 * KIB)).await?;
            let (answer, keys) = self
                .bucket
                .list(&format!("{}/listed/", self.prefix))
                .await?;
            times.push(answer.whole);
            if !keys.contains(&key) {
                missing += 1;
            }
            self.bucket.delete(&key).await?;
            let (_, keys) = self
                .bucket
                .list(&format!("{}/listed/", self.prefix))
                .await?;
            if keys.contains(&key) {
                lingering += 1;
            }
        }
        let times = figures(times);
        println!(
            "| tries | not listed after its PUT | still listed after its DELETE | LIST p50 ms | worst |"
        );
        println!("|---|---|---|---|---|");
        println!(
            "| {tries} | {missing} | {lingering} | {} | {} |",
            ms(times.p50),
            ms(times.worst)
        );
        Ok(())
    }

    /// A 4 MiB piece written again and again, as a live log's tail is,
    /// while readers read it whole and in ranges: each read must be one
    /// version, never older than a version already answered.
    async fn rewrite(&self, seconds: u64) -> anyhow::Result<()> {
        println!("\n## A 4 MiB piece rewritten while read\n");
        let key = self.key("tail");
        self.ok_put(&key, pattern(1, 4 * MIB)).await?;
        let done = Arc::new(AtomicU64::new(1));
        let stop = Arc::new(AtomicBool::new(false));
        let (mixed, older, reads) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
        );
        let mut readers = Vec::new();
        for reader in 0..8u64 {
            let (bucket, key, done, stop) = (
                Arc::clone(&self.bucket),
                key.clone(),
                Arc::clone(&done),
                Arc::clone(&stop),
            );
            let (mixed, older, reads) =
                (Arc::clone(&mixed), Arc::clone(&older), Arc::clone(&reads));
            readers.push(tokio::spawn(async move {
                let mut turn = 0u64;
                while !stop.load(Ordering::Acquire) {
                    let before = done.load(Ordering::Acquire);
                    let range = match (reader + turn) % 3 {
                        0 => None,
                        1 => Some((0, MIB as u64)),
                        _ => Some((3 * MIB as u64, MIB as u64)),
                    };
                    turn += 1;
                    let Ok(answer) = bucket.get(&key, range).await else {
                        continue;
                    };
                    reads.fetch_add(1, Ordering::Relaxed);
                    match versions_in(&answer.body).as_slice() {
                        [version] if *version < before => {
                            older.fetch_add(1, Ordering::Relaxed);
                        }
                        [_] => {}
                        _ => {
                            mixed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }));
        }
        let started = Instant::now();
        let mut version = 1;
        let mut writes = Vec::new();
        while started.elapsed() < Duration::from_secs(seconds) {
            version += 1;
            writes.push(self.ok_put(&key, pattern(version, 4 * MIB)).await?.whole);
            done.store(version, Ordering::Release);
        }
        stop.store(true, Ordering::Release);
        for reader in readers {
            let _ = reader.await;
        }
        let writes = figures(writes);
        println!(
            "| versions written | PUT p50 ms | worst | reads | reads of two versions | reads older than one already answered |"
        );
        println!("|---|---|---|---|---|---|");
        println!(
            "| {} | {} | {} | {} | {} | {} |",
            writes.count,
            ms(writes.p50),
            ms(writes.worst),
            reads.load(Ordering::Relaxed),
            mixed.load(Ordering::Relaxed),
            older.load(Ordering::Relaxed)
        );
        Ok(())
    }

    /// Runs `each` over `keys`, `inflight` at once; answers every answer and
    /// the time it all took.
    async fn many<F, R>(
        &self,
        keys: &[String],
        inflight: usize,
        each: F,
    ) -> anyhow::Result<(Vec<bucket::Answer>, Duration)>
    where
        F: Fn(Arc<Bucket>, String) -> R,
        R: std::future::Future<Output = anyhow::Result<bucket::Answer>> + Send + 'static,
    {
        let started = Instant::now();
        let mut running = tokio::task::JoinSet::new();
        let mut answers = Vec::new();
        for key in keys {
            if running.len() >= inflight
                && let Some(done) = running.join_next().await
            {
                answers.push(done??);
            }
            running.spawn(each(Arc::clone(&self.bucket), key.clone()));
        }
        while let Some(done) = running.join_next().await {
            answers.push(done??);
        }
        Ok((answers, started.elapsed()))
    }

    async fn clean(&self, keys: &[String]) {
        for key in keys {
            let _ = self.bucket.delete(key).await;
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = Arguments::parse();
    let bucket = Arc::new(Bucket::from_environment(arguments.style, arguments.region)?);
    let prefix = format!("virtax-spike/{}", jiff::Timestamp::now().as_millisecond());
    let spike = Spike {
        bucket,
        prefix,
        written: std::sync::Mutex::new(Vec::new()),
    };
    let wanted =
        |part: &str| arguments.only.is_empty() || arguments.only.iter().any(|only| only == part);
    let probe = spike.key("probe");
    let answer = spike.bucket.put(&probe, pattern(1, 4 * KIB), &[]).await?;
    if answer.status != 200 {
        bail!(
            "the bucket does not take a PUT: answered {}: {}",
            answer.status,
            String::from_utf8_lossy(&answer.body)
        );
    }
    println!(
        "# The S3 pool's spike, {}",
        jiff::Timestamp::now().strftime("%Y-%m-%d %H:%M UTC")
    );
    println!("\nTimes are from the request's send to its first byte (the headers) or its last.");
    if wanted("sizes") {
        spike.sizes(arguments.budget).await?;
    }
    if wanted("ranges") {
        spike.ranges(arguments.budget).await?;
    }
    if wanted("overwrite") {
        spike.overwrite().await?;
    }
    if wanted("conditional") {
        spike.conditional().await?;
    }
    if wanted("delete") {
        spike.delete().await?;
    }
    if wanted("list") {
        spike.list().await?;
    }
    if wanted("rewrite") {
        spike.rewrite(arguments.rewrite_seconds).await?;
    }
    let written = spike.written.lock().expect("not poisoned").clone();
    spike.clean(&written).await;
    let (_, left) = spike.bucket.list(&spike.prefix).await?;
    println!(
        "\n{} keys written by the spike are left in the bucket.",
        left.len()
    );
    Ok(())
}
