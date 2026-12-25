use super::*;

/// A bench, not a check: a warm of one disk, open on this worker in the
/// record, on a worker whose layers root holds `dirs` layer dirs; and the
/// time the worker takes to start over them. Three runs each.
fn warm_with(dirs: usize) {
    let place = Place::small();
    let layers = place.dir.path().join("worker-0").join("layers");
    std::fs::create_dir_all(&layers).expect("the root");
    for at in 0..dirs {
        let dir = layers.join(format!("other-{at}"));
        std::fs::create_dir_all(&dir).expect("a dir");
        std::fs::write(dir.join("state"), b"x").expect("a file in it");
    }
    for run in 0..3 {
        let began = Instant::now();
        let worker = place.worker("worker-0");
        let started = began.elapsed();
        let name = format!("v{run}");
        place.record.put(
            &name,
            8 * MIB,
            &[],
            Some(&format!("{name}-0")),
            Some("worker-0"),
        );
        let volume = VolumeName::from(name.as_str());
        let began = Instant::now();
        let disk = worker.warm(&volume).expect("warm");
        let warmed = began.elapsed();
        eprintln!(
            "BENCH dirs {dirs} run {run}: start {:.2} ms, warm {:.2} ms",
            started.as_secs_f64() * 1e3,
            warmed.as_secs_f64() * 1e3
        );
        drop(disk);
        worker.drop_volume(&volume).expect("let go");
        let _ = worker.stop();
    }
}

#[test]
#[ignore = "a bench: --ignored warm_bench"]
fn warm_bench() {
    for dirs in [10, 1_000, 10_000] {
        warm_with(dirs);
    }
}
