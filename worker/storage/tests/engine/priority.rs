use super::*;

#[test]
#[ignore = "measures a save of memory beside disks pushing, on a slowed file pool"]
fn a_save_of_memory_beside_disks_pushing_on_a_slow_pool() {
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(default)
    };
    let disks = number("VIRTAX_MEASURE_DISKS", 32);
    let delay = number("VIRTAX_MEASURE_DELAY_MS", 10);
    let memory_size = 1024 * MIB;
    let place = Place::new(8192 * MIB, 64 * MIB, 2 * MIB);
    place.set_delay(Duration::from_millis(delay));
    let engine = place.worker("worker-0");
    let mut opened = Vec::new();
    for index in 0..disks {
        let name = format!("d{index}");
        place.record.put(
            &name,
            128 * MIB,
            &[],
            Some(&format!("{name}-0")),
            Some("worker-0"),
        );
        opened.push(engine.warm(&VolumeName::from(name.as_str())).expect("warm"));
    }
    let written = 48 * MIB;
    let data = pattern(9, 4 * MIB as usize);
    for disk in &opened {
        for step in 0..written / (4 * MIB) {
            disk.write(step * 4 * MIB, &data).expect("a write");
        }
    }
    let flushers: Vec<_> = opened
        .iter()
        .map(|disk| {
            let disk = Arc::clone(disk);
            thread::spawn(move || disk.flush().expect("a flush"))
        })
        .collect();
    for flusher in flushers {
        flusher.join().expect("a flush");
    }
    let memory = pattern(10, memory_size as usize);
    let source = Source {
        pages: vec![Pages {
            from: Bytes(0),
            size: Bytes(memory_size),
        }],
        memory,
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    let layer = MemoryLayerName::try_from("measured").expect("a name");
    let commands = place.commands();
    let started = Instant::now();
    engine.save_memory(&layer, &source).expect("save");
    let saved = started.elapsed();
    let during = place.commands() - commands;
    let written = written * disks;
    let unpushed: u64 = (0..disks)
        .filter_map(|index| engine.log_stats(&LayerName::from(format!("d{index}-0").as_str())))
        .map(|stats| stats.end.saturating_sub(stats.pushed))
        .sum();
    println!(
        "pool {delay} ms a command: the save of {} MiB beside {disks} disks writing took {saved:?} ({during} pool commands meanwhile); the disks wrote {} MiB in all, {} MiB of their logs not pushed yet",
        memory_size / MIB,
        written / MIB,
        unpushed / MIB
    );
    let settling = Instant::now();
    assert!(
        engine.settle(Duration::from_secs(900)),
        "the disks finish pushing"
    );
    println!(
        "the disks finished pushing {:?} after the save",
        settling.elapsed()
    );
    let _ = engine.stop();
}

#[test]
#[ignore = "measures the latency of random 4 KiB writes while the layer's cleaner and checkpoints work"]
fn random_writes_while_the_layer_is_cleaned() {
    let seconds: u64 = std::env::var("VIRTAX_MEASURE_SECONDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20);
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(default)
    };
    let size = number("VIRTAX_MEASURE_MIB", 1024) * MIB;
    let rate = number("VIRTAX_MEASURE_RATE", 0);
    let place = Place::new(4 * size + 4096 * MIB, 64 * MIB, 2 * MIB);
    place
        .record
        .put("w", size, &[], Some("w-0"), Some("worker-0"));
    let engine = place.worker("worker-0");
    let disk = engine.warm(&VolumeName::from("w")).expect("warm");
    let fill = pattern(3, 4 * MIB as usize);
    for step in 0..size / (4 * MIB) {
        disk.write(step * 4 * MIB, &fill).expect("a write");
    }
    let writers = number("VIRTAX_MEASURE_THREADS", 1);
    let started = Instant::now();
    let each: Vec<_> = (0..writers)
        .map(|writer| {
            let disk = Arc::clone(&disk);
            thread::spawn(move || {
                let block = pattern(4 + writer, 4096);
                let mut seed = 99u64 + writer;
                let mut took = Vec::new();
                while started.elapsed() < Duration::from_secs(seconds) {
                    if rate > 0 {
                        let due = Duration::from_secs_f64(
                            took.len() as f64 * writers as f64 / rate as f64,
                        );
                        if let Some(early) = due.checked_sub(started.elapsed()) {
                            thread::sleep(early);
                        }
                    }
                    seed = next(seed);
                    let at = (seed >> 12) % (size / 4096) * 4096;
                    let one = Instant::now();
                    disk.write(at, &block).expect("a write");
                    took.push(one.elapsed());
                }
                took
            })
        })
        .collect();
    let mut took: Vec<Duration> = each
        .into_iter()
        .flat_map(|writer| writer.join().expect("a writer"))
        .collect();
    let count = took.len();
    took.sort_unstable();
    let at = |p: f64| took[((count as f64 * p) as usize).min(count - 1)];
    println!(
        "{count} random 4 KiB writes in {seconds} s ({:.0} a second): p50 {:?} p99 {:?} p99.9 {:?} max {:?}; {} segments of the log reached",
        count as f64 / seconds as f64,
        at(0.5),
        at(0.99),
        at(0.999),
        took[count - 1],
        engine
            .log_stats(&LayerName::from("w-0"))
            .map_or(0, |stats| stats.live.len())
    );
    let _ = engine.stop();
}
