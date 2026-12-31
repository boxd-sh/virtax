use super::{Accounts, State, account, cost_of};
use crate::proto;
use crate::state::Held;
use crate::state::table::Cost;
use crate::state::{Counted, Derived, LayerRef};

#[test]
fn a_count_says_how_many_rows_stand_for_each_value_and_forgets_one_at_zero() {
    let mut counted = Counted::<String>::default();
    counted.add("a".into());
    counted.add("a".into());
    counted.add("b".into());
    assert_eq!(
        (counted.count(&"a".into()), counted.count(&"b".into())),
        (2, 1)
    );
    counted.take(&"a".into());
    counted.take(&"b".into());
    assert_eq!(counted.count(&"a".into()), 1);
    assert!(!counted.holds(&"b".into()), "a value at zero is gone");
    assert_eq!(counted.len(), 1);
    counted.moved(Some("a".into()), Some("c".into()));
    assert_eq!(
        counted
            .values()
            .map(|(value, count)| (value.clone(), count))
            .collect::<Vec<_>>(),
        [(String::from("c"), 1)]
    );
}

#[test]
#[should_panic(expected = "no row stood for")]
fn a_count_taken_from_a_value_no_row_stood_for_is_a_fault() {
    Counted::<String>::default().take(&"a".into());
}

/// Rolls the dice of a random run.
pub(crate) struct Dice(pub(super) u64);

impl Dice {
    pub(crate) fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// The proof every kind that feeds [`Derived`] runs: a random run of puts
/// and deletes of rows `row` makes (a quarter of them deletes of a made
/// row's key), where after every write what the writes fed equals what the
/// state's bytes build again when taken in and what `model` says its rows
/// make, worked out from them by the test's own reckoning; versions held
/// along the way keep what they had. A model that makes nothing at every
/// step fails it, so a kind whose feeding is left out cannot pass.
pub(super) fn fed_is_built_again<K: Held>(
    steps: u32,
    mut row: impl FnMut(&mut Dice) -> K::Row,
    model: impl Fn(&State) -> Derived,
) {
    fed_by_writes_is_built_again(
        steps,
        |state, dice| {
            let made = row(dice);
            if dice.roll(4) == 0 {
                state.delete::<K>(&K::key(&made));
            } else {
                let _ = state.put::<K>(made);
            }
        },
        model,
    );
}

/// [`fed_is_built_again`] for a kind whose writes are not a table's put and
/// delete: `write` makes one write of its own (a place granted, given back,
/// sealed) on the state, by the dice.
pub(crate) fn fed_by_writes_is_built_again(
    steps: u32,
    mut write: impl FnMut(&mut State, &mut Dice),
    model: impl Fn(&State) -> Derived,
) {
    let mut made_something = false;
    let mut state = State::from(proto::State::default());
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    let mut versions = Vec::new();
    for step in 0..steps {
        write(&mut state, &mut dice);
        let taken_in = State::decode(&state.encode()).expect("read");
        assert_eq!(
            taken_in.derived(),
            state.derived(),
            "step {step}: what the writes fed is not what the bytes build again"
        );
        let wanted = model(&state);
        made_something |= wanted != Derived::default();
        assert_eq!(
            *state.derived(),
            wanted,
            "step {step}: fed as the model says"
        );
        if step % 250 == 0 {
            versions.push((state.clone(), taken_in.derived().clone(), step));
        }
    }
    for (version, built, step) in &versions {
        assert_eq!(
            version.derived(),
            built,
            "the version held since step {step}"
        );
    }
    assert!(made_something, "the model made nothing at any step");
}

#[test]
fn what_the_accounts_feed_is_what_their_rows_make_after_every_write() {
    fed_is_built_again::<Accounts>(
        2_000,
        |dice| {
            account(
                &format!("i{}", dice.roll(30)),
                &format!("d{}", dice.roll(5)),
                1,
            )
        },
        |state| {
            let mut wanted = Derived::default();
            for row in state.table::<Accounts>().ordered_rows() {
                wanted.directories.add(row.directory.clone());
            }
            wanted
        },
    );
}

#[test]
fn what_the_carried_points_feed_is_what_their_rows_make_after_every_write() {
    use crate::state::{Carried, CarriedPoint};
    fed_is_built_again::<Carried>(
        2_000,
        |dice| {
            CarriedPoint::new(
                format!("pnt_{}", dice.roll(30)),
                format!("pnt_hidden_{}", dice.roll(5)),
            )
        },
        |state| {
            let mut wanted = Derived::default();
            for row in state.table::<Carried>().in_order() {
                wanted.layers.add(LayerRef::State(row.hidden.clone()));
            }
            wanted
        },
    );
}

#[test]
fn what_the_replaced_runs_feed_is_what_their_rows_make_after_every_write() {
    use crate::state::Replacements;
    fed_is_built_again::<Replacements>(
        2_000,
        |dice| {
            let into = format!("m{}", dice.roll(20));
            let run = (0..2 + dice.roll(3))
                .map(|_| format!("l{}", dice.roll(10)))
                .collect();
            proto::Replaced {
                into,
                run,
                readers: vec![String::from("w1")],
            }
        },
        |state| {
            let mut wanted = Derived::default();
            for row in state.table::<Replacements>().in_order() {
                for layer in &row.run {
                    wanted.layers.add(LayerRef::Disk(layer.clone()));
                }
            }
            wanted
        },
    );
}

#[test]
fn asking_a_count_reads_one_value_and_listing_it_walks_it() {
    let mut state = State::from(proto::State::default());
    for n in 0..20u8 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), &format!("d{}", n % 4), n));
    }
    let asked = cost_of(|| {
        assert_eq!(state.derived().directories.count(&"d1".into()), 5);
    });
    assert!(asked.fits(1, 0), "{asked:?}");
    let listed = cost_of(|| {
        assert_eq!(state.derived().directories.values().count(), 4);
    });
    assert!(!listed.fits(100, 0), "{listed:?}");
}

#[test]
fn no_layer_is_referenced_until_a_kind_that_refers_to_layers_feeds_them() {
    let state = State::from(proto::State::default());
    let disk = proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk("d".into())),
    };
    assert!(!state.derived().referenced(&disk));
    assert_eq!(LayerRef::of(&disk), Some(LayerRef::Disk("d".into())));
    assert_eq!(LayerRef::of(&proto::StoredLayerName::default()), None);
    assert!(state.derived().layers().is_empty());
}

#[test]
fn taking_a_state_in_is_counted_as_nothing_of_a_change() {
    let mut state = State::from(proto::State::default());
    for n in 0..3u8 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), "d", n));
    }
    let bytes = state.encode();
    let given = cost_of(|| {
        let _ = State::from(proto::State::default());
    });
    assert_eq!(given, Cost::default(), "a state given without its tables");
    let read = cost_of(|| {
        let _ = State::decode(&bytes).expect("read");
    });
    assert_eq!(read, Cost::default(), "a state read from its bytes");
}

#[test]
fn a_copy_of_a_state_copies_nothing_of_what_is_derived() {
    let mut state = State::from(proto::State::default());
    for n in 0..1_000u32 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), &format!("d{}", n % 100), 1));
    }
    assert_eq!(state.derived().directories.len(), 100);
    let copied = crate::state::tests::allocations::counted(|| {
        let copy = state.clone();
        assert_eq!(copy.derived().directories.len(), 100);
    });
    assert_eq!(copied, 0, "a copy shares its tables and what is derived");
}

#[test]
fn a_write_whose_feeding_panics_leaves_the_state_as_it_was() {
    let mut state = State::from(proto::State::default());
    for issuer in ["a", "b"] {
        let Ok(_) = state.put::<Accounts>(account(issuer, "d", 1));
    }
    let _ = state.take_touched();
    let before = state.clone();
    state.test_derived_mut(&super::ONLY).directories = Counted::default();
    let emptied = state.derived().clone();
    for write in [
        (|state: &mut State| {
            state.delete::<Accounts>(&"a".into());
        }) as fn(&mut State),
        |state| {
            let _ = state.put::<Accounts>(account("a", "e", 2));
        },
    ] {
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(&mut state)));
        assert!(
            panicked.is_err(),
            "feeding takes from a value it never added"
        );
        assert_eq!(state, before, "the rows");
        assert_eq!(*state.derived(), emptied, "what is derived");
        assert!(state.take_touched().is_empty(), "nothing touched");
    }
}

fn code(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn last_segment(path: &str) -> String {
    path.rsplit("::").next().unwrap_or(path).trim().to_owned()
}

/// The kinds whose `Feeds` impl in `text` writes its own `feed`: an impl
/// left empty feeds nothing.
fn feeding(text: &str) -> Vec<String> {
    let code = code(text);
    let mut found = Vec::new();
    let mut rest = code.as_str();
    while let Some(at) = rest.find("impl Feeds for ") {
        rest = &rest[at + "impl Feeds for ".len()..];
        let Some(open) = rest.find('{') else { break };
        let kind = last_segment(&rest[..open]);
        let mut depth = 0_usize;
        let mut end = rest.len();
        for (at, c) in rest[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + at;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body: String = rest[open..end].split_whitespace().collect();
        if body.contains("fnfeed(") {
            found.push(kind);
        }
        rest = &rest[end..];
    }
    found
}

/// The kinds `text` runs `fed_is_built_again` for.
fn proved(text: &str) -> Vec<String> {
    let squeezed: String = code(text).split_whitespace().collect();
    squeezed
        .split("fed_is_built_again::<")
        .skip(1)
        .filter_map(|after| after.split_once('>'))
        .map(|(kind, _)| last_segment(kind.trim_end_matches(',')))
        .collect()
}

#[test]
fn a_kind_that_feeds_is_found_however_its_impl_is_spelled() {
    let samples = [
        ("impl Feeds for Pools {}", vec![]),
        ("impl Feeds for Pools {\n}", vec![]),
        (
            "impl Feeds for Carried {\n    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {\n        derived.layers.moved(None, None);\n    }\n}",
            vec!["Carried"],
        ),
        (
            "impl Feeds for Accounts {\n    #[cfg(test)]\n    fn feed(\n        derived: &mut Derived,\n        before: Option<&Self::Row>,\n        after: Option<&Self::Row>,\n    ) {\n    }\n}",
            vec!["Accounts"],
        ),
        (
            "impl Feeds for super::Images {\n    fn feed (d: &mut Derived, b: Option<&Self::Row>, a: Option<&Self::Row>) { if true { } }\n}\nimpl Feeds for Makings {}",
            vec!["Images"],
        ),
        ("// impl Feeds for Gone {\n// fn feed(\n// }", vec![]),
        (
            "impl Feeds for Quiet {\n    fn feeds_nothing() {}\n}",
            vec![],
        ),
    ];
    for (text, wanted) in samples {
        assert_eq!(feeding(text), wanted, "{text}");
    }
    let proofs = [
        (
            "fed_is_built_again::<Volumes>(3_000, volume, |state| {",
            vec!["Volumes"],
        ),
        (
            "fed_is_built_again::<\n    crate::state::Carried,\n>(",
            vec!["Carried"],
        ),
        ("// fed_is_built_again::<Gone>(", vec![]),
        ("pub(super) fn fed_is_built_again<K: Held>(", vec![]),
    ];
    for (text, wanted) in proofs {
        assert_eq!(proved(text), wanted, "{text}");
    }
}

#[test]
fn every_kind_that_feeds_what_is_derived_runs_the_proof_that_it_is_built_again() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace");
    let mut feeds = Vec::new();
    let mut proofs = Vec::new();
    for file in super::sources(workspace) {
        let relative = file.strip_prefix(workspace).expect("under it");
        if !relative.starts_with("cluster/src") {
            continue;
        }
        let text = std::fs::read_to_string(&file).expect("read");
        let a_test = relative
            .components()
            .any(|part| part.as_os_str() == "tests")
            || relative
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem == "tests" || stem.ends_with("_tests"));
        if !a_test {
            feeds.extend(
                feeding(&text)
                    .into_iter()
                    .map(|kind| (kind, relative.to_owned())),
            );
        }
        proofs.extend(proved(&text));
    }
    assert!(
        feeds.iter().any(|(kind, _)| kind == "Carried"),
        "the walk finds the kinds that feed: {feeds:?}"
    );
    let unproved: Vec<_> = feeds
        .iter()
        .filter(|(kind, _)| !proofs.contains(kind))
        .map(|(kind, file)| format!("{kind} ({})", file.display()))
        .collect();
    assert!(
        unproved.is_empty(),
        "kinds that feed what is derived with no fed_is_built_again::<Kind> of their own: {unproved:?}"
    );
}
