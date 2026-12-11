use super::{Accounts, State, Table, account, cost_of};
use crate::proto;

fn holding(rows: &[(&str, u8)]) -> State {
    let mut state = State::default();
    for (issuer, credential) in rows {
        let Ok(_) = state.put::<Accounts>(account(issuer, "x", *credential));
    }
    state
}

type Owned = (
    Vec<(String, Option<proto::AcmeAccount>, proto::AcmeAccount)>,
    Vec<(String, proto::AcmeAccount)>,
);

fn paired(before: &State, after: &State) -> Owned {
    let pairs = Table::paired(before.table::<Accounts>(), after.table::<Accounts>());
    (
        pairs
            .changed
            .into_iter()
            .map(|(key, was, now)| (key.clone(), was.cloned(), now.clone()))
            .collect(),
        pairs
            .gone
            .into_iter()
            .map(|(key, was)| (key.clone(), was.clone()))
            .collect(),
    )
}

fn keys(owned: &Owned) -> (Vec<&str>, Vec<&str>) {
    (
        owned.0.iter().map(|(key, ..)| key.as_str()).collect(),
        owned.1.iter().map(|(key, _)| key.as_str()).collect(),
    )
}

#[test]
fn two_versions_compare_only_the_row_written_between_them() {
    let rows: Vec<(String, u8)> = (0..500).map(|n| (format!("i{n:03}"), 1)).collect();
    let rows: Vec<(&str, u8)> = rows.iter().map(|(i, c)| (i.as_str(), *c)).collect();
    let before = holding(&rows);
    let mut after = before.clone();
    let Ok(_) = after.put::<Accounts>(account("i250", "x", 2));
    let mut owned = None;
    let cost = cost_of(|| owned = Some(paired(&before, &after)));
    let owned = owned.expect("paired");
    assert_eq!(keys(&owned), (vec!["i250"], vec![]));
    assert_eq!(cost.read, 1, "only the row written is compared: {cost:?}");
    assert_eq!(cost.walks, 2, "each table is walked once: {cost:?}");

    let cost = cost_of(|| {
        let same = paired(&before, &before.clone());
        assert_eq!(keys(&same), (vec![], vec![]));
    });
    assert_eq!(cost.read, 0, "a copy shares every row: {cost:?}");
}

#[test]
fn a_row_put_again_as_it_was_is_compared_and_is_no_change() {
    let before = holding(&[("a", 1), ("b", 2)]);
    let mut after = before.clone();
    let Ok(_) = after.put::<Accounts>(account("a", "x", 1));
    let mut owned = None;
    let cost = cost_of(|| owned = Some(paired(&before, &after)));
    assert_eq!(keys(&owned.expect("paired")), (vec![], vec![]));
    assert_eq!(cost.read, 1, "{cost:?}");
}

#[test]
fn two_unrelated_tables_pair_by_what_their_rows_hold() {
    let before = holding(&[("d", 1), ("a", 1), ("c", 3), ("b", 2)]);
    let after = holding(&[("e", 5), ("b", 2), ("a", 9), ("bb", 4), ("d", 1)]);
    let mut owned = None;
    let cost = cost_of(|| owned = Some(paired(&before, &after)));
    let owned = owned.expect("paired");
    assert_eq!(keys(&owned), (vec!["a", "bb", "e"], vec!["c"]));
    assert_eq!(
        owned.0[0].1.as_ref().map(|was| was.credentials.clone()),
        Some(vec![1])
    );
    assert_eq!(owned.0[1].1, None);
    assert_eq!(owned.0[2].1, None);
    assert_eq!(owned.1[0].1.credentials, [3]);
    assert_eq!(cost.read, 3, "every key in both is compared: {cost:?}");
}

#[test]
fn empty_tables_pair_as_all_new_or_all_gone() {
    let some = holding(&[("b", 1), ("a", 2)]);
    let none = State::default();
    assert_eq!(keys(&paired(&none, &some)), (vec!["a", "b"], vec![]));
    assert_eq!(keys(&paired(&some, &none)), (vec![], vec!["a", "b"]));
    assert_eq!(keys(&paired(&none, &none)), (vec![], vec![]));
}

/// No write of the table rebuilds a row's entry while keeping its
/// allocation (a put makes a new one, an update puts only a changed row),
/// so the case is made by hand: maps made anew around the same rows.
#[test]
fn rows_shared_in_maps_made_anew_are_passed_over_by_their_allocation() {
    let before = holding(&[("c", 1), ("a", 2), ("b", 3)]);
    let table = before.table::<Accounts>();
    let rebuilt = table.rebuilt();
    let cost = cost_of(|| {
        let pairs = Table::paired(table, &rebuilt);
        assert!(pairs.changed.is_empty() && pairs.gone.is_empty());
    });
    assert_eq!(
        cost.read, 0,
        "the same rows, wherever the maps keep them: {cost:?}"
    );
}
