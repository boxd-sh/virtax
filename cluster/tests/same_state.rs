//! Long generated logs of every kind of change must leave, after every
//! change and at every one of the rules 1 to 4, the same state and the same
//! outcome as the build before. "The same state" is the whole state written
//! out in one fixed way (every map in the order of its keys, see
//! `canonical`), so nothing of it escapes; what each run came to is a chain
//! of SHA-256 digests over each change's outcome and the state it left, and
//! the fixtures keep the first four bytes of the chain after every change,
//! so a difference is found at the very change that made it.
//!
//! The fixtures are written by the commit before, never by hand:
//! cluster/tests/same-state/make BASE runs this very test there, in write
//! mode, and puts what it wrote here.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "same_state/generator.rs"]
mod generator;

use sha2::{Digest, Sha256};
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto;
use virtax_machine::proto as model;

const STEPS: usize = 1_500;
const SEEDS: [u64; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];

/// How many steps the log of `seed` takes before the coverage that ends
/// it: none for seed 9, so that every kind of change is made in a state
/// that holds few rows of each kind as well as in the long ones.
fn steps(seed: u64) -> usize {
    match seed {
        9 => 0,
        _ => STEPS,
    }
}
const RULES: [u32; 4] = [1, 2, 3, 4];
/// The runs whose last state is kept whole as well, in the canonical form.
const WHOLE: [(u64, u32); 2] = [(1, 4), (2, 1)];
const WRITE: &str = "VIRTAX_WRITE_SAME_STATE";

fn fixtures() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("same-state")
}

fn kind(change: &proto::Change) -> String {
    let debug = format!("{:?}", change.change);
    let name = debug
        .trim_start_matches("Some(")
        .split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned();
    match &change.change {
        Some(proto::change::Change::Reported(reported)) => {
            let inner = format!("{:?}", reported.reported);
            let inner = inner
                .trim_start_matches("Some(")
                .split(['(', ' ', '{'])
                .next()
                .unwrap_or_default()
                .to_owned();
            format!("Reported::{inner}")
        }
        _ => name,
    }
}

/// What a run of `changes` at `rules` from `seed`'s start came to: the
/// first four bytes of the chain after each change, how many went through,
/// and the last state. One state is kept across the whole run and given
/// each change as a node gives it; the chain covers, for each change, the
/// whole outcome (the answer's type and its message, or the refusal's
/// reason, detail type and detail) and the whole state, each written out the
/// one way.
struct Run {
    marks: Vec<u8>,
    done: std::collections::BTreeMap<String, (usize, usize)>,
    last: adapter::Whole,
}

fn run(shape: &canonical::Shape, seed: u64, rules: u32, changes: &[proto::Change]) -> Run {
    let mut state = adapter::hold_whole(&generator::start(rules, seed));
    let mut chain = [0u8; 32];
    let mut marks = Vec::with_capacity(changes.len() * 4);
    let mut done = std::collections::BTreeMap::new();
    for change in changes {
        let tally: &mut (usize, usize) = done.entry(kind(change)).or_default();
        let mut next = Sha256::new();
        next.update(chain);
        match adapter::apply(&mut state, change.clone()) {
            Outcome::Done(answer) => {
                tally.0 += 1;
                next.update(b"done");
                next.update(answer.type_name.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &answer.type_name,
                    &answer.bytes,
                ));
            }
            Outcome::Refused(refusal) => {
                tally.1 += 1;
                next.update(b"refused");
                next.update(refusal.reason.as_bytes());
                next.update(refusal.detail_type.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &refusal.detail_type,
                    &refusal.detail,
                ));
            }
        }
        next.update(canonical::canonical(shape, &adapter::whole(&state)));
        chain = next.finalize().into();
        marks.extend_from_slice(&chain[..4]);
    }
    Run {
        marks,
        done,
        last: adapter::whole(&state),
    }
}

fn name(seed: u64, rules: u32) -> String {
    format!("seed-{seed}.rules-{rules}")
}

#[test]
fn every_change_of_long_generated_logs_leaves_the_state_the_build_before_left() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let writing = std::env::var_os(WRITE).map(std::path::PathBuf::from);
    let mut differ = Vec::new();
    let mut tally: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    let runs: Vec<(u64, u32, Vec<proto::Change>, Run)> = std::thread::scope(|scope| {
        let shape = &shape;
        let started: Vec<_> = SEEDS
            .iter()
            .flat_map(|seed| RULES.iter().map(move |rules| (*seed, *rules)))
            .map(|(seed, rules)| {
                scope.spawn(move || {
                    let changes = generator::generated(seed, steps(seed));
                    let ran = run(shape, seed, rules, &changes);
                    (seed, rules, changes, ran)
                })
            })
            .collect();
        started
            .into_iter()
            .map(|run| run.join().expect("a run"))
            .collect()
    });
    for (seed, rules, changes, ran) in runs {
        {
            for (kind, (done, refused)) in &ran.done {
                let all = tally.entry(kind.clone()).or_default();
                all.0 += done;
                all.1 += refused;
            }
            let whole = WHOLE.contains(&(seed, rules));
            if let Some(directory) = &writing {
                std::fs::create_dir_all(directory).expect("a directory for the fixtures");
                std::fs::write(directory.join(name(seed, rules)), &ran.marks).expect("written");
                if whole {
                    std::fs::write(
                        directory.join(format!("{}.last", name(seed, rules))),
                        canonical::canonical(&shape, &ran.last),
                    )
                    .expect("written");
                }
                continue;
            }
            let before = std::fs::read(fixtures().join(name(seed, rules))).unwrap_or_default();
            let at = ran
                .marks
                .chunks(4)
                .zip(before.chunks(4))
                .position(|(now, then)| now != then)
                .or((ran.marks.len() != before.len())
                    .then(|| before.len().min(ran.marks.len()) / 4));
            if let Some(at) = at {
                differ.push(format!(
                    "seed {seed}, rules {rules}: first differs at change {at} of {} ({})",
                    changes.len(),
                    changes.get(at).map(kind).unwrap_or_default()
                ));
            }
            if whole {
                let last = std::fs::read(fixtures().join(format!("{}.last", name(seed, rules))))
                    .unwrap_or_default();
                if last != canonical::canonical(&shape, &ran.last) {
                    differ.push(format!(
                        "seed {seed}, rules {rules}: the last state differs, in the canonical form"
                    ));
                }
            }
        }
    }
    println!("virtax-try: change kind: done / refused over every run");
    for (kind, (done, refused)) in &tally {
        println!("virtax-try:   {kind}: {done} / {refused}");
    }
    for line in &differ {
        println!("virtax-try: DIFFERS {line}");
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    let never_done: Vec<&String> = tally
        .iter()
        .filter(|(_, (done, _))| *done == 0)
        .map(|(kind, _)| kind)
        .collect();
    assert!(
        never_done.is_empty(),
        "kinds of change made but never applied in any run: {never_done:?}"
    );
    let never_refused: Vec<&String> = tally
        .iter()
        .filter(|(kind, (_, refused))| {
            *refused == 0
                && !generator::NEVER_REFUSED
                    .iter()
                    .any(|(never, _)| never == kind)
        })
        .map(|(kind, _)| kind)
        .collect();
    assert!(
        never_refused.is_empty(),
        "kinds of change made but never refused in any run, and not listed as kinds no state refuses: {never_refused:?}"
    );
}

/// Every kind of change the cluster's protocol has, by the name `kind`
/// gives it: each variant of the change and of the report, read from the
/// protocol's own descriptors.
fn every_kind() -> Vec<String> {
    let pool = canonical::descriptors();
    let variants = |message: &str, oneof: &str| -> Vec<String> {
        let message = pool
            .get_message_by_name(message)
            .unwrap_or_else(|| panic!("the protocol has {message}"));
        let oneof = message
            .oneofs()
            .find(|found| found.name() == oneof)
            .unwrap_or_else(|| panic!("{} has the oneof {oneof}", message.full_name()));
        oneof
            .fields()
            .map(|field| {
                field
                    .name()
                    .split('_')
                    .map(|part| {
                        let mut letters = part.chars();
                        letters
                            .next()
                            .map(|first| first.to_uppercase().chain(letters).collect::<String>())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    };
    let reports = variants("virtax.cluster.Reported", "reported");
    variants("virtax.cluster.Change", "change")
        .into_iter()
        .filter(|kind| kind != "Reported")
        .chain(reports.into_iter().map(|kind| format!("Reported::{kind}")))
        .collect()
}

#[test]
fn every_kind_of_change_the_protocol_has_is_made_over_the_fixtures_seeds() {
    let kinds = every_kind();
    assert!(
        kinds.len() > 100,
        "the protocol's changes are read: {}",
        kinds.len()
    );
    let mut made: std::collections::BTreeMap<String, usize> = Default::default();
    for seed in SEEDS {
        for change in generator::generated(seed, steps(seed)) {
            *made.entry(kind(&change)).or_default() += 1;
        }
    }
    let unknown: Vec<&String> = made.keys().filter(|kind| !kinds.contains(kind)).collect();
    assert!(
        unknown.is_empty(),
        "kinds made that the protocol does not have: {unknown:?}"
    );
    let never: Vec<&String> = kinds
        .iter()
        .filter(|kind| {
            !made.contains_key(*kind)
                && !generator::NOT_MADE.iter().any(|(listed, _)| listed == kind)
        })
        .collect();
    assert!(
        never.is_empty(),
        "kinds of change the generator never makes over the fixtures' seeds: {never:?}"
    );
    let listed_and_made: Vec<&str> = generator::NOT_MADE
        .iter()
        .map(|(listed, _)| *listed)
        .filter(|listed| made.contains_key(*listed))
        .collect();
    assert!(
        listed_and_made.is_empty(),
        "kinds listed as never made that are made: {listed_and_made:?}"
    );
}

#[test]
fn the_canonical_form_is_the_same_however_the_maps_were_filled() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let mut one = proto::State::default();
    let mut two = proto::State::default();
    for at in 0..50 {
        one.carried.insert(format!("m{at}"), format!("p{at}"));
        two.carried
            .insert(format!("m{}", 49 - at), format!("p{}", 49 - at));
    }
    one.machines.push(proto::Placed {
        labels: (0..20)
            .map(|at| (format!("k{at}"), format!("v{at}")))
            .collect(),
        ..Default::default()
    });
    two.machines.push(proto::Placed {
        labels: (0..20)
            .rev()
            .map(|at| (format!("k{at}"), format!("v{at}")))
            .collect(),
        ..Default::default()
    });
    assert_eq!(
        canonical::canonical(&shape, &one),
        canonical::canonical(&shape, &two)
    );
    two.carried
        .insert(String::from("m0"), String::from("other"));
    assert_ne!(
        canonical::canonical(&shape, &one),
        canonical::canonical(&shape, &two)
    );
}

/// What a part of the state is: a list of rows, a map of entries, or one
/// value, which is only ever changed.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    List,
    Map,
    Value,
}

/// What happened to the rows of each part of the state over the fixtures'
/// logs: written, changed in place, taken out.
#[derive(Default, Debug, Clone, Copy)]
struct Moved {
    written: usize,
    changed: usize,
    taken_out: usize,
}

/// The parts of the state no change takes a row out of, each with why.
const NEVER_TAKEN_OUT: &[(&str, &str)] = &[
    (
        "accounts",
        "an issuer's account is replaced, never taken out",
    ),
    (
        "segments",
        "the pool's places are kept: freed, never taken out",
    ),
    (
        "ranges",
        "a range held once stays, as what its nodes hold changes",
    ),
    (
        "control_builds",
        "a control node's build stays once said, even after it left",
    ),
    ("pool_sizes", "the largest size a pool was seen at stays"),
];

/// The parts of the state whose rows no change writes again in place, each
/// with why.
const NEVER_CHANGED: &[(&str, &str)] = &[
    (
        "carried",
        "the hidden point a captured point carries is set once, at its capture",
    ),
    (
        "point_on",
        "the worker a point was taken on is set once, at its capture",
    ),
    (
        "asked_on",
        "not reached: it takes a start that waits for a disk another worker holds, a stop, and a start that names another worker before the first lets go",
    ),
];

/// One part of the state: what it is, its rows in the canonical form when
/// it is a list, and its entries by key when it is a map or one value.
type Rows = (Part, Vec<Vec<u8>>, Vec<(String, Vec<u8>)>);

/// The rows of each list and the entries of each map of the agreed state
/// written whole, by field: each row as its own bytes, an entry by its key.
fn parts(
    pool: &prost_reflect::DescriptorPool,
    shape: &canonical::Shape,
    whole: &[u8],
) -> std::collections::BTreeMap<String, Rows> {
    use prost_reflect::{DynamicMessage, ReflectMessage, Value};
    let descriptor = pool
        .get_message_by_name("virtax.cluster.State")
        .expect("the state");
    let state = DynamicMessage::decode(descriptor.clone(), whole).expect("the state reads");
    let mut parts = std::collections::BTreeMap::new();
    for field in descriptor.fields() {
        let value = state.get_field(&field);
        let (list, rows, entries) = match value.as_ref() {
            Value::List(rows) => (
                Part::List,
                rows.iter()
                    .map(|row| match row {
                        Value::Message(row) => canonical::canonical_message(
                            shape,
                            row.descriptor().full_name(),
                            &prost::Message::encode_to_vec(row),
                        ),
                        other => format!("{other:?}").into_bytes(),
                    })
                    .collect(),
                Vec::new(),
            ),
            Value::Map(entries) => (
                Part::Map,
                Vec::new(),
                entries
                    .iter()
                    .map(|(key, value)| (format!("{key:?}"), format!("{value:?}").into_bytes()))
                    .collect(),
            ),
            other => (
                Part::Value,
                Vec::new(),
                vec![(String::new(), format!("{other:?}").into_bytes())],
            ),
        };
        let _ = state.descriptor();
        parts.insert(field.name().to_owned(), (list, rows, entries));
    }
    parts
}

/// Every part of the state has a row written, changed in place and taken
/// out over the fixtures' logs, at the fourth rules. A list's row counts as
/// changed in place when the list keeps its length and holds other rows;
/// a map's entry when its key stays with another value. Run by hand, as it
/// reads the whole state after every change:
/// cargo test -p virtax-cluster --test same_state every_part -- --ignored --nocapture
#[test]
#[ignore = "a measurement of the fixtures' logs, run by hand"]
fn every_part_of_the_state_is_written_changed_and_taken_out_by_the_fixtures() {
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    let runs: Vec<std::collections::BTreeMap<String, (Part, Moved)>> =
        std::thread::scope(|scope| {
            let (pool, shape) = (&pool, &shape);
            let started: Vec<_> = SEEDS
                .iter()
                .flat_map(|seed| [1, 4].map(move |rules| (*seed, rules)))
                .map(|(seed, rules)| {
                    scope.spawn(move || {
                        let mut moved: std::collections::BTreeMap<String, (Part, Moved)> =
                            Default::default();
                        let mut state = adapter::hold_whole(&generator::start(rules, seed));
                        let mut before = parts(pool, shape, &state.encode());
                        for change in generator::generated(seed, steps(seed)) {
                            adapter::apply(&mut state, change);
                            let after = parts(pool, shape, &state.encode());
                            for (name, (part, rows, entries)) in &after {
                                let (_, was_rows, was_entries) = &before[name];
                                let (_, tally) = moved
                                    .entry(name.clone())
                                    .or_insert((*part, Moved::default()));
                                if *part == Part::List {
                                    if rows.len() > was_rows.len() {
                                        tally.written += 1;
                                    } else if rows.len() < was_rows.len() {
                                        tally.taken_out += 1;
                                    } else if rows != was_rows {
                                        tally.changed += 1;
                                    }
                                    continue;
                                }
                                let was: std::collections::BTreeMap<&String, &Vec<u8>> =
                                    was_entries
                                        .iter()
                                        .map(|(key, value)| (key, value))
                                        .collect();
                                let now: std::collections::BTreeMap<&String, &Vec<u8>> =
                                    entries.iter().map(|(key, value)| (key, value)).collect();
                                tally.written +=
                                    usize::from(now.keys().any(|key| !was.contains_key(key)));
                                tally.taken_out +=
                                    usize::from(was.keys().any(|key| !now.contains_key(key)));
                                tally.changed += usize::from(now.iter().any(|(key, value)| {
                                    was.get(key).is_some_and(|old| old != value)
                                }));
                            }
                            before = after;
                        }
                        moved
                    })
                })
                .collect();
            started
                .into_iter()
                .map(|run| run.join().expect("a run"))
                .collect()
        });
    let mut moved: std::collections::BTreeMap<String, (Part, Moved)> = Default::default();
    for run in runs {
        for (name, (part, tally)) in run {
            let (_, all) = moved.entry(name).or_insert((part, Moved::default()));
            all.written += tally.written;
            all.changed += tally.changed;
            all.taken_out += tally.taken_out;
        }
    }
    println!("virtax-try: part of the state: written / changed in place / taken out");
    for (name, (part, tally)) in &moved {
        match part {
            Part::Value => println!("virtax-try:   {name}: - / {} / -", tally.changed),
            _ => println!(
                "virtax-try:   {name}: {} / {} / {}",
                tally.written, tally.changed, tally.taken_out
            ),
        }
    }
    let listed = |list: &[(&str, &str)], name: &str| list.iter().any(|(part, _)| *part == name);
    let missing: Vec<String> = moved
        .iter()
        .flat_map(|(name, (part, tally))| {
            let rows = *part != Part::Value;
            [
                (rows && tally.written == 0).then(|| format!("{name} never written")),
                (tally.changed == 0 && !listed(NEVER_CHANGED, name))
                    .then(|| format!("{name} never changed in place")),
                (rows && tally.taken_out == 0 && !listed(NEVER_TAKEN_OUT, name))
                    .then(|| format!("{name} never taken out")),
            ]
        })
        .flatten()
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}
