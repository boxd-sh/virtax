//! The runs a state keeps of its places, held to a bitmap of the places
//! after every write a change makes of them, at the fifth rules: the model
//! of the runs (hold/places-runs-stopped), written for the runs kept beside
//! the list.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::PLACE;
use crate::proto;
use crate::proto::segment::{Held, Sealed, Use};
use crate::state::State;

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

fn sealed(n: u64) -> Use {
    Use::Sealed(Sealed {
        layer: Some(layer(n)),
    })
}

fn fifth() -> State {
    State::from(proto::State {
        rules: 5,
        ..Default::default()
    })
}

/// The model: each place's use, a free place absent.
type Model = BTreeMap<(String, u64), Use>;

/// The runs, place by place.
fn expanded(state: &State) -> Model {
    let mut places = Model::new();
    for ((on, start), run) in state.runs().rows() {
        assert!(run.length > 0, "a run of no places at {on} {start}");
        for place in 0..run.length {
            let before = places.insert((on.clone(), start + place * PLACE), run.r#use.clone());
            assert!(before.is_none(), "two runs hold one place: {on} {start}");
        }
    }
    places
}

/// Every step's bitmap: the runs hold what the model holds, no two runs of
/// one use touch, and the places counted taken are the model's.
fn holds_to(state: &State, model: &Model, step: &str) {
    assert_eq!(&expanded(state), model, "after {step}");
    let runs: Vec<_> = state.runs().rows().collect();
    for pair in runs.windows(2) {
        let ((on, start), run) = pair[0];
        let ((next_on, next_start), next) = pair[1];
        assert!(
            !(on == next_on
                && start + run.length * PLACE == *next_start
                && run.r#use == next.r#use),
            "after {step}: two runs of one use touch at {on} {next_start}"
        );
    }
    let counts = state.segments().counts();
    for on in VOLUMES {
        let held = model
            .iter()
            .filter(|((volume, _), made)| volume == on && matches!(made, Use::Held(_)))
            .count() as u64;
        let sealed = model
            .iter()
            .filter(|((volume, _), made)| volume == on && matches!(made, Use::Sealed(_)))
            .count() as u64;
        let counted = counts
            .get(on)
            .map_or((0, 0), |count| (count.held, count.sealed));
        assert_eq!(
            counted,
            (held, sealed),
            "after {step}: the places counted taken on {on}"
        );
    }
}

fn at(place: u64) -> u64 {
    place * PLACE
}

/// Frees the places `first..first + places` of `on`, in one write.
fn freed(state: &mut State, on: &str, first: u64, places: u64) {
    let positions: Vec<u64> = (first..first + places)
        .filter_map(|place| {
            state
                .segments()
                .at(on, at(place))
                .map(|(position, _)| position)
        })
        .collect();
    state.use_places(
        positions
            .into_iter()
            .map(|position| (position, Some(Use::Free(proto::segment::Free {})))),
    );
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
                    let holding = Use::Held(held(by, n));
                    state.hold_all(
                        (first..first + places).map(|place| (on, at(place))),
                        &holding,
                    );
                    for place in first..first + places {
                        model.insert((String::from(on), at(place)), holding.clone());
                    }
                    format!("{step}: a run of {places} held at {first} of {on}")
                }
                1 => {
                    freed(&mut state, on, first, places);
                    for place in first..first + places {
                        model.remove(&(String::from(on), at(place)));
                    }
                    format!("{step}: {places} freed at {first} of {on}")
                }
                2 => {
                    let holding = Use::Held(held(by, n));
                    state.hold(on, at(first), &holding);
                    model.insert((String::from(on), at(first)), holding);
                    format!("{step}: one held at {first} of {on}")
                }
                3 => {
                    state.seal_layer(&layer(n));
                    for made in model.values_mut() {
                        if let Use::Held(holding) = made
                            && holding.layer.as_ref() == Some(&layer(n))
                        {
                            *made = sealed(n);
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
                        Use::Free(_) => false,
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
                            *made = sealed(n);
                        }
                    }
                    format!("{step}: m{n} sealed at {} named by w{by}", named.len())
                }
                _ => {
                    state.seal_at(on, at(first), &layer(n));
                    model.insert((String::from(on), at(first)), sealed(n));
                    format!("{step}: one sealed for m{n} at {first} of {on}")
                }
            };
            holds_to(&state, &model, &format!("seed {seed}, step {said}"));
        }
    }
}
