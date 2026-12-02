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
    place.pool.set_delay(Duration::from_millis(delay));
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
    let commands = place.pool.commands();
    let started = Instant::now();
    engine.save_memory(&layer, &source).expect("save");
    let saved = started.elapsed();
    let during = place.pool.commands() - commands;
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
    engine.stop();
}
