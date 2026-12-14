//! What the pool's reads and writes cost, counted, and the pool's figures
//! against walking every place.

use std::collections::BTreeMap;

use crate::proto;
use crate::proto::segment::Use;
use crate::state::{Pool, Pools, State, Volumes, cost_of};

fn disk(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from(name))),
    }
}

fn held(by: &str, layer: &str) -> Use {
    Use::Held(proto::segment::Held {
        by: String::from(by),
        layer: Some(disk(layer)),
        incarnation: 1,
        sequence: 1,
    })
}

/// A state with `layers` layers of four places each, every layer named by
/// a volume's chain, and as many free places again.
fn many(layers: u64) -> State {
    let volumes: Vec<proto::Volume> = (0..layers)
        .map(|n| proto::Volume {
            name: format!("v{n}"),
            chain: vec![proto::ChainLayer {
                layer: format!("d{n}"),
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    let places = (0..layers * 8).map(|n| proto::Segment {
        on: String::from("storage-1"),
        at: n << 26,
        r#use: Some(match n % 8 {
            0..=3 => held(if n % 2 == 0 { "w1" } else { "w2" }, &format!("d{}", n / 8)),
            _ => Use::Free(proto::segment::Free {}),
        }),
    });
    crate::apply::state_of(
        State::from_ordered(
            proto::State {
                rules: 5,
                ..Default::default()
            },
            places,
        ),
        volumes,
        Vec::new(),
    )
}

/// `state` with `stretches` handed to `node`.
fn handed(state: &mut State, node: &str, stretches: Vec<proto::PoolStretch>) {
    let Ok(_) = state.put::<Pools>(Pool::new(
        String::from(node),
        proto::WorkerPool {
            stretches,
            segment: 64 << 20,
        },
    ));
}

/// The stretches handed to `node`.
fn stretches_of(state: &State, node: &str) -> Vec<proto::PoolStretch> {
    state
        .table::<Pools>()
        .get(&String::from(node))
        .map(|row| row.pool().stretches.clone())
        .unwrap_or_default()
}

#[test]
fn a_grant_and_a_layer_s_reads_cost_by_the_places_they_touch_not_by_the_pool() {
    for layers in [10, 1_000] {
        let mut state = many(layers);
        let free_at = 5 << 26;
        let granted = cost_of(|| state.hold("storage-1", free_at, &held("w1", "d0")));
        assert!(
            granted.fits(3, 0),
            "{layers} layers: a grant of a listed place: {granted:?}"
        );
        let new = cost_of(|| state.hold("storage-1", (layers * 8 + 1) << 26, &held("w1", "d0")));
        assert!(
            new.fits(3, 0),
            "{layers} layers: a grant of a new place: {new:?}"
        );
        let mut count = 0;
        let read = cost_of(|| count = state.segments().held_by("w1", &disk("d1")).count());
        assert_eq!(count, 2);
        assert!(
            read.fits(2, 0),
            "{layers} layers: one holder's places of a layer: {read:?}"
        );
        let sealed = cost_of(|| state.seal_layer(&disk("d2")));
        assert!(
            sealed.fits(8, 0),
            "{layers} layers: a layer sealed: {sealed:?}"
        );
        let freed = cost_of(|| state.free_layer(&disk("d3"), true));
        assert!(
            freed.fits(8, 0),
            "{layers} layers: a layer freed: {freed:?}"
        );
    }
}

/// What the collection of the places reads, once the images are settled,
/// of a state taken as settled before (as every change
/// leaves it; at the fifth rules, as below them the collection walks
/// whole, as the builds before did): the images' own steps read the images and are held to their cost
/// by their own tests.
fn places_collected(state: &mut State) -> crate::state::Cost {
    state.mark_settled();
    let cost = cost_of(|| {
        crate::apply::images::settle(state);
        crate::apply::images::forget_unmade(state);
        super::collect_agreed(state, (0, 0, 0, 0, 0));
    });
    let _ = state.take_touched();
    cost
}

#[test]
fn the_collection_reads_the_places_of_layers_nothing_refers_to_and_walks_only_the_layers() {
    let mut costs = Vec::new();
    for layers in [10, 1_000] {
        let mut state = many(layers);
        crate::rules::fifth::raised(&mut state);
        let _ = state.take_touched();
        let quiet = places_collected(&mut state);
        assert!(
            quiet.fits(0, 0),
            "{layers} layers, every one referred to and nothing written: the whole pass reads nothing and walks nothing: {quiet:?}"
        );
        state.delete::<Volumes>(&String::from("v7"));
        let one = places_collected(&mut state);
        assert!(
            one.fits(4 * 4 + 8, 0),
            "{layers} layers, one nothing refers to: the whole pass reads that layer's count, its four places, their holders and its stored layer, and walks nothing: {one:?}"
        );
        assert!(state.segments().on_layer(&disk("d7")).next().is_none());
        costs.push(one);
    }
    assert_eq!(
        costs[0], costs[1],
        "the cost of one layer is the same however many layers there are"
    );
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below.max(1)
    }
}

/// What the pool's figures came to by walking every place, as before the
/// places were counted.
type Scanned = (Option<u64>, BTreeMap<String, (u64, u64)>, Vec<usize>);

fn by_scan(state: &State, worker: &str) -> Scanned {
    let taken: Vec<(String, u64)> = state
        .segments()
        .iter()
        .filter(|place| matches!(place.r#use, Some(Use::Held(_) | Use::Sealed(_))))
        .map(|place| (place.on.clone(), place.at))
        .collect();
    let held = state
        .table::<Pools>()
        .get(&String::from(worker))
        .map(|row| {
            let pool = row.pool();
            taken
                .iter()
                .filter(|(on, at)| {
                    pool.stretches.iter().any(|stretch| {
                        stretch.pool == *on && (stretch.from..stretch.to).contains(at)
                    })
                })
                .count() as u64
        });
    let mut counts = BTreeMap::new();
    for place in state.segments().iter() {
        let counted: &mut (u64, u64) = counts.entry(place.on.clone()).or_default();
        match place.r#use {
            Some(Use::Held(_)) => counted.0 += 1,
            Some(Use::Sealed(_)) => counted.1 += 1,
            Some(Use::Free(_)) | None => {}
        }
    }
    let pieces = (0..8)
        .map(|piece| {
            taken
                .iter()
                .filter(|(on, at)| {
                    on == "storage-1" && (piece << 30..(piece + 1) << 30).contains(at)
                })
                .count()
        })
        .collect();
    (held, counts, pieces)
}

#[test]
fn the_pool_s_figures_are_what_walking_every_place_finds() {
    for seed in 1..=24_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let span = if seed % 2 == 0 { 5_000 } else { 300 };
        let places = (0..dice.roll(400)).map(|_| proto::Segment {
            on: format!("storage-{}", dice.roll(2) + 1),
            at: (dice.roll(span) << 26) + if dice.roll(10) == 0 { 4096 } else { 0 },
            r#use: Some(match dice.roll(3) {
                0 => held(&format!("w{}", dice.roll(2)), "d0"),
                1 => Use::Sealed(proto::segment::Sealed {
                    layer: Some(disk("d1")),
                }),
                _ => Use::Free(proto::segment::Free {}),
            }),
        });
        let places: Vec<proto::Segment> = places.collect();
        let stretches = (0..dice.roll(4))
            .map(|_| {
                let from = (dice.roll(5_000) << 26) + if dice.roll(6) == 0 { 4096 } else { 0 };
                proto::PoolStretch {
                    pool: format!("storage-{}", dice.roll(2) + 1),
                    from,
                    to: from + (dice.roll(3_000) << 26),
                }
            })
            .collect();
        let mut state = State::from_ordered(proto::State::default(), places);
        handed(&mut state, "w0", stretches);
        for _ in 0..dice.roll(60) {
            let on = format!("storage-{}", dice.roll(2) + 1);
            let at = (dice.roll(span + 200) << 26) + if dice.roll(10) == 0 { 4096 } else { 0 };
            let r#use = match dice.roll(3) {
                0 => held("w1", "d2"),
                1 => Use::Sealed(proto::segment::Sealed {
                    layer: Some(disk("d1")),
                }),
                _ => Use::Free(proto::segment::Free {}),
            };
            state.hold(&on, at, &r#use);
        }
        let (held_scanned, counts_scanned, pieces_scanned) = by_scan(&state, "w0");
        assert_eq!(
            Some(super::super::taken_in(
                state.segments(),
                &stretches_of(&state, "w0"),
                None
            )),
            held_scanned,
            "seed {seed}: the places in a worker's stretches"
        );
        let segment = 64 << 20;
        let total: u64 = stretches_of(&state, "w0")
            .iter()
            .map(|stretch| stretch.to.saturating_sub(stretch.from))
            .fold(0, u64::saturating_add);
        assert_eq!(
            super::super::pool_of(&state, "w0"),
            held_scanned.map(|held| (total, total.saturating_sub(held * segment))),
            "seed {seed}"
        );
        let counts: BTreeMap<String, (u64, u64)> = state
            .segments()
            .counts()
            .into_iter()
            .map(|(on, counted)| (String::from(on), (counted.held, counted.sealed)))
            .collect();
        assert_eq!(counts, counts_scanned, "seed {seed}");
        let pieces: Vec<usize> = (0..8)
            .map(|piece| {
                state
                    .segments()
                    .used_in("storage-1", piece << 30, (piece + 1) << 30)
            })
            .collect();
        assert_eq!(pieces, pieces_scanned, "seed {seed}");
        for _ in 0..40 {
            let from = (dice.roll(6_000) << 26) + dice.roll(3) * 4096;
            let to = from + (dice.roll(4_000) << 26) + dice.roll(3) * 4096;
            let on = format!("storage-{}", dice.roll(2) + 1);
            let scanned = state
                .segments()
                .iter()
                .filter(|place| {
                    place.on == on
                        && (from..to).contains(&place.at)
                        && matches!(place.r#use, Some(Use::Held(_) | Use::Sealed(_)))
                })
                .count();
            assert_eq!(
                state.segments().used_in(&on, from, to),
                scanned,
                "seed {seed}: {on} from {from} to {to}"
            );
        }
    }
}

#[test]
fn the_pool_s_figures_read_the_places_they_count_and_walk_none() {
    let mut state = many(1_000);
    handed(
        &mut state,
        "w1",
        vec![proto::PoolStretch {
            pool: String::from("storage-1"),
            from: 0,
            to: 8 << 26,
        }],
    );
    assert!(super::super::pool_of(&state, "w1").is_some());
    let stretches = stretches_of(&state, "w1");
    let free = cost_of(|| {
        let _ = super::super::taken_in(state.segments(), &stretches, None);
    });
    assert!(
        free.fits(8, 0),
        "a worker's free room reads the places listed at its stretches' edges: {free:?}"
    );
    let edges = cost_of(|| {
        assert_eq!(state.segments().used_in("storage-1", 8 << 26, 16 << 26), 4);
    });
    assert!(
        edges.fits(8, 0),
        "a stretch within a chunk reads the places listed in it: {edges:?}"
    );
    let chunk = crate::state::places::CHUNK;
    let piece = cost_of(|| {
        assert_eq!(state.segments().used_in("storage-1", chunk, 2 * chunk), 512);
    });
    assert!(
        piece.fits(1, 0),
        "a whole piece of the pool reads one count, not its 1,024 places: {piece:?}"
    );
    let counts = cost_of(|| {
        assert_eq!(state.segments().counts().len(), 1);
    });
    assert!(
        counts.fits(2, 1),
        "the volumes' counts walk the volumes, not the places: {counts:?}"
    );
}

#[test]
fn a_place_in_two_of_a_worker_s_stretches_is_counted_once() {
    let places = (0..8).map(|n| proto::Segment {
        on: String::from("storage-1"),
        at: n << 26,
        r#use: Some(held("w0", "d0")),
    });
    let state = State::from_ordered(proto::State::default(), places);
    let stretch = |from: u64, to: u64| proto::PoolStretch {
        pool: String::from("storage-1"),
        from: from << 26,
        to: to << 26,
    };
    let stretches = [stretch(0, 5), stretch(3, 8), stretch(6, 7)];
    assert_eq!(
        super::super::taken_in(state.segments(), &stretches, None),
        8
    );
    assert_eq!(
        super::super::taken_in(state.segments(), &stretches, Some("storage-2")),
        0
    );
}

#[test]
fn whether_a_worker_holds_a_place_reads_that_place_not_the_layer_s_places() {
    for layers in [10, 1_000] {
        let mut state = many(layers);
        for n in 0..400_u64 {
            state.hold("storage-2", n << 26, &held("w1", "d0"));
        }
        let mut answers = Vec::new();
        let read = cost_of(|| {
            answers = vec![
                state
                    .segments()
                    .holds("storage-2", 7 << 26, "w1", Some(&disk("d0"))),
                state
                    .segments()
                    .holds("storage-2", 7 << 26, "w2", Some(&disk("d0"))),
                state
                    .segments()
                    .holds("storage-2", 7 << 26, "w1", Some(&disk("d1"))),
                state
                    .segments()
                    .holds("storage-2", 401 << 26, "w1", Some(&disk("d0"))),
            ];
        });
        assert_eq!(answers, [true, false, false, false]);
        assert!(
            read.fits(4, 0),
            "{layers} layers: four answers read the one place each asks about: {read:?}"
        );
    }
}
