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

/// A bench, not a check: a hibernation as the worker makes one, a hold (the
/// freeze) and the disk let go after it, `mb` MB written since the warm and
/// flushed. Three runs each.
#[test]
#[ignore = "a bench: --ignored warm_bench"]
fn hibernate_bench() {
    for mb in [0u64, 200] {
        for run in 0..3 {
            let place = Place::small();
            let name = format!("h{run}");
            place.record.put(
                &name,
                512 * MIB,
                &[],
                Some(&format!("{name}-0")),
                Some("worker-0"),
            );
            let volume = VolumeName::from(name.as_str());
            let worker = place.worker("worker-0");
            let disk = worker.warm(&volume).expect("warm");
            let piece = vec![7u8; MIB as usize];
            for at in 0..mb {
                disk.write(at * MIB, &piece).expect("a write");
            }
            disk.flush().expect("a flush");
            let began = Instant::now();
            worker
                .freeze(&volume, LayerName::from(format!("{name}-1").as_str()))
                .expect("the hold");
            let held = began.elapsed();
            drop(disk);
            worker.drop_volume(&volume).expect("let go");
            let all = began.elapsed();
            eprintln!(
                "BENCH hibernate, {mb} MB: hold {:.1} ms, let go {:.1} ms",
                held.as_secs_f64() * 1e3,
                (all - held).as_secs_f64() * 1e3
            );
            let _ = worker.stop();
        }
    }
}

/// A bench, not a check: a warm of one disk whose live layer a dir here says
/// it follows (the open forgets that link), against a warm with no link.
/// ext4 wanted (TMPDIR), as the forget's cost is a sync. Ten runs each.
#[test]
#[ignore = "a bench: --ignored warm_bench"]
fn forget_bench() {
    let place = Place::small();
    place
        .record
        .put("v", 8 * MIB, &[], Some("v-0"), Some("worker-0"));
    let layers = place.dir.path().join("worker-0").join("layers");
    let first = place.worker("worker-0");
    let disk = first.warm(&VolumeName::from("v")).expect("warm");
    disk.write(0, &pattern(1, 4096)).expect("a write");
    disk.flush().expect("a flush");
    drop(disk);
    let _ = first.stop();
    drop(first);
    let mut table: Vec<(bool, f64)> = Vec::new();
    for run in 0..20 {
        let linked = run % 2 == 0;
        let stale = layers.join(format!("s{run}"));
        if linked {
            std::fs::create_dir_all(&stale).expect("a dir");
            std::fs::write(stale.join("follows"), format!("v-0\ns{run}\n")).expect("its link");
            let file = std::fs::File::open(stale.join("follows")).expect("the link");
            file.sync_all().expect("made safe");
            std::fs::File::open(&stale)
                .and_then(|dir| dir.sync_all())
                .expect("its dir");
        }
        let engine = place.worker("worker-0");
        let began = Instant::now();
        let disk = engine.warm(&VolumeName::from("v")).expect("warm");
        let took = began.elapsed().as_secs_f64() * 1e3;
        if linked {
            assert!(!stale.join("follows").exists(), "the link is forgotten");
        }
        table.push((linked, took));
        drop(disk);
        let _ = engine.stop();
    }
    for linked in [true, false] {
        let mut runs: Vec<f64> = table
            .iter()
            .filter(|(with, _)| *with == linked)
            .map(|(_, took)| *took)
            .collect();
        runs.sort_by(f64::total_cmp);
        eprintln!(
            "BENCH an open {}: median {:.2} ms, worst {:.2} ms",
            match linked {
                true => "that forgets a link",
                false => "with no link",
            },
            runs[runs.len() / 2],
            runs[runs.len() - 1]
        );
    }
}
