//! The passes that settle points read the few points not ready, and the
//! points they are asked about, however many points are ready.

use super::*;
use crate::state::cost_of;
use crate::state::points::holding;

fn point(id: &str, ready: bool, disk: &str) -> model::Point {
    model::Point {
        id: String::from(id),
        of: String::from("mch_gone"),
        ready,
        disks: vec![model::PointDisk {
            name: String::from("boot"),
            disk: String::from(disk),
        }],
        ..Default::default()
    }
}

fn taken(point: &str) -> proto::PointTaken {
    proto::PointTaken {
        point: String::from(point),
        taken: Some(proto::Taken::default()),
        kept: true,
        machine: String::new(),
    }
}

/// `ready` points ready, each with what was taken of it, beside three not
/// ready: one kept whose disk waits for it, one that nothing can finish and
/// one failed that a machine waits to start from.
fn held(ready: u64) -> State {
    let ids: Vec<String> = (0..ready).map(|at| format!("pnt_{at:06}")).collect();
    let mut machine = proto::Placed {
        id: String::from("mch_waiting"),
        from: Some(String::from("pnt_failed")),
        ..Default::default()
    };
    machine.set_phase(Phase::Stopped);
    machine.set_wanted(Phase::Running);
    let mut state = crate::state::points::holding_in(
        crate::apply::held::with(
            proto::State {
                rules: 5,
                ..Default::default()
            },
            vec![machine],
        ),
        ids.iter()
            .map(|id| point(id, true, &id.replace("pnt", "dsk")))
            .chain([
                point("pnt_kept", false, "dsk_waiting"),
                point("pnt_lost", false, "dsk_lost"),
                model::Point {
                    failed: Some(String::from("its machine was removed")),
                    ..point("pnt_failed", false, "dsk_failed")
                },
            ]),
        ids.iter().map(|id| taken(id)).chain([taken("pnt_kept")]),
    );
    let Ok(_) = state.put::<crate::state::Disks>(model::Disk {
        id: String::from("dsk_waiting"),
        ..Default::default()
    });
    for point in ["pnt_kept", "pnt_000000"] {
        let Ok(_) = state.put::<crate::state::PointsOn>(crate::state::PointOn::new(
            String::from(point),
            String::from("worker-0"),
        ));
    }
    let _ = state.take_touched();
    state
}

/// What `pass` costs with a few and with a hundred times as many points
/// ready, and what it left of the few.
fn costs(pass: fn(&mut State)) -> (crate::state::Cost, crate::state::Cost, State) {
    let cost = |ready: u64| {
        let mut state = held(ready);
        let cost = cost_of(|| pass(&mut state));
        (cost, state)
    };
    let ((few, after), (many, _)) = (cost(1_000), cost(100_000));
    (few, many, after)
}

#[test]
fn failing_points_reads_the_points_not_ready_alone_however_many_are_ready() {
    let (few, many, after) = costs(fail_points);
    assert_eq!(
        few, many,
        "the same reads with a hundred times the points ready"
    );
    assert!(few.fits(18, 0), "{few:?}: no walk of the points");
    let failed = |id: &str| {
        after
            .table::<Points>()
            .get(&String::from(id))
            .unwrap()
            .failed
            .clone()
    };
    assert_eq!(
        failed("pnt_kept").as_deref(),
        Some("the worker that had it left the cluster before the point's state was kept"),
        "a point whose worker left is failed"
    );
    assert!(
        failed("pnt_lost").is_some(),
        "a point nothing can finish is failed"
    );
    assert_eq!(
        failed("pnt_failed").as_deref(),
        Some("its machine was removed"),
        "a point failed already keeps why"
    );
    assert_eq!(failed("pnt_000000"), None, "a ready point is not failed");
}

#[test]
fn settling_points_reads_the_points_not_ready_alone_however_many_are_ready() {
    let (few, many, after) = costs(settle_points);
    assert_eq!(
        few, many,
        "the same reads with a hundred times the points ready"
    );
    assert!(
        few.fits(13, 0),
        "{few:?}: no walk of the points or of what was taken"
    );
    assert!(
        after
            .table::<Points>()
            .get(&String::from("pnt_kept"))
            .unwrap()
            .ready
    );
    assert!(
        after
            .table::<crate::state::Disks>()
            .in_order()
            .next()
            .expect("the disk")
            .ready,
        "the disk of the point made ready is ready"
    );
}

#[test]
fn stopping_what_cannot_start_reads_its_points_alone_however_many_are_ready() {
    let (few, many, after) = costs(stop_unstartable);
    assert_eq!(
        few, many,
        "the same reads with a hundred times the points ready"
    );
    assert!(few.fits(6, 0), "{few:?}: no walk of the points");
    assert_eq!(
        crate::apply::held::machine(&after, 0).wanted(),
        Phase::Stopped
    );
}

#[test]
fn forgetting_who_holds_a_point_reads_those_points_alone_however_many_are_ready() {
    // From the fifth rules the pass reads only the holders and the points
    // the change wrote.
    let cost = |ready: u64| {
        let mut state = held(ready);
        state.set_rules(5);
        let _ = state.take_touched();
        for point in ["pnt_kept", "pnt_000000"] {
            let point = String::from(point);
            let Ok(_) = state.put::<crate::state::PointsOn>(crate::state::PointOn::new(
                point,
                String::from("worker-1"),
            ));
        }
        let cost = cost_of(|| pool::forget_point_on(&mut state));
        (cost, state)
    };
    let ((few, after), (many, _)) = (cost(1_000), cost(100_000));
    assert_eq!(
        few, many,
        "the same reads with a hundred times the points ready"
    );
    assert!(few.fits(5, 0), "{few:?}: no walk of the points");
    assert_eq!(
        after
            .table::<crate::state::PointsOn>()
            .in_order()
            .map(|on| on.point.as_str())
            .collect::<Vec<_>>(),
        ["pnt_kept"],
        "a ready point's holder is forgotten, an unready one's kept"
    );
}

#[test]
fn forgetting_what_was_taken_reads_what_has_no_point_alone_however_many_points_have_it() {
    let cost = |points: u64| {
        let ids: Vec<String> = (0..points).map(|at| format!("pnt_{at:06}")).collect();
        let mut state = holding(
            proto::State::default(),
            ids.iter()
                .map(|id| point(id, true, &id.replace("pnt", "dsk"))),
            ids.iter()
                .map(|id| taken(id))
                .chain([taken("mch_gone.hibernate.1"), taken("pnt_removed")]),
        );
        let cost = cost_of(|| pool::forget_taken(&mut state, &[]));
        let left: Vec<String> = state.derived().unpointed().alone().cloned().collect();
        (cost, left, state.table::<Taken>().len())
    };
    let ((few, left, held), (many, _, held_many)) = (cost(1_000), cost(100_000));
    assert_eq!(few, many, "the same reads with a hundred times the points");
    assert!(
        few.fits(8, 0),
        "{few:?}: no walk of the points or of what was taken"
    );
    assert!(left.is_empty(), "what nothing keeps is forgotten: {left:?}");
    assert_eq!((held, held_many), (1_000, 100_000));
}

#[test]
fn asking_whether_a_memory_layer_is_referred_to_reads_its_rows_alone_however_many_there_are() {
    let cost = |rows: u64| {
        let ids: Vec<String> = (0..rows).map(|at| format!("pnt_{at:06}")).collect();
        let state = holding(
            proto::State::default(),
            [],
            ids.iter().map(|id| proto::PointTaken {
                taken: Some(proto::Taken {
                    memory: vec![proto::MemoryRegion {
                        layers: vec![format!("mem_{id}")],
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..taken(id)
            }),
        );
        let layer = |name: &str| proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Memory(String::from(name))),
        };
        let mut said = (false, false);
        let cost = cost_of(|| {
            said = (
                pool::referenced(&state, &layer("mem_pnt_000000")),
                pool::referenced(&state, &layer("mem_nothing")),
            );
        });
        (cost, said)
    };
    let ((few, said), (many, said_many)) = (cost(1_000), cost(100_000));
    assert_eq!(few, many, "the same reads with a hundred times the rows");
    assert!(few.fits(4, 0), "{few:?}: no walk of what was taken");
    assert_eq!((said, said_many), ((true, false), (true, false)));
}
