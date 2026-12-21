//! One log, as a rolling cluster replays it through the raise to the ninth
//! rules, applied by a build of the eighth rules and by this one, which
//! applies the ninth: below the raise the two must leave the same outcome and
//! the same state after every change, and at the raise the build of the
//! eighth holds, as a node of it would, while this one goes on by the ninth.
//!
//! The log is a seed's log at the eighth rules (`generator::generated`)
//! with the steps the ninth rules gate made once before the raise and again
//! after it ([`log::Ninth`]). It is kept as bytes, a change a line, in
//! ninth-replay/seed-N.log, so that the build of the eighth reads the very
//! log this one made; what that build came to on it, the chain
//! `two_architectures` keeps and where it held, is in
//! ninth-replay/seed-N.rules-8, written by the commit ninth-replay/written-by
//! names (ninth-replay/make BASE, as same-state/make writes same_state's
//! fixtures with the build before). This build's chain must be that chain up
//! to the raise; the build of the eighth must hold at the raise and nowhere
//! before it. What each gated step came to on each side is then checked here,
//! so that the log is known to take every gate both ways.
//!
//! A change to the generator or to the gated steps changes the log: it is
//! written again by this test with VIRTAX_WRITE_NINTH_REPLAY set, and the
//! chain of the eighth again by `make`.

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
#[path = "ninth_replay/log.rs"]
mod log;
#[path = "ninth_replay/run.rs"]
mod run;

use log::Gate;
use prost::Message;
use std::collections::BTreeMap;
use std::path::PathBuf;
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto;
use virtax_cluster::state::{CallsOff, Disks, Machines, PinsHeld};
use virtax_machine::proto as model;

const SEEDS: [u64; 2] = [3, 6];
const STEPS: usize = 300;
const WRITE: &str = "VIRTAX_WRITE_NINTH_REPLAY";

fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ninth-replay")
}

fn made(seed: u64) -> log::Ninth {
    log::Ninth::after(generator::generated(seed, STEPS, 8))
}

fn kept_log(seed: u64) -> Vec<Vec<u8>> {
    let path = here().join(format!("seed-{seed}.log"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{} is there", path.display()))
        .lines()
        .map(run::unhex)
        .collect()
}

/// Each seed's start, as kept in ninth-replay/starts for the build of the
/// eighth, which reads it as bytes.
fn starts() -> String {
    SEEDS
        .iter()
        .map(|seed| format!("{seed} {}\n", run::hex(&generator::start(8, *seed))))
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
        if writing {
            let lines: String = made(seed)
                .changes
                .iter()
                .map(|change| run::hex(&change.encode_to_vec()) + "\n")
                .collect();
            std::fs::write(here().join(format!("seed-{seed}.log")), lines)
                .expect("the log is written");
            continue;
        }
        let kept: Vec<proto::Change> = kept_log(seed)
            .iter()
            .map(|bytes| proto::Change::decode(bytes.as_slice()).expect("a kept change reads"))
            .collect();
        let made = self::made(seed).changes;
        let at = made.iter().zip(&kept).position(|(made, kept)| made != kept);
        assert!(
            at.is_none() && made.len() == kept.len(),
            "seed {seed}: the generator makes another log than the one kept (change {at:?}, {} changes, {} kept): write it again with {WRITE} set, then the chain of the eighth with ninth-replay/make",
            made.len(),
            kept.len()
        );
    }
}

/// No change of a kind of the ninth rules is in the log before the raise:
/// none is proposed before them (the door's RulesNotAgreed, pinned_told's
/// check of the agreed rules), and a node of the eighth would hold at one.
#[test]
fn the_log_holds_nothing_of_the_ninth_rules_before_the_raise() {
    for seed in SEEDS {
        let made = made(seed);
        let early = made.changes[..made.raised].iter().position(|change| {
            matches!(
                change.change,
                Some(proto::change::Change::Pin(_) | proto::change::Change::PinnedSaid(_))
            )
        });
        assert_eq!(
            early, None,
            "seed {seed}: a change of the ninth rules before the raise"
        );
    }
}

#[test]
fn below_the_raise_a_build_of_the_eighth_leaves_what_this_one_leaves_and_holds_at_the_raise() {
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    for seed in SEEDS {
        let raised = made(seed).raised;
        let log = kept_log(seed);
        let ninth = run::run(&shape, &generator::start(8, seed), &log, |_, _, _| {});
        assert_eq!(
            ninth.held, None,
            "seed {seed}: this build holds where it applies the ninth rules"
        );
        let path = here().join(format!("seed-{seed}.rules-8"));
        let eighth = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{} is there", path.display()));
        let (marks, held): (Vec<&str>, Vec<&str>) = eighth
            .lines()
            .partition(|line| !line.starts_with("held at "));
        assert_eq!(
            held,
            [format!(
                "held at {raised}: a raise to rules 9, past the rules 8 this build applies"
            )],
            "seed {seed}: the build of the eighth holds at the raise and nowhere else"
        );
        assert_eq!(
            marks.len(),
            raised,
            "seed {seed}: the build of the eighth applies every change before the raise"
        );
        if let Some(at) = (0..raised).find(|at| ninth.marks[*at] != marks[*at]) {
            panic!(
                "seed {seed}: change {at} of {raised} before the raise leaves another state or outcome than the build of the eighth left ({} here, {} there): {:?}",
                ninth.marks[at],
                marks[at],
                proto::Change::decode(log[at].as_slice()).expect("it reads")
            );
        }
    }
}

/// What a gated step came to, and what it left of its machine, its disk,
/// the workers' word of what is pinned and the places held for the held
/// steps' layers.
#[derive(Debug)]
struct Seen {
    done: bool,
    refused: String,
    machine: Option<proto::Placed>,
    called_off: Option<proto::CalledOff>,
    pinned: Option<Option<model::Pinned>>,
    said: Vec<String>,
    /// The places held for the layers the held steps write: by whom and
    /// for which layer, in the order the pool lists them.
    held: Vec<(String, String)>,
}

fn side(after: bool) -> &'static str {
    match after {
        true => "b",
        false => "a",
    }
}

fn seen(made: &log::Ninth, at: usize, outcome: &Outcome, state: &adapter::Held) -> Seen {
    let machine_of = |change: &proto::change::Change| -> Option<String> {
        use proto::change::Change as C;
        match change {
            C::ResizeMachine(it) => Some(it.machine.clone()),
            C::PlugDevice(it) => Some(it.machine.clone()),
            C::UnplugDevice(it) => Some(it.machine.clone()),
            C::MoveMachine(it) => Some(it.machine.clone()),
            C::BringBack(it) => Some(it.machine.clone()),
            C::CreateMachine(it) => Some(it.id.clone()),
            _ => None,
        }
    };
    let machine = made.changes[at].change.as_ref().and_then(machine_of);
    let after = made
        .gates
        .iter()
        .any(|(gate, _, after)| *gate == at && *after);
    let disk = format!("{}-pinned", side(after));
    Seen {
        done: matches!(outcome, Outcome::Done(_)),
        refused: match outcome {
            Outcome::Refused(refusal) => refusal.detail_type.clone(),
            Outcome::Done(_) => String::new(),
        },
        called_off: machine
            .as_ref()
            .and_then(|id| state.table::<CallsOff>().get(id))
            .and_then(|row| row.off.clone()),
        machine: machine
            .as_ref()
            .and_then(|id| state.table::<Machines>().get(id))
            .cloned(),
        pinned: state
            .table::<Disks>()
            .get(&disk)
            .map(|disk| disk.pinned.clone()),
        said: state
            .table::<PinsHeld>()
            .in_order()
            .map(|said| said.node.clone())
            .collect(),
        held: held_places(state, side(after)),
    }
}

fn held_places(state: &adapter::Held, side: &str) -> Vec<(String, String)> {
    use proto::stored_layer_name::Name;
    let ours = [
        format!("{side}-making-base"),
        format!("{side}-held-live"),
        format!("{side}-p1"),
    ];
    state
        .segments()
        .iter()
        .filter_map(|segment| match &segment.r#use {
            Some(proto::segment::Use::Held(held)) => {
                let name = match held.layer.as_ref()?.name.as_ref()? {
                    Name::Disk(name) | Name::State(name) => name.clone(),
                    _ => return None,
                };
                ours.contains(&name).then(|| (held.by.clone(), name))
            }
            _ => None,
        })
        .collect()
}

const WRONG_PHASE: &str = "virtax.machine.WrongPhase";

#[test]
fn every_gate_of_the_ninth_rules_is_taken_both_ways_by_the_one_log() {
    let pool = canonical::descriptors();
    let shape = canonical::Shape::of(&pool);
    for seed in SEEDS {
        let made = made(seed);
        let log: Vec<Vec<u8>> = made.changes.iter().map(Message::encode_to_vec).collect();
        let mut gates: BTreeMap<(Gate, bool), Seen> = BTreeMap::new();
        run::run(
            &shape,
            &generator::start(8, seed),
            &log,
            |at, outcome, state| {
                if let Some((_, gate, after)) = made.gates.iter().find(|(place, _, _)| *place == at)
                {
                    gates.insert((*gate, *after), seen(&made, at, outcome, state));
                }
            },
        );
        let gate = |gate: Gate, after: bool| -> &Seen {
            gates
                .get(&(gate, after))
                .unwrap_or_else(|| panic!("seed {seed}: no {gate:?} {}", side(after)))
        };
        let told = |what: &str, gate: Gate, after: bool| {
            format!(
                "seed {seed}, {gate:?} {} the raise: {what}: {:?}",
                match after {
                    true => "after",
                    false => "before",
                },
                gates.get(&(gate, after))
            )
        };
        let cpus = |seen: &Seen| {
            seen.machine
                .as_ref()
                .and_then(|m| m.shape.as_ref())
                .map(|s| s.cpus)
        };
        let devices = |seen: &Seen| {
            seen.machine
                .as_ref()
                .and_then(|m| m.shape.as_ref())
                .map_or(0, |s| s.devices.len())
        };

        // Resize, plug and unplug of a machine arriving: done by the eighth,
        // refused on its way by the ninth (`not_arriving`).
        let (before, after) = (gate(Gate::Resize, false), gate(Gate::Resize, true));
        assert!(
            before.done && cpus(before) == Some(2),
            "{}",
            told("grown", Gate::Resize, false)
        );
        assert!(
            !after.done && after.refused == WRONG_PHASE && cpus(after) == Some(1),
            "{}",
            told("refused, as it was", Gate::Resize, true)
        );
        let (before, after) = (gate(Gate::Plug, false), gate(Gate::Plug, true));
        assert!(
            before.done && devices(before) == 2,
            "{}",
            told("plugged", Gate::Plug, false)
        );
        assert!(
            !after.done && after.refused == WRONG_PHASE && devices(after) == 1,
            "{}",
            told("refused", Gate::Plug, true)
        );
        let (before, after) = (gate(Gate::Unplug, false), gate(Gate::Unplug, true));
        assert!(
            before.done && devices(before) == 1,
            "{}",
            told("unplugged", Gate::Unplug, false)
        );
        assert!(
            !after.done && after.refused == WRONG_PHASE,
            "{}",
            told("refused", Gate::Unplug, true)
        );

        // The bring back: on the worker it came from on both sides; only the
        // ninth records the move called off, and only when none is.
        for after in [false, true] {
            let back = gate(Gate::BringBack, after);
            let machine = back.machine.as_ref().expect("the machine is there");
            assert!(
                back.done
                    && machine.arriving.is_none()
                    && machine.on.as_deref() == Some(&*format!("{}-w1", side(after))),
                "{}",
                told("back where it came from", Gate::BringBack, after)
            );
        }
        let before = gate(Gate::BringBack, false);
        assert!(
            before
                .machine
                .as_ref()
                .is_some_and(|m| m.called_off.is_none())
                && before.called_off.is_none(),
            "{}",
            told("no call-off recorded", Gate::BringBack, false)
        );
        let after = gate(Gate::BringBack, true);
        let undone = after
            .machine
            .as_ref()
            .and_then(|m| m.called_off.as_ref())
            .map(|c| c.why.clone());
        assert!(
            undone
                .as_deref()
                .is_some_and(|why| why.starts_with("the move was undone"))
                && after.called_off.as_ref().is_some_and(|c| c.times == 1),
            "{}",
            told("the call-off recorded, once", Gate::BringBack, true)
        );
        let before = gate(Gate::BringBackCalledOff, false);
        assert!(
            before.done
                && before
                    .machine
                    .as_ref()
                    .is_some_and(|m| m.arriving.is_none()),
            "{}",
            told("brought back", Gate::BringBackCalledOff, false)
        );
        let after = gate(Gate::BringBackCalledOff, true);
        assert!(
            after.done
                && after.machine.as_ref().is_some_and(|m| m.arriving.is_none()
                    && m.called_off
                        .as_ref()
                        .is_some_and(|c| !c.why.starts_with("the move was undone"))),
            "{}",
            told(
                "brought back, the call-off it had kept",
                Gate::BringBackCalledOff,
                true
            )
        );

        // A second move of a machine arriving.
        let before = gate(Gate::MovedAgain, false);
        assert!(
            before.done
                && before
                    .machine
                    .as_ref()
                    .is_some_and(|m| m.moving.as_deref() == Some("a-w1")),
            "{}",
            told("moving back", Gate::MovedAgain, false)
        );
        let after = gate(Gate::MovedAgain, true);
        assert!(
            !after.done
                && after.refused == WRONG_PHASE
                && after
                    .machine
                    .as_ref()
                    .is_some_and(|m| m.moving.is_none() && m.arriving.is_some()),
            "{}",
            told("refused, still arriving", Gate::MovedAgain, true)
        );

        // A drained worker leaves on both sides.
        assert!(
            gate(Gate::Left, false).done && gate(Gate::Left, true).done,
            "seed {seed}: a drained worker leaves"
        );

        // The pins, after the raise alone.
        let pinned = |gate: Gate| {
            gates
                .get(&(gate, true))
                .and_then(|seen| seen.pinned.clone())
        };
        let no_room = gate(Gate::NoRoom, true);
        assert!(
            !no_room.done
                && no_room.refused == "virtax.machine.NoRoomToPin"
                && pinned(Gate::NoRoom) == Some(None),
            "{}",
            told("refused for room", Gate::NoRoom, true)
        );
        assert!(
            gate(Gate::Pinned, true).done
                && pinned(Gate::Pinned)
                    .flatten()
                    .is_some_and(|p| p.to.is_empty()),
            "{}",
            told("pinned to all", Gate::Pinned, true)
        );
        assert!(
            gate(Gate::SaidLacking, true).said == ["b-w1"],
            "{}",
            told("b-w1's word kept", Gate::SaidLacking, true)
        );
        assert!(
            gate(Gate::SaidWhole, true).said == ["b-w1", "b-w2"],
            "{}",
            told("b-w2's word kept", Gate::SaidWhole, true)
        );
        assert!(
            gate(Gate::SaidNothing, true).said == ["b-w2"],
            "{}",
            told("b-w1's word gone", Gate::SaidNothing, true)
        );
        let placed = gate(Gate::PlacedByPin, true);
        assert!(
            placed.done && placed.machine.as_ref().and_then(|m| m.on.as_deref()) == Some("b-w2"),
            "{}",
            told(
                "placed on the worker that has it whole",
                Gate::PlacedByPin,
                true
            )
        );
        assert!(
            gate(Gate::SaidWholeBoth, true).said == ["b-w1", "b-w2"],
            "{}",
            told("both whole", Gate::SaidWholeBoth, true)
        );
        assert!(
            gate(Gate::Narrowed, true).done
                && pinned(Gate::Narrowed)
                    .flatten()
                    .is_some_and(|p| p.to == ["b-w2"])
                && gate(Gate::Narrowed, true).said == ["b-w1", "b-w2"],
            "{}",
            told(
                "narrowed to b-w2, b-w1's word still kept",
                Gate::Narrowed,
                true
            )
        );
        let narrowed = gate(Gate::PlacedAfterNarrowing, true);
        assert!(
            narrowed.done
                && narrowed.machine.as_ref().and_then(|m| m.on.as_deref()) == Some("b-w2"),
            "{}",
            told(
                "placed on the worker the pin still names",
                Gate::PlacedAfterNarrowing,
                true
            )
        );
        assert!(
            gate(Gate::Unpinned, true).done && pinned(Gate::Unpinned) == Some(None),
            "{}",
            told("unpinned", Gate::Unpinned, true)
        );
        assert!(
            gate(Gate::PinnedTo, true).done
                && pinned(Gate::PinnedTo)
                    .flatten()
                    .is_some_and(|p| p.to == ["b-w4"]),
            "{}",
            told("pinned to b-w4", Gate::PinnedTo, true)
        );
        assert!(
            gate(Gate::LastNamedLeft, true).done && pinned(Gate::LastNamedLeft) == Some(None),
            "{}",
            told(
                "the pin gone with its last worker",
                Gate::LastNamedLeft,
                true
            )
        );

        // What a worker holds for a layer gone without its word stays held
        // until it gives it back, after the raise alone.
        let both = |layer: &str| {
            vec![
                (String::from("b-w1"), String::from(layer)),
                (String::from("b-w1"), String::from(layer)),
            ]
        };
        for (removed, back, layer, what) in [
            (
                Gate::MakingRemoved,
                Gate::MakingGivenBack,
                "b-making-base",
                "a disk removed while it is made",
            ),
            (
                Gate::HeldRemoved,
                Gate::HeldGivenBack,
                "b-held-live",
                "a disk removed while its worker has it",
            ),
            (
                Gate::PointFailed,
                Gate::PointGivenBack,
                "b-p1",
                "a point failed before its state is kept",
            ),
        ] {
            let gone = gate(removed, true);
            assert!(
                gone.done && gone.held == both(layer),
                "{}: {:?}",
                told(&format!("{what}: its places still held"), removed, true),
                gone.held
            );
            let given = gate(back, true);
            assert!(
                given.done && given.held.is_empty(),
                "{}: {:?}",
                told(&format!("{what}: given back, free"), back, true),
                given.held
            );
        }
    }
}
