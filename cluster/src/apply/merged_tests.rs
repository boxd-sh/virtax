use super::super::*;
use crate::state::{Machines, Replacements};
use proto::stored_layer_name::Name;
use std::sync::atomic::{AtomicU64, Ordering};

/// Every report of these tests is numbered after the last, so that none is
/// taken for one said already.
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn report(state: &mut State, by: &str, reported: Option<Reported>) -> Outcome {
    report_at(
        state,
        by,
        reported,
        SEQUENCE.fetch_add(1, Ordering::Relaxed),
    )
}

fn report_at(state: &mut State, by: &str, reported: Option<Reported>, sequence: u64) -> Outcome {
    apply_to(
        state,
        change(Change::Reported(proto::Reported {
            reported,
            by: String::from(by),
            sequence,
            ..Default::default()
        })),
    )
}

fn noted_by(state: &mut State, by: &str, reported: Reported) {
    match report(state, by, Some(reported)) {
        Outcome::Done(_) => {}
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn named(layer: &str) -> Option<proto::StoredLayerName> {
    Some(proto::StoredLayerName {
        name: Some(Name::Disk(String::from(layer))),
    })
}

/// A place of the pool at `at`, held by `by` for `layer`.
fn grant(state: &mut State, by: &str, at: u64, layer: &str) {
    noted_by(
        state,
        by,
        Reported::Granted(proto::reported::Granted {
            runs: Vec::new(),
            granted: Some(proto::Segment {
                on: String::from("pool-a"),
                at,
                r#use: None,
            }),
            to: named(layer),
            by: String::from(by),
            also: Vec::new(),
        }),
    );
}

fn frozen(layer: &str) -> proto::ChainLayer {
    chain_layer(layer, Is::Frozen)
}

fn live(layer: &str) -> proto::ChainLayer {
    chain_layer(layer, Is::Live)
}

/// The volume `name` with `chain`, open and held on `on` when given.
fn put_volume(state: &mut State, name: &str, chain: Vec<proto::ChainLayer>, on: Option<&str>) {
    let Ok(_) = state.put::<Volumes>(proto::Volume {
        name: String::from(name),
        size: 1 << 30,
        chain,
        open: on.map(String::from),
        held: on.map(String::from),
        ..Default::default()
    });
}

/// Machine `id` running, as wanted, on `on` over its disk `disk`.
fn running(state: &mut State, id: &str, disk: &str, on: &str) {
    let Ok(_) = state.put::<Machines>(proto::Placed {
        id: String::from(id),
        on: Some(String::from(on)),
        phase: Phase::Running as i32,
        wanted: Phase::Running as i32,
        shape: Some(model::Shape {
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: String::from("root"),
                    disk: String::from(disk),
                    mount_at: None,
                })),
            }],
            ..Default::default()
        }),
        ..Default::default()
    });
}

const LAYERS: [&str; 4] = ["a", "b", "c", "d"];

/// Workers w1 and w2 at the seventeenth rules; frozen layers a, b, c and d,
/// each whole in one place of the pool (a at 0, b at 1, and on); disk D,
/// whose chain is them and its live layer, open on w1, where machine m1 runs
/// over it as wanted.
fn cluster() -> State {
    let mut state = State::from(proto::State {
        rules: crate::rules::SEVENTEENTH,
        ..Default::default()
    });
    for (name, at) in [("w1", "10.0.0.1"), ("w2", "10.0.0.2")] {
        match apply_to(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from(name),
                at: String::from(at),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(proto::Applies {
                    from: 5,
                    to: crate::rules::SEVENTEENTH,
                }),
                has: Some(virtax_machine::proto::Has {
                    architecture: virtax_machine::proto::Architecture::X8664 as i32,
                    interrupt_controllers: Vec::new(),
                }),
            })),
        ) {
            Outcome::Done(_) => {}
            Outcome::Refused(refusal) => panic!("{name} joins: {refusal:?}"),
        }
    }
    let mut chain: Vec<proto::ChainLayer> = LAYERS.iter().map(|layer| frozen(layer)).collect();
    chain.push(live("D-live"));
    put_volume(&mut state, "D", chain, Some("w1"));
    for (at, layer) in (0..).zip(LAYERS) {
        grant(&mut state, "w1", at, layer);
        noted_by(&mut state, "w1", Reported::Whole(named(layer).unwrap()));
    }
    running(&mut state, "m1", "D", "w1");
    state
}

/// The word that `run` was merged into `into`, made by `by` in a place it
/// was granted for it at `at`.
fn merge(state: &mut State, by: &str, run: &[&str], into: &str, at: u64) -> Outcome {
    grant(state, by, at, into);
    merged_only(state, by, run, into, at)
}

/// [`merge`] with the place already granted, or not: claimed first, the
/// claim's outcome answered when it is refused.
fn merged_only(state: &mut State, by: &str, run: &[&str], into: &str, at: u64) -> Outcome {
    if let refused @ Outcome::Refused(_) = claim(state, by, run, into) {
        return refused;
    }
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    merged_at(state, by, run, into, at, sequence)
}

/// `by`'s claim of a merge of `run` into `into`.
fn claim(state: &mut State, by: &str, run: &[&str], into: &str) -> Outcome {
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    claim_at(state, by, run, into, sequence)
}

fn claim_at(state: &mut State, by: &str, run: &[&str], into: &str, sequence: u64) -> Outcome {
    report_at(
        state,
        by,
        Some(Reported::Merging(proto::Merging {
            run: run.iter().map(|layer| String::from(*layer)).collect(),
            into: String::from(into),
        })),
        sequence,
    )
}

fn claims(state: &State) -> Vec<(String, String)> {
    state
        .table::<crate::state::Mergings>()
        .in_order()
        .map(|claim| (claim.into.clone(), claim.by.clone()))
        .collect()
}

fn merged_at(
    state: &mut State,
    by: &str,
    run: &[&str],
    into: &str,
    at: u64,
    sequence: u64,
) -> Outcome {
    report_at(
        state,
        by,
        Some(Reported::Merged(proto::Merged {
            run: run.iter().map(|layer| String::from(*layer)).collect(),
            into: String::from(into),
            places: Some(proto::Places {
                places: vec![proto::SegmentAt {
                    on: String::from("pool-a"),
                    at,
                }],
            }),
        })),
        sequence,
    )
}

fn taken(outcome: Outcome) {
    if let Outcome::Refused(refusal) = outcome {
        panic!("refused: {refusal:?}");
    }
}

fn chain_of(state: &State, volume: &str) -> Vec<String> {
    crate::apply::volume(state, volume)
        .map(|volume| {
            volume
                .chain
                .iter()
                .map(|layer| layer.layer.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn readers(state: &State, into: &str) -> Option<Vec<String>> {
    state
        .table::<Replacements>()
        .get(&String::from(into))
        .map(|row| row.readers.clone())
}

fn in_the_pool(state: &State, layer: &str) -> bool {
    pool::has_segments(state, &disk_layer(layer))
}

/// A merge that `state` refuses, at its claim or at the word that it
/// merged under the claim, changing no more of it than a report of nothing
/// from the same worker changes.
fn refused_changing_nothing(state: &State, by: &str, run: &[&str], into: &str, at: u64) {
    let mut merged = state.clone();
    grant(&mut merged, by, at, into);
    let mut twin = merged.clone();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    if let Outcome::Refused(_) = claim_at(&mut merged, by, run, into, sequence) {
        assert!(matches!(
            report_at(&mut twin, by, None, sequence),
            Outcome::Refused(_)
        ));
        assert_eq!(
            merged.encode(),
            twin.encode(),
            "the refused claim of {run:?} changes nothing"
        );
        return;
    }
    let mut twin = merged.clone();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    assert!(
        matches!(
            merged_at(&mut merged, by, run, into, at, sequence),
            Outcome::Refused(_)
        ),
        "the merge of {run:?} is refused"
    );
    assert!(matches!(
        report_at(&mut twin, by, None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        merged.encode(),
        twin.encode(),
        "the refused merge of {run:?} changes nothing"
    );
}

#[test]
fn below_the_seventeenth_rules_a_merge_and_its_let_go_are_refused_as_reports_of_nothing() {
    let mut state = State::from(proto::State {
        rules: crate::rules::SIXTEENTH,
        ..Default::default()
    });
    let mut twin = state.clone();
    for reported in [
        Reported::Merged(proto::Merged {
            run: vec![String::from("a"), String::from("b")],
            into: String::from("m"),
            places: Some(proto::Places::default()),
        }),
        Reported::LetGo(String::from("m")),
    ] {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        assert!(matches!(
            report_at(&mut state, "w1", Some(reported), sequence),
            Outcome::Refused(_)
        ));
        assert!(matches!(
            report_at(&mut twin, "w1", None, sequence),
            Outcome::Refused(_)
        ));
        assert_eq!(state.encode(), twin.encode());
    }
}

#[test]
fn a_running_disk_and_its_newest_points_disk_merge_under_the_points_top_and_over_it_never_across() {
    let mut state = cluster();
    put_volume(&mut state, "P", vec![frozen("a"), frozen("b")], None);
    refused_changing_nothing(&state, "w1", &["b", "c"], "bc", 10);
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    assert_eq!(chain_of(&state, "D"), ["ab", "c", "d", "D-live"]);
    assert_eq!(
        chain_of(&state, "P"),
        ["ab"],
        "the point reads what it read"
    );
    assert_eq!(readers(&state, "ab"), Some(vec![String::from("w1")]));
    taken(merge(&mut state, "w1", &["c", "d"], "cd", 11));
    assert_eq!(chain_of(&state, "D"), ["ab", "cd", "D-live"]);
    assert_eq!(chain_of(&state, "P"), ["ab"]);
    refused_changing_nothing(&state, "w1", &["ab", "cd"], "abcd", 12);
}

#[test]
fn a_hibernated_and_woken_disk_named_by_nothing_else_merges_whole_and_its_places_go_at_the_let_go()
{
    let mut state = cluster();
    taken(merge(&mut state, "w1", &LAYERS, "abcd", 10));
    assert_eq!(chain_of(&state, "D"), ["abcd", "D-live"]);
    assert!(
        LAYERS.iter().all(|layer| in_the_pool(&state, layer)),
        "the replaced layers stay while their reader has not let them go"
    );
    assert!(in_the_pool(&state, "abcd"));
    assert!(whole_layer(&state, &disk_layer("abcd")));
    noted_by(&mut state, "w1", Reported::LetGo(String::from("abcd")));
    assert_eq!(readers(&state, "abcd"), None);
    assert!(
        LAYERS.iter().all(|layer| !in_the_pool(&state, layer)),
        "their places are given back at the last reader's word"
    );
    assert!(in_the_pool(&state, "abcd"), "the merged layer stays");
    let before = state.encode();
    noted_by(&mut state, "w1", Reported::LetGo(String::from("abcd")));
    let mut twin = state.clone();
    assert!(matches!(report(&mut twin, "w1", None), Outcome::Refused(_)));
    assert_eq!(
        state.table::<Replacements>().in_order().count(),
        0,
        "said again, it finds no row"
    );
    drop(before);
}

#[test]
fn a_copy_open_on_another_worker_is_rewritten_too_and_its_worker_is_a_reader_waited_for() {
    let mut state = cluster();
    put_volume(
        &mut state,
        "C",
        vec![frozen("a"), frozen("b"), frozen("c"), live("C-live")],
        Some("w2"),
    );
    running(&mut state, "m2", "C", "w2");
    refused_changing_nothing(&state, "w1", &["c", "d"], "cd", 10);
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    assert_eq!(chain_of(&state, "C"), ["ab", "c", "C-live"]);
    assert_eq!(chain_of(&state, "D"), ["ab", "c", "d", "D-live"]);
    assert_eq!(
        readers(&state, "ab"),
        Some(vec![String::from("w1"), String::from("w2")])
    );
    noted_by(&mut state, "w1", Reported::LetGo(String::from("ab")));
    assert!(
        in_the_pool(&state, "a") && in_the_pool(&state, "b"),
        "w2 may still read them"
    );
    noted_by(&mut state, "w2", Reported::LetGo(String::from("ab")));
    assert!(!in_the_pool(&state, "a") && !in_the_pool(&state, "b"));
}

#[test]
fn a_reader_that_left_the_cluster_is_waited_for_no_more() {
    let mut state = cluster();
    put_volume(
        &mut state,
        "C",
        vec![frozen("a"), frozen("b"), live("C-live")],
        Some("w2"),
    );
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    noted_by(&mut state, "w1", Reported::LetGo(String::from("ab")));
    merged::worker_left(&mut state, "w2");
    assert_eq!(readers(&state, "ab"), None);
}

/// A give-back frees only places still held, never one sealed: a merge
/// told merged and then forgotten by its storage server, which asked for
/// the merged layer's places while they were held and gave them back, leaves
/// the layer whole in its places whatever order the words come in, the
/// chains naming it; and so does any layer told whole.
#[test]
fn a_give_back_after_a_merge_or_a_whole_frees_nothing_of_the_layer() {
    let mut state = cluster();
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    let place = |state: &State, at: u64| {
        state
            .segments()
            .at("pool-a", at)
            .and_then(|(_, segment)| segment.r#use.clone())
    };
    let give_back = |state: &mut State, layer: &str, at: u64| {
        noted_by(
            state,
            "w1",
            Reported::GivenBack(proto::reported::GivenBack {
                layer: named(layer),
                segments: vec![proto::SegmentAt {
                    on: String::from("pool-a"),
                    at,
                }],
                node: String::from("w1"),
                runs: Vec::new(),
            }),
        );
    };
    let sealed_for_ab = place(&state, 10);
    assert!(matches!(
        sealed_for_ab,
        Some(proto::segment::Use::Sealed(_))
    ));
    give_back(&mut state, "ab", 10);
    assert_eq!(
        place(&state, 10),
        sealed_for_ab,
        "the merged layer's place stays sealed"
    );
    assert_eq!(chain_of(&state, "D"), ["ab", "c", "d", "D-live"]);
    assert!(whole_layer(&state, &disk_layer("ab")));
    assert!(in_the_pool(&state, "ab"));

    // The other order: a give-back of the merged layer's place before the
    // word that it merged came, and the merge is refused, as its place is
    // held by its reporter for it no more.
    let mut first = cluster();
    grant(&mut first, "w1", 11, "cd");
    give_back(&mut first, "cd", 11);
    assert!(matches!(
        place(&first, 11),
        None | Some(proto::segment::Use::Free(_))
    ));
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut twin = first.clone();
    assert!(matches!(
        merged_at(&mut first, "w1", &["c", "d"], "cd", 11, sequence),
        Outcome::Refused(_)
    ));
    assert!(matches!(
        report_at(&mut twin, "w1", None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        first.encode(),
        twin.encode(),
        "a merge whose place was given back first is refused, changing nothing"
    );

    let sealed_for_c = place(&state, 2);
    assert!(matches!(sealed_for_c, Some(proto::segment::Use::Sealed(_))));
    give_back(&mut state, "c", 2);
    assert_eq!(
        place(&state, 2),
        sealed_for_c,
        "a layer told whole keeps its place"
    );
    assert!(whole_layer(&state, &disk_layer("c")));
}

#[test]
fn a_top_a_worker_names_from_before_it_went_over_is_read_as_the_merged_layer_while_the_row_stands()
{
    let mut state = cluster();
    taken(merge(&mut state, "w1", &["c", "d"], "cd", 10));
    assert_eq!(merged::read_as_merged(&state, "d"), "cd");
    assert_eq!(merged::read_as_merged(&state, "c"), "c");
    assert_eq!(merged::read_as_merged(&state, "b"), "b");
    noted_by(&mut state, "w1", Reported::LetGo(String::from("cd")));
    assert_eq!(merged::read_as_merged(&state, "d"), "d");
}

#[test]
fn a_merge_is_refused_changing_nothing_as_the_rule_says() {
    let state = cluster();
    refused_changing_nothing(&state, "w1", &["a"], "m", 10);
    refused_changing_nothing(&state, "w1", &["a", "a"], "m", 10);
    refused_changing_nothing(&state, "w1", &["a", "b"], "a", 10);
    refused_changing_nothing(&state, "w1", &["a", "c"], "m", 10);
    refused_changing_nothing(&state, "w1", &["b", "a"], "m", 10);
    refused_changing_nothing(&state, "w1", &["d", "D-live"], "m", 10);
    refused_changing_nothing(&state, "w1", &["a", "gone"], "m", 10);
    refused_changing_nothing(&state, "w2", &["a", "b"], "m", 10);

    let mut named_already = state.clone();
    put_volume(
        &mut named_already,
        "E",
        vec![frozen("m"), live("E-live")],
        None,
    );
    refused_changing_nothing(&named_already, "w1", &["a", "b"], "m", 10);

    let mut not_whole = state.clone();
    grant(&mut not_whole, "w1", 20, "e");
    edit_volume(&mut not_whole, "D", |volume| {
        volume.chain.insert(4, frozen("e"));
    });
    refused_changing_nothing(&not_whole, "w1", &["d", "e"], "m", 10);

    let mut part = state.clone();
    put_volume(&mut part, "P", vec![frozen("a")], None);
    refused_changing_nothing(&part, "w1", &["a", "b"], "m", 10);

    let mut top_alone = state.clone();
    put_volume(&mut top_alone, "Q", vec![frozen("b"), live("Q-live")], None);
    refused_changing_nothing(&top_alone, "w1", &["a", "b"], "m", 10);

    let mut copy_moving = state.clone();
    put_volume(
        &mut copy_moving,
        "C",
        vec![frozen("a"), frozen("b"), live("C-live")],
        Some("w2"),
    );
    running(&mut copy_moving, "m2", "C", "w2");
    let Some(Ok(())) = copy_moving.update::<Machines, _>(&String::from("m2"), |machine| {
        machine.moving = Some(String::from("w1"));
    }) else {
        panic!("m2");
    };
    refused_changing_nothing(&copy_moving, "w1", &["a", "b"], "m", 10);

    let mut capture = state.clone();
    edit_volume(&mut capture, "D", |volume| {
        volume.captures.push(proto::HeldCapture {
            disk: String::from("p-disk"),
            asked: String::from("a"),
            left: Vec::new(),
        });
    });
    refused_changing_nothing(&capture, "w1", &["a", "b"], "m", 10);

    let mut pinned = state.clone();
    let Ok(_) = pinned.put::<crate::state::Disks>(model::Disk {
        id: String::from("D"),
        pinned: Some(model::Pinned::default()),
        ..Default::default()
    });
    refused_changing_nothing(&pinned, "w1", &["a", "b"], "m", 10);

    let mut moving = state.clone();
    let Some(Ok(())) = moving.update::<Machines, _>(&String::from("m1"), |machine| {
        machine.moving = Some(String::from("w2"));
    }) else {
        panic!("m1");
    };
    refused_changing_nothing(&moving, "w1", &["a", "b"], "m", 10);

    let mut elsewhere = state.clone();
    grant(&mut elsewhere, "w2", 10, "m");
    assert!(matches!(
        merged_only(&mut elsewhere, "w1", &["a", "b"], "m", 10),
        Outcome::Refused(_)
    ));
    let mut ungranted = state.clone();
    assert!(matches!(
        merged_only(&mut ungranted, "w1", &["a", "b"], "m", 30),
        Outcome::Refused(_)
    ));
}

/// The word that `run` was merged into `into`, whole in the places at `ats`,
/// each granted to `by` for it first.
fn merged_in(state: &mut State, by: &str, run: &[&str], into: &str, ats: &[u64]) -> Outcome {
    for at in ats {
        grant(state, by, *at, into);
    }
    if let refused @ Outcome::Refused(_) = claim(state, by, run, into) {
        return refused;
    }
    report(
        state,
        by,
        Some(Reported::Merged(proto::Merged {
            run: run.iter().map(|layer| String::from(*layer)).collect(),
            into: String::from(into),
            places: Some(proto::Places {
                places: ats
                    .iter()
                    .map(|at| proto::SegmentAt {
                        on: String::from("pool-a"),
                        at: *at,
                    })
                    .collect(),
            }),
        })),
    )
}

#[test]
fn a_merged_layer_is_taken_only_in_fewer_places_than_its_run_gives_back() {
    let state = cluster();
    let mut as_many = state.clone();
    assert!(matches!(
        merged_in(&mut as_many, "w1", &["a", "b"], "ab", &[10, 11]),
        Outcome::Refused(_)
    ));
    assert_eq!(chain_of(&as_many, "D"), ["a", "b", "c", "d", "D-live"]);
    assert_eq!(readers(&as_many, "ab"), None, "no row is written");
    let mut fewer = state.clone();
    taken(merged_in(
        &mut fewer,
        "w1",
        &["a", "b", "c"],
        "abc",
        &[10, 11],
    ));
    assert_eq!(chain_of(&fewer, "D"), ["abc", "d", "D-live"]);
}

/// A layer an image names is merged by no disk, since the image's next disk
/// is made over it; once the image is made anew under a fresh name, as an
/// image of an older conversion is from the seventeenth rules, the old
/// block is named by the disks made over it alone, and merges with the
/// layers above it.
#[test]
fn an_images_old_block_merges_once_the_image_is_made_anew() {
    let mut state = cluster();
    let image = proto::ImageLayer {
        digest: format!("sha256:{}", "e".repeat(64)),
        generation: 1,
        layer: String::from("a"),
        made: true,
        ..Default::default()
    };
    let Ok(_) = state.put::<crate::state::Images>(image.clone());
    refused_changing_nothing(&state, "w1", &["a", "b"], "ab", 10);
    let Ok(_) = state.put::<crate::state::Images>(proto::ImageLayer {
        generation: 2,
        layer: String::from("a-anew"),
        made: false,
        ..image
    });
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    assert_eq!(chain_of(&state, "D"), ["ab", "c", "d", "D-live"]);
}

/// A capture of the disk waiting, its top at the ask `asked`.
fn waiting_capture(state: &mut State, asked: &str, left: Vec<proto::LeftLayer>) {
    edit_volume(state, "D", |volume| {
        volume.captures.push(proto::HeldCapture {
            disk: String::from("p-disk"),
            asked: String::from(asked),
            left,
        });
    });
}

fn asked_of(state: &State) -> Vec<String> {
    crate::apply::volume(state, "D")
        .map(|volume| {
            volume
                .captures
                .iter()
                .map(|capture| capture.asked.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_merge_under_a_waiting_capture_is_taken_at_or_below_its_ask_and_refused_above_it() {
    let state = cluster();

    let mut below = state.clone();
    waiting_capture(&mut below, "c", Vec::new());
    taken(merge(&mut below, "w1", &["a", "b"], "ab", 10));
    assert_eq!(chain_of(&below, "D"), ["ab", "c", "d", "D-live"]);
    assert_eq!(
        asked_of(&below),
        ["c"],
        "a top above the run is left as it is"
    );

    let mut at = state.clone();
    waiting_capture(&mut at, "b", Vec::new());
    taken(merge(&mut at, "w1", &["a", "b"], "ab", 10));
    assert_eq!(
        asked_of(&at),
        ["ab"],
        "a top at the ask that was the run's top names the merged layer, for good"
    );
    noted_by(&mut at, "w1", Reported::LetGo(String::from("ab")));
    assert_eq!(asked_of(&at), ["ab"], "after the row is gone too");

    let mut above = state.clone();
    waiting_capture(&mut above, "b", Vec::new());
    refused_changing_nothing(&above, "w1", &["b", "c"], "bc", 10);
    refused_changing_nothing(&above, "w1", &["c", "d"], "cd", 10);

    let mut none_at_the_ask = state.clone();
    waiting_capture(&mut none_at_the_ask, "", Vec::new());
    refused_changing_nothing(&none_at_the_ask, "w1", &["a", "b"], "ab", 10);

    let mut left = state.clone();
    waiting_capture(
        &mut left,
        "d",
        vec![proto::LeftLayer {
            layer: String::from("gone"),
            under: String::from("b"),
        }],
    );
    refused_changing_nothing(&left, "w1", &["a", "b"], "ab", 10);
    taken(merge(&mut left, "w1", &["c", "d"], "cd", 10));
}

/// The capture of m1 as point p1, held: its disk waits for the word.
fn captured(state: &mut State) {
    match apply_to(
        state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from("p1"),
            disks: vec![proto::CapturedDisk {
                name: String::from("root"),
                disk: String::from("p1-disk"),
                live: String::from("p1-live"),
            }],
            ..Default::default()
        })),
    ) {
        Outcome::Done(_) => {}
        Outcome::Refused(refusal) => panic!("captured: {refusal:?}"),
    }
}

fn taken_word(top: &str) -> Reported {
    Reported::Taken(proto::TakenHere {
        point: String::from("p1"),
        of: Some(proto::Taken {
            memory: vec![proto::MemoryRegion {
                at: 0,
                size: 1 << 20,
                layers: vec![String::from("m1.a")],
            }],
            disks: vec![proto::TakenDisk {
                name: String::from("root"),
                volume: String::from("D"),
                top: String::from(top),
            }],
        }),
        machine: String::from("m1"),
    })
}

#[test]
fn a_capture_held_over_a_merge_of_its_top_names_the_merged_chain_whichever_name_its_word_gives() {
    for top in ["d", "cd"] {
        let mut state = cluster();
        captured(&mut state);
        assert_eq!(asked_of(&state), ["d"], "held at the ask");
        taken(merge(&mut state, "w1", &["c", "d"], "cd", 10));
        noted_by(&mut state, "w1", taken_word(top));
        assert_eq!(
            chain_of(&state, "p1-disk"),
            ["a", "b", "cd"],
            "a word naming {top} gives the point the merged chain"
        );
        assert!(asked_of(&state).is_empty(), "the capture waits no more");
    }
}

#[test]
fn a_merge_is_taken_while_a_hibernation_is_wanted_and_while_its_worker_still_holds_the_disk() {
    let mut wanted = cluster();
    let Some(Ok(())) = wanted.update::<Machines, _>(&String::from("m1"), |machine| {
        machine.wanted = Phase::Hibernated as i32;
    }) else {
        panic!("m1");
    };
    taken(merge(&mut wanted, "w1", &["a", "b"], "ab", 10));
    assert_eq!(readers(&wanted, "ab"), Some(vec![String::from("w1")]));

    let mut held = cluster();
    let Some(Ok(())) = held.update::<Machines, _>(&String::from("m1"), |machine| {
        machine.phase = Phase::Hibernated as i32;
        machine.wanted = Phase::Hibernated as i32;
    }) else {
        panic!("m1");
    };
    edit_volume(&mut held, "D", |volume| volume.open = None);
    taken(merge(&mut held, "w1", &["a", "b"], "ab", 10));

    let mut let_go = held.clone();
    edit_volume(&mut let_go, "D", |volume| volume.held = None);
    refused_changing_nothing(&let_go, "w1", &["c", "d"], "cd", 11);
}

#[test]
fn a_merge_landing_after_a_wake_elsewhere_waits_for_the_waking_worker_too() {
    let mut state = cluster();
    edit_volume(&mut state, "D", |volume| {
        volume.open = Some(String::from("w2"))
    });
    let Some(Ok(())) = state.update::<Machines, _>(&String::from("m1"), |machine| {
        machine.on = Some(String::from("w2"));
    }) else {
        panic!("m1");
    };
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    assert_eq!(
        readers(&state, "ab"),
        Some(vec![String::from("w1"), String::from("w2")])
    );
    noted_by(&mut state, "w1", Reported::LetGo(String::from("ab")));
    assert!(in_the_pool(&state, "a"), "w2 opened the old chain");
    noted_by(&mut state, "w2", Reported::LetGo(String::from("ab")));
    assert!(!in_the_pool(&state, "a"));
}

#[test]
fn a_merge_is_refused_while_the_machine_moves_or_arrives() {
    for (moving, arriving) in [(true, false), (false, true)] {
        let mut state = cluster();
        let Some(Ok(())) = state.update::<Machines, _>(&String::from("m1"), |machine| {
            if moving {
                machine.moving = Some(String::from("w2"));
            }
            if arriving {
                machine.arriving = Some(proto::Arriving {
                    from: String::from("w2"),
                });
            }
        }) else {
            panic!("m1");
        };
        refused_changing_nothing(&state, "w1", &["a", "b"], "ab", 10);
    }
}

/// Sequence B of the read: a run holding a merged layer whose replaced run
/// a row still keeps is refused, changing nothing. Merged again, the merged
/// layer would leave every chain, and no reader could ever let the row go,
/// so the run's places would stay for good. Refused, the chains keep the
/// merged layer, the readers let it go, the row goes and the run's places
/// come back free; only then may the merged layer be merged again.
#[test]
fn a_run_holding_a_merged_layer_whose_row_is_kept_is_refused_until_the_row_goes() {
    let mut state = cluster();
    put_volume(
        &mut state,
        "C",
        vec![frozen("a"), frozen("b"), frozen("c"), live("C-live")],
        Some("w2"),
    );
    running(&mut state, "m2", "C", "w2");
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    assert_eq!(
        readers(&state, "ab"),
        Some(vec![String::from("w1"), String::from("w2")])
    );
    refused_changing_nothing(&state, "w1", &["ab", "c"], "abc", 11);
    noted_by(&mut state, "w1", Reported::LetGo(String::from("ab")));
    refused_changing_nothing(&state, "w1", &["ab", "c"], "abc", 11);
    assert_eq!(chain_of(&state, "C"), ["ab", "c", "C-live"]);
    noted_by(&mut state, "w2", Reported::LetGo(String::from("ab")));
    assert_eq!(readers(&state, "ab"), None, "the row goes");
    assert!(
        !in_the_pool(&state, "a") && !in_the_pool(&state, "b"),
        "the run's places come back free"
    );
    taken(merge(&mut state, "w1", &["ab", "c"], "abc", 11));
    assert_eq!(chain_of(&state, "C"), ["abc", "C-live"]);
    assert_eq!(chain_of(&state, "D"), ["abc", "d", "D-live"]);
}

/// A merged layer's name is one the record has never known: not a layer a
/// kept row still holds in its run, not a stored layer, and not a layer
/// with places sealed for it or held for it by another worker. Under an old
/// name the merge would seal new places for an old layer.
#[test]
fn a_merged_layer_named_as_a_layer_the_record_knows_is_refused() {
    let mut state = cluster();
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    // "a": kept in the row's run (and a stored layer).
    refused_changing_nothing(&state, "w1", &["c", "d"], "a", 11);
    // "e": a stored layer made whole that no chain names. A layer sealed
    // while nothing names it is freed at once, so the record holds one only
    // where something else keeps it: put here as such a record holds it.
    let Ok(_) = state.put::<Layers>(proto::StoredLayer {
        layer: named("e"),
        whole: true,
        here: Vec::new(),
    });
    refused_changing_nothing(&state, "w1", &["c", "d"], "e", 11);
    // "f": a place another worker holds for it.
    grant(&mut state, "w2", 5, "f");
    refused_changing_nothing(&state, "w1", &["c", "d"], "f", 11);
    // A name the record has never known is taken.
    taken(merge(&mut state, "w1", &["c", "d"], "cd", 11));
    assert_eq!(chain_of(&state, "D"), ["ab", "cd", "D-live"]);
}

/// Where the place a merge's layer is held in goes when the record never
/// takes the merge. A run overlapping one merged already names a layer no
/// chain holds any more, and a merge of a disk removed while it was under
/// way names a run no chain names: both are refused, changing nothing. The
/// record never frees the place held for the merged layer while its holder
/// is a member (nothing collects it, no chain naming it): it stays held
/// until the worker, giving the merge up, gives it back.
#[test]
fn a_merge_never_taken_leaves_its_layer_s_place_held_until_its_worker_gives_it_back() {
    let mut state = cluster();
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    refused_changing_nothing(&state, "w1", &["b", "c"], "bc", 11);

    let mut state = cluster();
    grant(&mut state, "w1", 10, "m");
    // D removed, as a removal leaves the record (these tests' D is a
    // volume alone): its machine and its volume gone.
    state.delete::<Machines>(&String::from("m1"));
    state.delete::<Volumes>(&String::from("D"));
    let held = |state: &State| {
        state
            .segments()
            .at("pool-a", 10)
            .and_then(|(_, segment)| segment.r#use.clone())
    };
    assert!(
        matches!(held(&state), Some(proto::segment::Use::Held(ref held)) if held.by == "w1"),
        "the merged layer's place stays held while the merge is under way: {:?}",
        held(&state)
    );
    assert!(matches!(
        merged_only(&mut state, "w1", &["a", "b"], "m", 10),
        Outcome::Refused(_)
    ));
    assert!(
        matches!(held(&state), Some(proto::segment::Use::Held(ref held)) if held.by == "w1"),
        "refused, the merge frees nothing: {:?}",
        held(&state)
    );
    noted_by(
        &mut state,
        "w1",
        Reported::GivenBack(proto::reported::GivenBack {
            layer: named("m"),
            segments: vec![proto::SegmentAt {
                on: String::from("pool-a"),
                at: 10,
            }],
            node: String::from("w1"),
            runs: Vec::new(),
        }),
    );
    assert!(
        matches!(held(&state), Some(proto::segment::Use::Free(_)) | None),
        "the worker's give-back frees it: {:?}",
        held(&state)
    );
    assert!(!in_the_pool(&state, "m"));
}

/// D on w1 and its copy C on w2, both naming a, b and c.
fn shared() -> State {
    let mut state = cluster();
    put_volume(
        &mut state,
        "C",
        vec![frozen("a"), frozen("b"), frozen("c"), live("C-live")],
        Some("w2"),
    );
    running(&mut state, "m2", "C", "w2");
    state
}

fn claim_refused_changing_nothing(state: &State, by: &str, run: &[&str], into: &str) {
    let mut claimed = state.clone();
    let mut twin = state.clone();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    assert!(
        matches!(
            claim_at(&mut claimed, by, run, into, sequence),
            Outcome::Refused(_)
        ),
        "{by}'s claim of {run:?} into {into} is refused"
    );
    assert!(matches!(
        report_at(&mut twin, by, None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        claimed.encode(),
        twin.encode(),
        "the refused claim of {run:?} changes nothing"
    );
}

/// A run shared by a disk and its copy, open on two workers, is claimed by
/// one: the other's claim of it, or of a run sharing a layer with it, is
/// refused, changing nothing, whatever volume it names it through; the same
/// claim asked again by its worker is noted; a word that a merge was made
/// is taken only under its worker's own claim of that run, and ends it.
#[test]
fn a_run_is_claimed_once_in_the_cluster_and_merged_only_under_its_claim() {
    let mut state = shared();
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    assert_eq!(
        claims(&state),
        [(String::from("D.mab"), String::from("w1"))]
    );
    claim_refused_changing_nothing(&state, "w2", &["a", "b"], "C.mab");
    claim_refused_changing_nothing(&state, "w2", &["b", "c"], "C.mbc");
    claim_refused_changing_nothing(&state, "w1", &["a", "b"], "D.other");
    claim_refused_changing_nothing(&state, "w2", &["a", "b"], "D.mab");
    let before = claims(&state);
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    assert_eq!(
        claims(&state),
        before,
        "asked again, the claim is noted and stands as it was"
    );

    grant(&mut state, "w2", 10, "C.mab");
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut twin = state.clone();
    assert!(matches!(
        merged_at(&mut state, "w2", &["a", "b"], "C.mab", 10, sequence),
        Outcome::Refused(_)
    ));
    assert!(matches!(
        report_at(&mut twin, "w2", None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        state.encode(),
        twin.encode(),
        "a merge with no claim of its own is refused, changing nothing"
    );
    grant(&mut state, "w1", 11, "D.mab");
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    assert!(
        matches!(
            merged_at(&mut state, "w1", &["a", "b", "c"], "D.mab", 11, sequence),
            Outcome::Refused(_)
        ),
        "a merge of another run than its claim's is refused"
    );
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    taken(merged_at(
        &mut state,
        "w1",
        &["a", "b"],
        "D.mab",
        11,
        sequence,
    ));
    assert!(claims(&state).is_empty(), "the merge ends its claim");
    assert_eq!(chain_of(&state, "C"), ["D.mab", "c", "C-live"]);
}

/// A claim its worker gives up with a let-go of the merged layer goes, and
/// the run may be claimed by another; a let-go of it by another worker
/// leaves it. A claim whose worker leaves the cluster goes with it.
#[test]
fn a_claim_goes_when_its_worker_gives_it_up_or_leaves() {
    let mut state = shared();
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    noted_by(&mut state, "w2", Reported::LetGo(String::from("D.mab")));
    assert_eq!(claims(&state).len(), 1, "another's let-go leaves the claim");
    noted_by(&mut state, "w1", Reported::LetGo(String::from("D.mab")));
    assert!(claims(&state).is_empty(), "its worker's let-go gives it up");
    taken(claim(&mut state, "w2", &["a", "b"], "C.mab"));
    assert_eq!(
        claims(&state),
        [(String::from("C.mab"), String::from("w2"))]
    );
    merged::worker_left(&mut state, "w2");
    assert!(
        claims(&state).is_empty(),
        "a worker that leaves gives its claims up"
    );
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
}

/// A claim whose run no chain names any more, the disk and its copy removed
/// while the merge was under way, is taken out by the record at the change
/// that takes the last namer away: its worker may never come to give it up.
/// A let-go for a merged layer with neither a claim nor a row is noted,
/// changing nothing, so that the give-up of a refused merge is never itself
/// refused.
#[test]
fn a_claim_whose_run_no_chain_names_goes_and_a_let_go_of_nothing_is_noted() {
    let mut state = shared();
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    state.delete::<Machines>(&String::from("m2"));
    state.delete::<Volumes>(&String::from("C"));
    noted_by(&mut state, "w2", Reported::LetGo(String::from("nothing")));
    assert_eq!(claims(&state).len(), 1, "D still names the run");
    state.delete::<Machines>(&String::from("m1"));
    state.delete::<Volumes>(&String::from("D"));
    noted_by(&mut state, "w2", Reported::LetGo(String::from("nothing")));
    assert!(
        claims(&state).is_empty(),
        "the change after the last namer went takes the claim out"
    );

    let before = state.clone();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let (mut said, mut twin) = (before.clone(), before);
    assert!(matches!(
        report_at(
            &mut said,
            "w1",
            Some(Reported::LetGo(String::from("never-claimed"))),
            sequence
        ),
        Outcome::Done(_)
    ));
    assert!(matches!(
        report_at(&mut twin, "w1", None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        said.encode(),
        twin.encode(),
        "a let-go of a merged layer with no claim and no row is noted, changing nothing but the report's number"
    );
}

/// A claim whose worker no longer has any volume naming its run open or
/// held (its disk moved to another worker, or closed) is taken out by the
/// record at the change that left it so: its word that it merged would be
/// refused for ever while the claim refused every other's. The run may then
/// be claimed by the worker that has it.
#[test]
fn a_claim_whose_worker_has_no_namer_of_its_run_open_or_held_goes() {
    let mut state = shared();
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    state.update::<Volumes, _>(&String::from("D"), |volume| {
        volume.open = Some(String::from("w2"));
    });
    noted_by(&mut state, "w2", Reported::LetGo(String::from("nothing")));
    assert_eq!(claims(&state).len(), 1, "w1 still holds D");
    state.update::<Volumes, _>(&String::from("D"), |volume| {
        volume.held = Some(String::from("w2"));
    });
    noted_by(&mut state, "w2", Reported::LetGo(String::from("nothing")));
    assert!(
        claims(&state).is_empty(),
        "the change that left w1 with no namer of the run open or held takes its claim out"
    );
    taken(claim(&mut state, "w2", &["a", "b"], "C.mab"));
}

/// A merge refused under its kept claim says the claim is kept until its
/// worker gives it up.
#[test]
fn a_merge_refused_under_its_claim_says_the_claim_is_kept() {
    let mut state = shared();
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    let outcome = merged_in(&mut state, "w1", &["a", "b"], "D.mab", &[10, 11]);
    let Outcome::Refused(refusal) = outcome else {
        panic!("a merged layer in as many places as its run gives back is refused");
    };
    let words = proto::Malformed::decode(refusal.detail.as_slice())
        .expect("the words")
        .what;
    assert!(
        words.contains("the merge's claim is kept until its worker gives it up"),
        "{words}"
    );
    assert_eq!(claims(&state).len(), 1, "the claim is kept");
}

/// `by`'s `reported`, at a number of its own, against the same state with a
/// report of nothing at that number: the outcome, and whether the two states
/// are the same.
fn said_again(state: &State, by: &str, reported: Reported) -> (Outcome, bool) {
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let (mut said, mut twin) = (state.clone(), state.clone());
    let outcome = report_at(&mut said, by, Some(reported), sequence);
    let _ = report_at(&mut twin, by, None, sequence);
    (outcome, said.encode() == twin.encode())
}

fn answered_taken(outcome: &Outcome, run: &[&str], into: &str) {
    let Outcome::Done(answer) = outcome else {
        panic!("a merge taken already is answered done: {outcome:?}");
    };
    assert_eq!(
        answer.type_name, "virtax.cluster.Replaced",
        "answered with its row"
    );
    let row = proto::Replaced::decode(answer.bytes.as_slice()).expect("the row");
    assert_eq!(row.into, into);
    assert_eq!(
        row.run,
        run.iter()
            .map(|layer| String::from(*layer))
            .collect::<Vec<_>>()
    );
}

/// A claim or a word of a merge the record took already, said again by a
/// worker whose view lags the record (as after a restart), is answered done,
/// changing nothing but the report's number, with the row the record keeps
/// for it; and after every reader let that row go, with the row as it then
/// reads: the chains name the merged layer, whole, and none names the run.
/// Its worker reads the answer's kind as the merge taken. Another run into
/// the same name is refused as before.
#[test]
fn a_merge_taken_already_said_again_is_answered_with_its_row_changing_nothing() {
    let mut state = shared();
    taken(merge(&mut state, "w1", &["a", "b"], "ab", 10));
    let merging = |run: &[&str], into: &str| {
        Reported::Merging(proto::Merging {
            run: run.iter().map(|layer| String::from(*layer)).collect(),
            into: String::from(into),
        })
    };
    let merged = |into: &str| {
        Reported::Merged(proto::Merged {
            run: vec![String::from("a"), String::from("b")],
            into: String::from(into),
            places: Some(proto::Places {
                places: vec![proto::SegmentAt {
                    on: String::from("pool-a"),
                    at: 10,
                }],
            }),
        })
    };
    for (by, reported) in [
        ("w1", merging(&["a", "b"], "ab")),
        ("w1", merged("ab")),
        ("w2", merging(&["a", "b"], "ab")),
    ] {
        let (outcome, same) = said_again(&state, by, reported);
        answered_taken(&outcome, &["a", "b"], "ab");
        assert!(same, "said again, it changes nothing");
    }
    let (outcome, _) = said_again(&state, "w1", merging(&["b", "c"], "ab"));
    assert!(
        matches!(outcome, Outcome::Refused(_)),
        "another run into the same name is refused"
    );

    noted_by(&mut state, "w1", Reported::LetGo(String::from("ab")));
    noted_by(&mut state, "w2", Reported::LetGo(String::from("ab")));
    assert_eq!(readers(&state, "ab"), None, "the row goes");
    for reported in [merging(&["a", "b"], "ab"), merged("ab")] {
        let (outcome, same) = said_again(&state, "w1", reported);
        answered_taken(&outcome, &["a", "b"], "ab");
        assert!(same, "said again after the row went, it changes nothing");
    }
}

/// A worker found dead has its claims given up at that change: the run may
/// then be claimed by another worker that has it open. The dead worker, only
/// cut off and still merging, has its late word that it merged refused for
/// want of a claim, changing nothing: the run's places stay sealed, the
/// chains name the run, and the place it held for the merged layer stays
/// its own until it gives it back.
#[test]
fn a_worker_found_dead_gives_its_claims_up_and_its_late_merge_is_refused() {
    let mut state = shared();
    grant(&mut state, "w1", 10, "D.mab");
    taken(claim(&mut state, "w1", &["a", "b"], "D.mab"));
    match apply_to(
        &mut state,
        change(Change::Health(proto::FoundHealth {
            node: String::from("w1"),
            found: proto::Found::Dead as i32,
        })),
    ) {
        Outcome::Done(_) => {}
        Outcome::Refused(refusal) => panic!("w1 is found dead: {refusal:?}"),
    }
    assert!(
        claims(&state).is_empty(),
        "the dead worker's claim is given up"
    );
    taken(claim(&mut state, "w2", &["a", "b"], "C.mab"));

    let before = chain_of(&state, "D");
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut twin = state.clone();
    assert!(matches!(
        merged_at(&mut state, "w1", &["a", "b"], "D.mab", 10, sequence),
        Outcome::Refused(_)
    ));
    assert!(matches!(
        report_at(&mut twin, "w1", None, sequence),
        Outcome::Refused(_)
    ));
    assert_eq!(
        state.encode(),
        twin.encode(),
        "the cut-off worker's late merge is refused, changing nothing"
    );
    assert_eq!(chain_of(&state, "D"), before);
    assert!(in_the_pool(&state, "a") && in_the_pool(&state, "b"));
    assert!(matches!(
        state.segments().at("pool-a", 10).and_then(|(_, segment)| segment.r#use.clone()),
        Some(proto::segment::Use::Held(held)) if held.by == "w1"
    ));
}
