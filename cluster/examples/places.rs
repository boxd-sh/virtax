//! Counts, per pool volume, the pool's places a kept state lists: how many,
//! how many free, held and sealed, how many are named more than once, and how
//! many lie off the grid of segments: held ones off their holder's segment
//! size (as the cluster reckons it, `apply::segment_of`), and any off the
//! smallest segment size a worker uses. It opens the
//! keep read only and prints counts and segment sizes, nothing else of the
//! state. Then, per pool volume, the runs of places one segment apart (the
//! smallest size a worker uses) with the same use: sealed for one layer, or
//! held for one layer by one worker (and, separately, by one report), how
//! long they are, and how many runs each layer's places make.
//!
//! cargo run --release -p virtax-cluster --example places -- STATE.sqlite

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OpenFlags};
use virtax_cluster::proto::segment::Use;
use virtax_cluster::state::{Pools, State};

#[derive(Default)]
struct Counted {
    places: u64,
    free: u64,
    held: u64,
    sealed: u64,
    named_again: u64,
    held_off_holder: u64,
    held_holder_unknown: u64,
    off_smallest: u64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("places STATE.sqlite: the keep's state.sqlite, or a copy of it")?;
    let keep = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let bytes: Vec<u8> = keep.query_row("SELECT state FROM kept", [], |row| row.get(0))?;
    let state = State::decode(&bytes)?;
    let sizes: BTreeMap<&str, u64> = state
        .table::<Pools>()
        .in_order()
        .map(|row| {
            (
                row.node.as_str(),
                virtax_cluster::apply::segment_of(&state, row.pool()),
            )
        })
        .collect();
    let smallest = sizes.values().copied().filter(|size| *size != 0).min();
    let mut seen = BTreeSet::new();
    let mut volumes: BTreeMap<&str, Counted> = BTreeMap::new();
    for segment in state
        .segments()
        .listed()
        .expect("the places are listed")
        .rows()
    {
        let counted = volumes.entry(segment.on.as_str()).or_default();
        counted.places += 1;
        if !seen.insert((segment.on.as_str(), segment.at)) {
            counted.named_again += 1;
        }
        if smallest.is_some_and(|size| segment.at % size != 0) {
            counted.off_smallest += 1;
        }
        match &segment.r#use {
            Some(Use::Held(held)) => {
                counted.held += 1;
                match sizes.get(held.by.as_str()).filter(|size| **size != 0) {
                    Some(size) if segment.at % size != 0 => counted.held_off_holder += 1,
                    Some(_) => {}
                    None => counted.held_holder_unknown += 1,
                }
            }
            Some(Use::Sealed(_)) => counted.sealed += 1,
            Some(Use::Free(_)) | None => counted.free += 1,
        }
    }
    println!(
        "rules {}, {} places, workers' segment sizes {:?} (smallest {smallest:?})",
        state.rules,
        state.segments().len(),
        sizes.values().collect::<BTreeSet<_>>()
    );
    println!(
        "pool volume: places, free, held, sealed, named more than once, held off the holder's segment size, held by a worker with no size, off the smallest size"
    );
    for (on, counted) in &volumes {
        println!(
            "{on}: {} {} {} {} {} {} {} {}",
            counted.places,
            counted.free,
            counted.held,
            counted.sealed,
            counted.named_again,
            counted.held_off_holder,
            counted.held_holder_unknown,
            counted.off_smallest
        );
    }
    print_runs(&state, smallest.unwrap_or(64 << 20));
    Ok(())
}

/// What a place is used as, for runs: sealed for a layer, or held for a
/// layer by a worker (and the report that granted it when `by_report`).
fn kind_of(use_: &Use, by_report: bool) -> Option<String> {
    match use_ {
        Use::Sealed(sealed) => Some(format!("s {:?}", sealed.layer)),
        Use::Held(held) if by_report => Some(format!(
            "h {} {:?} {} {}",
            held.by, held.layer, held.incarnation, held.sequence
        )),
        Use::Held(held) => Some(format!("h {} {:?}", held.by, held.layer)),
        Use::Free(_) => None,
    }
}

/// How many of `lengths` fall in each of the buckets 1, 2, 3-4, 5-8, 9-16,
/// 17-64, 65-256, 257 and more, and the longest.
fn buckets(lengths: &[u64]) -> String {
    let edges = [1, 2, 4, 8, 16, 64, 256, u64::MAX];
    let mut counted = [0u64; 8];
    for length in lengths {
        let at = edges.iter().position(|edge| length <= edge).unwrap_or(7);
        counted[at] += 1;
    }
    format!(
        "{:?} longest {}",
        counted,
        lengths.iter().max().copied().unwrap_or(0)
    )
}

fn print_runs(state: &virtax_cluster::state::State, step: u64) {
    println!(
        "runs, per pool volume and kind: how many, their lengths in places (1, 2, 3-4, 5-8, 9-16, 17-64, 65-256, 257+), the longest; then the kinds (a layer sealed, a layer held by a worker) by how many runs their places make (same buckets)"
    );
    let volumes: BTreeSet<&str> = state
        .segments()
        .listed()
        .expect("the places are listed")
        .rows()
        .map(|s| s.on.as_str())
        .collect();
    for on in volumes {
        let mut used: Vec<(u64, &Use)> = state
            .segments()
            .listed()
            .expect("the places are listed")
            .rows()
            .filter(|s| s.on == on)
            .filter_map(|s| match &s.r#use {
                Some(Use::Free(_)) | None => None,
                Some(use_) => Some((s.at, use_)),
            })
            .collect();
        used.sort_by_key(|(at, _)| *at);
        for (name, by_report) in [("by layer and holder", false), ("by report", true)] {
            let mut held = Vec::new();
            let mut sealed = Vec::new();
            let mut per_layer: BTreeMap<String, u64> = BTreeMap::new();
            let mut run: Option<(u64, String, u64, bool)> = None;
            let close = |run: Option<(u64, String, u64, bool)>,
                         held: &mut Vec<u64>,
                         sealed: &mut Vec<u64>,
                         per_layer: &mut BTreeMap<String, u64>| {
                if let Some((_, kind, length, is_sealed)) = run {
                    match is_sealed {
                        true => sealed.push(length),
                        false => held.push(length),
                    }
                    *per_layer.entry(kind).or_default() += 1;
                }
            };
            for (at, use_) in &used {
                let Some(kind) = kind_of(use_, by_report) else {
                    continue;
                };
                let joins = run
                    .as_ref()
                    .is_some_and(|(last, known, _, _)| *known == kind && *last + step == *at);
                if joins {
                    if let Some(run) = run.as_mut() {
                        run.0 = *at;
                        run.2 += 1;
                    }
                } else {
                    close(run.take(), &mut held, &mut sealed, &mut per_layer);
                    run = Some((*at, kind, 1, matches!(use_, Use::Sealed(_))));
                }
            }
            close(run.take(), &mut held, &mut sealed, &mut per_layer);
            let runs_per_layer: Vec<u64> = per_layer.values().copied().collect();
            println!(
                "{on} {name}: held {} runs {}; sealed {} runs {}; kinds {} by runs {}",
                held.len(),
                buckets(&held),
                sealed.len(),
                buckets(&sealed),
                runs_per_layer.len(),
                buckets(&runs_per_layer)
            );
        }
    }
}
