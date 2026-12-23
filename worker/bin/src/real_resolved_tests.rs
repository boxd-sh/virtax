//! The name of an image's layer is the cluster's count of the names it has
//! made, taken when a disk's image is resolved: so it follows the order in
//! which the cluster applies those reports, and a view that applied them in
//! another order, or before another node's, names the layer otherwise.

use virtax_cluster::apply::apply_to;
use virtax_cluster::proto as cluster;
use virtax_cluster::state::{State, Volumes};

const BUSYBOX: &str = "sha256:aa0fa572d0630601cc88d8f4aa0fa572d0630601cc88d8f4aa0fa572d0630601";
const ALPINE: &str = "sha256:9db2934886712d877c932e079db2934886712d877c932e079db2934886712d87";
const DEBIAN: &str = "sha256:5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c";

fn change(change: cluster::change::Change) -> cluster::Change {
    cluster::Change {
        change: Some(change),
    }
}

/// Disks being made from images the cluster has none of yet.
fn making(disks: &[&str]) -> State {
    let mut state = State::default();
    for disk in disks {
        let outcome = apply_to(
            &mut state,
            change(cluster::change::Change::DiskFromImage(
                cluster::DiskFromImage {
                    id: (*disk).to_owned(),
                    image: format!("registry.example/{disk}:1"),
                    live: format!("lyr_live_{disk}"),
                    ..Default::default()
                },
            )),
        );
        assert!(
            matches!(outcome, virtax_cluster::apply::Outcome::Done(_)),
            "{outcome:?}"
        );
    }
    state
}

fn resolved(disk: &str, digest: &str) -> cluster::Change {
    change(cluster::change::Change::Reported(cluster::Reported {
        reported: Some(cluster::reported::Reported::Resolved(
            cluster::reported::Resolved {
                disk: disk.to_owned(),
                digest: digest.to_owned(),
            },
        )),
        ..Default::default()
    }))
}

/// `state` with `changes` applied in their order.
fn applied(state: &State, changes: &[cluster::Change]) -> State {
    let mut state = state.clone();
    for change in changes {
        let outcome = apply_to(&mut state, change.clone());
        assert!(
            matches!(outcome, virtax_cluster::apply::Outcome::Done(_)),
            "{outcome:?}"
        );
    }
    state
}

/// The frozen layer the disk is made into, as `state` names it.
fn layer(state: &State, disk: &str) -> String {
    let volume = state
        .table::<Volumes>()
        .get(&disk.to_owned())
        .expect("the disk's volume");
    volume.chain[0].layer.clone()
}

/// What the issue saw: one worker's two reports, put into its view in one
/// order and into its queue to the cluster in the other.
#[test]
fn two_images_resolved_at_once_are_named_by_the_order_the_cluster_applies_them_not_the_view_s() {
    let before = making(&["dsk_busybox", "dsk_alpine"]);
    let view = applied(
        &before,
        &[
            resolved("dsk_alpine", ALPINE),
            resolved("dsk_busybox", BUSYBOX),
        ],
    );
    let agreed = applied(
        &before,
        &[
            resolved("dsk_busybox", BUSYBOX),
            resolved("dsk_alpine", ALPINE),
        ],
    );
    assert_ne!(
        layer(&view, "dsk_busybox"),
        layer(&agreed, "dsk_busybox"),
        "the view names busybox's layer otherwise than the cluster"
    );
    assert_ne!(layer(&view, "dsk_alpine"), layer(&agreed, "dsk_alpine"));
}

/// What a lock round the worker's two steps cannot keep away: another
/// node's report agreed between the worker's view taking its own and the
/// cluster applying it.
#[test]
fn another_node_s_image_resolved_first_moves_the_name_a_view_gave_the_layer() {
    let before = making(&["dsk_busybox", "dsk_debian"]);
    let view = applied(&before, &[resolved("dsk_busybox", BUSYBOX)]);
    let agreed = applied(
        &before,
        &[
            resolved("dsk_debian", DEBIAN),
            resolved("dsk_busybox", BUSYBOX),
        ],
    );
    assert_ne!(
        layer(&view, "dsk_busybox"),
        layer(&agreed, "dsk_busybox"),
        "the name the view gave is not the one the cluster records"
    );
}
