use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::apply::SEGMENT;
use crate::proto;
use crate::state::runs::end_of;
use crate::state::{PlaceRuns, State, Taking};
use proto::place_run::Use;
use proto::segment::{Held, Sealed};

const VOLUMES: [&str; 2] = ["storage-1", "storage-2"];
const PLACES: u64 = 48;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below.max(1)
    }
}

fn layer(n: u64) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Memory(format!("m{n}"))),
    }
}

fn held(by: u64, n: u64) -> Held {
    Held {
        by: format!("w{by}"),
        layer: Some(layer(n)),
        incarnation: 1,
        sequence: 1,
    }
}

fn fifth() -> State {
    State::from(proto::State {
        rules: 5,
        ..Default::default()
    })
}

/// The model: each place's use, a free place absent.
type Model = BTreeMap<(String, u64), Use>;

/// The runs, place by place, as the model holds them.
fn expanded(state: &State) -> Model {
    let mut places = Model::new();
    for run in state.table::<PlaceRuns>().scan(..) {
        assert!(run.places > 0, "a run of no places: {run:?}");
        for place in 0..run.places {
            let made = run.r#use.clone().expect("a run has a use");
            let before = places.insert((run.on.clone(), run.start + place * SEGMENT), made);
            assert!(before.is_none(), "two runs hold one place: {run:?}");
        }
    }
    places
}

/// Every step's bitmap: the runs hold what the model holds, no two runs of
/// one use touch, and the places counted taken are the model's.
fn holds_to(state: &State, model: &Model, step: &str) {
    assert_eq!(&expanded(state), model, "after {step}");
    let runs: Vec<&proto::PlaceRun> = state.table::<PlaceRuns>().scan(..).collect();
    for pair in runs.windows(2) {
        assert!(
            !(pair[0].on == pair[1].on
                && end_of(pair[0]) == pair[1].start
                && pair[0].r#use == pair[1].r#use),
            "after {step}: two runs of one use touch: {pair:?}"
        );
    }
    for on in VOLUMES {
        let counted = |taking| state.derived().places_taken(on, taking);
        let held = model
            .iter()
            .filter(|((volume, _), made)| volume == on && matches!(made, Use::Held(_)))
            .count() as u64;
        let sealed = model
            .iter()
            .filter(|((volume, _), made)| volume == on && matches!(made, Use::Sealed(_)))
            .count() as u64;
        assert_eq!(
            (counted(Taking::Held), counted(Taking::Sealed)),
            (held, sealed),
            "after {step}: the places counted taken on {on}"
        );
    }
}

fn at(place: u64) -> u64 {
    place * SEGMENT
}

#[test]
fn runs_hold_what_a_bitmap_of_the_places_holds_after_every_write() {
    for seed in 1..=64_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut state = fifth();
        let mut model = Model::new();
        for step in 0..300 {
            let on = VOLUMES[dice.roll(2) as usize];
            let first = dice.roll(PLACES);
            let places = 1 + dice.roll(6).min(PLACES - first - 1);
            let by = dice.roll(3);
            let n = dice.roll(4);
            let said = match dice.roll(9) {
                0 => {
                    let holding = held(by, n);
                    state.hold_run(on, at(first), places, &holding);
                    for place in first..first + places {
                        model.insert((String::from(on), at(place)), Use::Held(holding.clone()));
                    }
                    format!("{step}: a run of {places} held at {first} of {on}")
                }
                1 => {
                    state.place_run(on, at(first), places, None);
                    for place in first..first + places {
                        model.remove(&(String::from(on), at(place)));
                    }
                    format!("{step}: {places} freed at {first} of {on}")
                }
                2 => {
                    let holding = proto::segment::Use::Held(held(by, n));
                    state.hold(on, at(first), &holding);
                    model.insert((String::from(on), at(first)), Use::Held(held(by, n)));
                    format!("{step}: one held at {first} of {on}")
                }
                3 => {
                    state.seal_layer(&layer(n));
                    for made in model.values_mut() {
                        if let Use::Held(holding) = made
                            && holding.layer.as_ref() == Some(&layer(n))
                        {
                            *made = Use::Sealed(Sealed {
                                layer: Some(layer(n)),
                            });
                        }
                    }
                    format!("{step}: m{n} sealed")
                }
                4 => {
                    let held_too = dice.roll(2) == 0;
                    state.free_layer(&layer(n), held_too);
                    model.retain(|_, made| match made {
                        Use::Sealed(sealed) => sealed.layer.as_ref() != Some(&layer(n)),
                        Use::Held(holding) => {
                            !(held_too && holding.layer.as_ref() == Some(&layer(n)))
                        }
                    });
                    format!("{step}: m{n} freed, held too {held_too}")
                }
                5 => {
                    let named: Vec<proto::SegmentAt> = (first..first + places)
                        .filter(|_| dice.roll(3) > 0)
                        .map(|place| proto::SegmentAt {
                            on: String::from(on),
                            at: at(place),
                        })
                        .collect();
                    let who = format!("w{by}");
                    state.give_back(&who, Some(&layer(n)), &named);
                    for place in &named {
                        let key = (place.on.clone(), place.at);
                        if matches!(
                            model.get(&key),
                            Some(Use::Held(holding)) if holding.by == who && holding.layer.as_ref() == Some(&layer(n))
                        ) {
                            model.remove(&key);
                        }
                    }
                    format!("{step}: w{by} gave back {} of m{n}", named.len())
                }
                6 => {
                    let to = (by + 1) % 3;
                    let layers: HashSet<proto::StoredLayerName> = [layer(n)].into_iter().collect();
                    state.hand_over(&format!("w{by}"), &format!("w{to}"), &layers);
                    for made in model.values_mut() {
                        if let Use::Held(holding) = made
                            && holding.by == format!("w{by}")
                            && holding.layer.as_ref() == Some(&layer(n))
                        {
                            holding.by = format!("w{to}");
                        }
                    }
                    format!("{step}: m{n} handed from w{by} to w{to}")
                }
                7 => {
                    let named: BTreeSet<(String, u64)> = (first..first + places)
                        .filter(|_| dice.roll(2) == 0)
                        .map(|place| (String::from(on), at(place)))
                        .collect();
                    let who = format!("w{by}");
                    state.seal_named(&layer(n), &named, &who);
                    model.retain(|key, made| match made {
                        Use::Held(holding) if holding.layer.as_ref() == Some(&layer(n)) => {
                            named.contains(key) || holding.by != who
                        }
                        _ => true,
                    });
                    for (key, made) in &mut model {
                        if named.contains(key)
                            && matches!(made, Use::Held(holding) if holding.layer.as_ref() == Some(&layer(n)))
                        {
                            *made = Use::Sealed(Sealed {
                                layer: Some(layer(n)),
                            });
                        }
                    }
                    format!("{step}: m{n} sealed at {} named by w{by}", named.len())
                }
                _ => {
                    state.seal_at(on, at(first), &layer(n));
                    model.insert(
                        (String::from(on), at(first)),
                        Use::Sealed(Sealed {
                            layer: Some(layer(n)),
                        }),
                    );
                    format!("{step}: one sealed for m{n} at {first} of {on}")
                }
            };
            holds_to(&state, &model, &format!("seed {seed}, step {said}"));
        }
    }
}

#[test]
fn the_places_listed_become_the_runs_of_their_first_listings_at_the_raise() {
    for seed in 1..=32_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut listed = Vec::new();
        let mut model = Model::new();
        let mut seen = BTreeSet::new();
        for _ in 0..200 {
            let on = VOLUMES[dice.roll(2) as usize];
            let place = dice.roll(PLACES);
            let made = match dice.roll(3) {
                0 => None,
                1 => Some(Use::Held(held(dice.roll(2), dice.roll(2)))),
                _ => Some(Use::Sealed(Sealed {
                    layer: Some(layer(dice.roll(2))),
                })),
            };
            let key = (String::from(on), at(place));
            if seen.insert(key.clone())
                && let Some(made) = &made
            {
                model.insert(key, made.clone());
            }
            listed.push(proto::Segment {
                on: String::from(on),
                at: at(place),
                r#use: Some(match made {
                    None => proto::segment::Use::Free(proto::segment::Free {}),
                    Some(made) => crate::state::runs::segment_use(made),
                }),
            });
        }
        let mut state = State::from(proto::State {
            rules: 4,
            ..Default::default()
        })
        .with_places(listed);
        crate::apply::places_as_runs(&mut state);
        assert_eq!(state.rows_of("segments"), Some(0), "seed {seed}");
        state.rules = 5;
        holds_to(&state, &model, &format!("seed {seed}, the raise"));
    }
}

#[test]
fn a_run_named_in_a_report_is_refused_when_it_names_no_place_or_runs_past_the_end() {
    let empty = proto::PlaceSpan {
        on: String::from("storage-1"),
        at: 0,
        places: 0,
    };
    assert!(super::places_of_span(&empty).is_err());
    let past = proto::PlaceSpan {
        on: String::from("storage-1"),
        at: u64::MAX - SEGMENT,
        places: 2,
    };
    assert!(super::places_of_span(&past).is_err());
    let three = proto::PlaceSpan {
        on: String::from("storage-1"),
        at: SEGMENT,
        places: 3,
    };
    let named: Vec<(String, u64)> = super::places_of_span(&three).expect("named").collect();
    assert_eq!(
        named,
        vec![
            (String::from("storage-1"), SEGMENT),
            (String::from("storage-1"), 2 * SEGMENT),
            (String::from("storage-1"), 3 * SEGMENT),
        ]
    );
}
