//! How each move this worker makes of a machine goes, step by step and round
//! by round, for whoever follows it: the reach service's progress.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use crate::names::{MachineId, NodeName};

/// Where a move stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Preparing,
    CopyingMemory { round: u32, remaining: u64 },
    SwitchingOver,
    Done { held_still_ms: u64 },
    Failed { why: String },
}

impl Step {
    /// Whether nothing follows this step.
    pub fn ends(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed { .. })
    }
}

/// A move of `machine` from this worker to `to`, as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moving {
    pub machine: MachineId,
    pub from: NodeName,
    pub to: NodeName,
    pub step: Step,
}

/// How long a move that ended is still shown, so that a follower that comes
/// late sees how it ended.
const KEPT_AFTER: Duration = Duration::from_secs(30);

struct Entry {
    now: Moving,
    ended: Option<Instant>,
    sender: broadcast::Sender<Moving>,
}

fn moves() -> &'static Mutex<BTreeMap<MachineId, Entry>> {
    static MOVES: OnceLock<Mutex<BTreeMap<MachineId, Entry>>> = OnceLock::new();
    MOVES.get_or_init(Mutex::default)
}

fn current(moves: &mut BTreeMap<MachineId, Entry>) {
    moves.retain(|_, entry| entry.ended.is_none_or(|ended| ended.elapsed() < KEPT_AFTER));
}

/// Says where a move stands now: the mover's one call at each step and after
/// each round. A move that is preparing starts afresh.
pub fn told(moving: Moving) {
    let mut moves = moves().lock().unwrap_or_else(PoisonError::into_inner);
    current(&mut moves);
    let ends = moving.step.ends();
    let fresh = moving.step == Step::Preparing
        || moves
            .get(&moving.machine)
            .is_none_or(|entry| entry.ended.is_some());
    if fresh {
        let (sender, _) = broadcast::channel(64);
        moves.insert(
            moving.machine.clone(),
            Entry {
                now: moving.clone(),
                ended: None,
                sender,
            },
        );
    }
    let Some(entry) = moves.get_mut(&moving.machine) else {
        return;
    };
    entry.now = moving.clone();
    if ends {
        entry.ended = Some(Instant::now());
    }
    let _ = entry.sender.send(moving);
}

/// Where the move of `machine` stands now, and every step after it; none
/// when no move of it is under way here or ended a moment ago.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the reach service's progress follows moves with it, in its own change"
    )
)]
pub fn follow(machine: &MachineId) -> Option<(Moving, broadcast::Receiver<Moving>)> {
    let mut moves = moves().lock().unwrap_or_else(PoisonError::into_inner);
    current(&mut moves);
    moves
        .get(machine)
        .map(|entry| (entry.now.clone(), entry.sender.subscribe()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving(machine: &str, step: Step) -> Moving {
        Moving {
            machine: MachineId::from(machine),
            from: NodeName::from("worker-0"),
            to: NodeName::from("worker-1"),
            step,
        }
    }

    #[tokio::test]
    async fn a_follower_sees_where_a_move_stands_then_each_step_to_its_end() {
    crate::probe_log();
        assert!(follow(&MachineId::from("mch_progress")).is_none());
        told(moving("mch_progress", Step::Preparing));
        told(moving(
            "mch_progress",
            Step::CopyingMemory {
                round: 0,
                remaining: 1 << 20,
            },
        ));
        let (now, mut later) = follow(&MachineId::from("mch_progress")).expect("it is moving");
        assert_eq!(
            now.step,
            Step::CopyingMemory {
                round: 0,
                remaining: 1 << 20
            }
        );
        told(moving("mch_progress", Step::SwitchingOver));
        told(moving("mch_progress", Step::Done { held_still_ms: 41 }));
        assert_eq!(later.recv().await.unwrap().step, Step::SwitchingOver);
        assert_eq!(
            later.recv().await.unwrap().step,
            Step::Done { held_still_ms: 41 }
        );
        let (ended, _) =
            follow(&MachineId::from("mch_progress")).expect("an ended move is still shown");
        assert!(ended.step.ends());
        told(moving("mch_progress", Step::Preparing));
        assert_eq!(
            follow(&MachineId::from("mch_progress")).unwrap().0.step,
            Step::Preparing,
            "a new move starts afresh"
        );
    }
}
