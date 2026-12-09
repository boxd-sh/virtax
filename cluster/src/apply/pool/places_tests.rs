//! What is worked out beside the pool's places answers every read as going
//! through every place does, after every write, for places on the grid and
//! off it (another segment size, an odd `at`, one past the grid's reach),
//! and for places listed more than once.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::*;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

const MIB: u64 = 1 << 20;
const ON: [&str; 2] = ["storage-1", "storage-2"];
const BY: [&str; 3] = ["w1", "w2", "w3"];

fn layer(at: u64) -> proto::StoredLayerName {
    use proto::stored_layer_name::Name;
    proto::StoredLayerName {
        name: Some(match at % 3 {
            0 => Name::Disk(format!("l{at}")),
            1 => Name::Memory(format!("l{at}")),
            _ => Name::State(format!("l{at}")),
        }),
    }
}

/// An `at` on the grid of 64 MiB, on one of 32 MiB only, odd, or past the
/// grid's reach.
fn at(dice: &mut Dice) -> u64 {
    match dice.roll(10) {
        0..=5 => dice.roll(24) * 64 * MIB,
        6 | 7 => (2 * dice.roll(12) + 1) * 32 * MIB,
        8 => 4096 + dice.roll(3),
        _ => (1 << 60) + dice.roll(2) * 64 * MIB,
    }
}

fn some_use(dice: &mut Dice) -> Option<Use> {
    match dice.roll(4) {
        0 => Some(Use::Free(proto::segment::Free {})),
        1 => Some(Use::Sealed(proto::segment::Sealed {
            layer: Some(layer(dice.roll(6))),
        })),
        _ => Some(Use::Held(proto::segment::Held {
            by: String::from(BY[dice.roll(3) as usize]),
            layer: Some(layer(dice.roll(6))),
            incarnation: dice.roll(3),
            sequence: dice.roll(9),
        })),
    }
}

fn sealed(layer: &proto::StoredLayerName) -> Option<Use> {
    Some(Use::Sealed(proto::segment::Sealed {
        layer: Some(layer.clone()),
    }))
}

fn free() -> Option<Use> {
    Some(Use::Free(proto::segment::Free {}))
}

/// The writes as going through every place makes them.
fn set_or_push(all: &mut Vec<proto::Segment>, on: &str, at: u64, with: Option<Use>) {
    match all
        .iter_mut()
        .find(|known| known.on == on && known.at == at)
    {
        Some(known) => known.r#use = with,
        None => all.push(proto::Segment {
            on: String::from(on),
            at,
            r#use: with,
        }),
    }
}

fn held_layer(segment: &proto::Segment) -> Option<&proto::StoredLayerName> {
    match &segment.r#use {
        Some(Use::Held(held)) => held.layer.as_ref(),
        _ => None,
    }
}

/// Every read of `state`'s places against the same read through every place
/// of `all`.
fn reads_agree(state: &State, all: &[proto::Segment], case: &str) {
    let segments = state.segments();
    assert!(segments.iter().eq(all.iter()), "{case}: the places");
    assert_eq!(segments.len(), all.len(), "{case}: how many");
    let places: BTreeSet<(&str, u64)> = all.iter().map(|s| (s.on.as_str(), s.at)).collect();
    for (on, at) in places
        .iter()
        .copied()
        .chain([("storage-1", 1), ("none", 0)])
    {
        let first = all
            .iter()
            .enumerate()
            .find(|(_, s)| s.on == on && s.at == at);
        assert_eq!(
            segments.at(on, at),
            first,
            "{case}: the first place at {on} {at}"
        );
        for by in BY {
            for layer in (0..6).map(layer).map(Some).chain([None]) {
                let holds = all.iter().any(|s| {
                    s.on == on
                        && s.at == at
                        && matches!(&s.r#use, Some(Use::Held(held))
                            if held.by == by && held.layer == layer)
                });
                assert_eq!(
                    segments.holds(on, at, by, layer.as_ref()),
                    holds,
                    "{case}: whether {by} holds {on} {at}"
                );
            }
        }
    }
    let mut asked = HashSet::new();
    for one in (0..6).map(layer) {
        let of: Vec<&proto::Segment> = all.iter().filter(|s| layer_of(s) == Some(&one)).collect();
        assert!(
            segments.of_layer(&one).eq(of.iter().copied()),
            "{case}: of a layer"
        );
        assert_eq!(segments.has_layer(&one), !of.is_empty(), "{case}: has");
        assert_eq!(segments.count_of(&one), of.len(), "{case}: count");
        let held: Vec<&proto::Segment> =
            all.iter().filter(|s| held_layer(s) == Some(&one)).collect();
        assert!(
            segments
                .held_for(&one)
                .map(|(s, _)| s)
                .eq(held.iter().copied()),
            "{case}: held for a layer"
        );
        assert_eq!(segments.is_held(&one), !held.is_empty(), "{case}: is held");
        for by in BY {
            let theirs = all.iter().filter(|s| {
                matches!(&s.r#use, Some(Use::Held(h)) if h.by == by && h.layer.as_ref() == Some(&one))
            });
            assert!(
                segments.held_by(by, &one).eq(theirs),
                "{case}: held by {by}"
            );
        }
        asked.insert(one);
    }
    let counted = segments.count_each(&asked);
    for one in &asked {
        let count = all.iter().filter(|s| layer_of(s) == Some(one)).count() as u32;
        assert_eq!(
            counted.get(one).copied().unwrap_or(0),
            count,
            "{case}: each count"
        );
    }
    for on in ON {
        for (from, to) in [
            (0, 64 * MIB),
            (0, 1 << 40),
            (32 * MIB, 640 * MIB),
            (0, u64::MAX),
            (4096, 4098),
        ] {
            let used = all
                .iter()
                .filter(|s| {
                    s.on == on
                        && (from..to).contains(&s.at)
                        && matches!(s.r#use, Some(Use::Held(_) | Use::Sealed(_)))
                })
                .count();
            assert_eq!(
                segments.used_in(on, from, to),
                used,
                "{case}: used in {on} {from}..{to}"
            );
        }
    }
    let taken: Vec<(&str, u64)> = all
        .iter()
        .filter(|s| matches!(s.r#use, Some(Use::Held(_) | Use::Sealed(_))))
        .map(|s| (s.on.as_str(), s.at))
        .collect();
    assert!(segments.taken().eq(taken.iter().copied()), "{case}: taken");
    let mut counts: BTreeMap<&str, Counts> = BTreeMap::new();
    for s in all {
        let counted = counts.entry(s.on.as_str()).or_default();
        match s.r#use {
            Some(Use::Held(_)) => counted.held += 1,
            Some(Use::Sealed(_)) => counted.sealed += 1,
            _ => {}
        }
    }
    assert_eq!(segments.counts(), counts, "{case}: counts");
    assert_eq!(
        segments.volumes(),
        all.iter().map(|s| s.on.as_str()).collect::<BTreeSet<_>>(),
        "{case}: volumes"
    );
    assert!(
        state.parts_ref().is_whole(),
        "{case}: the index is what the places give"
    );
}

#[test]
fn every_read_agrees_with_going_through_every_place_after_every_write() {
    for seed in 1..=40u64 {
        let mut dice = Dice(seed);
        let mut all: Vec<proto::Segment> = Vec::new();
        for _ in 0..dice.roll(30) {
            let on = ON[dice.roll(2) as usize];
            let at = at(&mut dice);
            all.push(proto::Segment {
                on: String::from(on),
                at,
                r#use: some_use(&mut dice),
            });
            if seed % 4 == 0 && dice.roll(5) == 0 {
                all.push(proto::Segment {
                    on: String::from(on),
                    at,
                    r#use: some_use(&mut dice),
                });
            }
        }
        let mut state = State::from(proto::State {
            segments: all.clone(),
            ..Default::default()
        });
        reads_agree(&state, &all, &format!("seed {seed}, start"));
        for step in 0..120 {
            let case = format!("seed {seed}, step {step}");
            let one = layer(dice.roll(6));
            let by = BY[dice.roll(3) as usize];
            match dice.roll(7) {
                0 => {
                    let (on, at) = (ON[dice.roll(2) as usize], at(&mut dice));
                    let with = some_use(&mut dice).unwrap_or(Use::Free(proto::segment::Free {}));
                    state.hold(on, at, &with);
                    set_or_push(&mut all, on, at, Some(with));
                }
                1 => {
                    let (on, at) = (ON[dice.roll(2) as usize], at(&mut dice));
                    state.seal_at(on, at, &one);
                    set_or_push(&mut all, on, at, sealed(&one));
                }
                2 => {
                    state.seal_layer(&one);
                    for s in &mut all {
                        if held_layer(s) == Some(&one) {
                            s.r#use = sealed(&one);
                        }
                    }
                }
                3 => {
                    let named: BTreeSet<(String, u64)> = all
                        .iter()
                        .filter(|_| dice.roll(2) == 0)
                        .map(|s| (s.on.clone(), s.at))
                        .collect();
                    state.seal_named(&one, &named, by);
                    for s in &mut all {
                        let Some(Use::Held(held)) = &s.r#use else {
                            continue;
                        };
                        if held.layer.as_ref() != Some(&one) {
                            continue;
                        }
                        if named.contains(&(s.on.clone(), s.at)) {
                            s.r#use = sealed(&one);
                        } else if held.by == by {
                            s.r#use = free();
                        }
                    }
                }
                4 => {
                    let held_too = dice.roll(2) == 0;
                    state.free_layer(&one, held_too);
                    for s in &mut all {
                        let freed = match &s.r#use {
                            Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(&one),
                            Some(Use::Held(held)) => held_too && held.layer.as_ref() == Some(&one),
                            _ => false,
                        };
                        if freed {
                            s.r#use = free();
                        }
                    }
                }
                5 => {
                    let named: Vec<proto::SegmentAt> = all
                        .iter()
                        .filter(|_| dice.roll(3) == 0)
                        .map(|s| proto::SegmentAt {
                            on: s.on.clone(),
                            at: s.at,
                        })
                        .collect();
                    let which = (dice.roll(4) != 0).then_some(&one);
                    state.give_back(by, which, &named);
                    for place in &named {
                        for s in &mut all {
                            if s.on == place.on
                                && s.at == place.at
                                && matches!(&s.r#use, Some(Use::Held(h)) if h.by == by && h.layer.as_ref() == which)
                            {
                                s.r#use = free();
                            }
                        }
                    }
                }
                _ => {
                    let to = BY[dice.roll(3) as usize];
                    let layers: HashSet<proto::StoredLayerName> =
                        (0..6).filter(|_| dice.roll(2) == 0).map(layer).collect();
                    state.hand_over(by, to, &layers);
                    for s in &mut all {
                        if let Some(Use::Held(held)) = &mut s.r#use
                            && held.by == by
                            && held.layer.as_ref().is_some_and(|l| layers.contains(l))
                        {
                            held.by = String::from(to);
                        }
                    }
                }
            }
            reads_agree(&state, &all, &case);
        }
    }
}
