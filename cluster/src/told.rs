//! What each node's stamped reports came to, as this node applied them. It is
//! kept beside the state, never in it, and nothing that changes the state or
//! decides from it reads it: only the answer handed back to the proposer of a
//! report it sends again does, so that a repeat is answered with what the
//! report came to and never with a bare note.

use std::collections::BTreeMap;
use std::sync::Mutex;

use prost::Message as _;

use crate::apply::{Answer, Outcome, Refusal};
use crate::proto::{self, change, report_outcomes};

/// How many of each node's newest reports are remembered: two whole batches
/// of a worker's reports.
const REMEMBERED: usize = 128;

type Stamp = (u64, u64);

/// What each node's newest stamped reports came to, by node and stamp.
#[derive(Debug, Default)]
pub struct Told(Mutex<BTreeMap<String, BTreeMap<Stamp, Outcome>>>);

/// The stamped reports of `change`, in order, each with its node and stamp,
/// or none for a report that is not stamped; none at all for a change that
/// is not a report.
fn stamps(change: &proto::Change) -> Option<Vec<Option<(&str, Stamp)>>> {
    let reports: Vec<&proto::Reported> = match change.change.as_ref()? {
        change::Change::Reported(one) => vec![one],
        change::Change::ReportedMany(many) => many.reports.iter().collect(),
        _ => return None,
    };
    Some(
        reports
            .into_iter()
            .map(|reported| {
                (!reported.by.is_empty()).then_some((
                    reported.by.as_str(),
                    (reported.incarnation, reported.sequence),
                ))
            })
            .collect(),
    )
}

/// Which reports of `change` the cluster has applied before, as `state`
/// holds them before `change` is applied: their stamp is not newer than the
/// last applied of their node, as apply judges it.
pub fn repeats(state: &crate::state::State, change: &proto::Change) -> Vec<bool> {
    let Some(stamps) = stamps(change) else {
        return Vec::new();
    };
    let mut up_to: BTreeMap<&str, Stamp> = BTreeMap::new();
    stamps
        .into_iter()
        .map(|stamp| {
            let Some((by, stamp)) = stamp else {
                return false;
            };
            let known = up_to
                .get(by)
                .copied()
                .or_else(|| state.table::<crate::state::ReportedUpTo>().told(by));
            match known {
                Some(known) if known >= stamp => true,
                _ => {
                    up_to.insert(by, stamp);
                    false
                }
            }
        })
        .collect()
}

/// What each report of `change` came to, from the change's `outcome`: the
/// outcome itself for one report, each of the answer's outcomes for several.
fn each(change: &proto::Change, outcome: &Outcome) -> Option<Vec<Outcome>> {
    match change.change.as_ref()? {
        change::Change::Reported(_) => Some(vec![outcome.clone()]),
        change::Change::ReportedMany(many) => {
            let Outcome::Done(answer) = outcome else {
                return None;
            };
            let told = proto::ReportOutcomes::decode(answer.bytes.as_slice()).ok()?;
            (told.outcomes.len() == many.reports.len())
                .then(|| {
                    told.outcomes
                        .into_iter()
                        .map(from_wire)
                        .collect::<Option<_>>()
                })
                .flatten()
        }
        _ => None,
    }
}

/// The outcome of `change` made of what each of its reports came to.
fn whole(change: &proto::Change, each: Vec<Outcome>) -> Option<Outcome> {
    match change.change.as_ref()? {
        change::Change::Reported(_) => each.into_iter().next(),
        change::Change::ReportedMany(_) => {
            Some(Outcome::Done(Answer::of(&proto::ReportOutcomes {
                outcomes: each.into_iter().map(to_wire).collect(),
            })))
        }
        _ => None,
    }
}

fn from_wire(told: report_outcomes::Outcome) -> Option<Outcome> {
    Some(match told.outcome? {
        report_outcomes::outcome::Outcome::Answered(answered) => Outcome::Done(Answer {
            type_name: answered.type_name,
            bytes: answered.bytes,
        }),
        report_outcomes::outcome::Outcome::Refused(refused) => Outcome::Refused(Refusal {
            code: refused.code,
            reason: refused.reason,
            detail_type: refused.detail_type,
            detail: refused.detail,
        }),
    })
}

fn to_wire(outcome: Outcome) -> report_outcomes::Outcome {
    report_outcomes::Outcome {
        outcome: Some(match outcome {
            Outcome::Done(answer) => {
                report_outcomes::outcome::Outcome::Answered(report_outcomes::Answered {
                    type_name: answer.type_name,
                    bytes: answer.bytes,
                })
            }
            Outcome::Refused(refusal) => {
                report_outcomes::outcome::Outcome::Refused(report_outcomes::Refused {
                    code: refusal.code,
                    reason: refusal.reason,
                    detail_type: refusal.detail_type,
                    detail: refusal.detail,
                })
            }
        }),
    }
}

/// The answer to a report the cluster applied before whose outcome this node
/// no longer knows.
pub fn repeated() -> Outcome {
    Outcome::Done(Answer::of(&proto::Repeated {}))
}

/// Whether `outcome` is [`repeated`].
pub fn is_repeated(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Done(answer) if answer.type_name == <proto::Repeated as crate::apply::Named>::NAME)
}

impl Told {
    /// Remembers what the reports of `change` that were not `repeats` came
    /// to, and answers with `outcome`, where each report applied before says
    /// what it came to the first time, or [`repeated`] when that is no longer
    /// known.
    pub fn answered(&self, change: &proto::Change, repeats: &[bool], outcome: Outcome) -> Outcome {
        let (Some(stamps), Some(mut each)) = (stamps(change), each(change, &outcome)) else {
            return outcome;
        };
        let Ok(mut told) = self.0.lock() else {
            return outcome;
        };
        for ((stamp, repeat), came) in stamps.iter().zip(repeats).zip(each.iter_mut()) {
            let Some((by, stamp)) = stamp else {
                continue;
            };
            let node = told.entry((*by).to_owned()).or_default();
            if *repeat {
                *came = node.get(stamp).cloned().unwrap_or_else(repeated);
            } else {
                node.insert(*stamp, came.clone());
                while node.len() > REMEMBERED {
                    node.pop_first();
                }
            }
        }
        if !repeats.contains(&true) {
            return outcome;
        }
        whole(change, each).unwrap_or(outcome)
    }

    /// What `change` came to, when every report of it is stamped and was
    /// applied before as `state` holds it: each says what it came to the
    /// first time, or [`repeated`]. None when any of it is new, or it is not
    /// a report.
    pub fn known(&self, state: &crate::state::State, change: &proto::Change) -> Option<Outcome> {
        let stamps = stamps(change)?;
        if stamps.is_empty()
            || stamps.iter().any(Option::is_none)
            || repeats(state, change).contains(&false)
        {
            return None;
        }
        let told = self.0.lock().ok()?;
        let each = stamps
            .into_iter()
            .flatten()
            .map(|(by, stamp)| {
                told.get(by)
                    .and_then(|node| node.get(&stamp))
                    .cloned()
                    .unwrap_or_else(repeated)
            })
            .collect();
        whole(change, each)
    }
}

#[cfg(test)]
#[path = "told_tests.rs"]
mod tests;
