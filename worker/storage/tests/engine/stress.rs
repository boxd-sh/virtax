use std::collections::BTreeMap;

use super::*;

const SECTOR: u64 = 512;
const SEGMENT: u64 = 4 * MIB;
const FREEZES: usize = 3;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn sectors(&mut self) -> u64 {
        let power = self.below(14);
        let base = 1u64 << power;
        (base + self.below(base)).min(8192)
    }

    fn range(&mut self, size: u64) -> (u64, u64) {
        let len = self.sectors() * SECTOR;
        let (from, to) = match self.below(20) {
            0..12 => (0, size / 16),
            12..17 => (size / 16, size / 16 + size / 4),
            _ => (0, size),
        };
        let len = len.min(to - from);
        let at = from + self.below((to - from - len) / SECTOR + 1) * SECTOR;
        (at, len)
    }
}

struct Lossy {
    inner: Arc<View>,
    losing: Arc<AtomicBool>,
    lost: Arc<AtomicU64>,
}

impl Cluster for Lossy {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        self.inner.volume(volume)
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        self.inner.segment(layer)
    }

    fn layer(&self, layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        self.inner.layer(layer)
    }

    fn state(&self, point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        self.inner.state(point)
    }

    fn tell(&self, told: Told) {
        if matches!(told, Told::GivenBack { .. }) && self.losing.load(Ordering::Acquire) {
            self.lost.fetch_add(1, Ordering::AcqRel);
            return;
        }
        self.inner.tell(told);
    }
}

struct Run {
    seed: u64,
    size: u64,
    place: Place,
    random: Random,
    model: Model,
    node: u64,
    engine: Arc<Engine>,
    disk: Arc<Disk>,
    frozen: Vec<String>,
    live: String,
    losing: Arc<AtomicBool>,
    lost: Arc<AtomicU64>,
    step: usize,
    history: Vec<(usize, u64, u64, Option<u64>)>,
    done: HashMap<&'static str, (u64, Duration)>,
}

fn engine_for(
    place: &Place,
    node: &str,
    losing: &Arc<AtomicBool>,
    lost: &Arc<AtomicU64>,
) -> Arc<Engine> {
    let pools: HashMap<PoolName, Arc<dyn PoolIo>> = HashMap::from([(
        PoolName::from("pool-a"),
        Arc::clone(&place.pool) as Arc<dyn PoolIo>,
    )]);
    Engine::new(EngineConfig {
        node: NodeName::from(node),
        local: place.dir.path().join(node),
        pools,
        chunk: place.chunk,
        segment: place.segment,
        cluster: Arc::new(Lossy {
            inner: place.record.view(node),
            losing: Arc::clone(losing),
            lost: Arc::clone(lost),
        }),
        pieces: virtax_storage::engine::PIECES,
    })
    .expect("an engine")
}

fn kept_but_gone(dir: &Path, chunk: u64, reached: &BTreeMap<u32, u64>) -> Vec<u64> {
    let records = std::fs::read(dir.join("have")).unwrap_or_default();
    records
        .as_chunks::<16>()
        .0
        .iter()
        .take_while(|record| &record[8..12] == b"VXHV")
        .map(|record| u64::from_le_bytes(record[..8].try_into().expect("eight bytes")))
        .filter(|kept| {
            let ordinal = kept * chunk / SEGMENT;
            reached.contains_key(&u32::try_from(ordinal).expect("an ordinal"))
                && !dir.join(ordinal.to_string()).exists()
        })
        .collect()
}

fn first_difference(read: &[u8], model: &[u8]) -> Option<(usize, usize)> {
    let from = read
        .iter()
        .zip(model)
        .position(|(one, other)| one != other)?;
    let len = read[from..]
        .iter()
        .zip(&model[from..])
        .position(|(one, other)| one == other)
        .unwrap_or(read.len() - from);
    Some((from, len))
}

impl Run {
    fn new(seed: u64, size: u64) -> Self {
        let place = Place::new(16 * size, SEGMENT, 2 * MIB);
        place
            .record
            .put("v", size, &[], Some("v-0"), Some("worker-0"));
        let losing = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicU64::new(0));
        let engine = engine_for(&place, "worker-0", &losing, &lost);
        let disk = engine.warm(&VolumeName::from("v")).expect("warm");
        Self {
            seed,
            size,
            place,
            random: Random(seed),
            model: Model::new(size),
            node: 0,
            engine,
            disk,
            frozen: Vec::new(),
            live: "v-0".to_owned(),
            losing,
            lost,
            step: 0,
            history: Vec::new(),
            done: HashMap::new(),
        }
    }

    fn node(&self) -> String {
        format!("worker-{}", self.node)
    }

    fn record(&self) {
        let frozen: Vec<&str> = self.frozen.iter().map(String::as_str).collect();
        self.place.record.put(
            "v",
            self.size,
            &frozen,
            Some(&self.live),
            Some(&self.node()),
        );
    }

    fn diverged(&self, what: &str, at: u64, read: &[u8]) {
        let model = &self.model.bytes[at as usize..at as usize + read.len()];
        if let Some((from, len)) = first_difference(read, model) {
            panic!(
                "seed {} step {}: {what}: {len} bytes at {} differ from the model (a read of {} bytes at {at}); the writes there, newest first: {}; rerun with VIRTAX_STRESS_SEED={}",
                self.seed,
                self.step,
                at + from as u64,
                read.len(),
                self.whence(at + from as u64, &read[from..]),
                self.seed
            );
        }
    }

    fn compare(&self, what: &str) {
        let mut whole = vec![0; self.size as usize];
        self.disk.read(0, &mut whole).unwrap_or_else(|error| {
            panic!(
                "seed {} step {}: {what}: the whole volume does not read: {error}",
                self.seed, self.step
            )
        });
        self.diverged(what, 0, &whole);
    }

    fn write(&mut self) {
        let (at, len) = self.random.range(self.size);
        let seed = self.random.next();
        let data = pattern(seed, len as usize);
        self.model.write(&self.disk, at, &data);
        self.history.push((self.step, at, len, Some(seed)));
    }

    fn zero(&mut self) {
        let (at, len) = self.random.range(self.size);
        self.model.zero(&self.disk, at, len);
        self.history.push((self.step, at, len, None));
    }

    fn whence(&self, at: u64, read: &[u8]) -> String {
        let byte = read[0];
        let mut found = Vec::new();
        for (step, from, len, seed) in self.history.iter().rev() {
            if at < *from || at >= from + len {
                continue;
            }
            let written = match seed {
                Some(seed) => pattern(*seed, (at - from + 1) as usize)[(at - from) as usize],
                None => 0,
            };
            let what = if seed.is_some() { "write" } else { "zero" };
            found.push(format!(
                "step {step} {what} of {len} at {from}{}",
                if written == byte {
                    " (matches the read)"
                } else {
                    ""
                }
            ));
            if found.len() >= 12 {
                break;
            }
        }
        found.join("; ")
    }

    fn read(&mut self) {
        let (at, len) = self.random.range(self.size);
        let mut read = vec![0; len as usize];
        self.disk.read(at, &mut read).expect("a read");
        self.diverged("a read", at, &read);
    }

    fn settle(&self) {
        assert!(
            self.engine.settle(Duration::from_secs(120)),
            "seed {} step {}: the engine did not settle",
            self.seed,
            self.step
        );
    }

    fn burst(&mut self) {
        for _ in 0..self.random.below(40) + 1 {
            match self.random.chance(90) {
                true => self.write(),
                false => self.zero(),
            }
        }
        self.disk.flush().expect("a flush");
    }

    fn reopen(&mut self, node: u64) {
        self.node = node;
        self.record();
        self.engine = engine_for(&self.place, &self.node(), &self.losing, &self.lost);
        self.disk = self
            .engine
            .warm(&VolumeName::from("v"))
            .unwrap_or_else(|error| {
                panic!(
                    "seed {} step {}: warm on {}: {error}",
                    self.seed,
                    self.step,
                    self.node()
                )
            });
    }

    fn halt(&mut self) {
        self.engine.stop();
    }

    fn restart(&mut self) {
        self.disk.flush().expect("a flush");
        self.compare("read before a stop");
        self.halt();
        self.reopen(self.node);
        self.compare("replayed after a stop");
    }

    fn stop_while_cleaning(&mut self) {
        self.burst();
        self.place
            .pool
            .set_delay(Duration::from_micros(self.random.below(3000)));
        let after = Duration::from_millis(self.random.below(60));
        let engine = Arc::clone(&self.engine);
        let stopping = thread::spawn(move || {
            thread::sleep(after);
            engine.stop();
        });
        stopping.join().expect("a stop");
        self.place.pool.set_delay(Duration::ZERO);
        self.reopen(self.node);
        self.compare("replayed after a stop in the middle of pushing and cleaning");
    }

    fn stop_after_giving_back(&mut self) {
        self.losing.store(true, Ordering::Release);
        let before = self.lost.load(Ordering::Acquire);
        for _ in 0..4 {
            self.burst();
            self.settle();
            if self.lost.load(Ordering::Acquire) > before {
                break;
            }
        }
        self.halt();
        self.losing.store(false, Ordering::Release);
        self.reopen(self.node);
        self.compare("replayed after a stop between giving segments back and telling it");
    }

    fn make_room(&mut self) {
        self.disk.flush().expect("a flush");
        if self.random.chance(50) {
            self.settle();
        }
        let want = match self.random.chance(30) {
            true => u64::MAX,
            false => (self.random.below(64) + 1) * MIB,
        };
        let seeds: Vec<u64> = (0..3).map(|_| self.random.next()).collect();
        let stop = AtomicBool::new(false);
        let run = &*self;
        thread::scope(|scope| {
            let readers: Vec<_> = seeds
                .iter()
                .map(|seed| {
                    let stop = &stop;
                    scope.spawn(move || {
                        let mut random = Random(*seed);
                        let mut rounds = 0;
                        while !stop.load(Ordering::Acquire) || rounds < 8 {
                            let (at, len) = random.range(run.size);
                            let mut read = vec![0; len as usize];
                            run.disk.read(at, &mut read).expect("a read");
                            run.diverged("a read while local copies are dropped", at, &read);
                            rounds += 1;
                        }
                    })
                })
                .collect();
            run.engine.make_room(want);
            stop.store(true, Ordering::Release);
            for reader in readers {
                if let Err(panic) = reader.join() {
                    std::panic::resume_unwind(panic);
                }
            }
        });
        self.compare("read after local copies were dropped");
    }

    fn freeze(&mut self) {
        let next = format!("v-{}", self.frozen.len() + 1);
        let at_freeze = self.model.bytes.clone();
        self.engine
            .freeze(&VolumeName::from("v"), LayerName::from(next.as_str()))
            .expect("freeze");
        let frozen = std::mem::replace(&mut self.live, next);
        self.frozen.push(frozen);
        self.record();
        self.burst();
        self.settle();
        let top = self.frozen.last().expect("a frozen layer").clone();
        assert!(
            self.place
                .record
                .whole(&AnyLayer::Disk(LayerName::from(top.as_str()))),
            "seed {} step {}: the frozen layer {top} is not whole after a settle",
            self.seed,
            self.step
        );
        let copy = format!("copy-{}", self.frozen.len());
        let frozen: Vec<&str> = self.frozen.iter().map(String::as_str).collect();
        let reader = format!("reader-{}", self.frozen.len());
        self.place.record.put(
            &copy,
            self.size,
            &frozen,
            Some(&format!("{copy}-0")),
            Some(&reader),
        );
        let other = engine_for(&self.place, &reader, &self.losing, &self.lost);
        let disk = other
            .warm(&VolumeName::from(copy.as_str()))
            .expect("warm the frozen chain elsewhere");
        let mut whole = vec![0; self.size as usize];
        disk.read(0, &mut whole)
            .expect("a read of the frozen chain");
        if let Some((from, len)) = first_difference(&whole, &at_freeze) {
            panic!(
                "seed {} step {}: the frozen chain read elsewhere: {len} bytes at {from} differ from the volume at the freeze; rerun with VIRTAX_STRESS_SEED={}",
                self.seed, self.step, self.seed
            );
        }
        drop(disk);
        other.stop();
        drop(other);
        let _ = std::fs::remove_dir_all(self.place.dir.path().join(&reader));
        self.compare("read after a freeze");
    }

    fn elsewhere(&mut self) {
        self.disk.flush().expect("a flush");
        self.settle();
        self.halt();
        let left = self.node();
        self.reopen(self.node + 1);
        let _ = std::fs::remove_dir_all(self.place.dir.path().join(left));
        self.compare("opened on another worker from the pool only");
    }

    fn act(&mut self) -> &'static str {
        let roll = self.random.below(1000);
        match roll {
            0..600 => {
                self.write();
                "write"
            }
            600..640 => {
                self.zero();
                "zero"
            }
            640..720 => {
                self.disk.flush().expect("a flush");
                "flush"
            }
            720..840 => {
                self.read();
                "read"
            }
            840..900 => {
                self.disk.flush().expect("a flush");
                self.settle();
                "settle"
            }
            900..920 => {
                self.restart();
                "restart"
            }
            920..945 => {
                self.stop_while_cleaning();
                "stop while cleaning"
            }
            945..960 => {
                self.stop_after_giving_back();
                "stop after giving back"
            }
            960..980 => {
                self.make_room();
                "make room"
            }
            980..990 if self.frozen.len() < FREEZES => {
                self.freeze();
                "freeze"
            }
            980..990 => {
                self.write();
                "write"
            }
            _ if moves() => {
                self.elsewhere();
                "elsewhere"
            }
            _ => {
                self.write();
                "write"
            }
        }
    }
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn seeds() -> Vec<u64> {
    let Some(seeds) = setting("VIRTAX_STRESS_SEED") else {
        return (1..=10).collect();
    };
    let number = |text: &str| -> u64 {
        text.trim()
            .parse()
            .expect("VIRTAX_STRESS_SEED is a list of seeds and ranges, such as 7 or 1-200,512")
    };
    seeds
        .split(',')
        .flat_map(|part| match part.split_once('-') {
            Some((from, to)) => (number(from)..=number(to)).collect::<Vec<_>>(),
            None => vec![number(part)],
        })
        .collect()
}

fn bounded() -> bool {
    setting("VIRTAX_STRESS_BOUND").is_some_and(|bound| bound == "1")
}

fn moves() -> bool {
    setting("VIRTAX_STRESS_MOVES").is_some_and(|moves| moves == "1")
}

fn steps() -> usize {
    setting("VIRTAX_STRESS_STEPS").map_or(100, |steps| {
        steps.parse().expect("VIRTAX_STRESS_STEPS is a number")
    })
}

fn size() -> u64 {
    setting("VIRTAX_STRESS_MIB").map_or(64, |mib| {
        mib.parse::<u64>().expect("VIRTAX_STRESS_MIB is a number")
    }) * MIB
}

fn one(seed: u64, steps: usize, size: u64) {
    eprintln!(
        "seed {seed}; rerun it alone with VIRTAX_STRESS_SEED={seed} VIRTAX_STRESS_STEPS={steps} VIRTAX_STRESS_MIB={} VIRTAX_STRESS_MOVES={}",
        size / MIB,
        u8::from(moves())
    );
    let mut run = Run::new(seed, size);
    let started = Instant::now();
    for step in 0..steps {
        run.step = step;
        let began = Instant::now();
        let what = run.act();
        let took = began.elapsed();
        let dir = run
            .place
            .dir
            .path()
            .join(run.node())
            .join("layers")
            .join(&run.live);
        let gone = kept_but_gone(&dir, run.place.chunk, &stats(&run.engine, &run.live).live);
        assert!(
            gone.is_empty(),
            "seed {seed} step {step} ({what}): chunks {gone:?} of segments the map reaches are recorded kept but their files are gone"
        );
        if !matches!(what, "write" | "zero" | "read" | "flush") {
            eprintln!(
                "seed {seed} step {step}: {what}: {:?}",
                stats(&run.engine, &run.live)
            );
        }
        let done = run.done.entry(what).or_default();
        *done = (done.0 + 1, done.1 + took);
    }
    run.disk.flush().expect("a flush");
    run.settle();
    run.compare("read at the end");
    let found = stats(&run.engine, &run.live);
    let reached: u64 = found.live.values().sum();
    let layer = AnyLayer::Disk(LayerName::from(run.live.as_str()));
    let node = NodeName::from(run.node().as_str());
    let (here, elsewhere) = {
        let state = run.place.record.state.lock().expect("record");
        let held: Vec<&Segment> = state
            .segments
            .iter()
            .filter(|segment| segment.layer() == Some(&layer))
            .collect();
        let here = held
            .iter()
            .filter(|segment| !matches!(&segment.usage, Use::Held { by, .. } if *by != node))
            .count() as u64;
        (here * SEGMENT, (held.len() as u64 - here) * SEGMENT)
    };
    let lost = run.lost.load(Ordering::Acquire);
    let moved = run.done.get("elsewhere").map_or(0, |done| done.0);
    let mut done: Vec<_> = run.done.iter().collect();
    done.sort();
    eprintln!(
        "seed {seed}: {steps} steps in {:?}: {done:?}; the live layer {} reaches {} MiB; the pool holds {} MiB of it for this worker and {} MiB left held by workers it moved from; {lost} given-back tells lost",
        started.elapsed(),
        run.live,
        reached / MIB,
        here / MIB,
        elsewhere / MIB,
    );
    let most = reached + reached / 4 + (4 + 2 * 4 + 2 + 2) * SEGMENT;
    match (moved, lost) {
        (0, 0) if bounded() => assert!(
            here + elsewhere <= most,
            "seed {seed}: the pool holds {} MiB of the live layer's log for {} MiB its map reaches, over the {} MiB it may",
            (here + elsewhere) / MIB,
            reached / MIB,
            most / MIB
        ),
        _ => eprintln!(
            "seed {seed}: the pool's bound is not asserted (VIRTAX_STRESS_BOUND=1 asserts it where the layer did not move and no tell was lost): {} MiB over the {} MiB it may",
            (here + elsewhere).saturating_sub(most) / MIB,
            most / MIB
        ),
    }
    run.engine.stop();
}

fn parallel() -> usize {
    setting("VIRTAX_STRESS_PARALLEL").map_or_else(
        || thread::available_parallelism().map_or(4, usize::from),
        |parallel| {
            parallel
                .parse()
                .expect("VIRTAX_STRESS_PARALLEL is a number")
        },
    )
}

#[test]
fn a_live_layer_written_frozen_cleaned_stopped_dropped_and_moved_at_random_reads_as_written() {
    let (steps, size) = (steps(), size());
    let seeds = Mutex::new(seeds().into_iter());
    thread::scope(|scope| {
        let runners: Vec<_> = (0..parallel())
            .map(|_| {
                scope.spawn(|| {
                    loop {
                        let next = seeds.lock().expect("the seeds").next();
                        let Some(seed) = next else {
                            return;
                        };
                        one(seed, steps, size);
                    }
                })
            })
            .collect();
        for runner in runners {
            if let Err(panic) = runner.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}
