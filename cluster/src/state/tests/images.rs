//! Images, makings and reported stamps through the changes that write them:
//! after every change each index agrees with a scan, what the change touched
//! turns a copy of the rows before into the rows after, and a copy taken
//! before is left as it was; and where the order of the list decided which
//! row a change took, the first in blob order is still the one taken.

use std::collections::BTreeMap;

use super::derived::fed_is_built_again;
use crate::apply::Outcome;
use crate::proto;
use crate::proto::change::Change;
use crate::proto::reported::Reported;
use crate::state::table::{Has, Index};
use crate::state::{
    Counted, Held, ImageByLayer, Images, Kind, LayerRef, MakingByDigest, Makings, ReportedUpTo,
    Rows, State, Table, Touched,
};

fn scanned<K: Kind, I: Index<K>>(table: &Table<K>) -> Vec<(I::Value, Vec<K::Key>)> {
    let mut by: BTreeMap<I::Value, Vec<K::Key>> = BTreeMap::new();
    for row in table.scan(..) {
        for value in I::values(row) {
            by.entry(value).or_default().push(K::key(row));
        }
    }
    for keys in by.values_mut() {
        keys.sort();
        keys.dedup();
    }
    by.into_iter().collect()
}

fn agrees<K: Kind, I: Index<K>>(table: &Table<K>, what: &str)
where
    K::Indexes: Has<K, I>,
{
    assert_eq!(
        table.entries::<I>(),
        scanned::<K, I>(table),
        "{what}: index {} against a scan",
        I::NAME
    );
}

fn placed<K: Held>(state: &State) -> BTreeMap<u64, K::Row> {
    state
        .table::<K>()
        .placed()
        .map(|(at, row)| (at, row.clone()))
        .collect()
}

fn follows<K: Held>(before: &State, after: &State, touched: &Touched, what: &str) {
    assert_eq!(
        touched.kinds().any(|kind| kind == K::FIELD),
        placed::<K>(before) != placed::<K>(after),
        "{what}: {} is listed as touched exactly when its rows or places changed",
        K::FIELD
    );
    let mut kept = placed::<K>(before);
    match touched.of::<K>() {
        None => {}
        Some(Rows::Whole) => panic!("{what}: a change never takes {} in whole", K::FIELD),
        Some(Rows::Changed(changed)) => {
            for wrote in changed.values() {
                if let Some(gone) = &wrote.before {
                    kept.remove(&gone.at);
                }
                if let Some(made) = &wrote.after {
                    kept.insert(made.at, made.row.clone());
                }
            }
        }
    }
    assert_eq!(
        kept,
        placed::<K>(after),
        "{what}: {} followed by what it touched",
        K::FIELD
    );
}

fn applied(state: &mut State, change: Change, what: &str) -> Outcome {
    let _ = state.take_touched();
    let before = state.clone();
    let kept = before.encode();
    let noted = crate::apply::apply_noting(
        state,
        proto::Change {
            change: Some(change),
        },
    );
    agrees::<Images, ImageByLayer>(state.table::<Images>(), what);
    agrees::<Makings, MakingByDigest>(state.table::<Makings>(), what);
    follows::<Images>(&before, state, &noted.touched, what);
    follows::<Makings>(&before, state, &noted.touched, what);
    follows::<ReportedUpTo>(&before, state, &noted.touched, what);
    assert_eq!(
        before.encode(),
        kept,
        "{what}: a copy taken before is left as it was"
    );
    noted.outcome
}

fn xorshift(dice: &mut u64) -> u64 {
    *dice ^= *dice << 13;
    *dice ^= *dice >> 7;
    *dice ^= *dice << 17;
    *dice
}

fn digest(of: u64) -> String {
    format!("sha256:{}", format!("{of:x}").repeat(64))
}

fn from_image(disk: &str) -> Change {
    Change::DiskFromImage(proto::DiskFromImage {
        id: String::from(disk),
        image: String::from("alpine:3.20"),
        live: format!("{disk}-live"),
        ..Default::default()
    })
}

fn report(by: &str, sequence: u64, reported: Reported) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(reported),
        by: String::from(by),
        incarnation: u64::from(!by.is_empty()),
        sequence,
        made_of: None,
    })
}

fn resolved(disk: &str, digest: &str) -> Reported {
    Reported::Resolved(proto::reported::Resolved {
        disk: String::from(disk),
        digest: String::from(digest),
    })
}

/// A disk being made from the image of `digest`, which keeps that image
/// from being forgotten.
fn waits_for(state: &mut State, disk: &str, digest: &str) {
    let Ok(_) = state.put::<Makings>(proto::Making {
        disk: String::from(disk),
        from: Some(proto::making::From::Image(String::from("alpine:3.20"))),
        credentials: None,
        digest: String::from(digest),
    });
}

fn image(digest: &str, layer: &str) -> proto::ImageLayer {
    proto::ImageLayer {
        digest: String::from(digest),
        generation: 1,
        layer: String::from(layer),
        ..Default::default()
    }
}

#[test]
fn images_and_makings_through_every_change_that_writes_them_keep_their_indexes_touched_and_copies()
{
    let mut state = State::default();
    let mut dice = 0x9e37_79b9_7f4a_7c15u64;
    let mut sequence = [0u64; 2];
    let mut settled = 0;
    for step in 0..3_000 {
        let roll = xorshift(&mut dice);
        let disk = format!("d{}", roll % 12);
        let (by, at) = match roll / 12 % 3 {
            0 => ("", 0),
            worker => {
                let at = &mut sequence[usize::try_from(worker - 1).expect("small")];
                *at += u64::from(!(roll / 36).is_multiple_of(5));
                (
                    ["w1", "w2"][usize::try_from(worker - 1).expect("small")],
                    *at,
                )
            }
        };
        let change = match roll / 180 % 8 {
            0 | 1 => from_image(&disk),
            2 | 3 => report(by, at, resolved(&disk, &digest(roll / 1_440 % 3 + 1))),
            4 => report(
                by,
                at,
                Reported::Ready(proto::ReadyDisk {
                    disk,
                    size: 4096,
                    says: None,
                }),
            ),
            5 => report(
                by,
                at,
                Reported::Failed(proto::reported::Failed {
                    failed: disk,
                    why: String::from("gone"),
                }),
            ),
            6 => match state.table::<Images>().in_order().next() {
                Some(image) => report(
                    by,
                    at,
                    Reported::Unreadable(proto::reported::Unreadable {
                        layer: image.layer.clone(),
                        why: String::from("torn"),
                    }),
                ),
                None => from_image(&disk),
            },
            _ => Change::RemoveDisk(proto::RemoveDisk { disk }),
        };
        let names = state.image_names;
        applied(&mut state, change, &format!("step {step}"));
        settled += usize::from(state.image_names != names);
    }
    assert!(
        settled > 100,
        "only {settled} changes minted a layer's name"
    );
    assert!(state.table::<ReportedUpTo>().len() == 2);
}

#[test]
fn the_next_maker_is_the_first_making_of_the_digest_in_blob_order_not_in_key_order() {
    let mut state = State::default();
    let alpine = digest(1);
    for disk in ["dz", "dm", "da"] {
        applied(&mut state, from_image(disk), disk);
    }
    for disk in ["dz", "da", "dm"] {
        applied(&mut state, report("", 0, resolved(disk, &alpine)), disk);
    }
    let maker = |state: &State| {
        state
            .table::<Images>()
            .get(&alpine)
            .map(|image| image.maker.clone())
    };
    assert_eq!(maker(&state), Some(String::from("dz")));
    applied(
        &mut state,
        Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("dz"),
        }),
        "the maker removed",
    );
    assert_eq!(
        maker(&state),
        Some(String::from("dm")),
        "dm was made before da, though da is the lower key"
    );
}

#[test]
fn the_image_of_a_layer_two_images_share_is_the_first_listed_not_the_lowest_digest() {
    let mut state = State::from(proto::State {
        volumes: vec![proto::Volume {
            name: String::from("d1"),
            chain: vec![proto::ChainLayer {
                layer: String::from("shared"),
                is: proto::chain_layer::Is::Frozen as i32,
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    for (digest, layer) in [(digest(2), "shared"), (digest(1), "shared")] {
        let Ok(_) = state.put::<Images>(image(&digest, layer));
    }
    let outcome = applied(
        &mut state,
        report(
            "",
            0,
            Reported::Unreadable(proto::reported::Unreadable {
                layer: String::from("shared"),
                why: String::from("torn"),
            }),
        ),
        "unreadable",
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    let generation = |of: u64| {
        state
            .table::<Images>()
            .get(&digest(of))
            .map(|image| image.generation)
    };
    assert_eq!(
        generation(2),
        None,
        "the first listed is given up, renamed, and forgotten as nothing makes or names it"
    );
    assert_eq!(generation(1), Some(1), "the other is left as it was");
}

#[test]
fn settling_mints_names_in_blob_order_not_in_key_order() {
    let mut state = State::default();
    for (of, layer) in [(2, "old-b"), (1, "old-a")] {
        let Ok(_) = state.put::<Images>(proto::ImageLayer {
            made: true,
            ..image(&digest(of), layer)
        });
        waits_for(&mut state, layer, &digest(of));
    }
    let Ok(_) = state.put::<Images>(image(&digest(3), "unsettled"));
    waits_for(&mut state, "unsettled", &digest(3));
    applied(
        &mut state,
        Change::LeaderElected(proto::LeaderElected {
            node: String::from("ctl-0"),
        }),
        "settled",
    );
    let layer = |of: u64| {
        state
            .table::<Images>()
            .get(&digest(of))
            .map(|image| image.layer.clone())
    };
    assert_eq!(layer(2), Some(format!("image-{}-n1", "2".repeat(24))));
    assert_eq!(layer(1), Some(format!("image-{}-n2", "1".repeat(24))));
    let order: Vec<String> = state
        .table::<Images>()
        .in_order()
        .map(|image| image.digest.clone())
        .collect();
    assert_eq!(
        order,
        [digest(2), digest(1), digest(3)],
        "renamed in place, before the one left as it was"
    );
}

#[test]
fn a_refused_report_still_advances_its_worker_s_stamp() {
    let mut state = State::from(proto::State {
        machines: vec![proto::Placed {
            id: String::from("m1"),
            on: Some(String::from("w1")),
            ..Default::default()
        }],
        ..Default::default()
    });
    let outcome = applied(
        &mut state,
        report(
            "w2",
            7,
            Reported::Transition(proto::Transition {
                machine: String::from("m1"),
                to: virtax_machine::proto::Phase::Running as i32,
                on: String::from("w2"),
            }),
        ),
        "refused",
    );
    let Outcome::Refused(refusal) = outcome else {
        panic!("another worker's report of the machine is refused: {outcome:?}");
    };
    assert_eq!(refusal.detail_type, "virtax.cluster.NotItsWorker");
    assert_eq!(state.table::<ReportedUpTo>().told("w2"), Some((1, 7)));
}

#[test]
fn a_worker_s_first_stamp_goes_last_and_a_later_one_stays_where_it_was() {
    let mut state = State::default();
    for (by, sequence) in [("w2", 1), ("w1", 1), ("w2", 2)] {
        applied(
            &mut state,
            report(by, sequence, Reported::Empty(String::from("nothing"))),
            by,
        );
    }
    let order: Vec<(String, u64)> = state
        .table::<ReportedUpTo>()
        .in_order()
        .map(|known| (known.node.clone(), known.sequence))
        .collect();
    assert_eq!(order, [(String::from("w2"), 2), (String::from("w1"), 1)]);
}

#[test]
fn what_the_images_feed_is_what_their_rows_make_after_every_write() {
    fed_is_built_again::<Images>(
        2_000,
        |dice| image(&digest(dice.roll(9) + 1), &format!("l{}", dice.roll(4))),
        |state, step| {
            let mut wanted = Counted::<LayerRef>::default();
            for row in state.table::<Images>().in_order() {
                wanted.add(LayerRef::Disk(row.layer.clone()));
            }
            assert_eq!(state.derived().layers, wanted, "step {step}: fed");
        },
    );
}

#[test]
fn a_new_making_or_image_goes_last_and_every_later_write_leaves_it_where_it_stands() {
    let mut state = State::default();
    for disk in ["dz", "da", "dm"] {
        applied(&mut state, from_image(disk), disk);
    }
    applied(&mut state, report("", 0, resolved("da", &digest(2))), "da");
    applied(&mut state, report("", 0, resolved("dz", &digest(1))), "dz");
    let makings = |state: &State| -> Vec<(String, String)> {
        state
            .table::<Makings>()
            .in_order()
            .map(|making| (making.disk.clone(), making.digest.clone()))
            .collect()
    };
    let images = |state: &State| -> Vec<(String, String, bool)> {
        state
            .table::<Images>()
            .in_order()
            .map(|image| (image.digest.clone(), image.maker.clone(), image.made))
            .collect()
    };
    assert_eq!(
        makings(&state),
        [
            (String::from("dz"), digest(1)),
            (String::from("da"), digest(2)),
            (String::from("dm"), String::new()),
        ],
        "made in that order, resolved where they stand"
    );
    assert_eq!(
        images(&state),
        [
            (digest(2), String::from("da"), false),
            (digest(1), String::from("dz"), false),
        ],
        "each image last when it was first resolved, though not in key order"
    );
    applied(&mut state, report("", 0, resolved("dm", &digest(2))), "dm");
    applied(
        &mut state,
        report(
            "",
            0,
            Reported::Ready(proto::ReadyDisk {
                disk: String::from("da"),
                size: 4096,
                says: None,
            }),
        ),
        "da made",
    );
    assert_eq!(
        images(&state),
        [
            (digest(2), String::new(), true),
            (digest(1), String::from("dz"), false),
        ],
        "the image made in place"
    );
    assert_eq!(
        makings(&state),
        [(String::from("dz"), digest(1))],
        "da and the disk waiting on its image are made"
    );
}
