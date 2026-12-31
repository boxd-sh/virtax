use crate::apply::{Outcome, apply_to};
use crate::proto;
use crate::proto::change::Change;
use crate::proto::reported::Reported;
use crate::state::{Disks, Images, State, Volumes};

const DIGEST: &str = "sha256:aa0fa572d0630601cc88d8f4aa0fa572d0630601cc88d8f4aa0fa572d0630601";

fn at(rules: u32) -> State {
    State::from(proto::State {
        rules,
        ..Default::default()
    })
}

fn applied(state: &mut State, change: Change) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(change),
        },
    )
}

fn reported(reported: Reported) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(reported),
        ..Default::default()
    })
}

/// A disk `disk` from the image, resolved by a worker whose conversion is
/// `conversion`.
fn from_image(state: &mut State, disk: &str, conversion: u32) {
    let made = applied(
        state,
        Change::DiskFromImage(proto::DiskFromImage {
            id: String::from(disk),
            image: String::from("alpine:3.20"),
            live: format!("{disk}-live"),
            ..Default::default()
        }),
    );
    assert!(matches!(made, Outcome::Done(_)), "{disk} is made: {made:?}");
    let resolved = applied(
        state,
        reported(Reported::Resolved(proto::reported::Resolved {
            disk: String::from(disk),
            digest: String::from(DIGEST),
            conversion,
        })),
    );
    assert!(
        matches!(resolved, Outcome::Done(_)),
        "{disk} is resolved: {resolved:?}"
    );
}

fn image(state: &State) -> proto::ImageLayer {
    state
        .table::<Images>()
        .get(&String::from(DIGEST))
        .cloned()
        .expect("the image is known")
}

/// `disk`, made into `layer` by a worker whose conversion is `conversion`,
/// said ready.
fn ready(state: &mut State, disk: &str, layer: &str, conversion: u32) {
    let outcome = applied(
        state,
        reported(Reported::Ready(proto::ReadyDisk {
            disk: String::from(disk),
            size: 4096,
            says: None,
            layer: String::from(layer),
            conversion,
        })),
    );
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
}

fn disk(state: &State, disk: &str) -> virtax_machine::proto::Disk {
    state
        .table::<Disks>()
        .get(&String::from(disk))
        .cloned()
        .expect("the disk is there")
}

/// The frozen layer at the bottom of `disk`'s chain.
fn first(state: &State, disk: &str) -> String {
    state
        .table::<Volumes>()
        .get(&String::from(disk))
        .and_then(|volume| volume.chain.first().map(|layer| layer.layer.clone()))
        .expect("the disk has a chain")
}

/// An image whose layer was made before the seventeenth rules (conversion 0)
/// is made anew, under the same image, for the first disk a newer worker
/// resolves from it: a fresh layer that disk makes. The disk made from the
/// old layer keeps it, ready and not failed, and no image names the old
/// layer any more, so it goes with its last disk. The layer made anew takes
/// the newer conversion; a disk after it is ready at once on it, and so is
/// one an older worker resolves.
#[test]
fn from_the_seventeenth_rules_an_image_an_older_conversion_made_is_made_anew_for_the_next_disk() {
    let mut state = at(17);
    from_image(&mut state, "d1", 0);
    let old = image(&state);
    ready(&mut state, "d1", &old.layer, 0);
    let made = image(&state);
    assert!(made.made);
    assert_eq!(made.conversion, 0, "made by an older conversion");

    from_image(&mut state, "d2", 2);
    let anew = image(&state);
    assert_ne!(anew.layer, old.layer, "the image's layer is named afresh");
    assert_eq!(anew.generation, made.generation + 1);
    assert!(!anew.made, "the fresh layer is still to be made");
    assert_eq!(anew.maker, "d2", "the disk resolved makes it");
    assert_eq!(first(&state, "d2"), anew.layer);
    assert!(!disk(&state, "d2").ready, "d2 waits for its layer");
    assert_eq!(first(&state, "d1"), old.layer, "d1 keeps the old layer");
    let kept = disk(&state, "d1");
    assert!(kept.ready, "d1 is still ready");
    assert_eq!(kept.failed, None, "and not failed");
    assert!(
        state.table::<Images>().of_layer(&old.layer).is_none(),
        "no image names the old layer"
    );

    ready(&mut state, "d2", &anew.layer, 2);
    let now = image(&state);
    assert!(now.made);
    assert_eq!(now.conversion, 2);
    assert!(disk(&state, "d2").ready);

    from_image(&mut state, "d3", 2);
    assert_eq!(image(&state).layer, now.layer, "made anew once");
    assert!(disk(&state, "d3").ready, "a later disk is ready at once");
    from_image(&mut state, "d4", 1);
    assert_eq!(
        image(&state).layer,
        now.layer,
        "an older worker takes the newer layer"
    );
    assert!(disk(&state, "d4").ready);
}

/// Two disks resolved one after the other by newer workers: the first makes
/// the image anew and the second waits for that layer, as for any image
/// still being made.
#[test]
fn from_the_seventeenth_rules_a_second_disk_waits_for_the_layer_made_anew() {
    let mut state = at(17);
    from_image(&mut state, "d1", 0);
    let old = image(&state).layer;
    ready(&mut state, "d1", &old, 0);
    from_image(&mut state, "d2", 2);
    let anew = image(&state).layer;
    from_image(&mut state, "d3", 2);
    assert_eq!(image(&state).layer, anew, "made anew once, not twice");
    assert_eq!(image(&state).maker, "d2");
    assert_eq!(first(&state, "d3"), anew);
    assert!(!disk(&state, "d3").ready);
    ready(&mut state, "d2", &anew, 2);
    assert!(disk(&state, "d3").ready, "ready with its maker");
}

/// Below the seventeenth rules the conversion a worker says is not read: the
/// image is not made anew, and its row takes no conversion.
#[test]
fn below_the_seventeenth_rules_the_conversion_a_worker_says_is_not_read() {
    let mut state = at(16);
    from_image(&mut state, "d1", 2);
    let old = image(&state).layer;
    ready(&mut state, "d1", &old, 2);
    assert_eq!(
        image(&state).conversion,
        0,
        "no conversion below the seventeenth rules"
    );
    from_image(&mut state, "d2", 3);
    assert_eq!(image(&state).layer, old, "not made anew");
    assert!(disk(&state, "d2").ready);
}
