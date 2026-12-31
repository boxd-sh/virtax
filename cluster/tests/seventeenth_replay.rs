//! One log at the sixteenth rules, then a raise to the seventeenth: applied by
//! a build of the sixteenth rules (0.1.29's) and by this one. Below the raise
//! the two must leave the same outcome and the same state after every change,
//! and at the raise the build of the sixteenth holds, as a node of it would.
//!
//! The log is a seed's log at the sixteenth rules (`generator::generated`),
//! kept as bytes, a change a line, in seventeenth-replay/seed-N.log, so that
//! the build of the sixteenth reads the very log this one made. What that
//! build came to on it is in seventeenth-replay/seed-N.rules-16, written by the
//! commit seventeenth-replay/written-by names (seventeenth-replay/make BASE).
//!
//! A change to the generator changes the log: it is written again by this
//! test with VIRTAX_WRITE_SEVENTEENTH_REPLAY set (a change that reads as the
//! one kept keeps its bytes, as maps are written in no fixed order), and the
//! chain of the sixteenth again by `make`. A piece of the seventeenth rules
//! that adds a field to a change sets it here, as a newer node sets it below
//! the seventeenth, and clears it in `without_seventeenth_fields`.

#![allow(deprecated, reason = "tests build and read agreed states whole")]
#![allow(
    dead_code,
    reason = "the generator and the adapter are shared with same_state, which uses the rest of them"
)]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "same_state/generator.rs"]
mod generator;
#[path = "ninth_replay/run.rs"]
mod run;

use prost::Message;
use std::path::PathBuf;
use virtax_cluster::proto;
use virtax_cluster::proto::change::Change;
use virtax_machine::proto as model;

const SEEDS: [u64; 2] = [3, 6];
const STEPS: usize = 300;
const WRITE: &str = "VIRTAX_WRITE_SEVENTEENTH_REPLAY";
/// The generator's control nodes: what the raise names as its leader's
/// configuration.
const CONTROLS: [&str; 2] = ["ctl-0", "ctl-1"];
fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/seventeenth-replay")
}

/// The conversion a newer worker says it makes images by: what
/// `virtax_images::CONVERSION` is on this branch.
const CONVERSION: u32 = 2;

/// The fields of the seventeenth rules set in `change`, as a newer node sets
/// them below the seventeenth: the conversion a worker resolves and makes an
/// image's layer by.
fn with_seventeenth_fields(mut change: proto::Change) -> proto::Change {
    if let Some(Change::Reported(reported)) = &mut change.change {
        match &mut reported.reported {
            Some(proto::reported::Reported::Resolved(resolved)) => {
                resolved.conversion = CONVERSION;
            }
            Some(proto::reported::Reported::Ready(ready)) => ready.conversion = CONVERSION,
            _ => {}
        }
    }
    change
}

/// `change` with the fields of the seventeenth cleared, as a node of the
/// sixteenth sends it.
fn without_seventeenth_fields(mut change: proto::Change) -> proto::Change {
    if let Some(Change::Reported(reported)) = &mut change.change {
        match &mut reported.reported {
            Some(proto::reported::Reported::Resolved(resolved)) => resolved.conversion = 0,
            Some(proto::reported::Reported::Ready(ready)) => ready.conversion = 0,
            _ => {}
        }
    }
    change
}

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

/// The seed's log at the sixteenth rules, each node it names then found
/// alive and saying a build of the seventeenth (a control node of itself, as
/// it does), as a raise needs; and where its raise to the seventeenth is: its
/// last change, naming the generator's control nodes. The fields of the
/// seventeenth are set on every change below the raise, as a newer node
/// sets them.
fn made(seed: u64) -> (Vec<proto::Change>, usize) {
    let mut log: Vec<proto::Change> = generator::generated(seed, STEPS, 16)
        .into_iter()
        .map(with_seventeenth_fields)
        .collect();
    let mut named: Vec<String> = Vec::new();
    for change in &log {
        let node = match &change.change {
            Some(Change::Join(join)) => &join.name,
            Some(Change::Built(built)) => &built.node,
            _ => continue,
        };
        if !named.contains(node) {
            named.push(node.clone());
        }
    }
    for node in named {
        log.push(change(Change::Health(proto::FoundHealth {
            node: node.clone(),
            found: proto::Found::Alive as i32,
        })));
        log.push(change(Change::Built(proto::Built {
            of_itself: CONTROLS.contains(&node.as_str()),
            node,
            build: String::from("build17"),
            applies: Some(proto::Applies { from: 5, to: 17 }),
            size: None,
        })));
    }
    let raised = log.len();
    log.push(change(Change::RaiseRules(proto::RaiseRules {
        to: 17,
        judged: Vec::new(),
        controls: CONTROLS.iter().map(|name| String::from(*name)).collect(),
    })));
    (log, raised)
}

fn kept_log(seed: u64) -> Vec<Vec<u8>> {
    let path = here().join(format!("seed-{seed}.log"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{} is there", path.display()))
        .lines()
        .map(run::unhex)
        .collect()
}

fn starts() -> String {
    SEEDS
        .iter()
        .map(|seed| format!("{seed} {}\n", run::hex(&generator::start(16, *seed))))
        .collect()
}

#[test]
fn the_kept_log_is_the_one_the_generator_makes() {
    let writing = std::env::var_os(WRITE).is_some();
    if writing {
        std::fs::write(here().join("starts"), starts()).expect("the starts are written");
    } else {
        assert_eq!(
            std::fs::read_to_string(here().join("starts")).expect("the starts are kept"),
            starts(),
            "the generator makes other starts than the ones kept: write them again with {WRITE} set"
        );
    }
    for seed in SEEDS {
        let (made, _) = made(seed);
        if writing {
            let kept = std::fs::read_to_string(here().join(format!("seed-{seed}.log")))
                .map(|kept| kept.lines().map(run::unhex).collect::<Vec<_>>())
                .unwrap_or_default();
            let unchanged = |at: usize, change: &proto::Change| {
                kept.get(at).filter(|bytes| {
                    proto::Change::decode(bytes.as_slice()).is_ok_and(|kept| kept == *change)
                })
            };
            let lines: String = made
                .iter()
                .enumerate()
                .map(|(at, change)| {
                    let bytes = unchanged(at, change)
                        .cloned()
                        .unwrap_or_else(|| change.encode_to_vec());
                    run::hex(&bytes) + "\n"
                })
                .collect();
            std::fs::write(here().join(format!("seed-{seed}.log")), lines)
                .expect("the log is written");
            continue;
        }
        let kept: Vec<proto::Change> = kept_log(seed)
            .iter()
            .map(|bytes| proto::Change::decode(bytes.as_slice()).expect("a kept change reads"))
            .collect();
        let at = made.iter().zip(&kept).position(|(made, kept)| made != kept);
        assert!(
            at.is_none() && made.len() == kept.len(),
            "seed {seed}: the generator makes another log than the one kept (change {at:?}): write it again with {WRITE} set, then the chain of the sixteenth with seventeenth-replay/make"
        );
    }
}

#[test]
fn below_the_raise_a_build_of_the_sixteenth_leaves_what_this_one_leaves_and_holds_at_the_raise() {
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    for seed in SEEDS {
        let (_, raised) = made(seed);
        let log = kept_log(seed);
        let mut raise = None;
        let seventeenth = run::run(
            &shape,
            &generator::start(16, seed),
            &log,
            |at, outcome, state| {
                if at == raised {
                    raise = Some((
                        matches!(outcome, virtax_cluster::apply::Outcome::Done(_)),
                        virtax_cluster::rules::seventeenth(state),
                    ));
                }
            },
        );
        assert_eq!(
            seventeenth.held, None,
            "seed {seed}: this build applies the seventeenth rules"
        );
        assert_eq!(
            raise,
            Some((true, true)),
            "seed {seed}: this build takes the raise, and is at the seventeenth rules"
        );
        let path = here().join(format!("seed-{seed}.rules-16"));
        let sixteenth = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{} is there", path.display()));
        let (marks, held): (Vec<&str>, Vec<&str>) = sixteenth
            .lines()
            .partition(|line| !line.starts_with("held at "));
        assert_eq!(
            held,
            [format!(
                "held at {raised}: a raise to rules 17, past the rules 16 this build applies"
            )],
            "seed {seed}: the build of the sixteenth holds at the raise and nowhere else"
        );
        assert_eq!(marks.len(), raised, "seed {seed}");
        if let Some(at) = (0..raised).find(|at| seventeenth.marks[*at] != marks[*at]) {
            panic!(
                "seed {seed}: change {at} of {raised} before the raise leaves another state or outcome than the build of the sixteenth left ({} here, {} there): {:?}",
                seventeenth.marks[at],
                marks[at],
                proto::Change::decode(log[at].as_slice()).expect("it reads")
            );
        }
    }
}

/// The seventeenth raise has no step of its own: it changes the rules and
/// nothing else of the state. Frozen layers that lie together already are
/// merged only as their workers propose it, never at the raise.
#[test]
fn at_the_raise_only_the_rules_change() {
    use prost_reflect::{DynamicMessage, ReflectMessage};
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    let state_kind = pool
        .get_message_by_name("virtax.cluster.State")
        .expect("the state's descriptor");
    for seed in SEEDS {
        let (_, raised) = made(seed);
        let log = kept_log(seed);
        let (mut before, mut after) = (None, None);
        run::run(&shape, &generator::start(16, seed), &log, |at, _, state| {
            let whole = canonical::canonical(&shape, &adapter::whole(state));
            if at + 1 == raised {
                before = Some(whole);
            } else if at == raised {
                after = Some(whole);
            }
        });
        let before = DynamicMessage::decode(
            state_kind.clone(),
            before.expect("before the raise").as_slice(),
        )
        .expect("reads");
        let after = DynamicMessage::decode(state_kind.clone(), after.expect("after it").as_slice())
            .expect("reads");
        let changed: Vec<String> = before
            .descriptor()
            .fields()
            .filter(|field| before.get_field(field) != after.get_field(field))
            .map(|field| field.name().to_owned())
            .collect();
        assert_eq!(
            changed,
            ["rules"],
            "seed {seed}: the raise changed {changed:?}"
        );
    }
}

/// This build leaves the same outcome and state after every change below the
/// raise whether the fields of the seventeenth are set or cleared: below the
/// seventeenth it keeps nothing of them.
#[test]
fn below_the_raise_the_fields_of_the_seventeenth_change_nothing_this_build_leaves() {
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    for seed in SEEDS {
        let start = generator::start(16, seed);
        let (set, raised) = made(seed);
        let unset: Vec<Vec<u8>> = set[..raised]
            .iter()
            .cloned()
            .map(without_seventeenth_fields)
            .map(|change| change.encode_to_vec())
            .collect();
        let set: Vec<Vec<u8>> = set[..raised].iter().map(Message::encode_to_vec).collect();
        let told = set
            .iter()
            .zip(&unset)
            .filter(|(set, unset)| set != unset)
            .count();
        assert!(
            told > 0,
            "seed {seed}: some worker says its conversion below the raise"
        );
        eprintln!("seed {seed}: {told} changes carry the fields of the seventeenth");
        let with = run::run(&shape, &start, &set, |_, _, _| {});
        let without = run::run(&shape, &start, &unset, |_, _, _| {});
        if let Some(at) = (0..raised).find(|at| with.marks[*at] != without.marks[*at]) {
            panic!(
                "seed {seed}: change {at} leaves another state or outcome with the fields of the seventeenth set: {:?}",
                proto::Change::decode(set[at].as_slice()).expect("it reads")
            );
        }
    }
}
