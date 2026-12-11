//! The store under test: the keeper, keeping the same_state test's generated
//! log, a keep after every one to nine changes, each acknowledged once
//! `keep` returns; and the check of what a cut store holds against it.

use std::path::Path;
use std::time::Instant;

use openraft::type_config::alias::{CommittedLeaderIdOf, LogIdOf};
use openraft::vote::RaftLeaderId;
use virtax_cluster::apply::apply_noting;
use virtax_cluster::raft::Types;
use virtax_cluster::state::State;
use virtax_cluster::state::rig::{Keeper, KeptAt};

use crate::{canonical, generator};

/// The keeper's way of failing on purpose, to show that the run finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    /// It says a keep is kept before its write is synced.
    NoSync,
}

/// What is kept: the log of `seed` at `rules`, `ops` changes long.
pub struct Plan {
    pub seed: u64,
    pub rules: u32,
    pub ops: usize,
    pub fault: Fault,
}

pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// A whole agreed state written out, given to the canonical form as a
/// message.
#[derive(Debug, Clone, Default, PartialEq)]
struct Whole(Vec<u8>);

impl prost::Message for Whole {
    fn encode_raw(&self, into: &mut impl prost::bytes::BufMut) {
        into.put_slice(&self.0);
    }

    fn merge_field(
        &mut self,
        number: u32,
        wire: prost::encoding::WireType,
        from: &mut impl prost::bytes::Buf,
        context: prost::encoding::DecodeContext,
    ) -> Result<(), prost::DecodeError> {
        prost::encoding::skip_field(wire, number, from, context)
    }

    fn encoded_len(&self) -> usize {
        self.0.len()
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

fn at(index: u64) -> KeptAt {
    KeptAt {
        applied: Some(LogIdOf::<Types>::new(
            CommittedLeaderIdOf::<Types>::new(1, 1),
            index,
        )),
        membership: Default::default(),
    }
}

fn start(plan: &Plan) -> Result<State, String> {
    State::decode(&generator::start(plan.rules, plan.seed)).map_err(|error| error.to_string())
}

/// The changes after which the plan keeps: one to nine apart, drawn from
/// the seed, and the last.
fn keeps(plan: &Plan, changes: usize) -> Vec<usize> {
    let mut dice = Dice::new(plan.seed.wrapping_mul(31) ^ u64::from(plan.rules));
    let mut points = Vec::new();
    let mut next = 0;
    loop {
        next += usize::try_from(dice.below(9)).unwrap_or_default() + 1;
        if next >= changes {
            break;
        }
        points.push(next);
    }
    if changes > 0 {
        points.push(changes);
    }
    points
}

/// Keeps the plan's log, calling `acknowledged(n)` once the keep at change
/// `n` has returned and before the next change is applied.
pub fn write(
    dir: &Path,
    plan: &Plan,
    mut acknowledged: impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut keeper = Keeper::open(dir).map_err(|error| error.to_string())?;
    if plan.fault == Fault::NoSync {
        keeper.unsynced();
    }
    let mut state = start(plan)?;
    let mut pending = state.take_touched();
    let changes = generator::generated(plan.seed, plan.ops);
    let points = keeps(plan, changes.len());
    let mut next = points.iter().peekable();
    for (index, change) in (1..).zip(changes) {
        pending.then(apply_noting(&mut state, change).touched);
        if next.next_if_eq(&&index).is_none() {
            continue;
        }
        let touched = std::mem::take(&mut pending);
        let number = u64::try_from(index).map_err(|error| error.to_string())?;
        keeper
            .keep(&at(number), &touched, &state)
            .map_err(|error| error.to_string())?;
        acknowledged(number)?;
    }
    Ok(())
}

/// What a check found in one directory.
pub struct Found {
    pub open_ms: f64,
    /// The change the store's position names, 0 when it holds nothing.
    pub holds: u64,
    pub problem: Option<String>,
}

/// Opens what `dir` holds and checks it against the plan, given that the
/// keeps up to change `acknowledged` were acknowledged before the cut: the
/// store must hold one of the plan's keeps, none older than that, and the
/// state at it, every row of it and nothing else.
pub fn check(dir: &Path, plan: &Plan, acknowledged: u64) -> Result<Found, String> {
    let started = Instant::now();
    let keeper = Keeper::open(dir).map_err(|error| format!("does not open: {error}"))?;
    let read = keeper
        .read_in_key_order()
        .map_err(|error| format!("does not read: {error}"))?;
    let open_ms = started.elapsed().as_secs_f64() * 1e3;
    let Some((kept_at, kept)) = read else {
        return Ok(Found {
            open_ms,
            holds: 0,
            problem: (acknowledged > 0).then(|| {
                format!("LOST: holds nothing, the keep at change {acknowledged} was acknowledged")
            }),
        });
    };
    let holds = kept_at.applied.as_ref().map_or(0, |id| id.index);
    let found = |problem: Option<String>| Found {
        open_ms,
        holds,
        problem,
    };
    if holds < acknowledged {
        return Ok(found(Some(format!(
            "LOST: holds the keep at change {holds}, the keep at change {acknowledged} was acknowledged"
        ))));
    }
    let changes = generator::generated(plan.seed, plan.ops);
    let points = keeps(plan, changes.len());
    let Ok(at_change) = usize::try_from(holds) else {
        return Ok(found(Some(format!(
            "TORN: a position {holds} past any change"
        ))));
    };
    if !points.contains(&at_change) || kept_at != at(holds) {
        return Ok(found(Some(format!(
            "TORN: a position no keep wrote: {kept_at:?}"
        ))));
    }
    let mut state = start(plan)?;
    for change in changes.into_iter().take(at_change) {
        apply_noting(&mut state, change);
    }
    let unordered = canonical::Shape::of(&canonical::descriptors()).unordered();
    if canonical::canonical_unordered(&unordered, &Whole(kept.encode()))
        != canonical::canonical_unordered(&unordered, &Whole(state.encode()))
    {
        return Ok(found(Some(format!(
            "TORN: the state read back is not the state at change {holds}"
        ))));
    }
    Ok(found(None))
}
