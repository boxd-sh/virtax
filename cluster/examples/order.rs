//! Which outcomes depend on the order of the state's own lists. Over the
//! same_state test's generated logs, every change is applied to the state
//! as the log left it and again to the same state with one of its lists put
//! in another order (reversed, and shuffled by the seed), and once more with
//! every map built anew so that it iterates in another order. The outcome
//! and the state each version left are compared with the state's own lists
//! put in one order (`canonical_unordered`): a difference is a place where
//! where a thing sits in a list, not what the list holds, decides.
//!
//! A kind held as a table is put in another order the way its own writes
//! would: every row taken out, then put back in the other order.
//!
//! cargo run --release -p virtax-cluster --example order [STEPS [RULES...]]
//!
//! RULES are the rules the runs start at (1 and 4 when not given); a run at
//! the fifth rules or later is sent its log as a build of those rules sends
//! it (`lifted`), and its tables stand in key order from the start, so a
//! kind put in another order by its own writes stands where it stood: only
//! the kinds whose order waits for a carrier can show.
//!
//! It prints, for each kind of change and each list, how many of the changes
//! tried came out otherwise, with the first such change, and the lists that
//! never decided anything. Its test (`cargo test -p virtax-cluster --example
//! order`) runs one seed briefly, so that a build where it cannot run fails.

#![allow(
    deprecated,
    reason = "a tool that puts the agreed state's own lists in other orders"
)]

#[allow(
    dead_code,
    reason = "the harness's adapter: this tool uses only its writing out"
)]
#[path = "../tests/same_state/adapter.rs"]
mod adapter;
#[path = "../tests/same_state/canonical.rs"]
mod canonical;
#[path = "../tests/same_state/generator.rs"]
mod generator;
#[path = "../tests/same_state/lifted.rs"]
mod lifted;

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto;
use virtax_cluster::state::{State, Tables};
use virtax_machine::proto as model;

const SEEDS: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const RULES: [u32; 2] = [1, 4];
/// The newest rules the generated logs' nodes say they apply.
const GENERATED: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum How {
    Reversed,
    Shuffled,
    MapsAnew,
}

/// The rest's own lists, by field. The kinds held as tables are the
/// state's own list of them ([`Tables::FIELDS`]), each reached by its field
/// and put in another order by its own writes ([`State::put_again`]): a kind
/// that becomes a table only leaves this list.
macro_rules! lists {
    (rest: $($list:ident),* $(,)?) => {
        const REST: &[&str] = &[$(stringify!($list),)*];

        fn length(state: &State, list: &str) -> usize {
            if let Some(rows) = state.rows_of(list) {
                return rows;
            }
            match list {
                $(stringify!($list) => state.$list.len(),)*
                _ => 0,
            }
        }

        fn reorder(state: &mut State, list: &str, how: How, dice: &mut u64) {
            if let Some(rows) = state.rows_of(list) {
                let mut order: Vec<usize> = (0..rows).collect();
                reordered(&mut order, how, dice);
                assert_eq!(
                    state.put_again(list, &order),
                    Some(true),
                    "the kind held under {list} cannot be put in another order by its own writes"
                );
                return;
            }
            match list {
                $(stringify!($list) => reordered(&mut state.$list, how, dice),)*
                _ => {}
            }
        }
    };
}

/// The lists in the order the agreed state declares its fields, whether a
/// kind is in the rest or held as a table, so that every list draws the same
/// dice before and after a kind becomes a table, and two builds' runs can be
/// compared line by line.
fn lists() -> Vec<&'static str> {
    proto::STATE_FIELDS
        .iter()
        .filter_map(|(field, _)| {
            REST.iter()
                .chain(Tables::FIELDS)
                .filter(|name| !virtax_cluster::state::KEPT_BESIDE.contains(name))
                .find(|name| *name == field)
                .copied()
        })
        .collect()
}

lists!(
    rest:
    machines,
    networks,
    disks,
    points,
    ranges,
    ports,
    gateways,
    hosts,
    zones,
    certificates,
    own_names,
    stores,
    keys,
    challenges,
    volumes,
    segments,
    layers,
    taken,
    regions,
    sessions,
    attempts,
    pairings,
    listeners,
    credentials,
);

fn reordered<T>(items: &mut [T], how: How, dice: &mut u64) {
    match how {
        How::Reversed => items.reverse(),
        How::Shuffled => {
            for at in (1..items.len()).rev() {
                *dice ^= *dice << 13;
                *dice ^= *dice >> 7;
                *dice ^= *dice << 17;
                let other = (*dice % (at as u64 + 1)) as usize;
                items.swap(at, other);
            }
        }
        How::MapsAnew => {}
    }
}

/// Every map of the state built anew, from its entries in reverse, so that
/// it iterates in another order.
fn maps_anew(state: &mut proto::State) {
    fn anew<K: std::hash::Hash + Eq, V>(map: &mut std::collections::HashMap<K, V>) {
        let entries: Vec<(K, V)> = map.drain().collect();
        *map = entries.into_iter().rev().collect();
    }
    anew(&mut state.control_builds);
    anew(&mut state.carried);
    anew(&mut state.point_on);
    anew(&mut state.pools);
    anew(&mut state.pool_sizes);
    anew(&mut state.called_off);
    anew(&mut state.asked_on);
    anew(&mut state.control_applies);
}

fn maps(state: &State) -> usize {
    [
        state.control_builds.len(),
        state.carried.len(),
        state.point_on.len(),
        state.pools.len(),
        state.pool_sizes.len(),
        state.called_off.len(),
        state.asked_on.len(),
        state.control_applies.len(),
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
}

fn kind(change: &proto::Change) -> String {
    let name = |debug: String| {
        debug
            .trim_start_matches("Some(")
            .split(['(', ' ', '{'])
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    match &change.change {
        Some(proto::change::Change::Reported(reported)) => {
            format!("Reported::{}", name(format!("{:?}", reported.reported)))
        }
        other => name(format!("{other:?}")),
    }
}

/// The whole outcome, written out the one way.
fn told(shape: &canonical::Shape, outcome: &Outcome) -> [u8; 32] {
    let mut said = Sha256::new();
    match outcome {
        Outcome::Done(answer) => {
            said.update(answer.type_name.as_bytes());
            said.update(canonical::canonical_message(
                shape,
                &answer.type_name,
                &answer.bytes,
            ));
        }
        Outcome::Refused(refusal) => {
            said.update(refusal.reason.as_bytes());
            said.update(refusal.detail_type.as_bytes());
            said.update(canonical::canonical_message(
                shape,
                &refusal.detail_type,
                &refusal.detail,
            ));
        }
    }
    said.finalize().into()
}

/// For each (kind of change, list, how): changes tried, outcomes that came
/// out otherwise, states that came out otherwise, and the first such change.
type Tally = BTreeMap<(String, &'static str, How), (usize, usize, usize, Option<String>)>;

fn run(
    shape: &canonical::Shape,
    unordered: &canonical::Shape,
    seed: u64,
    rules: u32,
    steps: usize,
) -> Tally {
    let mut tally = Tally::new();
    let mut state = adapter::hold_whole(&generator::start(rules, seed));
    let mut dice = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let pool = canonical::descriptors();
    let lift = virtax_cluster::rules::fifth(&state);
    let generated = generator::generated(seed, steps)
        .into_iter()
        .map(|change| match lift {
            true => lifted::lifted(&pool, &change, GENERATED),
            false => change,
        });
    for (at, change) in generated.enumerate() {
        let mut after = state.clone();
        let outcome = apply_to(&mut after, change.clone());
        let want = (
            told(shape, &outcome),
            canonical::canonical_unordered(unordered, &adapter::whole(&after)),
        );
        let kind = kind(&change);
        let mut tries: Vec<(&'static str, How)> = Vec::new();
        for list in lists() {
            if length(&state, list) >= 2 {
                tries.push((list, How::Reversed));
                tries.push((list, How::Shuffled));
            }
        }
        if maps(&state) >= 2 {
            tries.push(("(maps)", How::MapsAnew));
        }
        for (list, how) in tries {
            let mut other = state.clone();
            match how {
                How::MapsAnew => maps_anew(&mut other),
                _ => reorder(&mut other, list, how, &mut dice),
            }
            let outcome = apply_to(&mut other, change.clone());
            let told_differs = told(shape, &outcome) != want.0;
            let state_differs =
                canonical::canonical_unordered(unordered, &adapter::whole(&other)) != want.1;
            let entry = tally.entry((kind.clone(), list, how)).or_default();
            entry.0 += 1;
            entry.1 += usize::from(told_differs);
            entry.2 += usize::from(state_differs);
            if (told_differs || state_differs) && entry.3.is_none() {
                entry.3 = Some(format!("seed {seed}, rules {rules}, change {at}"));
            }
        }
        state = after;
    }
    tally
}

fn tallied(seeds: &[u64], rules: &[u32], steps: usize) -> Tally {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let unordered = shape.unordered();
    let _ = model::Phase::Running;
    let tallies: Vec<Tally> = std::thread::scope(|scope| {
        let (shape, unordered) = (&shape, &unordered);
        let started: Vec<_> = seeds
            .iter()
            .flat_map(|seed| rules.iter().map(move |rules| (*seed, *rules)))
            .map(|(seed, rules)| scope.spawn(move || run(shape, unordered, seed, rules, steps)))
            .collect();
        started
            .into_iter()
            .map(|run| run.join().expect("a run"))
            .collect()
    });
    let mut all = Tally::new();
    for tally in tallies {
        for (key, (tried, told, state, first)) in tally {
            let entry = all.entry(key).or_default();
            entry.0 += tried;
            entry.1 += told;
            entry.2 += state;
            if entry.3.is_none() {
                entry.3 = first;
            }
        }
    }
    all
}

fn main() {
    let steps: usize = std::env::args()
        .nth(1)
        .and_then(|steps| steps.parse().ok())
        .unwrap_or(1_500);
    let rules: Vec<u32> = std::env::args()
        .skip(2)
        .map(|rules| rules.parse().expect("a number of rules"))
        .collect();
    let rules = match rules.is_empty() {
        true => RULES.to_vec(),
        false => rules,
    };
    let all = tallied(&SEEDS, &rules, steps);
    let mut deciding: BTreeSet<&'static str> = BTreeSet::new();
    let mut tried_lists: BTreeSet<&'static str> = BTreeSet::new();
    println!("change kind | list | how | tried | outcome otherwise | state otherwise | first");
    for ((kind, list, how), (tried, told, state, first)) in &all {
        tried_lists.insert(list);
        if *told + *state > 0 {
            deciding.insert(list);
            println!(
                "{kind} | {list} | {how:?} | {tried} | {told} | {state} | {}",
                first.as_deref().unwrap_or_default()
            );
        }
    }
    let never: Vec<&&str> = tried_lists.difference(&deciding).collect();
    let untried: Vec<&str> = lists()
        .into_iter()
        .filter(|list| !tried_lists.contains(list))
        .collect();
    println!("lists whose order decided nothing: {never:?}");
    println!("lists never long enough to try: {untried:?}");
}

#[cfg(test)]
mod tests {
    use virtax_cluster::proto;
    use virtax_cluster::state::{Accounts, State, Tables};

    #[test]
    fn the_order_run_runs_and_reorders_every_held_kind() {
        let all = super::tallied(&[7], &[4], 120);
        let tried: usize = all.values().map(|(tried, ..)| tried).sum();
        assert!(tried > 1_000, "the order run tried {tried} reorders");
        for held in proto::HELD_FIELDS
            .iter()
            .chain(Tables::FIELDS)
            .filter(|held| !virtax_cluster::state::KEPT_BESIDE.contains(held))
        {
            assert!(
                all.keys().any(|(_, list, _)| list == held),
                "{held} is held but never reordered: give this test a seed or a length that holds two of its rows"
            );
        }
    }

    /// At the fifth rules a kind held as a table stands in key order, so
    /// its own writes in another order leave it where it stood: no held
    /// kind decides anything but those whose order waits for a carrier and
    /// the ordered kinds, whose writes in another order are things taken in
    /// in another order, which the order kept beside them carries.
    #[test]
    fn at_the_fifth_rules_no_held_kind_decides_but_those_that_wait() {
        let all = super::tallied(&[7], &[5], 120);
        let deciding: Vec<&str> = all
            .iter()
            .filter(|(_, (_, told, state, _))| told + state > 0)
            .map(|((_, list, _), _)| *list)
            .filter(|list| Tables::FIELDS.contains(list))
            .filter(|list| {
                !virtax_cluster::rules::fifth::WAITING
                    .iter()
                    .any(|waiting| waiting.kind == *list)
            })
            .filter(|list| !virtax_cluster::state::ORDERED.contains(list))
            .collect();
        assert!(deciding.is_empty(), "{deciding:?}");
        assert!(
            all.keys().any(|(_, list, _)| *list == "making"),
            "making was reordered"
        );
    }

    #[test]
    fn a_table_is_put_in_another_order_by_its_own_writes() {
        let mut state = State::from(proto::State::default());
        for issuer in ["a", "b", "c"] {
            let Ok(_) = state.put::<Accounts>(proto::AcmeAccount {
                issuer: issuer.into(),
                directory: String::from("https://x.example/dir"),
                credentials: vec![1],
            });
        }
        let mut dice = 1;
        super::reorder(&mut state, "accounts", super::How::Reversed, &mut dice);
        let issuers: Vec<String> = state
            .table::<Accounts>()
            .in_order()
            .map(|account| account.issuer.clone())
            .collect();
        assert_eq!(issuers, ["c", "b", "a"]);
    }
}
