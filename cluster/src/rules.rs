//! Which rules the cluster applies changes by, and how far they can be
//! raised: the spec's upgrade.

use crate::proto::{self, Applies};
use crate::state::{ControlApplies, ControlBuilds, Members, State, member_name};

/// A node that holds a raise back, with what its build applies when it has
/// said; one that is down has not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub node: String,
    pub applies: Option<Applies>,
}

/// A raise some node's build is ready for and others hold back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raise {
    pub to: u32,
    pub waits_for: Vec<Waiting>,
}

/// Whether `state` is a new cluster's, before the change that raises it to
/// the newest rules its first leader's build applies: it names no rules, as
/// no state a build of numbered rules keeps does. Nothing but that raise is
/// agreed while it is.
pub fn founding(state: &crate::state::State) -> bool {
    state.rules() == 0
}

/// Whether `state` applies changes by the second rules or newer: a switch is
/// refused once the worker it leaves has reported since, a layer of a held
/// volume is not recorded empty, a machine moved and not yet run on its
/// destination is arriving and may be brought back.
pub fn second(state: &crate::state::State) -> bool {
    crate::rules_of(state) >= 2
}

/// Whether `state` applies changes by the fourth rules or newer: a whole
/// layer's report may name its places and the places held for it are made to
/// agree, a copy or a capture is refused at its own change for a disk that is
/// not whole or not let go, and a failed point is never taken nor ready.
pub fn fourth(state: &crate::state::State) -> bool {
    crate::rules_of(state) >= 4
}

/// Whether `state` applies changes by the fifth rules or newer: the one
/// question every part of the fifth rules asks ([`fifth`]).
pub fn fifth(state: &crate::state::State) -> bool {
    fifth_number(crate::rules_of(state))
}

/// [`fifth`] for a number of rules that no state taken in holds yet (a
/// log's, a header's, a rest's not taken in), 0 read as the first rules.
pub fn fifth_number(rules: u32) -> bool {
    rules.max(1) >= fifth::RULES
}

fn can(applies: Option<Applies>, rules: u32) -> bool {
    applies.is_some_and(|applies| applies.from <= rules && rules <= applies.to)
}

/// What every node has said its build applies, by name, as the state has
/// it: each control node that has said its build, and each member, which
/// holds a raise back while it is down as one that has said nothing does.
/// The leader judges a raise by it, and every node judges the raise again by
/// it as it applies it, so that the two can never disagree.
fn said(state: &State) -> Vec<(String, Option<Applies>)> {
    let members = state.table::<Members>().in_order().filter_map(|member| {
        let name = String::from(member_name(member)?);
        let alive = member.health() == proto::Health::Alive;
        Some((name, member.applies.filter(|_| alive)))
    });
    let applies = state.table::<ControlApplies>();
    state
        .table::<ControlBuilds>()
        .in_order()
        .map(|known| {
            (
                known.node.clone(),
                applies.get(&known.node).map(|said| *said.applies()),
            )
        })
        .chain(members)
        .collect()
}

/// What every node has said, with each configured control node that has not
/// said its build yet, as one that has said nothing.
fn said_by_all(state: &State, controls: &[String]) -> Vec<(String, Option<Applies>)> {
    let mut nodes = said(state);
    for name in controls {
        if !nodes.iter().any(|(known, _)| known == name) {
            nodes.push((name.clone(), None));
        }
    }
    nodes
}

/// The newest rules some node's build applies, when they are newer than the
/// agreed ones and some node holds a raise to them back: none when no node
/// applies newer rules, or every node can follow. `controls` are the control
/// nodes the configuration names.
pub fn raise(state: &State, controls: &[String]) -> Option<Raise> {
    let nodes = said_by_all(state, controls);
    let to = nodes
        .iter()
        .filter_map(|(_, applies)| applies.map(|applies| applies.to))
        .max()?;
    if to <= crate::rules_of(state) {
        return None;
    }
    let waits_for: Vec<Waiting> = nodes
        .into_iter()
        .filter(|(_, applies)| !can(*applies, to))
        .map(|(node, applies)| Waiting { node, applies })
        .collect();
    (!waits_for.is_empty()).then_some(Raise { to, waits_for })
}

/// The newest rules every node can apply, when they are newer than the
/// agreed ones: what the leader raises the cluster's rules to. It asks what
/// every node applies as the raise's own apply judges it (`all_can`), and
/// more: every control node the configuration names must have said it, so
/// that the leader never proposes a raise the apply would refuse, nor one
/// past a control node that has not said its build yet. Never past what
/// this build applies, whatever the nodes said: a leader does not propose
/// rules it would be held at.
pub fn raisable(state: &State, controls: &[String]) -> Option<u32> {
    let agreed = crate::rules_of(state);
    let nodes = said_by_all(state, controls);
    let newest = nodes
        .iter()
        .map(|(_, applies)| applies.map(|applies| applies.to))
        .min()??
        .min(crate::APPLIES.to);
    (newest > agreed
        && nodes.iter().all(|(_, applies)| can(*applies, newest))
        && all_can(state, newest))
    .then_some(newest)
}

/// Whether every node that runs, each control node and each member that is
/// alive, has said it runs `build`. Only then may a change carry what only
/// this build knows: a node of another build would apply it without that
/// part, and its copy of the state would differ from the others for good.
pub fn all_run(state: &State, build: &str) -> bool {
    state
        .table::<Members>()
        .in_order()
        .filter(|member| member.health() == proto::Health::Alive)
        .all(|member| member.build.as_deref() == Some(build))
        && state
            .table::<ControlBuilds>()
            .in_order()
            .all(|theirs| theirs.build == build)
}

/// Whether every node the state knows can apply `rules`, judged from the
/// state alone, as each node does when it applies a raise and as the leader
/// does before it proposes one.
pub fn all_can(state: &State, rules: u32) -> bool {
    said(state).iter().all(|(_, applies)| can(*applies, rules))
}

pub mod fifth;

#[cfg(test)]
mod tests;
