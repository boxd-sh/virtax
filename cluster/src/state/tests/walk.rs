use std::time::{Duration, Instant};

use super::allocations::{counted, holding};
use super::{Accounts, ByDirectory, ByDirectoryKind, Table, account, cost_of, issuers, issuers_of};
use crate::proto;

fn table_of(issuers: &[&str]) -> Table<ByDirectoryKind> {
    let mut table = Table::<ByDirectoryKind>::default();
    for issuer in issuers {
        table.put(account(issuer, "x", 1)).expect("put");
    }
    table
}

#[test]
fn a_walk_in_blob_order_runs_from_either_end() {
    let mut table = table_of(&["z", "m", "a", "q"]);
    table.delete(&"m".into());
    table.put(account("m", "x", 2)).expect("put");
    table.put(account("a", "y", 3)).expect("put");
    assert_eq!(issuers(&table), ["z", "a", "q", "m"]);
    assert_eq!(
        issuers_of(table.in_order().rev()),
        ["m", "q", "a", "z"],
        "from the end, the last put first"
    );
    assert_eq!(
        table.in_order().next_back().map(|row| row.issuer.clone()),
        Some(String::from("m"))
    );
    let both = cost_of(|| {
        let mut walk = table.in_order();
        walk.next();
        walk.next_back();
    });
    assert_eq!(both.walks, 1, "one walk, whichever end it is read from");
}

#[test]
fn the_rows_of_some_keys_come_in_blob_order_each_once() {
    let mut table = table_of(&["z", "m", "a", "q", "b"]);
    table.delete(&"z".into());
    table.put(account("z", "x", 1)).expect("put");
    let keys: Vec<String> = ["z", "a", "nobody", "q", "a", "m"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        issuers_of(table.in_order_of(&keys)),
        ["m", "a", "q", "z"],
        "blob order, not key order: a key given twice once, a key without a row none"
    );
    assert_eq!(
        issuers_of(table.in_order_of(&keys).rev()),
        ["z", "q", "a", "m"],
        "from the end too"
    );
    let cost = cost_of(|| {
        let _ = table.in_order_of(&keys).count();
    });
    assert_eq!(
        (cost.read, cost.walks),
        (6, 0),
        "a read for each key given, and no walk"
    );
    assert_eq!(table.in_order_of(&[]).count(), 0);
}

#[test]
fn a_row_put_where_it_stands_is_what_every_read_gives() {
    let mut table = table_of(&["a", "b", "c"]);
    let held = table.clone();
    table.put(account("b", "y", 9)).expect("put");
    let b = String::from("b");
    let put = |row: Option<&proto::AcmeAccount>| {
        row.map(|row| (row.directory.clone(), row.credentials.clone()))
    };
    let new = Some((String::from("y"), vec![9]));
    assert_eq!(put(table.get(&b)), new, "by key");
    assert_eq!(
        put(table.in_order().nth(1)),
        new,
        "in blob order, at its place"
    );
    assert_eq!(put(table.in_order().rev().nth(1)), new, "from the end");
    assert_eq!(
        put(table.scan(b.clone()..=b.clone()).next()),
        new,
        "in key order"
    );
    assert_eq!(
        put(table.in_order_of([&b]).next()),
        new,
        "by its key in blob order"
    );
    assert_eq!(
        issuers_of(table.by_in_order::<ByDirectory>(String::from("y")..=String::from("y"))),
        ["b"],
        "found under the value of the row put"
    );
    assert_eq!(
        issuers_of(table.by_in_order::<ByDirectory>(String::from("x")..=String::from("x"))),
        ["a", "c"],
        "and no more under the value it had"
    );
    assert_eq!(
        put(held.get(&b)),
        Some((String::from("x"), vec![1])),
        "a copy taken before keeps the row it had, by key"
    );
    assert_eq!(
        put(held.in_order().nth(1)),
        Some((String::from("x"), vec![1])),
        "and in blob order"
    );
}

#[test]
fn a_copy_of_a_table_allocates_nothing() {
    let mut table = Table::<ByDirectoryKind>::default();
    for n in 0..1_000u16 {
        table
            .put(account(&format!("i{n:04}"), &format!("d{}", n % 7), 1))
            .expect("put");
    }
    let mut copy = None;
    assert_eq!(counted(|| copy = Some(table.clone())), 0);
    assert!(copy.is_some_and(|copy| copy == table));
}

/// A row about as long as a machine's (91 bytes written for one with a disk
/// and a net).
fn row(n: usize) -> proto::AcmeAccount {
    proto::AcmeAccount {
        issuer: format!("mch_{n:05}.{:016x}", n * 7919),
        directory: format!("https://acme.example/directory/{}", n % 4),
        credentials: vec![7; 32],
    }
}

fn each(took: Duration, times: usize) -> Duration {
    took / u32::try_from(times).expect("few")
}

#[test]
#[ignore = "a measurement, run in release"]
fn what_a_table_s_calls_cost_at_1000_and_25000_rows() {
    for n in [1_000, 25_000] {
        let rows: Vec<proto::AcmeAccount> = (0..n).map(row).collect();
        let (listed, list_bytes) = holding(|| rows.clone());
        let (mut table, table_bytes) =
            holding(|| Table::<Accounts>::of(rows.clone()).expect("keys"));
        let started = Instant::now();
        let mut seen = 0;
        for _ in 0..100 {
            seen += table
                .in_order()
                .filter(|row| row.directory.ends_with('1'))
                .count();
        }
        let walk = each(started.elapsed(), 100);
        let started = Instant::now();
        for _ in 0..100 {
            seen += listed
                .iter()
                .filter(|row| row.directory.ends_with('1'))
                .count();
        }
        let list_walk = each(started.elapsed(), 100);
        let keys: Vec<String> = rows
            .iter()
            .step_by(7)
            .map(|row| row.issuer.clone())
            .collect();
        let started = Instant::now();
        for key in &keys {
            seen += table.get(key).map_or(0, |row| row.credentials.len());
        }
        let get = each(started.elapsed(), keys.len());
        let started = Instant::now();
        for key in &keys {
            let mut changed = table.get(key).cloned().expect("held");
            changed.credentials[0] = 8;
            table.put(changed).expect("put");
        }
        let in_place = each(started.elapsed(), keys.len());
        let started = Instant::now();
        for key in &keys {
            table.delete(key);
        }
        let delete = each(started.elapsed(), keys.len());
        let started = Instant::now();
        for at in 0..keys.len() {
            let new = row(n + at);
            let key = new.issuer.clone();
            table.put(new).expect("put");
            table.delete(&key);
        }
        let new_and_out = each(started.elapsed(), keys.len());
        let started = Instant::now();
        let copy = table.clone();
        let clone = started.elapsed();
        let allocations = counted(|| drop(table.clone()));
        println!(
            "virtax-try: {n} rows: walk {walk:?} (a Vec {list_walk:?}); get {get:?}; put in place {in_place:?}; delete {delete:?}; put new then delete {new_and_out:?}; clone {clone:?}, {allocations} allocations; bytes a row: list {}, table {} ({} {})",
            list_bytes / n as i64,
            table_bytes / n as i64,
            seen,
            copy.len()
        );
    }
}
