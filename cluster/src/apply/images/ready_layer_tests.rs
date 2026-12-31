use crate::apply::{Outcome, apply_to};
use crate::proto;
use crate::proto::change::Change;
use crate::proto::reported::Reported;
use crate::state::{Disks, Images, State};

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

fn from_image(state: &mut State, disk: &str) {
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
            conversion: 0,
            disk: String::from(disk),
            digest: String::from(DIGEST),
        })),
    );
    assert!(
        matches!(resolved, Outcome::Done(_)),
        "{disk} is resolved: {resolved:?}"
    );
}

fn layer(state: &State) -> String {
    state
        .table::<Images>()
        .get(&String::from(DIGEST))
        .map(|image| image.layer.clone())
        .expect("the image is known")
}

fn ready(state: &mut State, disk: &str, layer: &str) -> Outcome {
    applied(
        state,
        reported(Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            disk: String::from(disk),
            size: 4096,
            says: None,
            layer: String::from(layer),
        })),
    )
}

fn disk(state: &State, disk: &str) -> virtax_machine::proto::Disk {
    state
        .table::<Disks>()
        .get(&String::from(disk))
        .cloned()
        .expect("the disk is there")
}

#[test]
fn from_the_tenth_rules_a_disk_is_ready_when_its_worker_made_the_image_s_layer() {
    let mut state = at(10);
    from_image(&mut state, "d1");
    from_image(&mut state, "d2");
    let made = layer(&state);
    let outcome = ready(&mut state, "d1", &made);
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    for name in ["d1", "d2"] {
        let known = disk(&state, name);
        assert!(known.ready, "{name} is ready over the image's layer");
        assert_eq!(known.failed, None);
    }
    let image = state
        .table::<Images>()
        .get(&String::from(DIGEST))
        .cloned()
        .expect("the image is known");
    assert!(image.made);
}

#[test]
fn from_the_tenth_rules_a_disk_made_into_another_layer_fails_and_says_both() {
    let mut state = at(10);
    from_image(&mut state, "d1");
    from_image(&mut state, "d2");
    let image_layer = layer(&state);
    let outcome = ready(&mut state, "d1", "image-aa0fa572d0630601cc88d8f4-n29");
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    let failed = disk(&state, "d1");
    assert!(!failed.ready);
    assert_eq!(
        failed.failed.as_deref(),
        Some(
            format!(
                "the disk was made into the layer image-aa0fa572d0630601cc88d8f4-n29, and the image's layer is {image_layer}: no disk is ready over a layer that was never written"
            )
            .as_str()
        )
    );
    let waited = disk(&state, "d2");
    assert!(
        !waited.ready,
        "the disk that waited is not ready over the layer that was never written"
    );
    assert_eq!(
        waited.failed.as_deref(),
        Some(
            format!(
                "another disk of the same image could not make its layer: {}",
                failed.failed.as_deref().unwrap_or_default()
            )
            .as_str()
        ),
        "the disk that waited fails as for any maker that failed"
    );
    assert!(
        state
            .table::<Images>()
            .get(&String::from(DIGEST))
            .is_none_or(|image| !image.made && image.layer != image_layer),
        "the image's name is given up, so a later disk of it makes its layer afresh"
    );
}

#[test]
fn from_the_tenth_rules_a_ready_disk_that_names_no_layer_fails() {
    let mut state = at(10);
    from_image(&mut state, "d1");
    let image_layer = layer(&state);
    ready(&mut state, "d1", "");
    let failed = disk(&state, "d1");
    assert!(!failed.ready);
    assert_eq!(
        failed.failed.as_deref(),
        Some(
            format!(
                "the worker did not say which layer it made the disk into, and the image's layer is {image_layer}: no disk is ready over a layer that was never written"
            )
            .as_str()
        )
    );
}

#[test]
fn below_the_tenth_rules_the_layer_a_ready_disk_names_is_not_read() {
    for rules in [5, 9] {
        let mut state = at(rules);
        from_image(&mut state, "d1");
        ready(&mut state, "d1", "image-aa0fa572d0630601cc88d8f4-n29");
        assert!(disk(&state, "d1").ready, "rules {rules}: ready as before");
        let mut unnamed = at(rules);
        from_image(&mut unnamed, "d1");
        ready(&mut unnamed, "d1", "");
        assert_eq!(
            state.encode(),
            unnamed.encode(),
            "rules {rules}: the state is the same whatever layer is named"
        );
    }
}

#[test]
fn from_the_tenth_rules_a_later_disk_of_the_image_makes_its_layer_afresh_after_one_failed() {
    let mut state = at(10);
    from_image(&mut state, "d1");
    let wrong = layer(&state);
    ready(&mut state, "d1", "image-aa0fa572d0630601cc88d8f4-n29");
    from_image(&mut state, "d3");
    let fresh = layer(&state);
    assert_ne!(fresh, wrong, "the image's layer is named afresh");
    let outcome = ready(&mut state, "d3", &fresh);
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    assert!(
        disk(&state, "d3").ready,
        "the later disk is ready over its layer"
    );
}

#[test]
fn from_the_tenth_rules_a_disk_whose_image_the_record_no_longer_has_is_never_ready() {
    for (named, said) in [
        ("", String::from("no layer named")),
        (
            "image-aa0fa572d0630601cc88d8f4-n1",
            String::from("the layer image-aa0fa572d0630601cc88d8f4-n1"),
        ),
    ] {
        let mut state = at(10);
        from_image(&mut state, "d1");
        state.delete::<Images>(&String::from(DIGEST));
        let outcome = ready(&mut state, "d1", named);
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
        let failed = disk(&state, "d1");
        assert!(!failed.ready, "{named:?}: not ready");
        assert_eq!(
            failed.failed,
            Some(format!(
                "the disk was made from the image {DIGEST}, which the record no longer has, into {said}: no disk is ready over a layer that was never written"
            )),
            "{named:?}"
        );
    }
}
