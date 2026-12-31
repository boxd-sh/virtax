//! A layer of memory brought in part: only the pieces that hold a page
//! asked for are read from the pool, only those pages are handed in, and
//! the bring ends covered by the layers named, or whole.

use super::*;
use virtax_storage::engine::Wanted;

/// A pool that notes every read: where and how long.
struct NotedReads {
    pool: Arc<dyn PoolIo>,
    reads: Mutex<Vec<(u64, usize)>>,
}

impl NotedReads {
    fn over(pool: Arc<dyn PoolIo>) -> Arc<Self> {
        Arc::new(Self {
            pool,
            reads: Mutex::new(Vec::new()),
        })
    }

    fn bytes(&self) -> u64 {
        self.reads
            .lock()
            .expect("reads")
            .iter()
            .map(|(_, len)| *len as u64)
            .sum()
    }

    fn clear(&self) {
        self.reads.lock().expect("reads").clear();
    }
}

impl through::Through for NotedReads {
    fn inner(&self) -> &dyn PoolIo {
        &*self.pool
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolFailure> {
        self.reads.lock().expect("reads").push((at, into.len()));
        self.pool.read(at, into)
    }

    fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        self.reads.lock().expect("reads").push((at, len));
        self.pool.read_then(at, len, done);
    }
}

through!(NotedReads);

/// What a bring handed in, and how it ended: None before it ended, the
/// coverers' names when it ended covered, none when whole.
struct Landing {
    memory: Mutex<Vec<u8>>,
    written: Mutex<Vec<(u64, u64)>>,
    ended: Mutex<Option<Vec<String>>>,
}

impl Landing {
    fn of(size: u64) -> Self {
        Self {
            memory: Mutex::new(vec![0; size as usize]),
            written: Mutex::new(Vec::new()),
            ended: Mutex::new(None),
        }
    }

    /// What was written, sorted and joined.
    fn ranges(&self) -> Vec<(u64, u64)> {
        let mut all: Vec<(u64, u64)> = self
            .written
            .lock()
            .expect("landing")
            .iter()
            .map(|(from, len)| (*from, from + len))
            .collect();
        all.sort_unstable();
        let mut joined: Vec<(u64, u64)> = Vec::new();
        for (from, end) in all {
            match joined.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(end),
                _ => joined.push((from, end)),
            }
        }
        joined
    }

    fn ended(&self) -> Option<Vec<String>> {
        self.ended.lock().expect("landing").clone()
    }
}

impl PageSink for Landing {
    fn write(&self, from: u64, data: &[u8]) -> std::io::Result<()> {
        self.memory.lock().expect("landing")[from as usize..from as usize + data.len()]
            .copy_from_slice(data);
        self.written
            .lock()
            .expect("landing")
            .push((from, data.len() as u64));
        Ok(())
    }

    fn finish(&self) -> std::io::Result<()> {
        *self.ended.lock().expect("landing") = Some(Vec::new());
        Ok(())
    }

    fn finish_covered(&self, covered_by: &[MemoryLayerName]) -> std::io::Result<()> {
        *self.ended.lock().expect("landing") = Some(
            covered_by
                .iter()
                .map(|name| name.as_str().to_owned())
                .collect(),
        );
        Ok(())
    }
}

const SIZE: u64 = 32 * MIB;

fn run(from: u64, size: u64) -> Pages {
    Pages {
        from: Bytes(from),
        size: Bytes(size),
    }
}

fn name(name: &str) -> MemoryLayerName {
    MemoryLayerName::try_from(name).expect("a name")
}

/// Saves a layer named `layer` of `pages`, its bytes from `seed`, by
/// `saver`; answers its bytes.
fn saved(saver: &Engine, layer: &str, seed: u64, pages: Vec<Pages>) -> Vec<u8> {
    let memory = pattern(seed, SIZE as usize);
    let source = Source {
        pages,
        memory: memory.clone(),
        fail_after: None,
        reads: AtomicU64::new(0),
    };
    saver
        .save_memory(&name(layer), &source)
        .unwrap_or_else(|error| panic!("save {layer}: {error}"));
    memory
}

fn assert_holds(landing: &Landing, memory: &[u8], ranges: &[(u64, u64)]) {
    let held = landing.memory.lock().expect("landing");
    for (from, end) in ranges {
        assert!(
            held[*from as usize..*end as usize] == memory[*from as usize..*end as usize],
            "the pages {from}..{end} are the layer's own"
        );
    }
}

#[test]
fn a_layer_brought_uncovered_reads_and_hands_in_only_what_its_coverers_do_not_hold() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let lower = saved(&saver, "lower", 11, vec![run(0, 16 * MIB)]);
    saved(&saver, "upper", 12, vec![run(2 * MIB, 12 * MIB)]);
    let reads = NotedReads::over(place.base());
    let bringer = place.worker_with("worker-1", Arc::clone(&reads) as Arc<dyn PoolIo>, 4);

    let landing = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("lower"),
            &landing,
            &Wanted::Uncovered(vec![name("upper")]),
        )
        .expect("brought in part");
    assert_eq!(landing.ranges(), vec![(0, 2 * MIB), (14 * MIB, 16 * MIB)]);
    assert_holds(&landing, &lower, &landing.ranges());
    assert_eq!(
        landing.ended(),
        Some(vec!["upper".to_owned()]),
        "ended covered"
    );
    let in_part = reads.bytes();

    reads.clear();
    let whole = Landing::of(SIZE);
    bringer
        .bring_memory(&name("lower"), &whole)
        .expect("brought whole");
    assert_eq!(whole.ranges(), vec![(0, 16 * MIB)]);
    assert_eq!(whole.ended(), Some(Vec::new()), "ended whole");
    let all = reads.bytes();
    assert!(
        in_part <= 4 * MIB + 2 * PIECE_BYTES && all >= 16 * MIB,
        "in part read {in_part} bytes, whole {all}: the pieces of 4 MiB of pages and two indexes against 16 MiB"
    );
}

/// The bytes of a piece of memory's stream.
const PIECE_BYTES: u64 = MIB;

#[test]
fn given_runs_hand_in_only_their_pages_and_pass_over_what_the_layer_does_not_hold() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let memory = saved(
        &saver,
        "layer",
        21,
        vec![run(MIB, 6 * MIB), run(12 * MIB, MIB)],
    );
    let reads = NotedReads::over(place.base());
    let bringer = place.worker_with("worker-1", Arc::clone(&reads) as Arc<dyn PoolIo>, 4);
    let landing = Landing::of(SIZE);
    let asked = Wanted::Runs {
        runs: vec![
            run(MIB + 4096, 8192),
            run(0, 4096),
            run(12 * MIB + 8192, 4 * MIB),
        ],
        covered_by: vec![name("above")],
    };
    bringer
        .bring_memory_as(&name("layer"), &landing, &asked)
        .expect("brought in part");
    assert_eq!(
        landing.ranges(),
        vec![(MIB + 4096, MIB + 3 * 4096), (12 * MIB + 8192, 13 * MIB)],
        "a page outside the layer is passed over, the rest of a run cut to the layer"
    );
    assert_holds(&landing, &memory, &landing.ranges());
    assert_eq!(landing.ended(), Some(vec!["above".to_owned()]));

    let filled = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("layer"),
            &filled,
            &Wanted::Runs {
                runs: vec![run(2 * MIB, MIB)],
                covered_by: Vec::new(),
            },
        )
        .expect("filled");
    assert_eq!(filled.ranges(), vec![(2 * MIB, 3 * MIB)]);
    assert_eq!(
        filled.ended(),
        Some(Vec::new()),
        "runs with no coverers end whole"
    );
}

#[test]
fn runs_over_a_segment_edge_come_from_both_segments() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let memory = saved(&saver, "long", 31, vec![run(0, 12 * MIB)]);
    let bringer = place.worker_with("worker-1", place.base(), 4);
    let landing = Landing::of(SIZE);
    // The stream's segments hold 4 MiB less a header block each: the run
    // from 3 to 5 MiB lies in the first and second, 7.5 to 8.5 MiB in the
    // second and third.
    let asked = vec![run(3 * MIB, 2 * MIB), run(7 * MIB + MIB / 2, MIB)];
    bringer
        .bring_memory_as(
            &name("long"),
            &landing,
            &Wanted::Runs {
                runs: asked,
                covered_by: vec![name("others")],
            },
        )
        .expect("brought");
    assert_eq!(
        landing.ranges(),
        vec![(3 * MIB, 5 * MIB), (7 * MIB + MIB / 2, 8 * MIB + MIB / 2)]
    );
    assert_holds(&landing, &memory, &landing.ranges());
}

#[test]
fn a_layer_whose_coverers_hold_none_of_it_ends_whole_and_one_they_cover_all_of_reads_no_data() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    saved(&saver, "low", 41, vec![run(0, 4 * MIB)]);
    saved(&saver, "apart", 42, vec![run(8 * MIB, 4 * MIB)]);
    saved(&saver, "over", 43, vec![run(0, 8 * MIB)]);
    let reads = NotedReads::over(place.base());
    let bringer = place.worker_with("worker-1", Arc::clone(&reads) as Arc<dyn PoolIo>, 4);

    let landing = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("low"),
            &landing,
            &Wanted::Uncovered(vec![name("apart")]),
        )
        .expect("brought");
    assert_eq!(landing.ranges(), vec![(0, 4 * MIB)]);
    assert_eq!(landing.ended(), Some(Vec::new()), "nothing covered: whole");

    reads.clear();
    let covered = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("low"),
            &covered,
            &Wanted::Uncovered(vec![name("over")]),
        )
        .expect("brought");
    assert_eq!(covered.ranges(), vec![], "nothing handed in");
    assert_eq!(covered.ended(), Some(vec!["over".to_owned()]));
    assert!(
        reads.bytes() < PIECE_BYTES,
        "only headers and indexes read: {} bytes",
        reads.bytes()
    );
}

#[test]
fn a_layer_held_in_part_is_filled_with_what_its_coverers_hold_of_it_and_ends_whole() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let lower = saved(&saver, "lower", 51, vec![run(0, 16 * MIB)]);
    saved(
        &saver,
        "upper",
        52,
        vec![run(2 * MIB, 12 * MIB), run(20 * MIB, MIB)],
    );
    let bringer = place.worker_with("worker-1", place.base(), 4);
    let first = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("lower"),
            &first,
            &Wanted::Uncovered(vec![name("upper")]),
        )
        .expect("in part");
    let fill = Landing::of(SIZE);
    bringer
        .bring_memory_as(&name("lower"), &fill, &Wanted::Lacking(vec![name("upper")]))
        .expect("filled");
    assert_eq!(
        fill.ranges(),
        vec![(2 * MIB, 14 * MIB)],
        "what the part lacked, no more"
    );
    assert_holds(&fill, &lower, &fill.ranges());
    assert_eq!(fill.ended(), Some(Vec::new()), "whole once filled");
    let mut both = first.ranges();
    both.extend(fill.ranges());
    both.sort_unstable();
    assert_eq!(
        both,
        vec![(0, 2 * MIB), (2 * MIB, 14 * MIB), (14 * MIB, 16 * MIB)],
        "the part and the fill are the layer, each page once"
    );
}

/// A chain of three layers brought top-down, the middle one also held in
/// part: every page of the region, read through the chain as the module
/// reads it (the highest layer that holds it), is the newest the pool has.
#[test]
fn a_chain_brought_top_down_in_part_reads_every_page_as_the_whole_chain() {
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let bottom_pages = vec![run(0, 24 * MIB)];
    let middle_pages = vec![run(4 * MIB, 8 * MIB), run(16 * MIB, 4 * MIB)];
    let top_pages = vec![
        run(6 * MIB, 2 * MIB),
        run(18 * MIB, 6 * MIB),
        run(28 * MIB, MIB),
    ];
    let chain = [
        (
            "bottom",
            saved(&saver, "bottom", 61, bottom_pages.clone()),
            bottom_pages,
        ),
        (
            "middle",
            saved(&saver, "middle", 62, middle_pages.clone()),
            middle_pages,
        ),
        (
            "top",
            saved(&saver, "top", 63, top_pages.clone()),
            top_pages,
        ),
    ];
    let bringer = place.worker_with("worker-1", place.base(), 4);
    let top = Landing::of(SIZE);
    bringer.bring_memory(&name("top"), &top).expect("top whole");
    let middle = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("middle"),
            &middle,
            &Wanted::Uncovered(vec![name("top")]),
        )
        .expect("middle in part");
    let bottom = Landing::of(SIZE);
    bringer
        .bring_memory_as(
            &name("bottom"),
            &bottom,
            &Wanted::Uncovered(vec![name("middle"), name("top")]),
        )
        .expect("bottom in part");
    let landings = [&bottom, &middle, &top];
    let holds = |pages: &[Pages], at: u64| {
        pages
            .iter()
            .any(|run| at >= run.from.0 && at < run.from.0 + run.size.0)
    };
    let mut brought_bytes = 0;
    for page in (0..SIZE).step_by(4096) {
        let newest = (0..3).rev().find(|level| holds(&chain[*level].2, page));
        let read = (0..3).rev().find(|level| {
            landings[*level]
                .ranges()
                .iter()
                .any(|(from, end)| page >= *from && page < *end)
        });
        assert_eq!(
            read, newest,
            "page {page} comes from the newest layer that holds it"
        );
        if let Some(level) = newest {
            brought_bytes += 4096;
            let at = page as usize..page as usize + 4096;
            assert!(
                landings[level].memory.lock().expect("landing")[at.clone()] == chain[level].1[at],
                "page {page} holds layer {}'s bytes",
                chain[level].0
            );
        }
    }
    let handed: u64 = landings
        .iter()
        .map(|landing| {
            landing
                .ranges()
                .iter()
                .map(|(from, end)| end - from)
                .sum::<u64>()
        })
        .sum();
    assert_eq!(
        handed, brought_bytes,
        "each page of the chain handed in once"
    );
}

/// The pages of `memory` that `ranges` cover, by page index, as a module
/// holds them.
fn pages_in(memory: &[u8], ranges: &[(u64, u64)]) -> std::collections::BTreeMap<u64, Vec<u8>> {
    let page = virtax_host_module::PAGE;
    let mut pages = std::collections::BTreeMap::new();
    for (from, end) in ranges {
        for at in (*from..*end).step_by(page as usize) {
            pages.insert(
                at / page,
                memory[at as usize..(at + page) as usize].to_vec(),
            );
        }
    }
    pages
}

/// On the fake module, as on the module: a layer held in part takes a whole
/// bring as one fill (its held pages written with the same bytes are
/// nothing, its lacking pages laid) and ends whole; so does the fill the
/// storage server brings of what its coverers hold; and a held page with
/// other bytes refuses the bring with EIO, the layer left held in part
/// under its coverers.
#[test]
fn on_the_kept_module_a_layer_held_in_part_takes_a_whole_bring_or_a_fill_and_ends_whole() {
    use virtax_storage::memory::{KeptModule, LayerState, Module};
    let place = Place::small();
    let saver = place.worker_with("worker-0", place.base(), 4);
    let lower = saved(&saver, "lower", 61, vec![run(0, 16 * MIB)]);
    saved(&saver, "upper", 62, vec![run(2 * MIB, 12 * MIB)]);
    let bringer = place.worker_with("worker-1", place.base(), 4);
    let part = pages_in(&lower, &[(0, 2 * MIB), (14 * MIB, 16 * MIB)]);
    let whole = pages_in(&lower, &[(0, 16 * MIB)]);
    for wanted in [Wanted::Whole, Wanted::Lacking(vec![name("upper")])] {
        let module = KeptModule::new();
        module.hold_in_part(&name("lower"), part.clone(), vec![name("upper")]);
        let sink = module.incoming(&name("lower")).expect("a fill");
        bringer
            .bring_memory_as(&name("lower"), sink.as_ref(), &wanted)
            .unwrap_or_else(|error| panic!("{wanted:?}: {error}"));
        assert_eq!(
            module.state(&name("lower")).expect("a state"),
            LayerState::Whole,
            "{wanted:?}"
        );
        assert!(
            module.pages_of(&name("lower")).expect("held") == whole,
            "{wanted:?}: every page is the layer's"
        );
    }
    let module = KeptModule::new();
    let mut wrong = part.clone();
    wrong.insert(0, vec![0xee; virtax_host_module::PAGE as usize]);
    module.hold_in_part(&name("lower"), wrong.clone(), vec![name("upper")]);
    let sink = module.incoming(&name("lower")).expect("a fill");
    let failed = bringer.bring_memory_as(&name("lower"), sink.as_ref(), &Wanted::Whole);
    assert!(
        failed.is_err(),
        "other bytes over a held page refuse the bring"
    );
    drop(sink);
    assert_eq!(
        module.state(&name("lower")).expect("a state"),
        LayerState::InPart(vec![name("upper")]),
        "left held in part under its coverers"
    );
    assert_eq!(
        module.pages_of(&name("lower")).expect("held").get(&0),
        wrong.get(&0),
        "the held page unchanged"
    );
}
