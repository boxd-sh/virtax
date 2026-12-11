//! The order things were taken in, kept beside them from the fifth rules:
//! the layer numbers a thing at its first put, keeps the number through a
//! put that replaces it, takes it out with the thing, and never counts
//! back; the raise numbers what is there by where it stands.

use super::State;
use super::members::worker;
use crate::proto;
use crate::rules::fifth::raised;
use crate::state::{Counters, Kind, Members, Taken};

fn at(rules: u32) -> State {
    State::from(proto::State {
        rules,
        ..Default::default()
    })
}

fn joined(state: &mut State, name: &str) {
    let Ok(_) = state.put::<Members>(worker(name));
}

fn left(state: &mut State, name: &str) {
    let _ = state.delete::<Members>(&name.to_owned());
}

fn taken(state: &State) -> Vec<String> {
    state
        .taken_order::<Members>()
        .map(<Members as Kind>::key)
        .collect()
}

fn numbers(state: &State) -> Vec<(u64, String)> {
    state
        .table::<Taken<Members>>()
        .in_order()
        .map(|row| (row.number, row.thing.clone()))
        .collect()
}

fn counter(state: &State) -> Option<u64> {
    state
        .table::<Counters>()
        .get(&String::from("members"))
        .map(|counter| counter.given)
}

#[test]
fn below_the_fifth_rules_nothing_is_numbered_and_the_order_is_where_things_stand() {
    let mut state = at(4);
    for name in ["w2", "w1", "w3"] {
        joined(&mut state, name);
    }
    left(&mut state, "w1");
    joined(&mut state, "w1");
    assert!(numbers(&state).is_empty());
    assert_eq!(counter(&state), None);
    assert_eq!(taken(&state), ["w2", "w3", "w1"]);
}

#[test]
fn the_raise_numbers_every_thing_by_where_it_stands_and_counts_to_the_last() {
    let mut state = at(4);
    for name in ["w2", "w1", "w3"] {
        joined(&mut state, name);
    }
    let before = taken(&state);
    raised(&mut state);
    assert_eq!(
        numbers(&state),
        [(1, "w2".into()), (2, "w1".into()), (3, "w3".into())]
    );
    assert_eq!(counter(&state), Some(3));
    assert_eq!(taken(&state), before);
}

#[test]
fn a_put_that_replaces_a_thing_keeps_its_number() {
    let mut state = at(4);
    for name in ["w2", "w1"] {
        joined(&mut state, name);
    }
    raised(&mut state);
    let mut again = worker("w2");
    again.build = Some(String::from("another build"));
    let Ok(Some(_)) = state.put::<Members>(again) else {
        panic!("w2 is replaced");
    };
    assert_eq!(numbers(&state), [(1, "w2".into()), (2, "w1".into())]);
    assert_eq!(counter(&state), Some(2));
    assert_eq!(taken(&state), ["w2", "w1"]);
}

#[test]
fn a_thing_taken_out_and_made_again_gets_a_new_number_and_stands_last() {
    let mut state = at(4);
    for name in ["w2", "w1", "w3"] {
        joined(&mut state, name);
    }
    raised(&mut state);
    left(&mut state, "w2");
    assert_eq!(numbers(&state), [(2, "w1".into()), (3, "w3".into())]);
    joined(&mut state, "w2");
    assert_eq!(
        numbers(&state),
        [(2, "w1".into()), (3, "w3".into()), (4, "w2".into())]
    );
    assert_eq!(taken(&state), ["w1", "w3", "w2"]);
}

#[test]
fn the_counter_never_goes_back_not_even_when_the_last_thing_goes() {
    let mut state = at(4);
    for name in ["w1", "w2"] {
        joined(&mut state, name);
    }
    raised(&mut state);
    left(&mut state, "w1");
    left(&mut state, "w2");
    assert!(numbers(&state).is_empty());
    assert_eq!(counter(&state), Some(2));
    joined(&mut state, "w1");
    assert_eq!(numbers(&state), [(3, "w1".into())]);
    assert_eq!(counter(&state), Some(3));
}

#[test]
fn a_state_read_back_at_the_fifth_rules_keeps_its_numbers() {
    let mut state = at(4);
    for name in ["w3", "w1", "w2"] {
        joined(&mut state, name);
    }
    raised(&mut state);
    left(&mut state, "w3");
    joined(&mut state, "w0");
    let again = State::decode(&state.encode()).expect("it reads back");
    assert!(again == state);
    assert_eq!(taken(&again), ["w1", "w2", "w0"]);
    assert_eq!(numbers(&again), numbers(&state));
    assert_eq!(counter(&again), Some(4));
}

/// Random joins, leaves and replacements, from below the raise across it
/// and on, against a plain list in arrival order: the order the members
/// are taken in is the list's after every step, and so are the numbers.
#[test]
fn the_order_kept_beside_is_a_list_in_arrival_order_whatever_the_writes() {
    let mut dice: u64 = 0x2545_f491_4f6c_dd1d;
    let mut roll = |below: u64| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice % below
    };
    let mut wrong = 0;
    for run in 0..40 {
        let mut state = at(4);
        let mut model: Vec<String> = Vec::new();
        let raise_at = roll(60);
        for step in 0..120 {
            if step == raise_at {
                raised(&mut state);
            }
            let name = format!("w{}", roll(12));
            match roll(3) {
                0 => {
                    left(&mut state, &name);
                    model.retain(|there| *there != name);
                }
                1 => {
                    let mut member = worker(&name);
                    member.build = Some(format!("b{step}"));
                    let Ok(_) = state.put::<Members>(member);
                    if !model.contains(&name) {
                        model.push(name);
                    }
                }
                _ => {
                    joined(&mut state, &name);
                    if !model.contains(&name) {
                        model.push(name);
                    }
                }
            }
            if taken(&state) != model {
                wrong += 1;
                eprintln!(
                    "run {run}, step {step}: {:?} against {model:?}",
                    taken(&state)
                );
            }
            if step >= raise_at {
                let numbers = numbers(&state);
                let things: Vec<String> = numbers.iter().map(|(_, thing)| thing.clone()).collect();
                let ascending = numbers.windows(2).all(|pair| pair[0].0 < pair[1].0);
                let counted = numbers
                    .last()
                    .is_none_or(|(last, _)| counter(&state).is_some_and(|given| given >= *last));
                if things != model || !ascending || !counted {
                    wrong += 1;
                    eprintln!("run {run}, step {step}: numbers {numbers:?} against {model:?}");
                }
            }
        }
    }
    assert_eq!(wrong, 0);
}
