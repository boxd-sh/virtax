use std::time::{Duration, Instant, SystemTime};

use super::{Watch, Watched, looked, looked_after};

const AFTER: Duration = Duration::from_secs(3600);

struct Leader {
    watched: Option<Watched>,
    began: Instant,
    wall: SystemTime,
    raised: bool,
}

impl Leader {
    fn new() -> Self {
        Self {
            watched: None,
            began: Instant::now(),
            wall: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
            raised: false,
        }
    }

    /// One look, `at` seconds into the test.
    fn look(&mut self, at: u64, leading: bool, to: Option<u32>, after: Duration) -> bool {
        let (watched, now) = looked(
            self.watched,
            leading,
            to,
            self.began + Duration::from_secs(at),
            self.wall + Duration::from_secs(at),
            after,
        );
        self.watched = watched;
        self.raised |= now;
        now
    }
}

#[test]
fn rules_all_nodes_could_apply_for_less_than_the_time_are_not_raised() {
    let mut leader = Leader::new();
    for at in (0..3600).step_by(60) {
        assert!(
            !leader.look(at, true, Some(2), AFTER),
            "raised after {at} s"
        );
    }
    assert!(!leader.raised);
}

#[test]
fn rules_all_nodes_could_apply_for_the_whole_time_are_raised() {
    let mut leader = Leader::new();
    assert!(!leader.look(0, true, Some(2), AFTER));
    assert!(!leader.look(3599, true, Some(2), AFTER));
    assert!(leader.look(3600, true, Some(2), AFTER));
}

#[test]
fn a_node_that_says_it_applies_less_in_between_starts_the_time_again() {
    let mut leader = Leader::new();
    leader.look(0, true, Some(2), AFTER);
    leader.look(3000, true, None, AFTER);
    assert!(!leader.look(3001, true, Some(2), AFTER));
    assert!(
        !leader.look(3600, true, Some(2), AFTER),
        "the hour counts from when all could again"
    );
    assert!(leader.look(3001 + 3600, true, Some(2), AFTER));
}

#[test]
fn newer_rules_all_can_apply_start_the_time_again() {
    let mut leader = Leader::new();
    leader.look(0, true, Some(2), AFTER);
    assert!(!leader.look(3600, true, Some(3), AFTER));
    assert!(leader.look(7200, true, Some(3), AFTER));
}

#[test]
fn a_control_node_that_becomes_the_leader_starts_the_time_again() {
    let mut leader = Leader::new();
    leader.look(0, false, Some(2), AFTER);
    leader.look(3000, false, Some(2), AFTER);
    assert!(!leader.look(3001, true, Some(2), AFTER));
    assert!(
        !leader.look(3600, true, Some(2), AFTER),
        "it did not watch before it led"
    );
    assert!(leader.look(3001 + 3600, true, Some(2), AFTER));
}

#[test]
fn a_leader_that_stops_leading_for_a_while_starts_the_time_again() {
    let mut leader = Leader::new();
    leader.look(0, true, Some(2), AFTER);
    leader.look(1800, false, Some(2), AFTER);
    assert!(!leader.look(3600, true, Some(2), AFTER));
    assert!(leader.look(7200, true, Some(2), AFTER));
}

#[test]
fn with_no_time_given_to_wait_the_rules_are_raised_at_once() {
    let mut leader = Leader::new();
    assert!(leader.look(0, true, Some(2), Duration::ZERO));
}

#[test]
fn the_leader_answers_the_due_time_it_keeps_starting_its_watch_when_it_watches_nothing_yet() {
    let watch = Watch::default();
    let mut leader = Leader::new();
    let mut said = Vec::new();
    let asked = leader.began + Duration::from_millis(5);
    let answered = watch.due_or_begin(2, AFTER, asked, leader.wall, |to, due| {
        said.push((to, due));
    });
    assert_eq!(
        answered,
        leader.wall + AFTER,
        "asked before its first look, the leader starts its watch then"
    );
    leader.watched = *watch.0.lock().unwrap();
    leader.look(1, true, Some(2), AFTER);
    assert_eq!(
        leader.watched.map(|watched| watched.wall + AFTER),
        Some(answered),
        "its first look keeps the watch the answer began: the time does not move"
    );
    *watch.0.lock().unwrap() = leader.watched;
    let again = watch.due_or_begin(
        2,
        AFTER,
        leader.began + Duration::from_secs(2),
        leader.wall + Duration::from_secs(2),
        |to, due| said.push((to, due)),
    );
    assert_eq!(again, answered, "asked again, the same time");
    assert_eq!(
        said,
        [(2, answered), (2, answered)],
        "and so another control node is told"
    );
    let other = watch.due_or_begin(
        3,
        AFTER,
        leader.began + Duration::from_secs(3),
        leader.wall + Duration::from_secs(3),
        |_, _| {},
    );
    assert_eq!(
        other,
        leader.wall + Duration::from_secs(3) + AFTER,
        "newer rules all can apply start the time again"
    );
}

#[test]
fn a_watch_a_question_began_after_the_look_read_is_kept_by_that_look() {
    let watch = Watch::default();
    let leader = Leader::new();
    let read = leader.began;
    let asked = leader.began + Duration::from_millis(3);
    let answered = watch.due_or_begin(2, AFTER, asked, leader.wall, |_, _| {});
    let begun = *watch.0.lock().unwrap();
    let (kept, now) = looked_after(
        begun,
        read,
        true,
        None,
        leader.began + Duration::from_millis(5),
        leader.wall,
        AFTER,
    );
    assert_eq!(
        (kept, now),
        (begun, false),
        "a reading taken before the question cannot clear the watch it began"
    );
    let (next, _) = looked_after(
        kept,
        leader.began + Duration::from_secs(1),
        true,
        Some(2),
        leader.began + Duration::from_secs(1),
        leader.wall + Duration::from_secs(1),
        AFTER,
    );
    assert_eq!(
        next.map(|next| next.wall + AFTER),
        Some(answered),
        "and the next look keeps it"
    );
    let (cleared, _) = looked_after(
        next,
        leader.began + Duration::from_secs(2),
        true,
        None,
        leader.began + Duration::from_secs(2),
        leader.wall + Duration::from_secs(2),
        AFTER,
    );
    assert_eq!(cleared, None, "a reading newer than the watch judges it");
}

/// Counts the lines that say the leader watches newer rules.
struct Begun(std::sync::Arc<std::sync::atomic::AtomicUsize>);

struct Said(bool);

impl tracing::field::Visit for Said {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}").starts_with("every node can apply newer rules");
        }
    }
}

impl tracing::Subscriber for Begun {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut said = Said(false);
        event.record(&mut said);
        if said.0 {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Whether the test `name` runs here: it does in a process of its own, run
/// again here alone. A line's callsite is given its interest once for the
/// process, by the first thread to reach it; the tests beside this one
/// reach the same lines with no subscriber, and one of them can leave the
/// line counted here as of interest to none while this test runs.
fn in_a_process_of_its_own(name: &str) -> bool {
    if std::env::var_os("VIRTAX_TEST_ALONE").is_some() {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args([name, "--exact", "--test-threads=1"])
        .env("VIRTAX_TEST_ALONE", "1")
        .status()
        .expect("the test in a process of its own");
    assert!(status.success(), "{name} failed in a process of its own");
    false
}

#[test]
fn a_watch_a_question_begins_is_said_once_as_one_the_look_begins_is() {
    if !in_a_process_of_its_own(
        "build::tests::a_watch_a_question_begins_is_said_once_as_one_the_look_begins_is",
    ) {
        return;
    }
    let begun = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let watch = Watch::default();
    let leader = Leader::new();
    let count = || begun.load(std::sync::atomic::Ordering::SeqCst);
    tracing::subscriber::with_default(Begun(std::sync::Arc::clone(&begun)), || {
        watch.due_or_begin(2, AFTER, leader.began, leader.wall, |_, _| {});
        assert_eq!(count(), 1, "the question that begins the watch says so");
        watch.due_or_begin(
            2,
            AFTER,
            leader.began + Duration::from_secs(1),
            leader.wall,
            |_, _| {},
        );
        assert_eq!(count(), 1, "one that finds it begun says nothing");
        watch.due_or_begin(
            3,
            AFTER,
            leader.began + Duration::from_secs(2),
            leader.wall,
            |_, _| {},
        );
        assert_eq!(count(), 2, "newer rules begin it again, and say so");
    });
}
