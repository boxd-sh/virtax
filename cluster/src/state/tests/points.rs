use std::collections::BTreeMap;

use virtax_machine::proto as model;

use super::derived::fed_is_built_again;
use crate::proto;
use crate::state::table::{Kind, Table};
use crate::state::{
    ByDisk, ByMachine, ByMemory, ByOf, Derived, Held, LayerRef, Placed, Points, PointsTaken, Rows,
    State, Touched, Unready, Wrote,
};

/// Dice for a random run.
trait Roll {
    fn roll(&mut self, sides: u64) -> u64;
}

impl Roll for super::derived::Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        super::derived::Dice::roll(self, sides)
    }
}

/// The run's own dice, where no other run's are given.
struct Dice(u64);

impl Roll for Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

fn point(dice: &mut impl Roll) -> model::Point {
    model::Point {
        id: format!("pnt_{}", dice.roll(40)),
        of: format!("mch_{}", dice.roll(5)),
        disks: (0..dice.roll(3))
            .map(|at| model::PointDisk {
                name: format!("b{at}"),
                disk: format!("dsk_{}", dice.roll(12)),
            })
            .collect(),
        ready: dice.roll(2) == 0,
        failed: (dice.roll(3) == 0).then(|| String::from("its machine was removed")),
        ..Default::default()
    }
}

fn taken(dice: &mut impl Roll) -> proto::PointTaken {
    let point = match dice.roll(3) {
        0 => format!("pnt_{}", dice.roll(20)),
        _ => format!("mch_{}.hibernate.{}", dice.roll(4), dice.roll(5)),
    };
    let machine = match dice.roll(3) {
        0 => String::new(),
        _ => format!("mch_{}", dice.roll(4)),
    };
    proto::PointTaken {
        point,
        taken: (dice.roll(4) != 0).then(|| proto::Taken {
            memory: (0..dice.roll(3))
                .map(|_| proto::MemoryRegion {
                    layers: (0..dice.roll(3))
                        .map(|_| format!("mem_{}", dice.roll(8)))
                        .collect(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
        kept: dice.roll(2) == 0,
        machine,
    }
}

/// What an index holds when it finds each row under `values` of it, as a
/// walk of every row finds them.
fn scanned<K: Kind, V: Ord>(
    table: &Table<K>,
    values: impl Fn(&K::Row) -> Vec<V>,
) -> Vec<(V, Vec<K::Key>)> {
    let mut by: BTreeMap<V, Vec<K::Key>> = BTreeMap::new();
    for row in table.in_order() {
        for value in values(row) {
            by.entry(value).or_default().push(K::key(row));
        }
    }
    by.into_iter()
        .map(|(value, mut keys)| {
            keys.sort();
            keys.dedup();
            (value, keys)
        })
        .collect()
}

/// The rows of `K` by their place, as `touched` says a store that keeps
/// them would hold them after the write, from what it held before.
fn followed<K: Held>(before: &State, touched: &Touched) -> BTreeMap<u64, K::Row> {
    let mut rows: BTreeMap<u64, K::Row> = before
        .table::<K>()
        .placed()
        .map(|(at, row)| (at, row.clone()))
        .collect();
    if let Some(Rows::Changed(changed)) = touched.of::<K>() {
        for Wrote { before, after } in changed.values() {
            if let Some(Placed { at, .. }) = before {
                rows.remove(at);
            }
            if let Some(Placed { at, row }) = after {
                rows.insert(*at, row.clone());
            }
        }
    }
    rows
}

fn placed<K: Held>(state: &State) -> BTreeMap<u64, K::Row> {
    state
        .table::<K>()
        .placed()
        .map(|(at, row)| (at, row.clone()))
        .collect()
}

/// A random run of puts and deletes of `K` (`row` makes them, a quarter
/// are deletes) in which, after every write, the touched rows carry the
/// rows before to the rows after and a copy taken before is as it was.
fn writes_are_touched_and_copies_kept<K: Held>(
    row: impl Fn(&mut Dice) -> K::Row,
    check: impl Fn(&State),
) {
    let mut state = State::from(proto::State::default());
    let _ = state.take_touched();
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    for step in 0..3_000 {
        let before = state.clone();
        let rows_before = placed::<K>(&before);
        let made = row(&mut dice);
        match dice.roll(4) {
            0 => {
                state.delete::<K>(&K::key(&made));
            }
            _ => {
                let _ = state.put::<K>(made);
            }
        }
        let touched = state.take_touched();
        assert_eq!(
            followed::<K>(&before, &touched),
            placed::<K>(&state),
            "step {step}: what is touched carries the rows before to the rows after"
        );
        assert_eq!(
            placed::<K>(&before),
            rows_before,
            "step {step}: a copy keeps what it had"
        );
        check(&state);
    }
}

#[test]
fn what_points_feed_is_their_state_layers_after_every_write() {
    fed_is_built_again::<Points>(2_000, point, |state| {
        let mut wanted = Derived::default();
        for row in state.table::<Points>().in_order() {
            wanted.layers.add(LayerRef::State(row.id.clone()));
            wanted.unpointed.point(None, Some(&row.id));
        }
        wanted
    });
}

#[test]
fn what_taken_feeds_is_its_state_and_memory_layers_after_every_write() {
    fed_is_built_again::<PointsTaken>(2_000, taken, |state| {
        let mut wanted = Derived::default();
        for row in state.table::<PointsTaken>().in_order() {
            wanted.layers.add(LayerRef::State(row.point.clone()));
            wanted.unpointed.taken(None, Some(&row.point));
            for layer in row
                .taken
                .iter()
                .flat_map(|made| &made.memory)
                .flat_map(|region| &region.layers)
            {
                wanted.layers.add(LayerRef::Memory(layer.clone()));
            }
        }
        wanted
    });
}

#[test]
fn what_was_taken_of_points_with_no_row_is_what_a_walk_finds_after_every_write_of_either() {
    let mut state = State::from(proto::State::default());
    let mut dice = Dice(0x51_7cc1_b727_220a);
    let mut alone_seen = false;
    for step in 0..4_000 {
        match dice.roll(4) {
            0 => {
                let row = point(&mut dice);
                state.delete::<Points>(&row.id);
            }
            1 => {
                let _ = state.put::<Points>(point(&mut dice));
            }
            2 => {
                let row = taken(&mut dice);
                state.delete::<PointsTaken>(&row.point);
            }
            _ => {
                let mut row = taken(&mut dice);
                if dice.roll(2) == 0 {
                    row.point = format!("pnt_{}", dice.roll(40));
                }
                let _ = state.put::<PointsTaken>(row);
            }
        }
        let walked: Vec<&String> = state
            .table::<PointsTaken>()
            .in_order()
            .map(|taken| &taken.point)
            .filter(|point| state.table::<Points>().get(point).is_none())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let alone: Vec<&String> = state.derived().unpointed().alone().collect();
        assert_eq!(
            alone, walked,
            "step {step}: what is alone is what a walk finds"
        );
        alone_seen |= !alone.is_empty() && state.table::<Points>().len() > 0;
        let taken_in = State::decode(&state.encode()).expect("read");
        assert_eq!(
            taken_in.derived(),
            state.derived(),
            "step {step}: what the writes fed is not what the bytes build again"
        );
    }
    assert!(
        alone_seen,
        "the run never held a point and what was taken of another"
    );
}

#[test]
fn points_by_disk_are_what_a_walk_finds_and_writes_are_touched() {
    writes_are_touched_and_copies_kept::<Points>(point, |state| {
        let table = state.table::<Points>();
        let disks = |point: &model::Point| {
            point
                .disks
                .iter()
                .map(|disk| disk.disk.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(table.entries::<ByDisk>(), scanned(table, disks));
    });
}

#[test]
fn unready_points_are_what_a_walk_finds_and_writes_are_touched() {
    writes_are_touched_and_copies_kept::<Points>(point, |state| {
        let table = state.table::<Points>();
        let unready = |point: &model::Point| {
            (!point.ready)
                .then_some(point.failed.is_some())
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            table.entries::<Unready>(),
            scanned(table, unready),
            "a ready point is in no entry, an unready one under whether it failed"
        );
    });
}

#[test]
fn points_by_their_machine_are_what_a_walk_finds_and_writes_are_touched() {
    writes_are_touched_and_copies_kept::<Points>(point, |state| {
        let table = state.table::<Points>();
        let of = |point: &model::Point| vec![point.of.clone()];
        assert_eq!(table.entries::<ByOf>(), scanned(table, of));
    });
}

#[test]
fn taken_by_machine_is_what_a_walk_finds_and_writes_are_touched() {
    writes_are_touched_and_copies_kept::<PointsTaken>(taken, |state| {
        let table = state.table::<PointsTaken>();
        let machine = |taken: &proto::PointTaken| {
            Some(taken.machine.clone())
                .filter(|machine| !machine.is_empty())
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            table.entries::<ByMachine>(),
            scanned(table, machine),
            "a row tied to no machine is in no entry"
        );
    });
}

#[test]
fn taken_by_memory_layer_is_what_a_walk_finds_and_writes_are_touched() {
    writes_are_touched_and_copies_kept::<PointsTaken>(taken, |state| {
        let table = state.table::<PointsTaken>();
        let layers = |taken: &proto::PointTaken| {
            taken
                .taken
                .iter()
                .flat_map(|made| &made.memory)
                .flat_map(|region| region.layers.iter().cloned())
                .collect::<Vec<_>>()
        };
        assert_eq!(table.entries::<ByMemory>(), scanned(table, layers));
    });
}

#[test]
fn the_first_point_holding_a_disk_is_the_first_in_blob_order_whatever_its_id() {
    let mut state = State::from(proto::State::default());
    for id in ["pnt_b", "pnt_a", "pnt_c"] {
        let Ok(_) = state.put::<Points>(model::Point {
            id: String::from(id),
            disks: vec![model::PointDisk {
                name: String::from("root"),
                disk: String::from(if id == "pnt_c" { "dsk_2" } else { "dsk_1" }),
            }],
            ..Default::default()
        });
    }
    let disk = String::from("dsk_1");
    let first = state
        .table::<Points>()
        .by_in_order::<ByDisk>(disk.clone()..=disk.clone())
        .next()
        .map(|point| point.id.clone());
    assert_eq!(first.as_deref(), Some("pnt_b"));
}

#[test]
fn a_copy_of_a_state_with_points_and_taken_allocates_nothing() {
    let mut state = State::from(proto::State::default());
    let mut dice = Dice(7);
    for _ in 0..500 {
        let Ok(_) = state.put::<Points>(point(&mut dice));
        let Ok(_) = state.put::<PointsTaken>(taken(&mut dice));
    }
    let copied = super::allocations::counted(|| {
        let copy = state.clone();
        assert_eq!(copy.table::<Points>().len(), state.table::<Points>().len());
    });
    assert_eq!(copied, 0, "a copy shares the tables");
    let tables = super::allocations::counted(|| {
        let points = state.table::<Points>().clone();
        let taken = state.table::<PointsTaken>().clone();
        assert!(!points.is_empty() && !taken.is_empty());
    });
    assert_eq!(tables, 0, "a copy of a table shares its rows");
    let read = crate::state::cost_of(|| {
        let _ = state.table::<Points>().clone();
        let _ = state.table::<PointsTaken>().clone();
    });
    assert_eq!(read, crate::state::Cost::default(), "and reads nothing");
}
