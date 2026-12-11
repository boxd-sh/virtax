use std::collections::BTreeMap;

use super::{Field, Kind, Table};
use crate::proto;

struct Things;

impl Field for Things {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for Things {
    type Indexes = ThingIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }
}

crate::index!(ByGroup on Things: String = |row| (!row.directory.is_empty()).then(|| row.directory.clone()));
crate::index!(ByLabel on Things: u8 = |row| row.credentials.iter().copied());
crate::index!(ByPair on Things: (String, String) = |row| Some((row.directory.clone(), row.issuer.clone())));
crate::indexes!(ThingIndexes for Things { ByGroup, ByLabel, ByPair });

struct Named;

impl Field for Named {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for Named {
    type Indexes = NamedIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }
}

crate::index!(unique UniqueName on Named: String = |row| (!row.directory.is_empty()).then(|| row.directory.clone()));
crate::index!(NamedLabel on Named: u8 = |row| row.credentials.iter().copied());
crate::indexes!(NamedIndexes for Named { NamedLabel; unique UniqueName });

struct Fragile;

impl Field for Fragile {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for Fragile {
    type Indexes = FragileIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }
}

crate::index!(Sound on Fragile: String = |row| Some(row.directory.clone()));
crate::index!(Breaks on Fragile: u8 = |row| {
    assert!(row.directory != "boom", "this declaration panics");
    row.credentials.first().copied()
});
crate::index!(SoundToo on Fragile: usize = |row| Some(row.credentials.len()));
crate::indexes!(FragileIndexes for Fragile { Sound, Breaks, SoundToo });

fn thing(id: &str, group: &str, labels: &[u8]) -> proto::AcmeAccount {
    proto::AcmeAccount {
        issuer: id.into(),
        directory: group.into(),
        credentials: labels.to_vec(),
    }
}

fn ids<'a>(rows: impl IntoIterator<Item = &'a proto::AcmeAccount>) -> Vec<String> {
    rows.into_iter().map(|row| row.issuer.clone()).collect()
}

/// The rows of a kind as a plain model holds them: by key, and in the order
/// they were first put.
#[derive(Clone, Default)]
struct Model {
    rows: BTreeMap<String, proto::AcmeAccount>,
    order: Vec<String>,
}

impl Model {
    fn put(&mut self, row: proto::AcmeAccount) {
        if !self.rows.contains_key(&row.issuer) {
            self.order.push(row.issuer.clone());
        }
        self.rows.insert(row.issuer.clone(), row);
    }

    fn delete(&mut self, id: &str) {
        if self.rows.remove(id).is_some() {
            self.order.retain(|held| held != id);
        }
    }

    fn pairs(&self) -> Vec<String> {
        let mut all: Vec<(&String, &String)> = self
            .rows
            .values()
            .map(|row| (&row.directory, &row.issuer))
            .collect();
        all.sort();
        all.into_iter().map(|(_, id)| id.clone()).collect()
    }
}

/// Every question the index layer answers, against the model.
fn holds(table: &Table<Things>, model: &Model, what: &str) {
    assert_eq!(ids(table.in_order()), model.order, "{what}: blob order");
    assert_eq!(
        ids(table.scan(..)),
        model.rows.keys().cloned().collect::<Vec<_>>(),
        "{what}: key order"
    );
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut labels: BTreeMap<u8, Vec<String>> = BTreeMap::new();
    for row in model.rows.values() {
        if !row.directory.is_empty() {
            groups
                .entry(row.directory.clone())
                .or_default()
                .push(row.issuer.clone());
        }
        let mut own: Vec<u8> = row.credentials.clone();
        own.sort_unstable();
        own.dedup();
        for label in own {
            labels.entry(label).or_default().push(row.issuer.clone());
        }
    }
    let held: BTreeMap<String, Vec<String>> = table.entries::<ByGroup>().into_iter().collect();
    assert_eq!(held, groups, "{what}: the group index's entries");
    let held: BTreeMap<u8, Vec<String>> = table.entries::<ByLabel>().into_iter().collect();
    assert_eq!(held, labels, "{what}: the label index's entries");
    for group in ["", "g0", "g1", "g2", "g3", "g4", "nobody"] {
        let wanted = groups.get(group).cloned().unwrap_or_default();
        assert_eq!(
            ids(table.on::<ByGroup>(&group.to_string())),
            wanted,
            "{what}: on {group}"
        );
        assert_eq!(
            table.count::<ByGroup>(&group.to_string()),
            wanted.len() as u64,
            "{what}: count {group}"
        );
    }
    for label in 0..7u8 {
        let wanted = labels.get(&label).cloned().unwrap_or_default();
        assert_eq!(
            ids(table.on::<ByLabel>(&label)),
            wanted,
            "{what}: on label {label}"
        );
        assert_eq!(
            table.count::<ByLabel>(&label),
            wanted.len() as u64,
            "{what}: count label {label}"
        );
    }
    let wanted: Vec<String> = labels.values().flatten().cloned().collect();
    assert_eq!(
        ids(table.by::<ByLabel>(..)),
        wanted,
        "{what}: by every label"
    );
    let wanted: Vec<String> = groups
        .range("g2".to_string()..)
        .flat_map(|(_, ids)| ids.clone())
        .collect();
    assert_eq!(
        ids(table.from::<ByGroup>("g2".to_string())),
        wanted,
        "{what}: from g2"
    );
    let wanted: Vec<String> = groups
        .range("g1".to_string()..="g3".to_string())
        .flat_map(|(_, ids)| ids.clone())
        .collect();
    assert_eq!(
        ids(table.by::<ByGroup>("g1".to_string()..="g3".to_string())),
        wanted,
        "{what}: by g1..=g3"
    );
    let wanted: Vec<String> = model
        .order
        .iter()
        .filter(|id| {
            model.rows[*id]
                .credentials
                .iter()
                .any(|label| (1..=3).contains(label))
        })
        .cloned()
        .collect();
    assert_eq!(
        ids(table.by_in_order::<ByLabel>(1..=3)),
        wanted,
        "{what}: labels 1..=3 in blob order"
    );
    assert_eq!(
        ids(table.by::<ByPair>(..)),
        model.pairs(),
        "{what}: by pair"
    );
}

fn paged(table: &Table<Things>, size: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut cursor = None;
    for _ in 0..1_000 {
        let page: Vec<_> = table.page::<ByPair>(cursor.as_ref()).take(size).collect();
        let Some(last) = page.last() else {
            return all;
        };
        cursor = Some(last.cursor());
        all.extend(page.iter().map(|paged| paged.row.issuer.clone()));
    }
    panic!("the pages never end: {all:?}");
}

#[test]
fn every_index_question_agrees_with_a_model_after_every_write_in_every_version() {
    let mut table = Table::<Things>::default();
    let mut model = Model::default();
    let mut versions: Vec<(Table<Things>, Model, u32)> = Vec::new();
    let mut dice = 0x9e3779b97f4a7c15u64;
    let mut roll = |sides: u64| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice % sides
    };
    for step in 0..4_000u32 {
        let id = format!("t{:02}", roll(40));
        match roll(4) {
            0 => {
                let deleted = table.delete(&id).map(|(_, row)| row);
                assert_eq!(
                    deleted.as_ref(),
                    model.rows.get(&id),
                    "step {step}: what a delete answers"
                );
                model.delete(&id);
            }
            _ => {
                let group = match roll(6) {
                    0 => String::new(),
                    g => format!("g{}", g - 1),
                };
                let labels: Vec<u8> = (0..roll(4)).map(|_| roll(7) as u8).collect();
                let row = thing(&id, &group, &labels);
                let Ok((_, before)) = table.put(row.clone());
                assert_eq!(
                    before.as_ref(),
                    model.rows.get(&id),
                    "step {step}: what a put answers"
                );
                model.put(row);
            }
        }
        holds(&table, &model, &format!("step {step}"));
        if step % 97 == 0 {
            for size in [1, 3, 7] {
                assert_eq!(
                    paged(&table, size),
                    model.pairs(),
                    "step {step}: pages of {size}"
                );
            }
        }
        if step % 250 == 0 {
            versions.push((table.clone(), model.clone(), step));
        }
    }
    for (held, model, step) in &versions {
        holds(
            held,
            model,
            &format!("the version held since step {step}, after every later write"),
        );
    }
    assert_eq!(versions.len(), 16);
}

#[test]
fn pages_with_rows_put_and_deleted_between_them_skip_and_repeat_no_untouched_row() {
    let (mut skipped, mut repeated, mut walks) = (0u32, 0u32, 0u32);
    let (mut moved_twice, mut moved_never) = (0u32, 0u32);
    for seed in 1..=200u64 {
        let mut dice = seed.wrapping_mul(0x9e3779b97f4a7c15) | 1;
        let mut roll = |sides: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            dice % sides
        };
        let mut table = Table::<Things>::default();
        for n in 0..120 {
            let Ok(_) = table.put(thing(&format!("t{n:03}"), &format!("g{}", roll(5)), &[]));
        }
        let mut written: std::collections::BTreeSet<String> = Default::default();
        let mut seen: BTreeMap<String, u32> = BTreeMap::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(pages < 1_000, "seed {seed}: the pages never end");
            let size = 1 + roll(9) as usize;
            let page: Vec<_> = table.page::<ByPair>(cursor.as_ref()).take(size).collect();
            let Some(last) = page.last() else {
                break;
            };
            let next = last.cursor();
            let given: Vec<String> = page.iter().map(|paged| paged.row.issuer.clone()).collect();
            cursor = Some(next);
            for id in given {
                *seen.entry(id).or_default() += 1;
            }
            for _ in 0..roll(6) {
                let id = format!("t{:03}", roll(160));
                written.insert(id.clone());
                match roll(3) {
                    0 => {
                        table.delete(&id);
                    }
                    _ => {
                        let Ok(_) = table.put(thing(&id, &format!("g{}", roll(5)), &[]));
                    }
                }
            }
            if roll(5) == 0 {
                let mine = cursor
                    .as_ref()
                    .map(|cursor| cursor.key.clone())
                    .expect("a cursor");
                written.insert(mine.clone());
                table.delete(&mine);
            }
        }
        walks += 1;
        for n in 0..120 {
            let id = format!("t{n:03}");
            let times = seen.get(&id).copied().unwrap_or(0);
            match (written.contains(&id), times) {
                (false, 1) => {}
                (false, 0) => skipped += 1,
                (false, _) => repeated += 1,
                (true, 0) => moved_never += 1,
                (true, 1) => {}
                (true, _) => moved_twice += 1,
            }
        }
    }
    let _ = (moved_twice, moved_never);
    assert_eq!(walks, 200);
    assert_eq!(
        (skipped, repeated),
        (0, 0),
        "a row not written during a walk is given exactly once"
    );
}

#[test]
fn a_row_with_several_values_is_paged_once_under_each_value() {
    let mut table = Table::<Things>::default();
    let Ok(_) = table.put(thing("one", "g", &[1, 2, 3]));
    let Ok(_) = table.put(thing("two", "g", &[2]));
    let mut cursor = None;
    let mut given = Vec::new();
    for _ in 0..10 {
        let Some(paged) = table.page::<ByLabel>(cursor.as_ref()).next() else {
            break;
        };
        given.push((*paged.value, paged.row.issuer.clone()));
        cursor = Some(paged.cursor());
    }
    assert_eq!(
        given,
        [
            (1, String::from("one")),
            (2, String::from("one")),
            (2, String::from("two")),
            (3, String::from("one"))
        ],
        "each row under each of its values, once, with the value it was found under"
    );
}

#[test]
fn a_unique_index_refuses_at_the_put_and_changes_nothing_against_a_model() {
    let mut table = Table::<Named>::default();
    let mut model = Model::default();
    let mut dice = 77u64;
    let mut roll = |sides: u64| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice % sides
    };
    let (mut refused, mut taken) = (0u32, 0u32);
    for step in 0..5_000u32 {
        let id = format!("n{:02}", roll(30));
        if roll(5) == 0 {
            table.delete(&id);
            model.delete(&id);
        } else {
            let name = match roll(12) {
                0 => String::new(),
                n => format!("name{n}"),
            };
            let row = thing(&id, &name, &[roll(3) as u8, roll(3) as u8]);
            let holder = model
                .rows
                .values()
                .find(|held| !name.is_empty() && held.directory == name && held.issuer != id)
                .map(|held| held.issuer.clone());
            let before = table.clone();
            match (table.put(row.clone()), holder) {
                (Ok((_, replaced)), None) => {
                    assert_eq!(replaced.as_ref(), model.rows.get(&id), "step {step}");
                    model.put(row);
                    taken += 1;
                }
                (Err(clash), Some(holder)) => {
                    assert_eq!(clash.index, "UniqueName", "step {step}");
                    assert_eq!(clash.holder, holder, "step {step}: who holds it");
                    assert!(table == before, "step {step}: a refused put changes no row");
                    assert_eq!(
                        table.entries::<UniqueName>(),
                        before.entries::<UniqueName>(),
                        "step {step}"
                    );
                    assert_eq!(
                        table.entries::<NamedLabel>(),
                        before.entries::<NamedLabel>(),
                        "step {step}"
                    );
                    assert_eq!(
                        table.placed().map(|(at, _)| at).collect::<Vec<_>>(),
                        before.placed().map(|(at, _)| at).collect::<Vec<_>>(),
                        "step {step}"
                    );
                    refused += 1;
                }
                (got, holder) => {
                    panic!("step {step}: put said {got:?}, the model says the holder is {holder:?}")
                }
            }
        }
        let names: BTreeMap<String, Vec<String>> =
            table.entries::<UniqueName>().into_iter().collect();
        let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in model.rows.values().filter(|row| !row.directory.is_empty()) {
            wanted
                .entry(row.directory.clone())
                .or_default()
                .push(row.issuer.clone());
        }
        assert_eq!(names, wanted, "step {step}: the unique index's entries");
        assert!(
            names.values().all(|ids| ids.len() == 1),
            "step {step}: one row a name"
        );
        assert_eq!(ids(table.in_order()), model.order, "step {step}");
    }
    assert!(
        refused > 100 && taken > 100,
        "{taken} taken, {refused} refused"
    );
}

#[test]
fn a_declaration_that_panics_changes_no_index_before_or_after_it() {
    let mut table = Table::<Fragile>::default();
    let mut twin = Table::<Fragile>::default();
    for n in 0..10u8 {
        let Ok(_) = table.put(thing(&format!("f{n}"), &format!("d{}", n % 3), &[n]));
        let Ok(_) = twin.put(thing(&format!("f{n}"), &format!("d{}", n % 3), &[n]));
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let before = table.clone();
    for (what, row) in [
        ("a new row", thing("new", "boom", &[1, 2])),
        ("a row put in place", thing("f3", "boom", &[9, 9, 9])),
    ] {
        let put = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| table.put(row)));
        assert!(put.is_err(), "{what}: the declaration panicked");
        assert!(table == before, "{what}: no row changed");
        assert_eq!(
            table.entries::<Sound>(),
            before.entries::<Sound>(),
            "{what}: the index before it"
        );
        assert_eq!(
            table.entries::<Breaks>(),
            before.entries::<Breaks>(),
            "{what}: its own"
        );
        assert_eq!(
            table.entries::<SoundToo>(),
            before.entries::<SoundToo>(),
            "{what}: the index after it"
        );
    }
    std::panic::set_hook(hook);
    let Ok((at, _)) = table.put(thing("next", "d0", &[1]));
    let Ok((twin_at, _)) = twin.put(thing("next", "d0", &[1]));
    assert_eq!(
        at, twin_at,
        "the next place is the one a table that saw no panic gives"
    );
    assert!(table == twin);
    assert_eq!(table.entries::<Sound>(), twin.entries::<Sound>());
    assert_eq!(table.entries::<Breaks>(), twin.entries::<Breaks>());
    assert_eq!(table.entries::<SoundToo>(), twin.entries::<SoundToo>());
}

#[test]
fn pages_of_one_row_go_through_one_value_and_on_to_the_next() {
    let mut table = Table::<Things>::default();
    for id in ["r1", "r2", "r3"] {
        let Ok(_) = table.put(thing(id, "g", &[]));
    }
    let Ok(_) = table.put(thing("r4", "h", &[]));
    let mut given = Vec::new();
    let mut cursor = None;
    loop {
        let Some(paged) = table.page::<ByGroup>(cursor.as_ref()).next() else {
            break;
        };
        assert!(given.len() < 10, "the pages never end: {given:?}");
        given.push(paged.row.issuer.clone());
        cursor = Some(paged.cursor());
    }
    assert_eq!(
        given,
        ["r1", "r2", "r3", "r4"],
        "three rows of one value, a page of one row at a time"
    );
}
