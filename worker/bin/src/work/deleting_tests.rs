use std::cell::RefCell;
use std::collections::BTreeSet;

use super::*;

fn pool() -> PoolVolumeName {
    PoolVolumeName::from("bucket-a")
}

/// What the cluster has agreed, and what is free, as a test sets them.
struct Record {
    agreed: RefCell<BTreeSet<u64>>,
    held: RefCell<BTreeSet<u64>>,
    position: RefCell<u64>,
}

impl Record {
    fn new() -> Self {
        Self {
            agreed: RefCell::new(BTreeSet::new()),
            held: RefCell::new(BTreeSet::new()),
            position: RefCell::new(10),
        }
    }

    fn agree(&self, at: u64, position: u64) {
        self.agreed.borrow_mut().insert(at);
        *self.position.borrow_mut() = position;
    }

    fn look(&self, deleting: &mut Deleting, told: &[u64]) -> Vec<u64> {
        deleting
            .look(
                told.iter().map(|at| (pool(), *at)).collect(),
                Instant::now(),
                &|_, at| self.agreed.borrow().contains(&at),
                *self.position.borrow(),
                &|_, at| !self.held.borrow().contains(&at),
                &|_| {},
            )
            .into_iter()
            .map(|waiting| waiting.at)
            .collect()
    }
}

#[test]
fn with_no_worker_following_a_segment_is_deleted_once_its_give_back_is_agreed() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    assert_eq!(
        record.look(&mut deleting, &[64]),
        Vec::<u64>::new(),
        "not agreed yet"
    );
    record.agree(64, 12);
    assert_eq!(record.look(&mut deleting, &[]), vec![64]);
    assert!(deleting.idle(), "nothing left waiting");
}

#[test]
fn a_worker_following_that_has_not_learned_keeps_the_segment_and_once_it_has_it_goes() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let volume = VolumeName::from("v-0");
    let telling = deleting.begin_telling([volume.clone()]);
    let before = deleting.round();
    record.agree(64, 20);
    assert_eq!(
        record.look(&mut deleting, &[64]),
        Vec::<u64>::new(),
        "never asked"
    );
    deleting.learned(telling, &volume, before, 25);
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "asked before the give-back was seen agreed: it may have been told the segment"
    );
    let after = deleting.round();
    deleting.learned(telling, &volume, after, 19);
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "its view had not reached the give-back"
    );
    let last = deleting.round();
    deleting.learned(telling, &volume, last, 20);
    assert_eq!(record.look(&mut deleting, &[]), vec![64], "it has learned");
}

#[test]
fn a_worker_of_a_build_before_keeps_the_segment_until_its_telling_ends() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let telling = deleting.begin_telling([VolumeName::from("v-0")]);
    record.agree(64, 20);
    assert_eq!(record.look(&mut deleting, &[64]), Vec::<u64>::new());
    deleting.round();
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "it answered nothing it learned"
    );
    deleting.end_telling(telling);
    assert_eq!(
        record.look(&mut deleting, &[]),
        vec![64],
        "the move is over, or called off"
    );
}

#[test]
fn every_worker_following_must_have_learned() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let (one, two) = (VolumeName::from("v-0"), VolumeName::from("v-1"));
    let first = deleting.begin_telling([one.clone()]);
    let second = deleting.begin_telling([two.clone()]);
    record.agree(64, 20);
    assert_eq!(record.look(&mut deleting, &[64]), Vec::<u64>::new());
    let round = deleting.round();
    deleting.learned(first, &one, round, 30);
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "one of two"
    );
    let round = deleting.round();
    deleting.learned(second, &two, round, 30);
    assert_eq!(record.look(&mut deleting, &[]), vec![64]);
}

#[test]
fn a_segment_held_again_before_it_is_deleted_is_never_deleted() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let volume = VolumeName::from("v-0");
    let telling = deleting.begin_telling([volume.clone()]);
    record.agree(64, 20);
    assert_eq!(record.look(&mut deleting, &[64]), Vec::<u64>::new());
    record.held.borrow_mut().insert(64);
    let round = deleting.round();
    deleting.learned(telling, &volume, round, 30);
    assert_eq!(record.look(&mut deleting, &[]), Vec::<u64>::new());
    assert!(deleting.idle(), "let go of: written over when used");
    record.held.borrow_mut().remove(&64);
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "and never after"
    );
}

#[test]
fn a_give_back_never_agreed_is_no_longer_looked_for_after_a_while() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let long_ago = Instant::now() - AGREEING - Duration::from_secs(1);
    let ready = deleting.look(
        vec![(pool(), 64)],
        long_ago,
        &|_, _| false,
        10,
        &|_, _| true,
        &|_| {},
    );
    assert!(ready.is_empty());
    assert_eq!(record.look(&mut deleting, &[]), Vec::<u64>::new());
    assert!(deleting.idle());
    assert_eq!(deleting.let_go, vec![(pool(), 64)], "said, once");
}

#[test]
fn a_give_back_told_again_on_a_new_link_waits_once() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    assert_eq!(record.look(&mut deleting, &[64, 64]), Vec::<u64>::new());
    record.agree(64, 12);
    assert_eq!(record.look(&mut deleting, &[64]), vec![64], "once");
    assert!(deleting.idle());
}

fn holds(deleting: &Deleting, at: u64) -> bool {
    deleting.held().holds(&pool(), at)
}

#[test]
fn a_segment_is_held_in_use_from_its_give_back_until_its_delete_is_told_ended() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    assert_eq!(record.look(&mut deleting, &[64]), Vec::<u64>::new());
    assert!(holds(&deleting, 64), "told given back");
    record.agree(64, 12);
    let ready = record.look(&mut deleting, &[]);
    assert_eq!(ready, vec![64]);
    assert!(
        !holds(&deleting, 64),
        "answered to be ordered, not yet ordered"
    );
    let now = Instant::now();
    deleting.ordered_at(&[(pool(), 64)], now);
    assert!(holds(&deleting, 64), "ordered: its delete may still land");
    assert!(!deleting.idle());
    assert_eq!(deleting.deleted(&[(pool(), 128)], now), Vec::new());
    assert!(holds(&deleting, 64), "another's end lets it go on");
    assert_eq!(deleting.deleted(&[(pool(), 64)], now), Vec::new());
    assert!(
        !holds(&deleting, 64),
        "told ended: no request of it can land"
    );
    assert!(deleting.idle());
}

#[test]
fn a_segment_waiting_for_the_workers_following_is_held_too() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let telling = deleting.begin_telling([VolumeName::from("v-0")]);
    record.agree(64, 20);
    assert_eq!(record.look(&mut deleting, &[64]), Vec::<u64>::new());
    assert!(holds(&deleting, 64));
    deleting.end_telling(telling);
    assert_eq!(record.look(&mut deleting, &[]), vec![64]);
}

#[test]
fn an_order_never_told_ended_is_let_go_of_after_a_while_and_said() {
    let mut deleting = Deleting::default();
    let long_ago = Instant::now() - ORDERED_MOST - Duration::from_secs(1);
    deleting.ordered_at(&[(pool(), 64)], long_ago);
    assert!(holds(&deleting, 64));
    assert_eq!(
        deleting.deleted(&[], Instant::now()),
        vec![(pool(), 64)],
        "let go of, to be said"
    );
    assert!(!holds(&deleting, 64));
    assert!(deleting.idle());
}

#[test]
fn a_draining_worker_orders_no_delete_and_holds_only_what_it_ordered_before() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    let now = Instant::now();
    deleting.ordered_at(&[(pool(), 32)], now);
    let telling = deleting.begin_telling([VolumeName::from("v-0")]);
    record.agree(64, 20);
    assert_eq!(record.look(&mut deleting, &[64, 96]), Vec::<u64>::new());
    let mut let_go = deleting.drained(vec![(pool(), 96), (pool(), 128)]);
    let_go.sort();
    assert_eq!(
        let_go,
        vec![(pool(), 64), (pool(), 96), (pool(), 128)],
        "waiting, told and newly told: each let go of once"
    );
    for at in [64, 96, 128] {
        assert!(!holds(&deleting, at), "{at} is let go of, never deleted");
    }
    assert!(
        holds(&deleting, 32),
        "the delete ordered before the drain may still land"
    );
    deleting.end_telling(telling);
    assert_eq!(
        record.look(&mut deleting, &[]),
        Vec::<u64>::new(),
        "nothing is left to order"
    );
    assert_eq!(deleting.deleted(&[(pool(), 32)], now), Vec::new());
    assert!(deleting.idle());
}

fn share(ats: &[u64]) -> BTreeMap<(PoolVolumeName, u64), AnyLayer> {
    ats.iter()
        .map(|at| {
            (
                (pool(), *at),
                AnyLayer::Disk(format!("d-{at}").as_str().into()),
            )
        })
        .collect()
}

/// A place of this worker's share the agreed state had in use and has no
/// more, freed by the cluster with no storage server telling it, is
/// answered once; nothing at the first look after a start, which has
/// nothing to compare with.
#[test]
fn a_place_of_the_share_the_cluster_freed_is_answered_once_and_none_at_the_first_look() {
    let mut deleting = Deleting::default();
    assert_eq!(deleting.share_seen_at(), None);
    assert_eq!(
        deleting.freed(10, share(&[0, 64, 128])),
        Vec::new(),
        "nothing to compare with at the first look"
    );
    assert_eq!(deleting.share_seen_at(), Some(10));
    assert_eq!(
        deleting.freed(11, share(&[0, 192])),
        vec![(pool(), 64), (pool(), 128)],
        "64 and 128 freed; 192 newly used is not"
    );
    assert_eq!(deleting.freed(12, share(&[0, 192])), Vec::new(), "once");
}

/// What the cluster freed waits as a told give-back does, already agreed:
/// deleted once no worker following reads it, and never when held again
/// before; told given back by the storage server as well, it waits once.
#[test]
fn a_place_the_cluster_freed_waits_as_a_give_back_and_once_if_told_as_well() {
    let record = Record::new();
    let mut deleting = Deleting::default();
    deleting.freed(10, share(&[64, 128]));
    let freed: Vec<u64> = deleting
        .freed(11, share(&[]))
        .into_iter()
        .map(|(_, at)| at)
        .collect();
    record.agree(64, 11);
    record.agree(128, 11);
    record.held.borrow_mut().insert(128);
    let telling = deleting.begin_telling([VolumeName::from("v")]);
    let mut told = freed.clone();
    told.push(64);
    assert_eq!(
        record.look(&mut deleting, &told),
        Vec::<u64>::new(),
        "a follower"
    );
    assert!(holds(&deleting, 64), "held in use while it waits");
    let round = deleting.round();
    deleting.learned(telling, &VolumeName::from("v"), round, 11);
    assert_eq!(
        record.look(&mut deleting, &[]),
        vec![64],
        "64 once; 128 held again is never deleted"
    );
    assert!(deleting.idle());
}

/// A position below the last one looked at frees nothing: a place used
/// later and free earlier is not taken as freed.
#[test]
fn a_position_below_the_last_one_looked_at_frees_nothing() {
    let mut deleting = Deleting::default();
    deleting.freed(10, share(&[0, 64]));
    assert_eq!(deleting.freed(9, share(&[0])), Vec::new(), "gone back");
    assert_eq!(deleting.share_seen_at(), Some(10), "kept as it was");
    assert_eq!(deleting.freed(11, share(&[0])), vec![(pool(), 64)]);
}

/// The order to delete a place the cluster freed names the layer it was
/// freed of; one told given back names none.
#[test]
fn an_order_names_the_layer_a_place_was_freed_of_and_none_for_a_give_back() {
    let mut deleting = Deleting::default();
    deleting.freed(10, share(&[64]));
    deleting.freed(11, share(&[]));
    assert_eq!(
        deleting.naming(vec![(pool(), 64), (pool(), 128)]),
        vec![
            (pool(), 64, Some(AnyLayer::Disk("d-64".into()))),
            (pool(), 128, None),
        ]
    );
    assert_eq!(
        deleting.naming(vec![(pool(), 64)]),
        vec![(pool(), 64, None)],
        "named once"
    );
}

/// A place freed and in use again before it is ordered deleted no longer
/// names the layer it was freed of.
#[test]
fn a_place_freed_and_used_again_before_its_order_names_no_layer() {
    let mut deleting = Deleting::default();
    deleting.freed(10, share(&[64]));
    deleting.freed(11, share(&[]));
    deleting.freed(12, share(&[64]));
    assert_eq!(
        deleting.naming(vec![(pool(), 64)]),
        vec![(pool(), 64, None)]
    );
}

/// A look publishes what it holds before it asks whether a place is free,
/// with what was just told in it, and again with what is ready: a grant
/// between the look and the order never sees a place about to be ordered as
/// free.
#[test]
fn a_look_publishes_what_it_holds_before_asking_whether_a_place_is_free() {
    let record = Record::new();
    record.agree(64, 12);
    let mut deleting = Deleting::default();
    let published: RefCell<Vec<Places>> = RefCell::new(Vec::new());
    let asked_free: RefCell<Vec<usize>> = RefCell::new(Vec::new());
    let ready = deleting.look(
        vec![(pool(), 64)],
        Instant::now(),
        &|_, at| record.agreed.borrow().contains(&at),
        12,
        &|_, _| {
            asked_free.borrow_mut().push(published.borrow().len());
            true
        },
        &|held| published.borrow_mut().push(held),
    );
    assert_eq!(ready.len(), 1);
    assert_eq!(
        asked_free.borrow().as_slice(),
        &[1],
        "published once before the free check"
    );
    let published = published.borrow();
    assert!(
        published[0].holds(&pool(), 64),
        "held before it was asked free"
    );
    assert!(
        published.last().unwrap().holds(&pool(), 64),
        "held while ready, until ordered"
    );
}

/// What this program ordered deleted is kept in a file, and a run of it that
/// starts again reads it and holds those places, granting none, until each
/// is told deleted.
#[test]
fn what_is_ordered_deleted_is_kept_and_held_by_a_run_that_starts_again() {
    let directory = tempfile::tempdir().unwrap();
    let held = directory.path().join("held.json");
    let file = path(&held);
    assert_eq!(kept(&file).unwrap(), Vec::new(), "no file: nothing");
    let mut deleting = Deleting::default();
    deleting.ordered_at(&[(pool(), 64), (pool(), 128)], Instant::now());
    std::fs::write(
        &file,
        serde_json::to_vec(&deleting.ordered_places()).unwrap(),
    )
    .unwrap();
    let again = Deleting::resuming(&kept(&file).unwrap());
    assert!(
        holds(&again, 64) && holds(&again, 128),
        "held by the next run"
    );
    let mut again = again;
    again.deleted(&[(pool(), 64)], Instant::now());
    assert!(!holds(&again, 64) && holds(&again, 128));
    std::fs::write(&file, b"not json").unwrap();
    let said = format!("{:#}", kept(&file).unwrap_err());
    assert!(
        said.contains(&file.display().to_string())
            && said.contains("does not read as the places ordered deleted")
            && said.contains("does not start"),
        "unreadable: the worker does not start, the file named: {said}"
    );
}

/// A delete the storage server says again it still carries out is held
/// anew from then: not let go of at ORDERED_MOST counted from its order.
#[test]
fn a_delete_said_again_to_be_running_is_held_anew_from_then() {
    let start = Instant::now();
    let mut deleting = Deleting::default();
    deleting.ordered_at(&[(pool(), 64)], start);
    let later = start + ORDERED_MOST - Duration::from_secs(1);
    deleting.resumed(&[(pool(), 64)], later);
    let past = start + ORDERED_MOST + Duration::from_secs(1);
    assert_eq!(deleting.deleted(&[], past), Vec::new(), "held anew");
    assert!(holds(&deleting, 64));
    assert_eq!(
        deleting.deleted(&[], later + ORDERED_MOST + Duration::from_secs(1)),
        vec![(pool(), 64)],
        "let go once nothing is said for the bound"
    );
}
