//! The engine through the bucket pool on a real store: a disk's push, a cold
//! read in order and a burst on other workers, and a wake: a memory layer
//! brought whole. Run on the measurement host by
//! `VIRTAX_TEST_POOL=real VIRTAX_REAL_POOL_BUCKET=… VIRTAX_REAL_POOL_REGION=…
//! VIRTAX_REAL_POOL_PREFIX=… cargo test --release --test engine bucket_bench
//! -- --ignored --nocapture`; it deletes everything under its prefix after.

use std::fmt::Write as _;

use super::*;

const GIB: u64 = 1 << 30;
const SEGMENT: u64 = 64 * MIB;
const CHUNK: u64 = 16 * MIB;

fn ms(took: Duration) -> f64 {
    took.as_secs_f64() * 1000.0
}

/// The first bytes' times as `p50 | p90 | p99 | worst`, in ms, and how many.
fn heads(mut took: Vec<Duration>) -> String {
    took.sort_unstable();
    match took.len() {
        0 => "| | | | 0".to_owned(),
        n => format!(
            "{:.1} | {:.1} | {:.1} | {:.1} | {n}",
            ms(took[n / 2]),
            ms(took[(n * 9 / 10).min(n - 1)]),
            ms(took[(n * 99 / 100).min(n - 1)]),
            ms(took[n - 1])
        ),
    }
}

/// The hedges sent between two counts, and how many of them answered first.
fn hedges(
    before: &virtax_storage::bucket::Counts,
    after: &virtax_storage::bucket::Counts,
) -> String {
    format!(
        "{} ({})",
        after.hedges - before.hedges,
        after.hedges_won - before.hedges_won
    )
}

/// How a row's GETs went, one line: their bodies, the longest gaps between
/// frames, the connections they went over, and how late the client's runtime
/// woke a ready task meanwhile. Times in ms.
fn shape(
    name: &str,
    reads: &[virtax_storage::bucket::ReadTimes],
    lags: &std::sync::Mutex<Vec<Duration>>,
) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let spread = |mut v: Vec<Duration>| -> String {
        v.sort_unstable();
        match v.len() {
            0 => String::from("none"),
            n => format!(
                "{:.1} / {:.1} / {:.1}",
                ms(v[n / 2]),
                ms(v[(n * 99 / 100).min(n - 1)]),
                ms(v[n - 1])
            ),
        }
    };
    let slow: Vec<_> = reads
        .iter()
        .filter(|read| read.body >= Duration::from_millis(25))
        .collect();
    let lags = lags.lock().map(|lags| lags.clone()).unwrap_or_default();
    let mut frames: Vec<u32> = reads.iter().map(|read| read.frames).collect();
    frames.sort_unstable();
    format!(
        "SHAPE {name}: {} GETs | head p50/p99/worst {} | body {} | longest gap {} | frames p50 {} | {} on a new connection | {} bodies of 25 ms or more: {} on a new connection, {} after 100 ms idle or more, {} with a gap of 10 ms or more | runtime late {} ({} of {} wakes 5 ms or more late)",
        reads.len(),
        spread(reads.iter().map(|read| read.head).collect()),
        spread(reads.iter().map(|read| read.body).collect()),
        spread(reads.iter().map(|read| read.longest_gap).collect()),
        frames.get(frames.len() / 2).copied().unwrap_or(0),
        reads.iter().filter(|read| read.served == 0).count(),
        slow.len(),
        slow.iter().filter(|read| read.served == 0).count(),
        slow.iter()
            .filter(|read| read
                .idle
                .is_some_and(|idle| idle >= Duration::from_millis(100)))
            .count(),
        slow.iter()
            .filter(|read| read.longest_gap >= Duration::from_millis(10))
            .count(),
        spread(lags.clone()),
        lags.iter()
            .filter(|lag| **lag >= Duration::from_millis(5))
            .count(),
        lags.len()
    )
}

fn remote(place: &Place) -> Arc<virtax_storage::bucket::Remote> {
    match &place.bucket {
        Some((TestBucket::Real(remote), _)) => Arc::clone(remote),
        _ => panic!("the bench runs on a real store: VIRTAX_TEST_POOL=real"),
    }
}

/// A sink a wake writes into from many threads at once: a lock for each
/// 16 MiB, so that it is never the bound.
struct Landing {
    parts: Vec<Mutex<Vec<u8>>>,
    finished: AtomicBool,
}

const LANDING_PART: u64 = 16 * MIB;

impl Landing {
    fn new(size: u64) -> Self {
        Self {
            parts: (0..size.div_ceil(LANDING_PART))
                .map(|_| Mutex::new(vec![0; LANDING_PART as usize]))
                .collect(),
            finished: AtomicBool::new(false),
        }
    }
}

impl virtax_storage::engine::PageSink for Landing {
    fn write(&self, from: u64, data: &[u8]) -> std::io::Result<()> {
        let mut done = 0;
        while done < data.len() {
            let at = from + done as u64;
            let part = (at / LANDING_PART) as usize;
            let within = (at % LANDING_PART) as usize;
            let step = (data.len() - done).min(LANDING_PART as usize - within);
            self.parts[part].lock().expect("a part")[within..within + step]
                .copy_from_slice(&data[done..done + step]);
            done += step;
        }
        Ok(())
    }

    fn finish(&self) -> std::io::Result<()> {
        self.finished.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn bytes_of(gib_var: &str, default: u64) -> u64 {
    std::env::var(gib_var)
        .ok()
        .and_then(|mib| mib.parse::<u64>().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "a bench on a real store: VIRTAX_TEST_POOL=real"]
fn bucket_bench() {
    let disk_size = bytes_of("VIRTAX_BENCH_DISK_MIB", 2048) * MIB;
    let place = Place::new(64 * GIB, SEGMENT, CHUNK);
    let remote = remote(&place);
    let client = remote.client();
    let mut out = String::from(
        "\n| what | bytes | time | rate | requests a GiB | first byte p50 | p90 | p99 | worst ms | GETs | hedges (won) | connections opened |\n|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let volume = VolumeName::from("v");
    let chunk = vec![0x5a_u8; MIB as usize];

    // A disk's push: the guest's writes, then its flush, until every byte is
    // in the bucket.
    place
        .record
        .put("v", disk_size, &[], Some("v-0"), Some("worker-0"));
    let writer = place.worker("worker-0");
    let disk = writer.warm(&volume).expect("warm");
    let before = client.traffic();
    let started = Instant::now();
    for at in (0..disk_size).step_by(MIB as usize) {
        let mut piece = chunk.clone();
        piece[..8].copy_from_slice(&at.to_le_bytes());
        disk.write(at, &piece).expect("a write");
    }
    disk.flush().expect("a flush");
    assert!(
        writer.settle(Duration::from_secs(600)),
        "the push did not end"
    );
    let took = started.elapsed();
    let after = client.traffic();
    writeln!(
        out,
        "| a disk's push, 1 MiB writes in order ({:.0} MiB sent a GiB written) | {} MiB | {:.2} s | {:.0} MiB/s | {:.0} | | | | | | | {} |",
        (after.sent - before.sent) as f64 / MIB as f64 / (disk_size as f64 / GIB as f64),
        disk_size / MIB,
        took.as_secs_f64(),
        (disk_size / MIB) as f64 / took.as_secs_f64(),
        (after.requests - before.requests) as f64 / (disk_size as f64 / GIB as f64),
        after.opened - before.opened
    )
    .expect("a row");
    drop(disk);
    let _ = writer.stop();

    // A cold read in order, on another worker: 1 MiB reads, one at a time.
    place
        .record
        .put("v", disk_size, &[], Some("v-0"), Some("worker-1"));
    let reader = place.worker("worker-1");
    let disk = reader.warm(&volume).expect("warm on another worker");
    let mut into = vec![0; MIB as usize];
    client.record_first_bytes();
    let before = client.traffic();
    let hedged = remote.counts();
    let lags = remote.lag_probe();
    let started = Instant::now();
    for at in (0..disk_size).step_by(MIB as usize) {
        disk.read(at, &mut into).expect("a read");
        assert_eq!(&into[..8], &at.to_le_bytes(), "the bytes written");
    }
    let took = started.elapsed();
    let after = client.traffic();
    writeln!(
        out,
        "| a cold read in order, 1 MiB at a time | {} MiB | {:.2} s | {:.0} MiB/s | {:.0} | {} | {} | {} |",
        disk_size / MIB,
        took.as_secs_f64(),
        (disk_size / MIB) as f64 / took.as_secs_f64(),
        (after.requests - before.requests) as f64 / (disk_size as f64 / GIB as f64),
        heads(client.first_bytes()),
        hedges(&hedged, &remote.counts()),
        after.opened - before.opened
    )
    .expect("a row");
    println!("{}", shape("the cold read", &client.reads(), &lags));
    drop(lags);
    drop(disk);
    let _ = reader.stop();

    // A burst: 64 readers at once over the whole disk, on a third worker.
    place
        .record
        .put("v", disk_size, &[], Some("v-0"), Some("worker-2"));
    let burst = place.worker("worker-2");
    let disk = burst.warm(&volume).expect("warm on a third worker");
    let readers = 64_u64;
    let share = disk_size / readers;
    client.record_first_bytes();
    let before = client.traffic();
    let hedged = remote.counts();
    let lags = remote.lag_probe();
    let started = Instant::now();
    let threads: Vec<_> = (0..readers)
        .map(|n| {
            let disk = Arc::clone(&disk);
            thread::spawn(move || {
                let mut into = vec![0; MIB as usize];
                for at in (n * share..(n + 1) * share).step_by(MIB as usize) {
                    disk.read(at, &mut into).expect("a read");
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("a reader");
    }
    let took = started.elapsed();
    let after = client.traffic();
    writeln!(
        out,
        "| a burst: 64 readers at once, 1 MiB reads | {} MiB | {:.2} s | {:.0} MiB/s | {:.0} | {} | {} | {} |",
        disk_size / MIB,
        took.as_secs_f64(),
        (disk_size / MIB) as f64 / took.as_secs_f64(),
        (after.requests - before.requests) as f64 / (disk_size as f64 / GIB as f64),
        heads(client.first_bytes()),
        hedges(&hedged, &remote.counts()),
        after.opened - before.opened
    )
    .expect("a row");
    println!("{}", shape("the burst", &client.reads(), &lags));
    drop(lags);
    drop(disk);
    let _ = burst.stop();

    // A wake: a memory layer saved by one worker, brought whole by another.
    let wakes: Vec<u64> =
        std::env::var("VIRTAX_BENCH_WAKES_MIB")
            .ok()
            .map_or(vec![512, 4096], |sizes| {
                sizes
                    .split(',')
                    .filter_map(|mib| mib.parse().ok())
                    .collect()
            });
    for (n, size) in wakes.into_iter().map(|mib| mib * MIB).enumerate() {
        let layer = MemoryLayerName::try_from(format!("wake-{n}").as_str()).expect("a name");
        let memory: Vec<u8> = (0..size).map(|at| (at % 251) as u8).collect();
        let saver = place.worker(&format!("saver-{n}"));
        let source = Source {
            pages: vec![Pages {
                from: Bytes(0),
                size: Bytes(size),
            }],
            memory,
            fail_after: None,
            reads: AtomicU64::new(0),
        };
        let started = Instant::now();
        saver.save_memory(&layer, &source).expect("saved");
        let saved = started.elapsed();
        let _ = saver.stop();
        let waker = place.worker(&format!("waker-{n}"));
        let landing = Landing::new(size);
        client.record_first_bytes();
        let before = client.traffic();
        let hedged = remote.counts();
        let started = Instant::now();
        waker.bring_memory(&layer, &landing).expect("brought");
        let took = started.elapsed();
        let after = client.traffic();
        assert!(landing.finished.load(Ordering::SeqCst));
        for (at, part) in landing.parts.iter().enumerate() {
            let part = part.lock().expect("a part");
            let from = at as u64 * LANDING_PART;
            let len = (size - from).min(LANDING_PART) as usize;
            assert!(
                part[..len]
                    .iter()
                    .enumerate()
                    .all(|(i, byte)| *byte == ((from + i as u64) % 251) as u8),
                "the memory brought is the memory saved"
            );
        }
        writeln!(
            out,
            "| a wake: a memory layer brought whole (saved in {:.2} s) | {} MiB | {:.2} s | {:.0} MiB/s | {:.0} | {} | {} | {} |",
            saved.as_secs_f64(),
            size / MIB,
            took.as_secs_f64(),
            (size / MIB) as f64 / took.as_secs_f64(),
            (after.requests - before.requests) as f64 / (size as f64 / GIB as f64),
            heads(client.first_bytes()),
        hedges(&hedged, &remote.counts()),
        after.opened - before.opened
        )
        .expect("a row");
        let _ = waker.stop();
    }

    // Everything under the prefix goes.
    let (_, settings) = place.bucket.as_ref().expect("a bucket");
    let prefix = format!("{}/", settings.prefix.trim_end_matches('/'));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let deleted = runtime.block_on(async {
        let mut keys = Vec::new();
        let mut after = None;
        loop {
            let page = client
                .list(&prefix, after.as_deref())
                .await
                .expect("a listing");
            keys.extend(page.objects.into_iter().map(|listed| listed.key));
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        let failed = client.delete_many(&keys).await.expect("deleted");
        (keys.len(), failed.len())
    });
    let total = client.traffic();
    println!(
        "{out}\n{} objects written under the prefix, {} not deleted; {} requests, {:.0} MiB sent, {:.0} MiB read in all.",
        deleted.0,
        deleted.1,
        total.requests,
        total.sent as f64 / MIB as f64,
        total.received as f64 / MIB as f64
    );
}
