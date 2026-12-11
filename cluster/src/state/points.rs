//! The points machines were captured at, and what was taken of each point
//! (its memory and disks), hidden points included.

use virtax_machine::proto as model;

use super::derived::{Derived, LayerRef};
use super::kinds::Feeds;
use super::table::{Field, Kind};
use crate::proto;
use crate::{index, indexes};

/// The points, by id: a capture puts a new one last (its id is fresh), and
/// a point is otherwise changed in place or removed.
pub struct Points;

impl Field for Points {
    const FIELD: &'static str = "points";
    type Key = String;
    type Row = model::Point;
}

impl Kind for Points {
    type Indexes = PointIndexes;

    fn key(row: &model::Point) -> String {
        row.id.clone()
    }
}

index!(
    /// The points holding a frozen disk, one entry for each of a point's
    /// disks.
    pub ByDisk on Points: String = |point| point.disks.iter().map(|disk| disk.disk.clone())
);

index!(
    /// The points not ready yet, by whether they failed: the few a settle
    /// looks through for those to fail or to make ready.
    pub Unready on Points: bool = |point| (!point.ready).then_some(point.failed.is_some())
);

index!(
    /// The points by the machine they were taken of.
    pub ByOf on Points: String = |point| Some(point.of.clone())
);

indexes!(pub PointIndexes for Points { ByDisk, Unready, ByOf });

impl super::Ordered for Points {
    const TAKEN: &'static str = "points_taken";
}

impl super::Beside<Points> for super::taken::Taken<Points> {}

/// A point refers to the state layer its state is kept in, named by it, and
/// from the fifth rules is numbered beside it in the order it was captured.
impl Feeds for Points {
    fn taken(state: &mut super::State, key: &String, taking: super::Taking) {
        super::taken::taken::<Points>(state, key, taking);
    }

    fn feed(derived: &mut Derived, before: Option<&model::Point>, after: Option<&model::Point>) {
        let state = |point: &model::Point| LayerRef::State(point.id.clone());
        derived.layers.moved(before.map(state), after.map(state));
        derived
            .unpointed
            .point(before.map(|point| &point.id), after.map(|point| &point.id));
    }
}

/// What was taken of each point, by the point (a hidden one too): a report
/// that a point was taken puts it in place or last, and it is otherwise
/// changed in place or removed.
pub struct PointsTaken;

impl Field for PointsTaken {
    const FIELD: &'static str = "taken";
    type Key = String;
    type Row = proto::PointTaken;
}

impl Kind for PointsTaken {
    type Indexes = PointsTakenIndexes;

    fn key(row: &proto::PointTaken) -> String {
        row.point.clone()
    }
}

index!(
    /// What was taken of the points of a machine, by the machine it is tied
    /// to: a row tied to none is in no entry.
    pub ByMachine on PointsTaken: String = |taken| (!taken.machine.is_empty()).then(|| taken.machine.clone())
);

index!(
    /// What was taken of the points by each memory layer it names: what the
    /// pool asks of a memory layer before it lets it go.
    pub ByMemory on PointsTaken: String = |taken| taken
        .taken
        .iter()
        .flat_map(|made| made.memory.iter())
        .flat_map(|region| region.layers.iter().cloned())
);

indexes!(pub PointsTakenIndexes for PointsTaken { ByMachine, ByMemory });

/// What was taken of a point refers to the point's state layer and to every
/// memory layer of its regions, each as often as it names it.
impl Feeds for PointsTaken {
    fn feed(
        derived: &mut Derived,
        before: Option<&proto::PointTaken>,
        after: Option<&proto::PointTaken>,
    ) {
        let (gone, made) = differing(
            before.into_iter().flat_map(referred).collect(),
            after.into_iter().flat_map(referred).collect(),
        );
        derived.layers.moved(gone, made);
        derived.unpointed.taken(
            before.map(|taken| &taken.point),
            after.map(|taken| &taken.point),
        );
    }
}

/// What `before` holds and `after` does not, and what `after` holds and
/// `before` does not, each as often as it is held more: a write that keeps
/// most of a large row's layers moves only the few it changed.
fn differing(
    mut before: Vec<LayerRef>,
    mut after: Vec<LayerRef>,
) -> (Vec<LayerRef>, Vec<LayerRef>) {
    if before == after {
        return (Vec::new(), Vec::new());
    }
    before.sort_unstable();
    after.sort_unstable();
    let (mut gone, mut made) = (Vec::new(), Vec::new());
    let (mut before, mut after) = (before.into_iter().peekable(), after.into_iter().peekable());
    loop {
        match (before.peek(), after.peek()) {
            (Some(was), Some(is)) => match was.cmp(is) {
                std::cmp::Ordering::Less => gone.extend(before.next()),
                std::cmp::Ordering::Greater => made.extend(after.next()),
                std::cmp::Ordering::Equal => {
                    before.next();
                    after.next();
                }
            },
            (Some(_), None) => gone.extend(before.next()),
            (None, Some(_)) => made.extend(after.next()),
            (None, None) => return (gone, made),
        }
    }
}

/// The layers `taken` refers to.
fn referred(taken: &proto::PointTaken) -> impl Iterator<Item = LayerRef> + '_ {
    let memory = taken
        .taken
        .iter()
        .flat_map(|made| made.memory.iter())
        .flat_map(|region| region.layers.iter())
        .map(|layer| LayerRef::Memory(layer.clone()));
    std::iter::once(LayerRef::State(taken.point.clone())).chain(memory)
}

/// `rest` with `points` and `taken` put in their order, for the tests that
/// build a state by hand.
#[cfg(test)]
pub(crate) fn holding(
    rest: proto::State,
    points: impl IntoIterator<Item = model::Point>,
    taken: impl IntoIterator<Item = proto::PointTaken>,
) -> super::State {
    holding_in(super::State::from(rest), points, taken)
}

/// [`holding`] for a state made already.
#[cfg(test)]
pub(crate) fn holding_in(
    mut state: super::State,
    points: impl IntoIterator<Item = model::Point>,
    taken: impl IntoIterator<Item = proto::PointTaken>,
) -> super::State {
    for point in points {
        let Ok(_) = state.put::<Points>(point);
    }
    for taken in taken {
        let Ok(_) = state.put::<PointsTaken>(taken);
    }
    let _ = state.take_touched();
    state
}
