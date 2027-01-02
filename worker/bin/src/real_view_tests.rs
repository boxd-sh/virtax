//! A view followed by what the changes touched is the view made whole of
//! the same state, change after change.

use virtax_cluster::state::Touched;

use super::*;

fn fitted() -> Fitted {
    Fitted {
        kernel: PathBuf::from("/kernel"),
        command_line: String::new(),
        firmware: None,
        inside: None,
        kek: None,
    }
}

fn placed(id: &str, from: Option<&str>) -> cluster::Placed {
    cluster::Placed {
        id: id.into(),
        on: Some("worker-0".into()),
        from: from.map(String::from),
        ..Default::default()
    }
}

fn volume(name: &str, frozen: &[&str], live: &str) -> cluster::Volume {
    let link = |layer: &str, is: chain_layer::Is| ChainLayer {
        layer: layer.into(),
        is: is.into(),
    };
    cluster::Volume {
        name: name.into(),
        size: 64 << 20,
        chain: frozen
            .iter()
            .map(|layer| link(layer, chain_layer::Is::Frozen))
            .chain(std::iter::once(link(live, chain_layer::Is::Live)))
            .collect(),
        ..Default::default()
    }
}

fn held(on: &str, at: u64, by: &str, layer: &str) -> cluster::Segment {
    cluster::Segment {
        on: on.into(),
        at,
        r#use: Some(segment::Use::Held(segment::Held {
            by: by.into(),
            layer: Some(cluster::StoredLayerName {
                name: Some(stored_layer_name::Name::Disk(layer.into())),
            }),
            ..Default::default()
        })),
    }
}

/// One write to a copy of `state`, and what it touched.
fn written(state: &Agreed, write: impl FnOnce(&mut Agreed)) -> (Agreed, Touched) {
    let mut next = state.clone();
    write(&mut next);
    let touched = next.take_touched();
    (next, touched)
}

/// The follower's view of each state in turn, followed from the one before,
/// against the view made whole of it.
fn follows_as_made_whole(states: Vec<(Agreed, Touched)>) {
    let fitted = fitted();
    let finish = |_: &Agreed, _: &mut State, _: &BTreeMap<VolumeName, state::Making>| {};
    let mut states = states.into_iter();
    let (first, _) = states.next().expect("a first state");
    let mut follower = Follower::whole(
        Arc::new(first),
        virtax_cluster::lineage::Lineage::alone().version,
        &fitted,
        &finish,
    );
    for (at, (state, touched)) in states.enumerate() {
        let since = Since::of([Arc::new(touched)]);
        let version = virtax_cluster::lineage::Lineage::alone().version;
        let state = Arc::new(state);
        assert!(
            follower.follow(Arc::clone(&state), version, &since, &fitted, &finish),
            "change {at} is followed, not made whole"
        );
        let mut whole = from_cluster(&state, &fitted);
        whole.making.clear();
        assert_eq!(
            *follower.view(),
            whole,
            "the view followed through change {at} is the view made whole"
        );
    }
}

#[test]
fn a_view_followed_through_machines_volumes_and_their_places_is_the_view_made_whole() {
    let mut start = Agreed::default();
    for row in [volume("d-a", &["a-0"], "a-1"), volume("d-b", &[], "b-0")] {
        let Ok(_) = start.put::<virtax_cluster::state::Volumes>(row);
    }
    for row in [placed("m-1", None), placed("m-2", Some("m-1.p"))] {
        let Ok(_) = start.put::<virtax_cluster::state::Machines>(row);
    }
    start.list_places_anew([
        held("pool-1", 0, "worker-0", "a-1"),
        held("pool-1", 1, "worker-1", "a-2"),
        held("pool-1", 0, "worker-1", "b-0"),
    ]);
    let _ = start.take_touched();
    let mut states = vec![(start.clone(), Touched::default())];
    let steps: Vec<Step<'_>> = vec![
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Machines>(placed("m-3", None));
        }),
        Box::new(|state| {
            let Ok(_) =
                state.put::<virtax_cluster::state::Volumes>(volume("d-a", &["a-0", "a-1"], "a-2"));
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Volumes>(volume("d-c", &["b-0"], "c-0"));
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Machines>(placed("m-4", Some("m-1.p")));
        }),
        Box::new(|state| {
            state.delete::<virtax_cluster::state::Machines>(&String::from("m-2"));
        }),
        Box::new(|state| {
            state.delete::<virtax_cluster::state::Volumes>(&String::from("d-b"));
        }),
    ];
    let mut last = start;
    for step in steps {
        let (next, touched) = written(&last, |state| step(state));
        states.push((next.clone(), touched));
        last = next;
    }
    follows_as_made_whole(states);
}

#[test]
fn a_view_does_not_follow_a_kind_taken_in_whole() {
    let fitted = fitted();
    let finish = |_: &Agreed, _: &mut State, _: &BTreeMap<VolumeName, state::Making>| {};
    let state = Arc::new(Agreed::default());
    let mut follower = Follower::whole(
        Arc::clone(&state),
        virtax_cluster::lineage::Lineage::alone().version,
        &fitted,
        &finish,
    );
    let mut whole = Agreed::decode(&[]).expect("a state read in whole");
    let since = Since::of([Arc::new(whole.take_touched())]);
    assert!(
        !follower.follow(
            Arc::new(whole),
            virtax_cluster::lineage::Lineage::alone().version,
            &since,
            &fitted,
            &finish,
        ),
        "a state taken in whole is made whole"
    );
}

#[test]
fn from_the_fifth_rules_a_view_follows_the_volumes_of_a_layer_in_the_order_of_their_keys() {
    let mut start = Agreed::default();
    virtax_cluster::rules::fifth::raised(&mut start);
    let _ = start.take_touched();
    let mut states = vec![(start.clone(), Touched::default())];
    let (next, touched) = written(&start, |state| {
        let Ok(_) = state.put::<virtax_cluster::state::Volumes>(volume("d-b", &[], "x"));
    });
    states.push((next.clone(), touched));
    let (last, touched) = written(&next, |state| {
        let Ok(_) = state.put::<virtax_cluster::state::Volumes>(volume("d-a", &["x"], "y"));
    });
    states.push((last, touched));
    follows_as_made_whole(states);
}

/// One write a test makes to a state.
type Step<'a> = Box<dyn Fn(&mut Agreed) + 'a>;

/// `start` and each of `steps` written on the state before it, in turn.
fn stepped(start: Agreed, steps: Vec<Step<'_>>) -> Vec<(Agreed, Touched)> {
    let mut states = vec![(start.clone(), Touched::default())];
    let mut last = start;
    for step in steps {
        let (next, touched) = written(&last, |state| step(state));
        states.push((next.clone(), touched));
        last = next;
    }
    states
}

fn raised() -> Agreed {
    let mut state = Agreed::default();
    virtax_cluster::rules::fifth::raised(&mut state);
    let _ = state.take_touched();
    state
}

fn taken_memory(point: &str, size: u64, layer: &str) -> cluster::PointTaken {
    cluster::PointTaken {
        point: point.into(),
        taken: Some(cluster::Taken {
            memory: vec![cluster::MemoryRegion {
                at: 0,
                size,
                layers: vec![layer.into()],
            }],
            disks: Vec::new(),
        }),
        ..Default::default()
    }
}

fn machine_region(machine: &str, size: u64, layer: &str) -> virtax_cluster::state::Region {
    virtax_cluster::state::Region {
        ordinal: 0,
        region: cluster::MachineRegion {
            machine: machine.into(),
            at: 0,
            size,
            layers: vec![layer.into()],
        },
    }
}

fn stored_memory(state: &mut Agreed, layer: &str) {
    let Ok(_) = state.put::<virtax_cluster::state::Layers>(cluster::StoredLayer {
        layer: Some(cluster::StoredLayerName {
            name: Some(stored_layer_name::Name::Memory(layer.into())),
        }),
        ..Default::default()
    });
}

/// Put pnt_b and then pnt_a, the taken rows give a memory layer the size of
/// the last by key, pnt_b's.
#[test]
fn from_the_fifth_rules_a_view_follows_a_memory_layer_s_size_through_the_taken_rows_in_key_order() {
    let steps: Vec<Step<'_>> = vec![
        Box::new(|state| stored_memory(state, "mem_x")),
        Box::new(|state| {
            let Ok(_) = state.put::<PointsTaken>(taken_memory("pnt_b", 10 << 20, "mem_x"));
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<PointsTaken>(taken_memory("pnt_a", 20 << 20, "mem_x"));
        }),
    ];
    follows_as_made_whole(stepped(raised(), steps));
}

/// With a taken row naming the layer, regions put for m-b and then m-a give
/// it the size of the last region by key, m-b's: a region's size comes
/// after every taken row's.
#[test]
fn from_the_fifth_rules_a_view_follows_a_memory_layer_s_size_through_the_regions_in_key_order() {
    let mut start = raised();
    stored_memory(&mut start, "mem_x");
    let Ok(_) = start.put::<PointsTaken>(taken_memory("pnt_a", 20 << 20, "mem_x"));
    let _ = start.take_touched();
    let steps: Vec<Step<'_>> = vec![
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Regions>(machine_region(
                "m-b",
                30 << 20,
                "mem_x",
            ));
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Regions>(machine_region(
                "m-a",
                40 << 20,
                "mem_x",
            ));
        }),
    ];
    follows_as_made_whole(stepped(start, steps));
}

/// m-b, made before the raise, is numbered first at it; m-a, put after,
/// stands at the first place of a table whose places begin again. The point
/// both start from is tied to m-b, the first in the cluster's taken order.
#[test]
fn from_the_fifth_rules_a_view_ties_a_taken_point_to_its_machine_in_the_taken_order() {
    let mut start = Agreed::default();
    let Ok(_) = start.put::<virtax_cluster::state::Machines>(placed("m-b", Some("m-0.p")));
    virtax_cluster::rules::fifth::raised(&mut start);
    let _ = start.take_touched();
    let steps: Vec<Step<'_>> = vec![
        Box::new(|state| {
            let Ok(_) = state.put::<PointsTaken>(cluster::PointTaken {
                point: "m-0.p".into(),
                machine: "m-0".into(),
                ..Default::default()
            });
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Machines>(placed("m-a", Some("m-0.p")));
        }),
    ];
    let states = stepped(start, steps);
    let (last, _) = states.last().expect("a last state");
    let whole = from_cluster(last, &fitted());
    assert_eq!(
        whole.points[&PointId::from("m-0.p")].of,
        "m-b".into(),
        "the whole view ties the point to the machine numbered first"
    );
    follows_as_made_whole(states);
}

fn claimed(into: &str, run: &[&str], by: &str) -> cluster::Claimed {
    cluster::Claimed {
        into: into.into(),
        run: run.iter().map(|layer| String::from(*layer)).collect(),
        by: by.into(),
    }
}

/// From rules 17 the view carries the merges claimed in the record, followed
/// as made whole: a claim taken, another, one ended.
#[test]
fn a_view_followed_through_claims_of_merges_is_the_view_made_whole() {
    let mut start = Agreed::default();
    let Ok(_) = start.put::<virtax_cluster::state::Volumes>(volume("d-a", &["a-0", "a-1"], "a-2"));
    let _ = start.take_touched();
    let mut states = vec![(start.clone(), Touched::default())];
    let steps: Vec<Step<'_>> = vec![
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Mergings>(claimed(
                "a.m1",
                &["a-0", "a-1"],
                "worker-0",
            ));
        }),
        Box::new(|state| {
            let Ok(_) = state.put::<virtax_cluster::state::Mergings>(claimed(
                "b.m1",
                &["b-0", "b-1"],
                "worker-1",
            ));
        }),
        Box::new(|state| {
            state.delete::<virtax_cluster::state::Mergings>(&String::from("a.m1"));
        }),
    ];
    let mut last = start;
    for step in steps {
        let (next, touched) = written(&last, |state| step(state));
        states.push((next.clone(), touched));
        last = next;
    }
    let whole = from_cluster(&last, &fitted());
    assert_eq!(
        whole
            .claims
            .keys()
            .map(|into| into.0.clone())
            .collect::<Vec<_>>(),
        ["b.m1"],
        "the view made whole carries the claims"
    );
    follows_as_made_whole(states);
}

/// A view is not followed through a take in whole of the rows a merge kept
/// or of the claims: either read as touching nothing would keep what the
/// view had of them. It is made whole, as for any kind it reads taken in
/// whole.
#[test]
fn a_view_is_made_whole_through_a_take_in_whole_of_the_rows_a_merge_kept_or_of_the_claims() {
    let fitted = fitted();
    let finish = |_: &Agreed, _: &mut State, _: &BTreeMap<VolumeName, state::Making>| {};
    let mut state = Agreed::default();
    let Ok(_) = state.put::<virtax_cluster::state::Replacements>(cluster::Replaced {
        into: "a.m1".into(),
        run: vec!["a-0".into(), "a-1".into()],
        readers: vec!["worker-0".into()],
    });
    let Ok(_) =
        state.put::<virtax_cluster::state::Mergings>(claimed("b.m1", &["b-0", "b-1"], "worker-0"));
    let _ = state.take_touched();
    for touched in [
        Touched::taken_in_whole::<virtax_cluster::state::Replacements>(),
        Touched::taken_in_whole::<virtax_cluster::state::Mergings>(),
    ] {
        let mut follower = Follower::whole(
            Arc::new(Agreed::default()),
            virtax_cluster::lineage::Lineage::alone().version,
            &fitted,
            &finish,
        );
        let since = Since::of([Arc::new(touched)]);
        assert!(
            !follower.follow(
                Arc::new(state.clone()),
                virtax_cluster::lineage::Lineage::alone().version,
                &since,
                &fitted,
                &finish,
            ),
            "a take in whole of the merges' rows or claims is made whole, not followed"
        );
    }
    let whole = from_cluster(&state, &fitted);
    assert_eq!(whole.replaced.len(), 1);
    assert_eq!(whole.claims.len(), 1);
}
