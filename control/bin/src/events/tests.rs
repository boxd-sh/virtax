use super::*;

fn event(at: u64) -> Event {
    Event {
        at,
        time: None,
        what: None,
    }
}

fn ats(events: &[Event]) -> Vec<u64> {
    events.iter().map(|event| event.at).collect()
}

#[test]
fn what_happened_after_a_position_is_given_in_order() {
    let log = Log::default();
    log.add(Some(3), Vec::new());
    log.add(Some(5), vec![event(5), event(5)]);
    log.add(Some(8), vec![event(8)]);
    let (all, next) = log.since(log.first(Some(3)));
    assert_eq!(ats(&all), [5, 5, 8]);
    let (later, _) = log.since(log.first(Some(5)));
    assert_eq!(ats(&later), [8]);
    assert!(log.since(log.first(Some(8))).0.is_empty());
    assert!(
        log.since(log.first(None)).0.is_empty(),
        "without after it starts from now"
    );
    assert!(log.since(next).0.is_empty());
}

#[test]
fn a_leader_elected_between_changes_is_told_to_a_stream_that_follows() {
    let log = Log::default();
    log.add(Some(4), vec![event(4)]);
    let following = log.first(None);
    log.add(None, vec![event(0)]);
    log.add(Some(6), vec![event(6)]);
    let (told, _) = log.since(following);
    assert_eq!(
        ats(&told),
        [4, 6],
        "the leader's event takes the position it was told at"
    );
}

#[test]
fn a_leader_elected_before_any_change_is_applied_is_told_from_the_start() {
    let log = Log::default();
    log.add(None, vec![event(0)]);
    log.add(Some(2), vec![event(2)]);
    let (all, _) = log.since(log.first(Some(0)));
    assert_eq!(
        ats(&all),
        [0, 2],
        "after nothing is from the very start, the election before the first change included"
    );
    let (later, _) = log.since(log.first(Some(1)));
    assert_eq!(ats(&later), [2]);
}
