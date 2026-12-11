use std::sync::Arc;

use super::{Change, Repository, of_the_pool};
use crate::apply;
use crate::proto;
use crate::raft::Shared;
use crate::state::{Accounts, State, cost_of};

fn account(issuer: &str, credential: u8) -> Change {
    Change {
        change: Some(proto::change::Change::AcmeAccount(proto::AcmeAccount {
            issuer: issuer.into(),
            directory: "https://x.example/d".into(),
            credentials: vec![credential],
        })),
    }
}

fn granted(at: u64) -> Change {
    Change {
        change: Some(proto::change::Change::Reported(proto::Reported {
            reported: Some(proto::reported::Reported::Granted(
                proto::reported::Granted {
                    runs: Vec::new(),
                    granted: Some(proto::Segment {
                        on: "pool".into(),
                        at,
                        r#use: None,
                    }),
                    to: Some(proto::StoredLayerName {
                        name: Some(proto::stored_layer_name::Name::Disk("lyr_live".into())),
                    }),
                    by: "worker-0".into(),
                    also: Vec::new(),
                },
            )),
            ..Default::default()
        })),
    }
}

/// What the view must be: `changes` applied in order to a deep copy of the
/// agreed state, as this node's own.
fn expected(agreed: &State, changes: &[Change]) -> State {
    let mut state = State::decode(&agreed.encode()).expect("a deep copy");
    for change in changes {
        let _ = apply::apply_own(&mut state, change.clone(), "worker-0");
    }
    state
}

#[test]
fn each_view_is_its_changes_applied_to_the_version_through_appends_forgets_and_new_versions() {
    let shared = Arc::new(Shared::holding(proto::State::default()));
    let repository = Repository::new(Some(Arc::clone(&shared)), "worker-0");
    let mut pending: Vec<Change> = Vec::new();
    let mut dice = 11u64;
    for step in 0..400u64 {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        match dice % 9 {
            0 if !pending.is_empty() => {
                let gone = pending.remove((dice as usize / 9) % pending.len());
                repository.forget(&gone);
            }
            1 => {
                let mut next = State::clone(&shared.current().state);
                let Ok(_) = next.put::<Accounts>(proto::AcmeAccount {
                    issuer: format!("agreed-{step}"),
                    directory: "d".into(),
                    credentials: vec![1],
                });
                shared.hand(step + 2, next);
            }
            2..=4 => {
                let change = granted(step * 4096);
                repository.register(change.clone());
                pending.push(change);
            }
            _ => {
                let change = account(&format!("i{}", dice % 13), step as u8);
                repository.register(change.clone());
                pending.push(change);
            }
        }
        let agreed = shared.current().state;
        assert_eq!(
            *repository.merged(),
            expected(&agreed, &pending),
            "step {step}: the view of every own change"
        );
        let light: Vec<Change> = pending
            .iter()
            .filter(|change| !of_the_pool(change))
            .cloned()
            .collect();
        assert_eq!(
            *repository.merged_light(),
            expected(&agreed, &light),
            "step {step}: the view of all but the pool's"
        );
    }
}

#[test]
fn a_change_appended_is_applied_alone_to_the_view_made_before() {
    let shared = Arc::new(Shared::holding(proto::State::default()));
    let repository = Repository::new(Some(Arc::clone(&shared)), "worker-0");
    let _ = repository.merged();
    let count = 200u64;
    let cost = cost_of(|| {
        for n in 0..count {
            repository.register(account(&format!("i{n}"), 1));
            let view = repository.merged();
            assert_eq!(view.table::<Accounts>().len() as u64, n + 1);
        }
    });
    assert_eq!(
        cost.written,
        2 * count,
        "each appended change wrote its own delete and put once, not every change before it again"
    );
    let _ = repository.merged_light();
    let cost = cost_of(|| {
        repository.register(account("one more", 1));
        let _ = repository.merged_light();
    });
    assert_eq!(
        cost.written, 2,
        "the light view too applies an appended change alone"
    );
}

fn looked(repository: &Repository) -> u64 {
    repository.looked.load(std::sync::atomic::Ordering::Relaxed)
}

#[test]
fn reading_a_view_with_nothing_new_looks_at_no_change_and_a_burst_at_its_own() {
    let shared = Arc::new(Shared::holding(proto::State::default()));
    let repository = Repository::new(Some(Arc::clone(&shared)), "worker-0");
    let read = |repository: &Repository| {
        let before = looked(repository) + super::sorted();
        let _ = repository.merged();
        let _ = repository.merged_light();
        looked(repository) + super::sorted() - before
    };
    for n in 0..10_000u64 {
        repository.register(granted(n * 4096));
    }
    for n in 0..100u8 {
        repository.register(account(&format!("i{n}"), n));
    }
    assert_eq!(
        read(&repository),
        10_100 + 100,
        "made once: every change, and the light view's own"
    );
    for _ in 0..100 {
        assert_eq!(
            read(&repository),
            0,
            "read again with nothing new: no change looked at, applied or sorted"
        );
    }
    let copied = crate::state::tests::allocations::counted(|| {
        let _ = repository.merged();
        let _ = repository.merged_light();
    });
    assert_eq!(copied, 0, "read again with nothing new: nothing copied");
    let mut burst = 0;
    let mut light_copied = 0;
    for n in 0..1_000u64 {
        repository.register(granted((10_000 + n) * 4096));
        light_copied += crate::state::tests::allocations::counted(|| {
            let _ = repository.merged_light();
        });
        burst += read(&repository);
    }
    assert_eq!(
        light_copied, 0,
        "a light read after each pool change copies nothing: the pool's changes are not its"
    );
    assert_eq!(
        burst, 1_000,
        "a burst of pool changes: the full view looks at each once, the light view at none"
    );
}
