//! The cluster's members (its workers and ingress nodes) as a table.

use super::kinds::Feeds;
use super::table::{Field, Kind};
use crate::proto;

/// The cluster's workers and ingress nodes, by the node's name whatever its
/// kind: a join puts its member last, a leave takes it out, and every other
/// write leaves it in place, so blob order is the order the nodes joined in,
/// which breaks ties where machines are placed (`apply::place::pick`).
pub struct Members;

/// The name of a member's node, worker or ingress: none for a member
/// without a node, which no state is taken in with.
pub fn member_name(member: &proto::Member) -> Option<&str> {
    match member.node.as_ref()?.kind.as_ref()? {
        proto::learner::Kind::Ingress(ingress) => Some(&ingress.name),
        proto::learner::Kind::Worker(worker) => Some(&worker.name),
    }
}

/// Whether a member is a worker.
pub fn is_worker(member: &proto::Member) -> bool {
    matches!(
        member.node.as_ref().and_then(|node| node.kind.as_ref()),
        Some(proto::learner::Kind::Worker(_))
    )
}

crate::index!(
    /// A member by its membership: those draining are what a drain settles.
    pub MemberByMembership on Members: proto::Membership = |member: &proto::Member| Some(
        member.membership()
    )
);
crate::indexes!(pub MemberIndexes for Members { MemberByMembership });

/// A member names no layer: it feeds nothing derived.
impl Feeds for Members {}

impl Field for Members {
    const FIELD: &'static str = "members";
    type Key = String;
    type Row = proto::Member;
}

impl Kind for Members {
    type Indexes = MemberIndexes;

    fn key(row: &proto::Member) -> String {
        member_name(row).map(String::from).unwrap_or_default()
    }

    fn keyed(row: &proto::Member) -> bool {
        member_name(row).is_some()
    }
}

/// A state of `rest` with `members` put in their order, for the tests that
/// build one by hand.
#[cfg(test)]
pub(crate) fn with_members(
    rest: proto::State,
    members: impl IntoIterator<Item = proto::Member>,
) -> super::State {
    let mut state = super::State::from(rest);
    for member in members {
        let Ok(_) = state.put::<Members>(member);
    }
    let _ = state.take_touched();
    state
}

/// Writes the member at `at` in blob order with `edit`, in place, for the
/// tests that change one by hand.
#[cfg(test)]
pub(crate) fn edit_member(
    state: &mut super::State,
    at: usize,
    edit: impl FnOnce(&mut proto::Member),
) {
    let mut member = state
        .table::<Members>()
        .in_order()
        .nth(at)
        .expect("a member at that place")
        .clone();
    edit(&mut member);
    let Ok(_) = state.put::<Members>(member);
}

/// The member at `at` in blob order, for the tests.
#[cfg(test)]
pub(crate) fn member_at(state: &super::State, at: usize) -> &proto::Member {
    state
        .table::<Members>()
        .in_order()
        .nth(at)
        .expect("a member at that place")
}
