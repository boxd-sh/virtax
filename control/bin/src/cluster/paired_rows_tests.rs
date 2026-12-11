use super::*;
use virtax_cluster::proto::AcmeAccount;
use virtax_cluster::state::{Accounts, State as Held, Table};
use virtax_control_api::cluster::Changed;

fn account(issuer: &str, credential: u8) -> AcmeAccount {
    AcmeAccount {
        issuer: issuer.to_owned(),
        directory: String::from("https://acme.example/dir"),
        credentials: vec![credential],
    }
}

fn put(state: &mut Held, issuer: &str, credential: u8) {
    let Ok(_) = state.put::<Accounts>(account(issuer, credential));
}

fn listed(state: &Held) -> Vec<AcmeAccount> {
    state.table::<Accounts>().in_order().cloned().collect()
}

type Pairs = (
    Vec<(String, Option<AcmeAccount>, AcmeAccount)>,
    Vec<(String, AcmeAccount)>,
);

fn owned(paired: Paired<'_, AcmeAccount>) -> Pairs {
    (
        paired
            .changed
            .into_iter()
            .map(|(id, was, now)| (id.to_owned(), was.cloned(), now.clone()))
            .collect(),
        paired
            .gone
            .into_iter()
            .map(|(id, was)| (id.to_owned(), was.clone()))
            .collect(),
    )
}

/// The events `changes` gives for the pairs, as each kind's events are told
/// from them: one for each thing changed, then one for each thing gone.
fn told(pairs: &Pairs) -> Vec<event::What> {
    let changed = pairs.0.iter().map(|(id, ..)| (id, false));
    let gone = pairs.1.iter().map(|(id, _)| (id, true));
    changed
        .chain(gone)
        .map(|(id, gone)| {
            event::What::Changed(Changed {
                of: changed::Of::Disk as i32,
                id: id.clone(),
                gone,
            })
        })
        .collect()
}

fn both(before: &Held, after: &Held) -> (Pairs, Pairs) {
    let (was, now) = (listed(before), listed(after));
    let by_list = owned(paired(&was, &now, |account| &account.issuer));
    let rows = Table::paired(before.table::<Accounts>(), after.table::<Accounts>());
    let by_key = (
        rows.changed
            .into_iter()
            .map(|(key, was, now)| (key.clone(), was.cloned(), now.clone()))
            .collect(),
        rows.gone
            .into_iter()
            .map(|(key, was)| (key.clone(), was.clone()))
            .collect(),
    );
    (by_list, by_key)
}

#[test]
fn rows_pair_as_their_lists_do_where_list_order_is_not_key_order() {
    let mut before = Held::default();
    for (issuer, credential) in [("c", 1), ("a", 2), ("b", 3), ("e", 4)] {
        put(&mut before, issuer, credential);
    }
    let mut after = before.clone();
    after.delete::<Accounts>(&String::from("a"));
    put(&mut after, "a", 5);
    put(&mut after, "b", 6);
    put(&mut after, "d", 7);
    after.delete::<Accounts>(&String::from("c"));
    let issuers: Vec<String> = listed(&after)
        .into_iter()
        .map(|account| account.issuer)
        .collect();
    assert_eq!(issuers, ["b", "e", "a", "d"], "list order is not key order");

    let (by_list, by_key) = both(&before, &after);
    assert_eq!(by_key, by_list);
    assert_eq!(told(&by_key), told(&by_list));
    let changed: Vec<&str> = by_key.0.iter().map(|(id, ..)| id.as_str()).collect();
    let gone: Vec<&str> = by_key.1.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(changed, ["a", "b", "d"]);
    assert_eq!(gone, ["c"]);
    assert_eq!(
        by_key.0[0].1.as_ref().map(|was| was.credentials.clone()),
        Some(vec![2]),
        "a row taken out and put back is paired with what it was"
    );
    assert_eq!(by_key.0[2].1, None, "a new row was nothing before");
}

#[test]
fn rows_unchanged_pair_as_nothing() {
    let mut before = Held::default();
    for (issuer, credential) in [("b", 1), ("a", 2)] {
        put(&mut before, issuer, credential);
    }
    let mut after = before.clone();
    put(&mut after, "a", 2);
    let (by_list, by_key) = both(&before, &after);
    assert_eq!(by_key, by_list);
    assert!(by_key.0.is_empty() && by_key.1.is_empty());
}

#[test]
fn rows_pair_as_their_lists_do_over_many_writes() {
    let mut dice: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut roll = |below: u64| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice % below
    };
    let issuers = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let mut state = Held::default();
    let mut compared = 0;
    for _ in 0..400 {
        let before = state.clone();
        for _ in 0..=roll(4) {
            let issuer = issuers[roll(issuers.len() as u64) as usize];
            match roll(3) {
                0 => {
                    state.delete::<Accounts>(&String::from(issuer));
                }
                1 => {
                    state.delete::<Accounts>(&String::from(issuer));
                    put(&mut state, issuer, roll(4) as u8);
                }
                _ => put(&mut state, issuer, roll(4) as u8),
            }
        }
        let (by_list, by_key) = both(&before, &state);
        assert_eq!(by_key, by_list, "from {before:?} to {state:?}");
        assert_eq!(told(&by_key), told(&by_list));
        compared += usize::from(!by_key.0.is_empty() || !by_key.1.is_empty());
    }
    assert!(compared > 300, "only {compared} steps changed anything");
}
