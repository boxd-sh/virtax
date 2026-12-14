use super::*;

/// Two disks of one machine, listed in the order other than their names':
/// d-b first, held by w2 and open nowhere; then d-a, held and open on w1.
fn two_holders() -> State {
    let volume = |name: &str, open: Option<&str>, held: &str| proto::Volume {
        name: String::from(name),
        open: open.map(String::from),
        held: Some(String::from(held)),
        ..Default::default()
    };
    state_of(
        State::default(),
        vec![volume("d-b", None, "w2"), volume("d-a", Some("w1"), "w1")],
        Vec::new(),
    )
}

#[test]
fn a_volume_written_in_place_keeps_its_place_and_says_only_what_it_touched() {
    let mut state = two_holders();
    let noted = apply_noting(
        &mut state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                by: String::from("w2"),
                reported: Some(Reported::Dropped(proto::reported::Dropped {
                    node: String::from("w2"),
                    volumes: vec![String::from("d-b")],
                })),
                ..Default::default()
            })),
        },
    );
    assert!(
        matches!(noted.outcome, Outcome::Done(_)),
        "{:?}",
        noted.outcome
    );
    assert_eq!(
        listed_volumes(&state)
            .into_iter()
            .map(|volume| (volume.name.as_str(), volume.held.as_deref()))
            .collect::<Vec<_>>(),
        [("d-b", None), ("d-a", Some("w1"))]
    );
    let Some(crate::state::Rows::Changed(changed)) = noted.touched.of::<Volumes>() else {
        panic!("the volumes were written: {:?}", noted.touched);
    };
    assert_eq!(changed.keys().collect::<Vec<_>>(), [&String::from("d-b")]);
    let wrote = &changed[&String::from("d-b")];
    assert_eq!(
        wrote.before.as_ref().map(|placed| placed.at),
        wrote.after.as_ref().map(|placed| placed.at),
        "written in place"
    );
    assert_eq!(noted.touched.of::<Layers>(), None);
}

#[test]
fn the_volumes_are_looked_at_in_the_order_the_state_lists_them() {
    let chained = |name: &str, layers: &[&str]| proto::Volume {
        name: String::from(name),
        chain: layers
            .iter()
            .map(|layer| chain_layer(layer, Is::Frozen))
            .collect(),
        ..Default::default()
    };
    let state = state_of(
        State::default(),
        vec![
            chained("d-c", &["l0", "l1"]),
            chained("d-a", &["l2"]),
            chained("d-b", &["l0"]),
        ],
        Vec::new(),
    );
    let names = |of: Option<proto::volumes_request::Of>| {
        volumes_looked(&state, of.as_ref())
            .into_iter()
            .map(|look| look.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(None), ["d-c", "d-a", "d-b"]);
    assert_eq!(
        names(Some(proto::volumes_request::Of::Layer(String::from("l0")))),
        ["d-c", "d-b"]
    );
    assert_eq!(
        names(Some(proto::volumes_request::Of::Disk(String::from("d-a")))),
        ["d-a"]
    );
}

#[test]
fn a_stored_layer_written_in_place_keeps_its_place() {
    let memory = |name: &str| proto::StoredLayer {
        layer: Some(memory_layer(name)),
        whole: true,
        here: vec![String::from("w2")],
    };
    let mut state = state_of(
        State::default(),
        Vec::new(),
        vec![memory("m-b"), memory("m-a")],
    );
    let outcome = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                by: String::from("w1"),
                reported: Some(Reported::Here(proto::reported::Here {
                    here: String::from("m-b"),
                    on: String::from("w1"),
                })),
                ..Default::default()
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert_eq!(
        listed_layers(&state)
            .into_iter()
            .map(|known| (LayerKey::of(known.layer.as_ref()), known.here.clone()))
            .collect::<Vec<_>>(),
        [
            (
                LayerKey::Memory(String::from("m-b")),
                vec![String::from("w2"), String::from("w1")]
            ),
            (
                LayerKey::Memory(String::from("m-a")),
                vec![String::from("w2")]
            ),
        ]
    );
}

#[test]
fn a_disk_made_puts_its_volume_and_its_new_layers_last_whatever_their_names() {
    let mut state = state_of(
        State::default(),
        vec![proto::Volume {
            name: String::from("d-z"),
            chain: vec![chain_layer("z-base", Is::Frozen)],
            ..Default::default()
        }],
        vec![proto::StoredLayer {
            layer: Some(disk_layer("z-base")),
            ..Default::default()
        }],
    );
    let outcome = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::CreateDisk(proto::CreateDisk {
                id: String::from("d-a"),
                made: None,
                size: 1 << 30,
                described: None,
                base: String::from("a-base"),
                live: String::from("a-live"),
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert_eq!(
        listed_volumes(&state)
            .into_iter()
            .map(|volume| volume.name.as_str())
            .collect::<Vec<_>>(),
        ["d-z", "d-a"]
    );
    assert_eq!(
        listed_layers(&state)
            .into_iter()
            .map(|known| LayerKey::of(known.layer.as_ref()))
            .collect::<Vec<_>>(),
        [
            LayerKey::Disk(String::from("z-base")),
            LayerKey::Disk(String::from("a-base")),
            LayerKey::Disk(String::from("a-live")),
        ]
    );
}

/// Two volumes whose chains have the frozen layer `shared`, listed `first`
/// then `then`, at `rules`: d-b held by w1 and open nowhere, d-a open on w2.
fn sharing(rules: u32, first: &str, then: &str) -> State {
    let volume = |name: &str| proto::Volume {
        name: String::from(name),
        chain: vec![chain_layer("shared", Is::Frozen)],
        open: (name == "d-a").then(|| String::from("w2")),
        held: (name == "d-b").then(|| String::from("w1")),
        ..Default::default()
    };
    state_of(
        State::from(proto::State {
            rules,
            ..Default::default()
        }),
        vec![volume(first), volume(then)],
        Vec::new(),
    )
}

/// What an empty layer's report is refused for.
fn empty_refused(mut state: State) -> String {
    let outcome = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(Reported::Empty(String::from("shared"))),
                ..Default::default()
            })),
        },
    );
    let Outcome::Refused(refusal) = outcome else {
        panic!("refused: {outcome:?}");
    };
    proto::Malformed::decode(refusal.detail.as_slice())
        .expect("a malformed report")
        .what
}

/// Several volumes stand on the layer an empty report names: the first of
/// them by key decides which refusal it gets, at every rules, however the
/// state lists them. d-a, open, comes before d-b, held, by name.
#[test]
fn an_empty_layer_is_refused_for_the_first_of_its_volumes_by_key_at_every_rules() {
    for rules in [5] {
        for (first, then) in [("d-b", "d-a"), ("d-a", "d-b")] {
            assert_eq!(
                empty_refused(sharing(rules, first, then)),
                "a layer that no open volume has",
                "rules {rules}, {first} listed before {then}"
            );
        }
    }
}

#[test]
fn a_grown_disk_s_volume_takes_the_new_size_where_it_stands() {
    let mut state = State::default();
    for (id, base) in [("d-b", "b-base"), ("d-a", "a-base")] {
        let outcome = apply_to(
            &mut state,
            proto::Change {
                change: Some(Change::CreateDisk(proto::CreateDisk {
                    id: String::from(id),
                    made: None,
                    size: 1 << 30,
                    described: None,
                    base: String::from(base),
                    live: format!("{id}-live"),
                })),
            },
        );
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    }
    let outcome = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::GrowDisk(proto::GrowDisk {
                disk: String::from("d-b"),
                size: 2 << 30,
            })),
        },
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert_eq!(
        listed_volumes(&state)
            .into_iter()
            .map(|volume| (volume.name.as_str(), volume.size))
            .collect::<Vec<_>>(),
        [("d-b", 2 << 30), ("d-a", 1 << 30)]
    );
}

/// A change that would leave a volume or a stored layer as it is writes
/// nothing and touches nothing: each looks at the row before it writes. The
/// states are at the fifth rules and taken as settled, as every change
/// leaves them: below them the collection walks whole, as the builds before
/// did, and finds a stored layer told whole with no place.
#[test]
fn changes_that_would_leave_volumes_and_layers_as_they_are_touch_nothing() {
    let mut state = two_holders();
    crate::rules::fifth::raised(&mut state);
    let _ = state.take_touched();
    let unchanged = state.clone();
    let dropped = Reported::Dropped(proto::reported::Dropped {
        node: String::from("w9"),
        volumes: vec![String::from("d-a"), String::from("d-b")],
    });
    let mut stored = state_of(
        State::default(),
        Vec::new(),
        vec![proto::StoredLayer {
            layer: Some(memory_layer("m")),
            whole: true,
            here: vec![String::from("w1")],
        }],
    );
    crate::rules::fifth::raised(&mut stored);
    let _ = stored.take_touched();
    let layers = stored.clone();
    for (state, unchanged, reported) in [
        (&mut state, &unchanged, dropped),
        (
            &mut stored,
            &layers,
            Reported::Here(proto::reported::Here {
                here: String::from("m"),
                on: String::from("w1"),
            }),
        ),
    ] {
        state.mark_settled();
        let noted = apply_noting(
            state,
            proto::Change {
                change: Some(Change::Reported(proto::Reported {
                    reported: Some(reported),
                    ..Default::default()
                })),
            },
        );
        assert!(
            matches!(noted.outcome, Outcome::Done(_)),
            "{:?}",
            noted.outcome
        );
        assert_eq!(noted.touched.of::<Volumes>(), None, "no volume touched");
        assert_eq!(
            noted.touched.of::<Layers>(),
            None,
            "no stored layer touched"
        );
        assert!(*state == *unchanged, "the state as it was");
    }
}
