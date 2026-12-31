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
                conversion: 0,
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

/// A worker's cluster with no control node to reach, whose view takes its
/// reports as a worker's does.
fn alone() -> virtax_cluster::Cluster {
    let common: virtax_cluster::Common = toml::from_str(
        "controls = [{ name = \"ctl-0\", at = \"192.0.2.10\" }]\nkek = \"kek\"\nnode_key = \"node key\"",
    )
    .expect("the configuration reads");
    virtax_cluster::Cluster::new(
        virtax_cluster::Node::Learner(virtax_cluster::Learner::Worker(virtax_cluster::Worker {
            name: virtax_cluster::NodeName::from("worker-0".to_owned()),
            at: virtax_cluster::NodeAddress::from("192.0.2.20".to_owned()),
        })),
        common,
    )
    .expect("the cluster is made")
}

fn waiting(disk: &str) -> (cluster::Reported, cluster::Change) {
    let reported = cluster::Reported {
        reported: Some(cluster::reported::Reported::DiskWaiting(
            cluster::reported::DiskWaiting {
                disk: disk.to_owned(),
                why: Some(String::from("fetching its image")),
            },
        )),
        ..Default::default()
    };
    let change = change(cluster::change::Change::Reported(reported.clone()));
    (reported, change)
}

fn disk_of(reported: &cluster::Reported) -> String {
    match &reported.reported {
        Some(cluster::reported::Reported::DiskWaiting(waiting)) => waiting.disk.clone(),
        Some(cluster::reported::Reported::Failed(failed)) => failed.failed.clone(),
        other => panic!("not a report of these tests: {other:?}"),
    }
}

/// The disks of this node's own reports, in the order its view took them.
fn viewed(cluster: &virtax_cluster::Cluster) -> Vec<String> {
    cluster
        .repository()
        .agreed_and_own()
        .1
        .iter()
        .map(|own| match &own.change {
            Some(cluster::change::Change::Reported(reported)) => disk_of(reported),
            other => panic!("not a report: {other:?}"),
        })
        .collect()
}

/// Two reports proposed at once, the second while the first is between the
/// view and the queue: the queue takes them in the order the view did.
#[tokio::test(flavor = "multi_thread")]
async fn two_reports_proposed_at_once_reach_the_view_and_the_queue_in_one_order() {
    let cluster = alone();
    let in_order = super::InOrder::default();
    let (changed, _) = tokio::sync::watch::channel(0);
    let (reports, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let (between, came_in) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            let (reported, change) = waiting("dsk_first");
            super::proposed_in_order(
                &in_order,
                cluster.repository(),
                &changed,
                &reports,
                reported,
                change,
                || {
                    between.send(()).expect("the second is told");
                    std::thread::sleep(std::time::Duration::from_millis(300));
                },
            );
        });
        came_in
            .recv()
            .expect("the first is between the view and the queue");
        let (reported, change) = waiting("dsk_second");
        super::proposed_in_order(
            &in_order,
            cluster.repository(),
            &changed,
            &reports,
            reported,
            change,
            || {},
        );
        first.join().expect("the first proposes");
    });
    let mut sent = Vec::new();
    while let Ok(super::Queue::Report(report)) = queued.try_recv() {
        sent.push(disk_of(&report.reported));
    }
    assert_eq!(viewed(&cluster), ["dsk_first", "dsk_second"]);
    assert_eq!(sent, viewed(&cluster), "the queue's order is the view's");
}

fn failed(disk: &str) -> cluster::Change {
    change(cluster::change::Change::Reported(cluster::Reported {
        reported: Some(cluster::reported::Reported::Failed(
            cluster::reported::Failed {
                failed: disk.to_owned(),
                why: String::from("refused"),
            },
        )),
        ..Default::default()
    }))
}

/// A refusal's follow-up goes behind every report the view took before it,
/// those still on their way to the queue too; and no report passes a
/// barrier.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_s_follow_up_is_queued_behind_what_the_view_took_before_it_and_no_barrier_is_passed()
 {
    let cluster = alone();
    let in_order = super::InOrder::default();
    let (changed, _) = tokio::sync::watch::channel(0);
    let (reports, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let propose = |disk: &str| {
        let (reported, change) = waiting(disk);
        super::proposed_in_order(
            &in_order,
            cluster.repository(),
            &changed,
            &reports,
            reported,
            change,
            || {},
        );
    };
    let mut pending = std::collections::VecDeque::new();
    let (mut barrier, mut settled) = (None, Vec::new());
    propose("dsk_before");
    super::followed_in_order(
        &in_order,
        cluster.repository(),
        &changed,
        &mut queued,
        super::Waiting {
            pending: &mut pending,
            barrier: &mut barrier,
            settled: &mut settled,
        },
        failed("dsk_refused"),
        None,
    );
    let order: Vec<String> = pending
        .iter()
        .map(|report: &super::Queued| disk_of(&report.reported))
        .collect();
    assert_eq!(order, ["dsk_before", "dsk_refused"]);
    assert_eq!(order, viewed(&cluster), "the queue's order is the view's");

    let (answer, _) = tokio::sync::oneshot::channel();
    reports
        .send(super::Queue::Barrier(answer))
        .expect("the barrier is queued");
    propose("dsk_after_the_barrier");
    super::followed_in_order(
        &in_order,
        cluster.repository(),
        &changed,
        &mut queued,
        super::Waiting {
            pending: &mut pending,
            barrier: &mut barrier,
            settled: &mut settled,
        },
        failed("dsk_refused_again"),
        None,
    );
    assert!(barrier.is_some(), "the barrier is taken");
    assert!(
        matches!(queued.try_recv(), Ok(super::Queue::Report(report)) if disk_of(&report.reported) == "dsk_after_the_barrier"),
        "the report after the barrier waits for it, still on its way"
    );
}
