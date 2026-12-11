use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use prost::Message;

use super::table::{Field, Index, Kind, Table};
use super::{Accounts, Placed, Rows, State, Untaken, Wrote, cost_of};
use crate::proto;

fn account(issuer: &str, directory: &str, credential: u8) -> proto::AcmeAccount {
    proto::AcmeAccount {
        issuer: issuer.into(),
        directory: directory.into(),
        credentials: vec![credential],
    }
}

/// A whole agreed state written out: `rest` with `accounts` at their field.
fn written(rest: proto::State, accounts: Vec<proto::AcmeAccount>) -> Vec<u8> {
    let mut state = State::from(rest);
    for account in accounts {
        let Ok(_) = state.put::<Accounts>(account);
    }
    state.encode()
}

/// The same with the accounts' records written as they are, two of one
/// issuer as well: only bytes can hold what no table does.
fn listed(rest: proto::State, accounts: &[proto::AcmeAccount]) -> Vec<u8> {
    let mut whole = State::from(rest).encode();
    for account in accounts {
        prost::encoding::message::encode(24, account, &mut whole);
    }
    whole
}

/// What prost writes for the agreed state with every field (the Rust type
/// has no field for the accounts any more): written through the protocol's
/// own descriptors, field by field.
fn prost_whole(rest: &proto::State, accounts: &[proto::AcmeAccount]) -> Vec<u8> {
    prost_whole_with(rest, accounts, &[])
}

/// [`prost_whole`] with the rows of other kinds held as tables, each field
/// by name with its rows written out.
fn prost_whole_with(
    rest: &proto::State,
    accounts: &[proto::AcmeAccount],
    others: &[(&str, Vec<Vec<u8>>)],
) -> Vec<u8> {
    use prost_reflect::{DescriptorPool, DynamicMessage, ReflectMessage, Value};
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = protox::compile(
        ["virtax/cluster/cluster.proto"],
        [here.join("proto"), here.join("../machine/proto")],
    )
    .expect("the protocol compiles");
    let pool = DescriptorPool::from_file_descriptor_set(files).expect("its descriptors");
    let state = pool
        .get_message_by_name("virtax.cluster.State")
        .expect("the state");
    let account = pool
        .get_message_by_name("virtax.cluster.AcmeAccount")
        .expect("an account");
    let mut whole =
        DynamicMessage::decode(state.clone(), rest.encode_to_vec().as_slice()).expect("read");
    let field = state
        .get_field_by_name("accounts")
        .expect("the accounts field");
    whole.set_field(
        &field,
        Value::List(
            accounts
                .iter()
                .map(|row| {
                    Value::Message(
                        DynamicMessage::decode(account.clone(), row.encode_to_vec().as_slice())
                            .expect("read"),
                    )
                })
                .collect(),
        ),
    );
    for (name, rows) in others {
        let field = state.get_field_by_name(name).expect("a field of the state");
        let row = field
            .kind()
            .as_message()
            .expect("a field of records")
            .clone();
        whole.set_field(
            &field,
            Value::List(
                rows.iter()
                    .map(|bytes| {
                        Value::Message(
                            DynamicMessage::decode(row.clone(), bytes.as_slice()).expect("read"),
                        )
                    })
                    .collect(),
            ),
        );
    }
    let _ = whole.descriptor();
    whole.encode_to_vec()
}

fn issuers<K: Kind<Row = proto::AcmeAccount>>(table: &Table<K>) -> Vec<String> {
    table.in_order().map(|row| row.issuer.clone()).collect()
}

/// Accounts again, with an index by directory: a kind to prove the indexes
/// on, declared as any kind declares them.
struct ByDirectoryKind;

impl Field for ByDirectoryKind {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for ByDirectoryKind {
    type Indexes = DirectoryIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }

    fn keyed(row: &proto::AcmeAccount) -> bool {
        !row.issuer.is_empty()
    }
}

crate::index!(ByDirectory on ByDirectoryKind: String = |row| {
    (!row.directory.is_empty()).then(|| row.directory.clone())
});
crate::indexes!(DirectoryIndexes for ByDirectoryKind { ByDirectory });

/// Accounts again, whose directory is unique.
struct UniqueKind;

impl Field for UniqueKind {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for UniqueKind {
    type Indexes = UniqueIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }
}

crate::index!(unique UniqueDirectory on UniqueKind: String = |row| Some(row.directory.clone()));
crate::indexes!(UniqueIndexes for UniqueKind { ; unique UniqueDirectory });

#[test]
fn a_put_that_would_break_a_unique_index_is_refused_and_changes_nothing() {
    let mut table = Table::<UniqueKind>::default();
    table.put(account("a", "x", 1)).expect("the first");
    table
        .put(account("a", "x", 2))
        .expect("a row keeps its own value");
    let entries = table.entries::<UniqueDirectory>();
    let refused = table
        .put(account("b", "x", 3))
        .expect_err("b would hold x as well");
    assert_eq!(refused.index, "UniqueDirectory");
    assert_eq!(refused.holder, "a");
    assert_eq!(issuers(&table), ["a"], "nothing changed");
    assert_eq!(
        table.entries::<UniqueDirectory>(),
        entries,
        "the index's entries neither"
    );
    assert_eq!(table.clone().into_rows()[0].credentials, [2]);
    table.put(account("b", "y", 3)).expect("another value");
    let same = Table::<UniqueKind>::of(vec![account("a", "x", 1), account("b", "x", 2)]);
    assert!(same.is_err(), "a state that breaks it is not taken in");
}

#[test]
fn a_put_keeps_a_row_s_place_a_delete_takes_it_out_and_a_new_row_goes_last() {
    let mut table = Table::<Accounts>::of(vec![
        account("a", "x", 1),
        account("b", "x", 1),
        account("c", "x", 1),
    ])
    .expect("three keys");
    assert_eq!(issuers(&table), ["a", "b", "c"], "taken in in list order");
    table.put(account("b", "y", 2)).expect("put");
    assert_eq!(
        issuers(&table),
        ["a", "b", "c"],
        "a put of a key held keeps its place"
    );
    assert_eq!(
        table.get(&"b".into()).map(|row| row.credentials.clone()),
        Some(vec![2])
    );
    table.delete(&"a".into());
    assert_eq!(issuers(&table), ["b", "c"], "a delete leaves no gap");
    table.put(account("a", "x", 3)).expect("put");
    assert_eq!(issuers(&table), ["b", "c", "a"], "a new row goes last");
    table.delete(&"b".into());
    table.put(account("b", "x", 4)).expect("put");
    assert_eq!(
        issuers(&table),
        ["c", "a", "b"],
        "delete then put of a key: last"
    );
    assert_eq!(table.into_rows().len(), 3);
}

#[test]
fn a_list_with_a_row_without_its_key_or_two_rows_of_one_unique_value_is_refused_whole() {
    assert_eq!(
        Table::<ByDirectoryKind>::of(vec![account("a", "x", 1), account("", "y", 2)])
            .expect_err("refused"),
        Untaken::NoKey { field: "accounts" }
    );
    assert_eq!(
        Table::<UniqueKind>::of(vec![account("a", "x", 1), account("b", "x", 2)])
            .expect_err("refused"),
        Untaken::Clash {
            field: "accounts",
            key: String::from("\"b\""),
            index: "UniqueDirectory",
            holder: String::from("\"a\""),
        }
    );
}

#[test]
fn a_list_with_two_rows_of_one_key_is_refused_whole() {
    let refused = Table::<Accounts>::of(vec![account("a", "x", 1), account("a", "y", 2)]);
    assert_eq!(
        refused.expect_err("refused"),
        Untaken::SameKey {
            field: "accounts",
            key: String::from("\"a\"")
        }
    );
    assert!(
        State::decode(&listed(
            proto::State::default(),
            &[account("a", "x", 1), account("a", "y", 2)]
        ))
        .is_err(),
        "a state that lists them is refused, not halved"
    );
}

#[test]
fn every_index_agrees_with_a_scan_after_every_write() {
    let mut table = Table::<ByDirectoryKind>::default();
    let mut dice = 7u64;
    for step in 0..2_000u64 {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        let issuer = format!("i{}", dice % 40);
        match dice % 3 {
            0 => {
                table.delete(&issuer);
            }
            _ => {
                let directory = match dice % 7 {
                    0 => String::new(),
                    d => format!("d{d}"),
                };
                table
                    .put(account(&issuer, &directory, step as u8))
                    .expect("put");
            }
        }
        let mut scanned: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in table.scan(..) {
            for value in <ByDirectory as Index<ByDirectoryKind>>::values(row) {
                scanned.entry(value).or_default().push(row.issuer.clone());
            }
        }
        for issuers in scanned.values_mut() {
            issuers.sort();
        }
        let held: BTreeMap<String, Vec<String>> =
            table.entries::<ByDirectory>().into_iter().collect();
        assert_eq!(held, scanned, "step {step}: the index's entries and a scan");
        let found: Vec<String> = table
            .by::<ByDirectory>(..)
            .map(|row| row.issuer.clone())
            .collect();
        let expected: Vec<String> = scanned.values().flatten().cloned().collect();
        assert_eq!(found, expected, "step {step}: the rows found by the index");
        for (directory, issuers) in &scanned {
            assert_eq!(
                table.count::<ByDirectory>(directory),
                issuers.len() as u64,
                "step {step}: the counts of {directory}"
            );
        }
    }
}

#[test]
fn a_unique_index_finds_the_row_a_put_would_clash_with() {
    let mut table = Table::<UniqueKind>::default();
    table.put(account("a", "x", 1)).expect("put");
    assert_eq!(
        table
            .clashes::<UniqueDirectory>(&"b".into(), &account("b", "x", 2))
            .map(|row| row.issuer.clone()),
        Some(String::from("a"))
    );
    assert!(
        table
            .clashes::<UniqueDirectory>(&"a".into(), &account("a", "x", 2))
            .is_none(),
        "a row does not clash with itself"
    );
    assert!(
        table
            .clashes::<UniqueDirectory>(&"b".into(), &account("b", "y", 2))
            .is_none()
    );
}

#[test]
fn a_version_held_is_never_changed_by_later_writes() {
    let mut table = Table::<ByDirectoryKind>::default();
    for n in 0..100u8 {
        table
            .put(account(&format!("i{n}"), &format!("d{}", n % 5), n))
            .expect("put");
    }
    let held = table.clone();
    let before = held.clone().into_rows();
    for n in 0..1_000u32 {
        let issuer = format!("i{}", n % 150);
        match n % 4 {
            0 => {
                table.delete(&issuer);
            }
            _ => {
                table
                    .put(account(&issuer, &format!("d{}", n % 9), n as u8))
                    .expect("put");
            }
        }
    }
    assert_eq!(held.clone().into_rows(), before, "the rows, in order");
    assert_eq!(
        held.count::<ByDirectory>(&"d0".into()),
        20,
        "its indexes too"
    );
    assert_ne!(table, held);
}

#[test]
fn touched_says_whole_after_a_take_and_each_row_before_and_after_its_writes() {
    let mut state = State::decode(&written(
        proto::State::default(),
        vec![account("a", "x", 1)],
    ))
    .expect("taken");
    assert_eq!(state.take_touched().of::<Accounts>(), Some(&Rows::Whole));
    assert!(state.take_touched().is_empty(), "taken once");
    let Ok(_) = state.put::<Accounts>(account("a", "x", 2));
    let Ok(_) = state.put::<Accounts>(account("a", "x", 3));
    let Ok(_) = state.put::<Accounts>(account("b", "x", 4));
    state.delete::<Accounts>(&"b".into());
    state.delete::<Accounts>(&"nobody".into());
    let touched = state.take_touched();
    let Some(Rows::Changed(changed)) = touched.of::<Accounts>() else {
        panic!("accounts were written: {touched:?}");
    };
    assert_eq!(
        changed.len(),
        1,
        "a: not b, which came back to none, nor a key never held"
    );
    assert_eq!(
        changed["a"],
        Wrote {
            before: Some(Placed {
                at: 0,
                row: account("a", "x", 1)
            }),
            after: Some(Placed {
                at: 0,
                row: account("a", "x", 3)
            }),
        }
    );
    assert!(
        state.clone().take_touched().is_empty(),
        "a copy carries none"
    );
}

#[test]
fn the_cost_counts_reads_writes_and_walks() {
    let mut table =
        Table::<Accounts>::of(vec![account("a", "x", 1), account("b", "x", 1)]).expect("taken");
    let cost = cost_of(|| {
        table.get(&"a".into());
        table.put(account("c", "x", 1)).expect("put");
        table.delete(&"b".into());
    });
    assert_eq!(
        cost,
        super::Cost {
            read: 1,
            written: 2,
            walks: 0
        }
    );
    let walked = cost_of(|| {
        let _ = table.in_order().count();
    });
    assert_eq!(walked.walks, 1, "every row, in order, is a walk");
    let paged = cost_of(|| {
        let _ = table.scan("a".to_string()..).take(1).count();
    });
    assert_eq!(paged.read, 1, "a page of a scan reads what it gives");
}

/// The agreed state's other fields around the accounts (24): prost writes
/// fields by number, not as the descriptor lists them (own_names, 25, is
/// declared before stores, 12). One map entry only, as the reference writes
/// a map's entries in an order of its own.
fn around() -> proto::State {
    let mut rest = proto::State {
        rules: 4,
        ..Default::default()
    };
    rest.machines.push(proto::Placed::default());
    rest.challenges.push(proto::Http01::default());
    rest.volumes.push(proto::Volume::default());
    rest.own_names.push(proto::OwnName::default());
    rest.stores.push(proto::KeptStore::default());
    rest.control_builds.insert("ctl-0".into(), "b".into());
    rest
}

/// Fields below the accounts' number alone: nothing follows them.
fn below() -> proto::State {
    let mut rest = proto::State::default();
    rest.machines.push(proto::Placed::default());
    rest.challenges.push(proto::Http01::default());
    rest
}

#[test]
fn the_state_is_written_byte_for_byte_as_prost_writes_it_whole() {
    for (shape, rest) in [
        ("around", around()),
        ("below", below()),
        ("empty", proto::State::default()),
    ] {
        for count in [0, 1, 3, 50] {
            let accounts: Vec<_> = (0..count)
                .map(|n| account(&format!("i{n}"), "https://x.example/d", n as u8))
                .collect();
            let reference = prost_whole(&rest, &accounts);
            let state = State::decode(&reference).expect("taken in");
            assert_eq!(state.encode(), reference, "{shape}, {count}: byte for byte");
            assert_eq!(
                state.encode_to_vec(),
                reference,
                "{shape}, {count}: under prost's name"
            );
            assert_eq!(
                state.encoded_len(),
                reference.len(),
                "{shape}, {count}: its length"
            );
            assert_eq!(state.rest(), rest, "{shape}, {count}: the rest");
            assert_eq!(
                issuers(state.table::<Accounts>()),
                accounts
                    .iter()
                    .map(|row| row.issuer.clone())
                    .collect::<Vec<_>>(),
                "{shape}, {count}: the accounts, in order"
            );
            let written = State::decode(&written(rest.clone(), accounts.clone())).expect("read");
            assert!(
                written == state,
                "{shape}, {count}: put and read give one state"
            );
        }
    }
}

/// What one line of a `.gitignore` ignores: a name at any depth under the
/// file's directory, or a path from it when the line starts with or holds a
/// `/`; with a trailing `/`, directories alone.
#[derive(Clone)]
struct Ignored {
    under: PathBuf,
    path: PathBuf,
    anchored: bool,
    directories: bool,
}

impl Ignored {
    /// The lines of `dir`'s `.gitignore`, if it has one. A line these walks
    /// cannot read as git does (a wildcard, a negation, an escape) fails
    /// them rather than being read otherwise.
    fn in_dir(dir: &Path) -> Vec<Ignored> {
        let Ok(text) = std::fs::read_to_string(dir.join(".gitignore")) else {
            return Vec::new();
        };
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                assert!(
                    !line.contains(['*', '?', '[', '!', '\\']),
                    "{}: a pattern the source walks cannot read: {line}",
                    dir.join(".gitignore").display()
                );
                let pattern = line.trim_end_matches('/');
                Ignored {
                    under: dir.to_path_buf(),
                    path: PathBuf::from(pattern.trim_start_matches('/')),
                    anchored: pattern.contains('/'),
                    directories: line.ends_with('/'),
                }
            })
            .collect()
    }

    fn ignores(&self, path: &Path, directory: bool) -> bool {
        if self.directories && !directory {
            return false;
        }
        match path.strip_prefix(&self.under) {
            Ok(relative) if self.anchored => relative == self.path,
            Ok(_) => path.file_name() == Some(self.path.as_os_str()),
            Err(_) => false,
        }
    }
}

/// The files of the repository under `root`, what git would hold there:
/// not `.git` and nothing a `.gitignore` names (the targets, `node_modules`,
/// and what the whole check makes in the tree, such as the TypeScript SDK's
/// copy of the protocol crates), whatever stands on disk; a file not yet
/// added counts.
fn repository(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut left = vec![(root.to_path_buf(), Vec::new())];
    while let Some((dir, mut ignored)) = left.pop() {
        ignored.extend(Ignored::in_dir(&dir));
        for entry in std::fs::read_dir(&dir).expect("a directory") {
            let entry = entry.expect("an entry");
            let path = entry.path();
            let directory = entry.file_type().expect("a type").is_dir();
            if path.file_name() == Some(".git".as_ref())
                || ignored.iter().any(|line| line.ignores(&path, directory))
            {
                continue;
            }
            if directory {
                left.push((path, ignored.clone()));
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The repository's Rust sources.
pub(crate) fn sources(root: &Path) -> Vec<PathBuf> {
    repository(root)
        .into_iter()
        .filter(|path| path.extension() == Some("rs".as_ref()))
        .collect()
}

/// Why `text` would generate the protocol's package again, if it would:
/// `build_script` when it is a crate's build script (`build.rs`, or the
/// file its `Cargo.toml` names as `build`). Comment lines are not read. A
/// build script that configures prost or tonic names the protocol crate's
/// types for the package (`extern_path(".virtax.cluster",
/// "::virtax_cluster_proto")`) at least once a configuration and once a
/// compile, whatever its roots.
fn generates_the_package(text: &str, build_script: bool) -> Vec<&'static str> {
    let code: String = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let squeezed: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut why = Vec::new();
    if squeezed.contains("include_proto!(\"virtax.cluster\")")
        || squeezed.contains("/virtax.cluster.rs")
    {
        why.push("includes the package's generated code");
    } else if squeezed.contains("\"virtax.cluster\"") {
        why.push("names the package where generated code is included");
    }
    let configures = ["prost_build", "tonic_build", "tonic_prost_build"]
        .iter()
        .any(|name| squeezed.contains(name));
    if build_script && configures {
        let configs =
            squeezed.matches("configure()").count() + squeezed.matches("Config::new()").count();
        let compiles = squeezed.matches(".compile_protos(").count()
            + squeezed.matches(".compile_fds(").count()
            + squeezed.matches(".compile(").count();
        let named = squeezed
            .matches("extern_path(\".virtax.cluster\",\"::virtax_cluster_proto\")")
            .count();
        if named < configs.max(compiles).max(1) {
            why.push(
                "configures prost or tonic without naming the protocol crate's types in every configuration and compile",
            );
        }
    }
    why
}

#[test]
fn the_package_s_generation_is_found_however_it_is_spelled() {
    let found = [
        ("tonic::include_proto!(\"virtax.cluster\");", false),
        (
            "include!(concat!(env!(\"OUT_DIR\"), \"/virtax.cluster.rs\"));",
            false,
        ),
        ("services! { cluster => \"virtax.cluster\" }", false),
        (
            "tonic_prost_build::configure().compile_protos(&[\"x.proto\"], &[\"../cluster/proto\"])?;",
            true,
        ),
        (
            "tonic_prost_build::configure()\n    .extern_path(\".virtax.cluster\", \"::virtax_cluster_proto\")\n    .compile_protos(&[\"a.proto\"], &[\"../cluster/proto\"])?;\ntonic_prost_build::configure()\n    .include_file(\"all.rs\")\n    .compile_protos(&[\"b.proto\"], &[\"../cluster/proto\"])?;",
            true,
        ),
        (
            "let mut config = prost_build::Config::new();\nconfig.compile_protos(&[\"a.proto\"], &[\"../../cluster/proto\"])?;",
            true,
        ),
        (
            "tonic_prost_build::configure()\n    // .extern_path(\".virtax.cluster\", \"::virtax_cluster_proto\")\n    .compile_fds(files)?;",
            true,
        ),
        (
            "let base = tonic_prost_build::configure();\nbase.clone().extern_path(\".virtax.cluster\", \"::virtax_cluster_proto\").compile_fds(one)?;\nbase.include_file(\"all.rs\").compile_fds(again)?;",
            true,
        ),
        (
            "let root = Path::new(\"..\").join(\"cluster\").join(\"proto\");\ntonic_build::configure().compile_protos(&[\"a.proto\"], &[root])?;",
            true,
        ),
    ];
    for (spelling, build_script) in found {
        assert!(
            !generates_the_package(spelling, build_script).is_empty(),
            "not found: {spelling}"
        );
    }
    let fine = [
        (
            "tonic_prost_build::configure()\n    .extern_path(\".virtax.machine\", \"::virtax_machine::proto\")\n    .extern_path(\".virtax.cluster\", \"::virtax_cluster_proto\")\n    .compile_fds(files)?;\nlet roots = [\"../../cluster/proto\"];",
            true,
        ),
        (
            "let files = protox::compile(&found, [\"../cluster/proto\"])?;\nfs::write(out, files.encode_to_vec())?;",
            true,
        ),
        ("tonic::include_proto!(\"virtax.control\");", false),
        ("pub use virtax_cluster_proto as cluster;", false),
        ("// tonic::include_proto!(\"virtax.cluster\");", false),
    ];
    for (spelling, build_script) in fine {
        assert_eq!(
            generates_the_package(spelling, build_script),
            Vec::<&str>::new(),
            "{spelling}"
        );
    }
}

/// The build scripts that configure prost or tonic for protocols of their
/// own, none of which reaches the cluster's package, each with what it
/// compiles; a script that comes to compile the cluster's files leaves the
/// list and names the protocol crate's types. The protocol crate, the one
/// generation of the package, is not scanned.
const COMPILING_NO_CLUSTER_PROTOS: &[(&str, &str)] = &[
    ("control/bin/build.rs", "the workers' reach protocol"),
    (
        "guest/init/proto/build.rs",
        "init's and the guest's protocols",
    ),
    ("ingress/bin/build.rs", "the workers' reach protocol"),
    ("machine/build.rs", "the machine's protocol"),
    ("plugins/try/build.rs", "the echo and guest protocols"),
    (
        "worker/bin/build.rs",
        "the worker's, init's and the vmm's protocols",
    ),
    ("worker/storage/build.rs", "the storage protocol"),
    ("worker/vmm/build.rs", "the vmm's protocol"),
];

/// The generated agreed state has no field for a kind held as a table, so
/// any read of one through it does not compile, whatever the field's name
/// and wherever the read is: the compiler is the check, and no search of
/// the sources by a field's name is (those names are common words, fields
/// of other messages and of the nodes' own types). That holds while it is
/// the only type generated for the agreed state: every build script of the
/// repository (what a `.gitignore` names is not read) that configures prost
/// or tonic names the protocol crate's types for the package in every
/// configuration and compile, whatever its roots, but those listed as
/// compiling none of the cluster's files; and no source
/// includes code generated for the package, by `include_proto!`, by its
/// file's name, or by naming the package to a macro.
///
/// Neither the compiler nor this test refuses: reading a state's bytes by a
/// field's name through reflection (`prost_reflect`, as the same_state
/// harness's canonical form and this module's `prost_whole` do on
/// purpose); code generated for the package and kept in the sources
/// without naming it; a listed build script that comes to compile the
/// cluster's files; and code behind a `cfg` or a feature that `./check`
/// never builds. A State made from another's rest is held apart by
/// [`a_state_is_made_only_from_a_literal_but_where_listed`].
#[test]
fn only_the_protocol_crate_generates_the_agreed_state() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace");
    let generations = generations(workspace);
    assert!(
        generations.scanned >= COMPILING_NO_CLUSTER_PROTOS.len()
            && generations
                .scripts
                .contains(&workspace.join("control/api/build.rs")),
        "the build scripts were scanned: {}",
        generations.scanned
    );
    for (script, _) in COMPILING_NO_CLUSTER_PROTOS {
        let text = std::fs::read_to_string(workspace.join(script))
            .unwrap_or_else(|_| panic!("{script} is listed and is no build script"));
        assert!(
            ["prost_build", "tonic_build", "tonic_prost_build"]
                .iter()
                .any(|name| text.contains(name)),
            "{script} is listed and configures neither prost nor tonic: take it out of the list"
        );
    }
    assert!(
        generations.found.is_empty(),
        "the protocol's package would be generated again, its agreed state with the kinds held as tables in it: {:#?}",
        generations.found
    );
}

/// What [`only_the_protocol_crate_generates_the_agreed_state`] reads in a
/// repository: its build scripts, how many of them stand there, and each
/// source that would generate the protocol's package again, with why.
struct Generations {
    scripts: Vec<PathBuf>,
    scanned: usize,
    found: Vec<String>,
}

fn generations(workspace: &Path) -> Generations {
    let mut scripts: Vec<PathBuf> = Vec::new();
    for manifest in walked(workspace, "Cargo.toml") {
        let text = std::fs::read_to_string(&manifest).expect("read");
        let dir = manifest.parent().expect("a crate's directory");
        let named = text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "build").then(|| value.trim().trim_matches(['"', '\'']).to_owned())
        });
        match named {
            Some(script) if script != "false" => scripts.push(dir.join(script)),
            _ => scripts.push(dir.join("build.rs")),
        }
    }
    let mut found = Vec::new();
    let mut scanned = 0;
    for file in sources(workspace) {
        let relative = file.strip_prefix(workspace).expect("under it");
        if relative.starts_with("cluster/protocol")
            || relative == Path::new("cluster/src/state/tests.rs")
        {
            continue;
        }
        let listed = COMPILING_NO_CLUSTER_PROTOS
            .iter()
            .any(|(script, _)| relative == Path::new(script));
        let text = std::fs::read_to_string(&file).expect("read");
        let build_script = scripts.contains(&file) && !listed;
        scanned += usize::from(scripts.contains(&file));
        for why in generates_the_package(&text, build_script) {
            found.push(format!("{}: {why}", relative.display()));
        }
    }
    Generations {
        scripts,
        scanned,
        found,
    }
}

#[test]
fn a_build_script_where_the_repository_ignores_it_is_not_read_and_elsewhere_is() {
    let tree = tempfile::tempdir().expect("a directory");
    let root = tree.path();
    let plant = |dir: &str| {
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).expect("made");
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"copy\"\n").expect("written");
        std::fs::write(
            dir.join("build.rs"),
            "fn main() {\n    tonic_prost_build::configure()\n        .compile_protos(&[\"virtax/init/init.proto\"], &[\".\"])\n        .unwrap();\n}\n",
        )
        .expect("written");
    };
    std::fs::write(
        root.join(".gitignore"),
        "# made by the checks\ntarget/\n/sdk/typescript/proto\ndist/\n",
    )
    .expect("written");
    std::fs::create_dir_all(root.join("worker/try")).expect("made");
    std::fs::write(root.join("worker/try/.gitignore"), "made/\n").expect("written");
    plant("sdk/typescript/proto");
    plant("guest/target/copy");
    plant("console/dist/copy");
    plant("worker/try/made/copy");
    plant("sdk/typescript/protos");
    plant("guest/sdk/typescript/proto");
    plant("worker/made/copy");
    std::fs::write(root.join("worker/dist"), "a file, not a directory\n").expect("written");
    let why = "configures prost or tonic without naming the protocol crate's types in every configuration and compile";
    assert_eq!(
        generations(root).found,
        [
            "guest/sdk/typescript/proto/build.rs",
            "sdk/typescript/protos/build.rs",
            "worker/made/copy/build.rs",
        ]
        .map(|script| format!("{script}: {why}"))
    );
    let held: Vec<PathBuf> = repository(root)
        .iter()
        .map(|path| path.strip_prefix(root).expect("under it").to_path_buf())
        .collect();
    assert_eq!(
        held,
        [
            ".gitignore",
            "guest/sdk/typescript/proto/Cargo.toml",
            "guest/sdk/typescript/proto/build.rs",
            "sdk/typescript/protos/Cargo.toml",
            "sdk/typescript/protos/build.rs",
            "worker/dist",
            "worker/made/copy/Cargo.toml",
            "worker/made/copy/build.rs",
            "worker/try/.gitignore",
        ]
        .map(PathBuf::from)
    );
}

#[test]
#[should_panic(expected = "a pattern the source walks cannot read: *.log")]
fn a_gitignore_line_the_walks_cannot_read_fails_them() {
    let tree = tempfile::tempdir().expect("a directory");
    std::fs::write(tree.path().join(".gitignore"), "target/\n*.log\n").expect("written");
    repository(tree.path());
}

/// The repository's files named `name`.
fn walked(root: &Path, name: &str) -> Vec<PathBuf> {
    repository(root)
        .into_iter()
        .filter(|path| path.file_name() == Some(name.as_ref()))
        .collect()
}

/// Where `text` (a source file) reads bytes into the generated agreed
/// state, or could without naming it: a decode or merge that names no type,
/// one that names the generated state (by path, trait-qualified, or as a
/// bare `State` the file imports from the protocol), and an alias or a
/// renaming import of it. Whitespace and line breaks do not hide one.
/// `crate::proto` is the protocol's only in the cluster's own crate.
fn bare_state_reads(text: &str, in_the_cluster_crate: bool) -> Vec<String> {
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut protocol: Vec<String> = vec![
        "virtax_cluster::proto".into(),
        "virtax_cluster_proto".into(),
    ];
    if in_the_cluster_crate {
        protocol.push("crate::proto".into());
    }
    if in_the_cluster_crate
        || squeezed.contains("virtax_cluster::proto;")
        || squeezed.contains("virtax_cluster::proto::{self")
    {
        protocol.push("proto".into());
    }
    let identifier = |text: &str| -> String {
        text.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let starts_a_path = |at: usize| {
        !collapsed[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    };
    let mut asked = protocol.clone();
    let mut first = true;
    while !asked.is_empty() {
        let mut aliases = Vec::new();
        for base in &asked {
            if first {
                for (at, _) in squeezed.match_indices(&format!("{base}as")) {
                    aliases.push(identifier(&squeezed[at + base.len() + 2..]));
                }
            }
            for (at, _) in collapsed.match_indices(&format!("{base} as ")) {
                if starts_a_path(at) {
                    aliases.push(identifier(&collapsed[at + base.len() + 4..]));
                }
            }
            for (at, _) in collapsed.match_indices(&format!("{base}::{{")) {
                if starts_a_path(at) {
                    let inside = &collapsed[at + base.len() + 3..];
                    let (mut parts, mut nested, mut from) = (Vec::new(), 0usize, 0);
                    for (at, c) in inside.char_indices() {
                        match c {
                            '{' => nested += 1,
                            '}' if nested == 0 => {
                                parts.push(&inside[from..at]);
                                break;
                            }
                            '}' => nested -= 1,
                            ',' if nested == 0 => {
                                parts.push(&inside[from..at]);
                                from = at + 1;
                            }
                            _ => {}
                        }
                    }
                    for part in parts {
                        if let Some(alias) = part.trim().strip_prefix("self as ") {
                            aliases.push(identifier(alias));
                        }
                    }
                }
            }
        }
        aliases.retain(|alias| !alias.is_empty() && alias != "_");
        aliases.sort();
        aliases.dedup();
        aliases.retain(|alias| !protocol.contains(alias));
        protocol.extend(aliases.iter().cloned());
        asked = aliases;
        first = false;
    }
    let names_the_protocol = |path: &str| {
        protocol.iter().any(|prefix| {
            path == *prefix
                || path.ends_with(&format!("::{prefix}"))
                || path.ends_with(&format!("<{prefix}"))
        })
    };
    let reads = [
        "decode(",
        "decode_length_delimited(",
        "merge(",
        "merge_length_delimited(",
    ];
    let mut messages = vec![String::from("Message")];
    for (at, _) in squeezed.match_indices("Messageas") {
        let alias: String = squeezed[at + "Messageas".len()..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let statement = squeezed[..at].rfind(';').map_or(0, |end| end + 1);
        if !alias.is_empty() && alias != "_" && squeezed[statement..at].contains("prost") {
            messages.push(alias);
        }
    }
    let mut found = Vec::new();
    for read in reads {
        for message in &messages {
            let unnamed = format!("{message}::{read}");
            for (at, _) in squeezed.match_indices(&unnamed) {
                let before = squeezed[..at].chars().next_back();
                if !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    found.push(format!("a {read} through {message} that names no type"));
                }
            }
            let qualified = format!("{message}>::{read}");
            for (at, _) in squeezed.match_indices(&qualified) {
                let opened = squeezed[..at].rfind('<').map_or(0, |lt| lt + 1);
                let named = &squeezed[opened..at];
                if named.starts_with("_as") {
                    found.push(format!("<{named}{qualified}: a type left to inference"));
                }
                if let Some(state) = named.find("Stateas") {
                    let path = named[..state].trim_end_matches("::");
                    if path.is_empty() || names_the_protocol(path) {
                        found.push(format!(
                            "<{named}{qualified}: the generated state, trait-qualified"
                        ));
                    }
                }
            }
        }
        let inferred = format!("<_>::{read}");
        for _ in squeezed.match_indices(&inferred) {
            found.push(format!("{inferred}: a type left to inference"));
        }
        let call = format!("::State::{read}");
        for (at, _) in squeezed.match_indices(&call) {
            let start = squeezed[..at]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .map_or(0, |found| found + 1);
            if names_the_protocol(&squeezed[start..at]) {
                found.push(format!("{}{call}", &squeezed[start..at]));
            }
        }
    }
    let statements: Vec<&str> = collapsed.split(';').map(str::trim).collect();
    let used = |statement: &str| statement.split(' ').any(|token| token == "use");
    let imports_bare = statements.iter().any(|statement| {
        used(statement) && {
            let squeezed: String = statement.chars().filter(|c| !c.is_whitespace()).collect();
            protocol.iter().any(|prefix| {
                squeezed.ends_with(&format!("{prefix}::State"))
                    || [",State}", "{State}", "{State,", ",State,"]
                        .iter()
                        .any(|inside| {
                            squeezed.contains(&format!("{prefix}::{{")) && squeezed.contains(inside)
                        })
            })
        }
    });
    if imports_bare {
        for read in reads {
            let call = format!("State::{read}");
            for (at, _) in squeezed.match_indices(&call) {
                let before = squeezed[..at].chars().next_back();
                if !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':') {
                    found.push(format!("{call} on the State imported from the protocol"));
                }
            }
        }
    }
    for statement in &statements {
        let squeezed: String = statement.chars().filter(|c| !c.is_whitespace()).collect();
        let tokens: Vec<&str> = statement.split(' ').collect();
        if let Some(at) = tokens.iter().position(|token| *token == "type") {
            let rest: String = tokens[at..].concat();
            if let Some((_, aliased)) = rest.split_once('=')
                && let Some(path) = aliased.strip_suffix("::State")
                && names_the_protocol(path)
            {
                found.push(format!("an alias of the generated state: {statement}"));
            }
        }
        if used(statement) {
            for (at, _) in squeezed.match_indices("Stateas") {
                let before = &squeezed[..at];
                let path = match before.strip_suffix("::") {
                    Some(path) => path,
                    None => before
                        .rfind('{')
                        .map_or("", |brace| before[..brace].trim_end_matches("::")),
                };
                let path = path.rsplit([' ', '{', ',']).next().unwrap_or(path);
                if names_the_protocol(path) {
                    found.push(format!(
                        "the generated state imported under another name: {statement}"
                    ));
                }
            }
        }
    }
    found
}

/// Every prost decode in the workspace names the type it reads, and only the
/// state layer names the generated agreed state, which lacks the kinds held
/// as tables: a decode into it loses them (a snapshot sent to another node
/// once did). With no message holding a field of that type (the protocol's
/// build refuses one) and its own decode and merge deprecated, which the
/// workspace denies, this leaves no way to read a whole state but
/// `State::decode`, but for a generic helper inferred to it.
#[test]
fn only_the_state_layer_reads_bytes_into_the_generated_agreed_state() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace");
    let files = sources(workspace);
    let layer = |relative: &Path| {
        relative.starts_with("cluster/src/state")
            || relative == Path::new("cluster/src/state.rs")
            || relative == Path::new("cluster/protocol/src/lib.rs")
    };
    let for_older_builds = Path::new("worker/try/rollout-replay/same.rs");
    let mut found = Vec::new();
    for file in files {
        let relative = file.strip_prefix(workspace).expect("under it");
        if layer(relative) || relative == for_older_builds {
            continue;
        }
        let text = std::fs::read_to_string(&file).expect("read");
        for read in bare_state_reads(&text, relative.starts_with("cluster")) {
            found.push(format!("{}: {read}", relative.display()));
        }
    }
    assert!(
        found.is_empty(),
        "reads into the generated agreed state outside the layer: {found:#?}"
    );
}

#[test]
fn every_spelling_of_a_read_into_the_generated_state_is_found() {
    let spellings = [
        "let state = proto::State::decode(bytes)?;",
        "let state: proto::State = prost::Message::decode(bytes)?;",
        "use virtax_cluster::proto::State;\nlet state = <State as Message>::decode(bytes)?;",
        "let state = <proto::State as ::prost::Message>::decode(bytes)?;",
        "let state = <proto::State\n    as ::prost::Message>\n    ::decode(bytes)?;",
        "type Rest = virtax_cluster::proto::State;\nlet state = Rest::decode(bytes)?;",
        "use virtax_cluster::proto::{self, State as Rest};\nlet state = Rest::decode(bytes)?;",
        "use crate::proto::State;\nlet state = State::decode(bytes)?;",
        "use prost::Message as Wire;\nlet state: proto::State = Wire::decode(bytes)?;",
        "use virtax_cluster_proto as cluster;\nlet state = <cluster::State as prost::Message>::decode(bytes)?;",
        "use virtax_cluster::proto as p;\nlet state = p::State::decode(bytes)?;",
        "let state: proto::State = <_ as prost::Message>::decode(bytes)?;",
        "use prost::{Message as Wire, bytes::Buf};\nlet state = <proto::State as Wire>::decode(bytes)?;",
        "use virtax_cluster::proto as cluster;\nlet state = cluster::State::decode_length_delimited(bytes)?;",
        "use virtax_cluster_proto::{self as zz};\nlet state = <zz::State as prost::Message>::decode(bytes)?;",
        "use virtax_cluster_proto::{Change, self as zz};\nlet state = zz::State::decode(bytes)?;",
        "use virtax_cluster_proto::{change::{Change}, self as zz};\nlet state = zz::State::decode(bytes)?;",
        "use virtax_cluster_proto as cluster;\nuse cluster as zz;\nlet state = <zz::State as prost::Message>::decode(bytes)?;",
        "use virtax_cluster::proto as a;\nuse a as b;\nuse b as c;\nlet state = c::State::decode(bytes)?;",
        "let state: Result<proto::State, _> = <_>::decode(bytes);",
    ];
    for spelling in spellings {
        assert!(
            !bare_state_reads(spelling, true).is_empty(),
            "not found: {spelling}"
        );
    }
    for (fine, in_the_cluster_crate) in [
        ("let state = crate::state::State::decode(&bytes)?;", true),
        (
            "let answer = <Answer as prost::Message>::decode(bytes)?;",
            true,
        ),
        (
            "let status = <RpcStatus as prost::Message>::decode(bytes)?;",
            true,
        ),
        (
            "use virtax_cluster::state::State;\nlet state = State::decode(&bytes)?;",
            false,
        ),
        (
            "let found = DynamicMessage::decode(descriptor, bytes)?;",
            true,
        ),
        (
            "use virtax_cluster::proto::certificate::State as CertificateState;",
            false,
        ),
        (
            "use crate::proto::State;\nlet saved = State::decode(bytes)?;",
            false,
        ),
        (
            "use virtax_cluster as cluster;\nuse cluster as zz;\nlet state = zz::state::State::decode(&bytes)?;",
            false,
        ),
        (
            "let compass = 1;\nuse virtax_cluster::proto as p;\nlet answer = <Answer as prost::Message>::decode(bytes)?;",
            false,
        ),
    ] {
        assert_eq!(
            bare_state_reads(fine, in_the_cluster_crate),
            Vec::<String>::new(),
            "{fine}"
        );
    }
}

#[test]
fn a_change_s_touched_holds_its_own_writes_and_the_state_keeps_none_between_changes() {
    let made = |issuer: &str| proto::Change {
        change: Some(proto::change::Change::AcmeAccount(account(
            issuer,
            "https://x.example/d",
            1,
        ))),
    };
    let mut state = State::decode(&written(
        proto::State::default(),
        vec![account("a", "x", 1)],
    ))
    .expect("taken");
    let first = crate::apply::apply_noting(&mut state, made("b"));
    assert_eq!(
        first.touched.of::<Accounts>(),
        Some(&Rows::Whole),
        "the first change after a state taken in whole says so"
    );
    assert!(state.take_touched().is_empty(), "the state keeps none");
    let second = crate::apply::apply_noting(&mut state, made("c"));
    let Some(Rows::Changed(changed)) = second.touched.of::<Accounts>() else {
        panic!("the second change wrote accounts");
    };
    assert_eq!(
        changed.keys().collect::<Vec<_>>(),
        ["c"],
        "its own write alone"
    );
    assert!(state.take_touched().is_empty(), "the state keeps none");
}

#[test]
#[allow(
    deprecated,
    reason = "proves the shadowing methods write and read the state whole"
)]
fn prost_s_other_ways_reach_the_whole_state_not_the_bare_one() {
    let accounts = vec![account("a", "x", 1), account("b", "x", 2)];
    let whole = prost_whole(&around(), &accounts);
    let state = State::decode(&whole).expect("taken in");
    let mut raw = Vec::new();
    state.encode_raw(&mut raw);
    assert_eq!(raw, whole, "encode_raw writes the tables too");
    let mut delimited_whole = Vec::new();
    prost::encoding::encode_varint(whole.len() as u64, &mut delimited_whole);
    delimited_whole.extend_from_slice(&whole);
    assert_eq!(state.encode_length_delimited_to_vec(), delimited_whole);
    let mut delimited = Vec::new();
    state
        .encode_length_delimited(&mut delimited)
        .expect("written");
    assert_eq!(delimited, delimited_whole);
    let mut merged = State::default();
    merged.merge(whole.as_slice()).expect("merged");
    assert!(merged == state, "merge takes the tables in");
    let mut again = State::default();
    again
        .merge_length_delimited(delimited_whole.as_slice())
        .expect("merged");
    assert!(again == state);
    merged.clear();
    assert!(merged == State::default(), "clear empties the tables too");
}

#[test]
fn by_in_order_gives_the_rows_under_an_index_in_blob_order() {
    let mut table = Table::<ByDirectoryKind>::default();
    for issuer in ["z", "m", "a"] {
        table.put(account(issuer, "x", 1)).expect("put");
    }
    table.put(account("q", "y", 1)).expect("put");
    let by_key: Vec<String> = table
        .by::<ByDirectory>(String::from("x")..=String::from("x"))
        .map(|row| row.issuer.clone())
        .collect();
    assert_eq!(by_key, ["a", "m", "z"], "by gives key order");
    let in_order: Vec<String> = table
        .by_in_order::<ByDirectory>(String::from("x")..=String::from("x"))
        .map(|row| row.issuer.clone())
        .collect();
    assert_eq!(
        in_order,
        ["z", "m", "a"],
        "by_in_order gives the order they were put in"
    );
}

fn issuers_of<'a>(rows: impl IntoIterator<Item = &'a proto::AcmeAccount>) -> Vec<String> {
    rows.into_iter().map(|row| row.issuer.clone()).collect()
}

#[test]
fn on_and_from_give_a_value_s_rows_and_a_range_from_a_value_on() {
    let mut table = Table::<ByDirectoryKind>::default();
    for (issuer, directory) in [("b", "x"), ("a", "x"), ("c", "y"), ("d", "z")] {
        table.put(account(issuer, directory, 1)).expect("put");
    }
    assert_eq!(issuers_of(table.on::<ByDirectory>(&"x".into())), ["a", "b"]);
    assert_eq!(
        issuers_of(table.on::<ByDirectory>(&"w".into())),
        Vec::<String>::new()
    );
    assert_eq!(
        issuers_of(table.from::<ByDirectory>("y".into())),
        ["c", "d"],
        "from a value on, in value then key order"
    );
    assert_eq!(table.count::<ByDirectory>(&"x".into()), 2);
}

fn paged<'a>(
    table: &'a Table<ByDirectoryKind>,
    cursor: Option<&'a super::Cursor<ByDirectoryKind, ByDirectory>>,
    count: usize,
) -> (
    Vec<String>,
    Option<super::Cursor<ByDirectoryKind, ByDirectory>>,
) {
    let page: Vec<_> = table.page::<ByDirectory>(cursor).take(count).collect();
    (
        page.iter().map(|paged| paged.row.issuer.clone()).collect(),
        page.last().map(|last| last.cursor()),
    )
}

#[test]
fn a_page_after_a_cursor_skips_and_repeats_nothing_that_did_not_change() {
    let mut table = Table::<ByDirectoryKind>::default();
    for n in 0..10u8 {
        table
            .put(account(&format!("i{n}"), &format!("d{}", n % 3), n))
            .expect("put");
    }
    let (first, cursor) = paged(&table, None, 4);
    assert_eq!(first, ["i0", "i3", "i6", "i9"], "d0's rows, in key order");
    let cursor = cursor.expect("a page");
    table.delete(&"i9".into());
    table
        .put(account("i3", "d2", 3))
        .expect("moved on, past the cursor");
    table
        .put(account("i4", "d0", 4))
        .expect("moved back, before the cursor");
    let (second, _) = paged(&table, Some(&cursor), 4);
    assert_eq!(
        second,
        ["i1", "i7", "i2", "i3"],
        "the cursor's row gone: the page starts where it stood; i3 moved after it and is given again; i4 moved before it and is not"
    );
    let (all_after, _) = paged(&table, Some(&cursor), 100);
    for unchanged in ["i1", "i7", "i2", "i5", "i8"] {
        assert_eq!(
            all_after
                .iter()
                .filter(|issuer| *issuer == unchanged)
                .count(),
            1,
            "{unchanged}, which did not change, is given once"
        );
    }
}

fn hundred() -> Table<ByDirectoryKind> {
    let mut table = Table::<ByDirectoryKind>::default();
    for n in 0..100u8 {
        table
            .put(account(&format!("i{n:03}"), &format!("d{}", n % 7), n))
            .expect("put");
    }
    table
}

#[test]
fn pages_of_ten_give_a_hundred_rows_each_once_in_the_index_s_order() {
    let table = hundred();
    let mut given = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    for _ in 0..20 {
        let (page, next) = paged(&table, cursor.as_ref(), 10);
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 10);
        given.extend(page);
        cursor = next;
        pages += 1;
    }
    let expected: Vec<String> = table
        .by::<ByDirectory>(..)
        .map(|row| row.issuer.clone())
        .collect();
    assert_eq!(pages, 10);
    assert_eq!(given, expected, "every row once, in value-then-key order");
}

#[test]
fn pages_with_rows_put_and_taken_out_between_them_give_every_unchanged_row_once() {
    let mut table = hundred();
    let mut given: Vec<String> = Vec::new();
    let mut cursor: Option<super::Cursor<ByDirectoryKind, ByDirectory>> = None;
    let mut taken_out = Vec::new();
    let mut put_after = Vec::new();
    let mut put_before = Vec::new();
    let mut ended = false;
    for page in 0u8..40 {
        let (rows, next) = paged(&table, cursor.as_ref(), 10);
        if rows.is_empty() {
            ended = true;
            break;
        }
        given.extend(rows);
        cursor = next;
        if page >= 8 {
            continue;
        }
        let at = cursor.clone().expect("a page");
        let ahead = table
            .page::<ByDirectory>(Some(&at))
            .filter(|paged| paged.row.issuer.starts_with('i'))
            .last()
            .map(|last| last.row.issuer.clone());
        if let Some(ahead) = ahead {
            table.delete(&ahead);
            taken_out.push(ahead);
        }
        let after = format!("n{page:03}");
        table.put(account(&after, "d9", page)).expect("put");
        put_after.push(after);
        let before = format!("b{page:03}");
        table.put(account(&before, "d0", page)).expect("put");
        put_before.push(before);
    }
    assert!(ended, "the pages come to an end");
    for issuer in &given {
        assert_eq!(
            given.iter().filter(|other| *other == issuer).count(),
            1,
            "{issuer} given once"
        );
    }
    for unchanged in (0..100u8).map(|n| format!("i{n:03}")) {
        let gone = taken_out.contains(&unchanged);
        assert_eq!(
            given.contains(&unchanged),
            !gone,
            "{unchanged}: given once unless taken out before it was reached"
        );
    }
    for after in &put_after {
        assert!(
            given.contains(after),
            "{after}, put after the cursor, is given"
        );
    }
    for before in put_before.iter().skip(1) {
        assert!(
            !given.contains(before),
            "{before}, put before the cursor, is not given"
        );
    }
}

#[test]
fn the_cost_of_a_call_says_what_it_read_and_whether_it_walked() {
    let state = State::decode(&written(
        proto::State::default(),
        (0..50u8)
            .map(|n| account(&format!("i{n}"), "x", n))
            .collect(),
    ))
    .expect("taken");
    let copy = state.clone();
    let looked = cost_of(|| {
        let _ = copy.table::<Accounts>().get(&"i7".into());
    });
    assert!(
        looked.fits(1, 0),
        "one get through a copy is counted: {looked:?}"
    );
    let walked = cost_of(|| {
        let _ = copy.table::<Accounts>().in_order().count();
    });
    assert!(
        !walked.fits(100, 0),
        "a walk does not fit no walks: {walked:?}"
    );
}

pub(crate) mod allocations {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    use super::{Field, Kind, Table, account, proto};

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static COUNTED: Cell<u64> = const { Cell::new(0) };
        static HELD: Cell<i64> = const { Cell::new(0) };
    }

    fn held(by: i64) {
        if COUNTING.try_with(Cell::get).unwrap_or(false) {
            let _ = HELD.try_with(|held| held.set(held.get() + by));
        }
    }

    struct Counting;

    // SAFETY: every call is passed on to the system allocator unchanged, realloc
    // too (the default would allocate, copy and free); the count is a
    // thread-local cell, which allocates nothing.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if COUNTING.with(Cell::get) {
                COUNTED.with(|counted| counted.set(counted.get() + 1));
            }
            held(layout.size() as i64);
            // SAFETY: as the caller asked of this allocator.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            held(-(layout.size() as i64));
            // SAFETY: as the caller asked of this allocator.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            if COUNTING.with(Cell::get) {
                COUNTED.with(|counted| counted.set(counted.get() + 1));
            }
            held(size as i64 - layout.size() as i64);
            // SAFETY: as the caller asked of this allocator.
            unsafe { System.realloc(ptr, layout, size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// How many bytes what `call` gives back holds, as this thread allocated
    /// and freed them meanwhile.
    pub(crate) fn holding<T>(call: impl FnOnce() -> T) -> (T, i64) {
        HELD.with(|held| held.set(0));
        COUNTING.with(|counting| counting.set(true));
        let made = call();
        COUNTING.with(|counting| counting.set(false));
        (made, HELD.with(Cell::get))
    }

    /// How many allocations `call` made on this thread.
    pub(crate) fn counted(call: impl FnOnce()) -> u64 {
        COUNTED.with(|counted| counted.set(0));
        COUNTING.with(|counting| counting.set(true));
        call();
        COUNTING.with(|counting| counting.set(false));
        COUNTED.with(Cell::get)
    }

    macro_rules! accounts_kind {
        ($kind:ident, $indexes:ident) => {
            struct $kind;

            impl Field for $kind {
                const FIELD: &'static str = "accounts";
                type Key = String;
                type Row = proto::AcmeAccount;
            }

            impl Kind for $kind {
                type Indexes = $indexes;

                fn key(row: &proto::AcmeAccount) -> String {
                    row.issuer.clone()
                }
            }
        };
    }

    accounts_kind!(OptionKind, OptionIndexes);
    crate::index!(ODirectory on OptionKind: String = |row| Some(row.directory.clone()));
    crate::index!(OCredential on OptionKind: u8 = |row| row.credentials.first().copied());
    crate::index!(OLength on OptionKind: usize = |row| Some(row.issuer.len()));
    crate::indexes!(OptionIndexes for OptionKind { ODirectory, OCredential, OLength });

    accounts_kind!(VecKind, VecIndexes);
    crate::index!(VDirectory on VecKind: String = |row| vec![row.directory.clone()]);
    crate::index!(VCredential on VecKind: u8 = |row| row.credentials.first().copied().into_iter().collect::<Vec<_>>());
    crate::index!(VLength on VecKind: usize = |row| vec![row.issuer.len()]);
    crate::indexes!(VecIndexes for VecKind { VDirectory, VCredential, VLength });

    #[test]
    fn a_put_builds_nothing_for_its_values_beyond_the_values_and_the_maps() {
        let rows: Vec<proto::AcmeAccount> = (0..200u8)
            .map(|n| account(&format!("i{n:03}"), &format!("d{}", n % 7), n))
            .collect();
        let mut by_option = Table::<OptionKind>::default();
        let mut by_vec = Table::<VecKind>::default();
        let option = counted(|| {
            for row in rows.clone() {
                let _ = by_option.put(row);
            }
        });
        let vec = counted(|| {
            for row in rows.clone() {
                let _ = by_vec.put(row);
            }
        });
        assert_eq!(
            vec - option,
            3 * 200,
            "declared with Vecs, each put builds one Vec per index; declared with Options, none ({option} against {vec})"
        );
    }
}

/// What the state's test-only calls are given, which only this module and
/// those beneath it can make, so no other module under `state` reaches the
/// state's parts.
pub(in crate::state) struct Only(());

const ONLY: Only = Only(());

mod bulk;
mod bytes;
mod derived;
pub(in crate::state) mod holdings;
mod images;
mod indexes;
mod keeper;
mod kept_logs;
pub(super) mod keys;
mod members;
mod paired;
mod points;
mod taken;
mod walk;
mod writes;

#[test]
fn the_kinds_held_are_the_fields_the_protocol_leaves_out_of_the_rest() {
    let mut held = super::Tables::FIELDS.to_vec();
    let mut left_out = proto::HELD_FIELDS.to_vec();
    held.sort_unstable();
    left_out.sort_unstable();
    assert_eq!(
        held, left_out,
        "a field in HELD (build.rs) is in the held! list, and the other way round"
    );
}

#[test]
fn a_kind_is_reached_by_its_field_for_its_length_its_order_and_how_two_states_differ() {
    let mut state = State::from(proto::State::default());
    for issuer in ["a", "b", "c"] {
        let Ok(_) = state.put::<Accounts>(account(issuer, "x", 1));
    }
    assert_eq!(state.rows_of("accounts"), Some(3));
    assert_eq!(state.rows_of("machines"), None, "a field of the rest");
    let before = state.clone();
    let _ = state.take_touched();
    assert_eq!(state.put_again("accounts", &[2, 0, 1]), Some(true));
    assert_eq!(state.put_again("machines", &[0]), None);
    assert_eq!(
        issuers(state.table::<Accounts>()),
        ["c", "a", "b"],
        "in the order given, by blob place"
    );
    assert_eq!(state.differing_tables(&before), ["accounts"]);
    assert_eq!(state.differing_tables(&state.clone()), Vec::<&str>::new());
    assert_eq!(
        state.take_touched().kinds().collect::<Vec<_>>(),
        ["accounts"],
        "put again by its own writes, which are noted"
    );
}

#[test]
fn the_held_list_names_each_kind_by_its_field_in_the_order_the_state_declares_them() {
    let mut at = Vec::new();
    for (named, field) in super::Tables::LINES {
        assert_eq!(
            named, field,
            "a line of held! names its field as its kind does"
        );
        at.push(
            proto::STATE_FIELDS
                .iter()
                .position(|(name, _)| name == field)
                .expect("a field of the state"),
        );
    }
    assert!(
        at.is_sorted(),
        "held! lists its kinds in the order the agreed state declares their fields: {:?}",
        super::Tables::LINES
    );
}

#[test]
fn a_panic_inside_an_uncounted_call_leaves_counting_on() {
    let table = {
        let mut table = Table::<ByDirectoryKind>::default();
        table.put(account("a", "x", 1)).expect("put");
        table
    };
    let cost = cost_of(|| {
        let panicked = std::panic::catch_unwind(|| {
            super::table::untallied::<()>(|| panic!("inside an uncounted call"));
        });
        assert!(panicked.is_err());
        let _ = table.get(&"a".into());
    });
    assert_eq!(
        cost.read, 1,
        "the read after the panic is counted: {cost:?}"
    );
}

#[test]
fn a_row_that_cannot_be_read_among_others_refuses_the_whole_state() {
    let number = proto::STATE_FIELDS
        .iter()
        .find(|(name, _)| *name == "accounts")
        .map(|(_, number)| *number)
        .expect("the field");
    let mut whole = Vec::new();
    prost::encoding::message::encode(number, &account("a", "x", 1), &mut whole);
    prost::encoding::bytes::encode(number, &vec![0xff, 0xff, 0xff], &mut whole);
    prost::encoding::message::encode(number, &account("b", "x", 2), &mut whole);
    assert!(
        matches!(State::decode(&whole), Err(super::Unreadable::Bytes(_))),
        "a row that cannot be read is not the end of the rows"
    );
}

/// What `text` makes a [`State`] from (`State::from(..)`), squeezed of
/// whitespace, that is not a literal or a default of a state written out
/// where it is made: a variable, another state's rest or copy, a decode's
/// result. A State made from another's rest holds none of the other's
/// rows, its tables left empty and every change applied to it reading
/// them so.
fn made_from_something_else(text: &str) -> Vec<String> {
    let code: String = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let squeezed: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    squeezed
        .match_indices("State::from(")
        .filter_map(|(at, found)| {
            let given = &squeezed[at + found.len()..];
            let mut depth = 1usize;
            let end = given
                .char_indices()
                .find(|(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map_or(given.len(), |(end, _)| end);
            let given = &given[..end];
            let path_end = given
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .unwrap_or(given.len());
            let (path, rest) = given.split_at(path_end);
            let literal = (path == "State" || path.ends_with("::State")) && rest.starts_with('{')
                || (path == "State::default" || path.ends_with("::State::default")) && rest == "()";
            (!literal).then(|| given.to_owned())
        })
        .collect()
}

#[test]
fn a_state_made_from_anything_but_a_literal_is_found_however_it_is_spelled() {
    for spelling in [
        "let next = State::from(current.state.rest());",
        "let next = State::from(\n    shared.current().state.into_rest(),\n);",
        "let copy = State::from((*state).clone());",
        "let taken = State::from(std::mem::take(&mut *state));",
        "get(&State::from(self.state().rest()), request)",
        "view(&State::from(repository.state()))",
        "let held = State::from(rest);",
        "let held = virtax_cluster::state::State::from(State::decode(&bytes)?.into_rest());",
    ] {
        assert!(
            !made_from_something_else(spelling).is_empty(),
            "not found: {spelling}"
        );
    }
    for fine in [
        "let state = State::from(proto::State::default());",
        "let state = State::from(proto::State { rules: 4, ..Default::default() });",
        "let state = virtax_cluster::state::State::from(State {\n    rules: 4,\n    ..Default::default()\n});",
        "let state = State::from(virtax_cluster::proto::State::default());",
        "// let held = State::from(rest);",
        "let next = State::clone(&shared.current().state);",
    ] {
        assert_eq!(
            made_from_something_else(fine),
            Vec::<String>::new(),
            "{fine}"
        );
    }
}

/// Outside the state layer a [`State`] is made only from a literal or a
/// default of a state written out where it is made, but in the files listed
/// here, each for its reason; a state is otherwise copied whole
/// (`State::clone`), so that no State is made from another's rest, its
/// tables left empty. This holds tests and tools; programs cannot make a
/// State from a rest at all: `From<proto::State>` and `State::from_ordered`
/// exist only with the crate's `from-rest` feature, which only
/// dev-dependencies turn on, and `./check`'s plain `cargo build --workspace`
/// builds every program without it ([`the_dev_only_features_are_turned_on_by_dev_dependencies_alone`]).
/// In a test, enable `from-rest` through a dev-dependency on this crate.
/// Two ways round it stay open to a program: decoding a rest's own bytes
/// (`State::decode(&rest.encode_to_vec())`, which gives empty tables) and
/// writing a rest over a state's through its dereference (`*state = rest`),
/// which goes when the rest is reached by named calls instead.
#[test]
fn a_state_is_made_only_from_a_literal_but_where_listed() {
    let listed: &[(&str, &str)] = &[
        (
            "cluster/src/apply/pool_tests.rs",
            "a rest built a field at a time",
        ),
        (
            "cluster/src/raft/machine/versions_tests.rs",
            "a start rest, applied to two ways",
        ),
        (
            "worker/bin/src/link/gone_tests.rs",
            "a rest built a field at a time",
        ),
        (
            "worker/bin/src/real_judged_tests.rs",
            "rests built by helpers",
        ),
        (
            "worker/bin/src/real_unnamed_tests.rs",
            "a measurement's staged rest",
        ),
    ];
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace");
    let files = sources(workspace);
    let mut making: Vec<String> = files
        .iter()
        .filter_map(|file| {
            let relative = file.strip_prefix(workspace).expect("under it");
            let layer = relative.starts_with("cluster/src/state")
                || relative == Path::new("cluster/src/state.rs");
            let text = std::fs::read_to_string(file).expect("read");
            (!layer && !made_from_something_else(&text).is_empty())
                .then(|| relative.display().to_string())
        })
        .collect();
    making.sort();
    let mut names: Vec<String> = listed.iter().map(|(file, _)| String::from(*file)).collect();
    names.sort();
    let new: Vec<&String> = making.iter().filter(|file| !names.contains(file)).collect();
    let gone: Vec<&String> = names.iter().filter(|file| !making.contains(file)).collect();
    assert!(
        new.is_empty(),
        "these make a State from something but a literal (another's rest leaves its tables empty): copy the State whole, or list them with a reason: {new:#?}"
    );
    assert!(
        gone.is_empty(),
        "these no longer do: take them out of the list: {gone:#?}"
    );
}

/// The cluster crate's features that only dev-dependencies may turn on:
/// `from-rest`, which lets a State be made from a rest, and `rules-five`,
/// which raises a state to the fifth rules before any build offers them.
const DEV_ONLY: [&str; 2] = ["from-rest", "rules-five"];

/// Where a manifest (`relative`, `text`) names one of the cluster crate's
/// [`DEV_ONLY`] features outside a dev-dependencies table and the feature's
/// own declaration, the line `<feature> = []` in the cluster crate's
/// `[features]`: each such line with its table. Comment lines are not read.
fn dev_only_named_out_of_place(relative: &Path, text: &str) -> Vec<String> {
    let mut named = Vec::new();
    let mut table = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            table = line.trim_matches(['[', ']']).to_owned();
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let squeezed: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        for feature in DEV_ONLY.iter().filter(|feature| line.contains(**feature)) {
            let declared = relative == Path::new("cluster/Cargo.toml")
                && table == "features"
                && squeezed == format!("{feature}=[]");
            let dev = table == "dev-dependencies"
                || table.starts_with("dev-dependencies.")
                || table.ends_with(".dev-dependencies");
            if !declared && !dev {
                named.push(format!("{}: [{table}] {line}", relative.display()));
            }
        }
    }
    named
}

/// The cluster crate's [`DEV_ONLY`] features are turned on by
/// dev-dependencies alone: named under any other table of any manifest,
/// the cluster crate's own `[features]` but its declaration included (a
/// default, or a feature a program turns on such as `telemetry`), one would
/// be unified into every program's plain build, and its gate would stand
/// open without a word.
#[test]
fn the_dev_only_features_are_turned_on_by_dev_dependencies_alone() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace");
    let named: Vec<String> = walked(workspace, "Cargo.toml")
        .iter()
        .flat_map(|manifest| {
            let relative = manifest.strip_prefix(workspace).expect("under it");
            let text = std::fs::read_to_string(manifest).expect("read");
            dev_only_named_out_of_place(relative, &text)
        })
        .collect();
    assert!(
        named.is_empty(),
        "a dev-only feature is named outside the cluster crate's declaration of it and the dev-dependencies: {named:#?}"
    );
}

/// Every place the workspace turns on the cluster crate's `keeper-rig`
/// feature, read from cargo's own account of its packages (`cargo
/// metadata`): a dependency on the crate with it, a feature of any package
/// that turns it on (a default included), a target that requires it.
fn keeper_rig_turned_on(metadata: &serde_json::Value) -> Vec<String> {
    let each = |value: &serde_json::Value, field: &str| -> Vec<serde_json::Value> {
        value[field].as_array().cloned().unwrap_or_default()
    };
    let mut found = Vec::new();
    for package in each(metadata, "packages") {
        let name = package["name"].as_str().unwrap_or_default();
        for dependency in each(&package, "dependencies") {
            if dependency["name"] == "virtax-cluster"
                && each(&dependency, "features")
                    .iter()
                    .any(|feature| feature == "keeper-rig")
            {
                found.push(format!("{name} depends on virtax-cluster with it"));
            }
        }
        for (feature, turns) in package["features"].as_object().into_iter().flatten() {
            for turned in turns.as_array().into_iter().flatten() {
                if turned
                    .as_str()
                    .is_some_and(|turned| turned.ends_with("keeper-rig"))
                {
                    found.push(format!("{name}'s feature {feature} turns it on"));
                }
            }
        }
        for target in each(&package, "targets") {
            if each(&target, "required-features")
                .iter()
                .any(|feature| feature == "keeper-rig")
            {
                found.push(format!(
                    "{name}'s target {} requires it",
                    target["name"].as_str().unwrap_or_default()
                ));
            }
        }
    }
    found
}

/// The cluster crate's `keeper-rig` feature, which lets a program outside
/// the crate reach the keeper, is turned on by nothing but the power-cut
/// rig, the one example that requires it: turned on anywhere else it would
/// be unified into every program's plain build. Read from `cargo metadata`,
/// not from the manifests' text, so that no spelling of a manifest passes
/// it by.
#[test]
fn the_keeper_rig_feature_is_required_by_the_power_cut_example_alone() {
    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("cargo metadata's JSON");
    let cluster = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|package| package["name"] == "virtax-cluster")
        .expect("the cluster crate");
    assert_eq!(
        cluster["features"]["keeper-rig"],
        serde_json::json!([]),
        "the feature is declared and turns nothing else on"
    );
    assert_eq!(
        keeper_rig_turned_on(&metadata),
        ["virtax-cluster's target powercut requires it"]
    );
}

#[test]
fn the_keeper_rig_feature_is_found_wherever_else_cargo_says_it_is_on() {
    let leaks = [
        serde_json::json!({"packages": [{"name": "virtax-control", "dependencies": [
            {"name": "virtax-cluster", "rename": "cluster", "features": ["keeper-rig"]}]}]}),
        serde_json::json!({"packages": [{"name": "virtax-cluster", "features": {
            "default": ["keeper-rig"], "keeper-rig": []}}]}),
        serde_json::json!({"packages": [{"name": "virtax-control", "features": {
            "testing": ["cluster?/keeper-rig"]}}]}),
        serde_json::json!({"packages": [{"name": "virtax-cluster", "targets": [
            {"name": "same", "required-features": ["keeper-rig"]}]}]}),
    ];
    for leak in leaks {
        assert_eq!(keeper_rig_turned_on(&leak).len(), 1, "not found: {leak}");
    }
}

#[test]
fn the_dev_only_features_are_found_wherever_else_a_manifest_turns_one_on() {
    for feature in DEV_ONLY {
        found_out_of_place(feature);
    }
}

fn found_out_of_place(feature: &str) {
    let named = |text: &str| text.replace("from-rest", feature);
    let cluster = Path::new("cluster/Cargo.toml");
    let control = Path::new("control/bin/Cargo.toml");
    let leaks = [
        (
            cluster,
            "[features]\nfrom-rest = []\ndefault = [\"from-rest\"]\n",
        ),
        (
            cluster,
            "[features]\ntelemetry = [\"dep:opentelemetry\", \"from-rest\"]\nfrom-rest = []\n",
        ),
        (
            cluster,
            "[features]\ntelemetry = [\n    \"dep:opentelemetry\",\n    \"from-rest\",\n]\nfrom-rest = []\n",
        ),
        (cluster, "[features]\nfrom-rest = [\"counted\"]\n"),
        (
            control,
            "[dependencies]\nvirtax-cluster = { workspace = true, features = [\"from-rest\"] }\n",
        ),
        (
            control,
            "[target.'cfg(unix)'.dependencies]\nvirtax-cluster = { workspace = true, features = [\"from-rest\"] }\n",
        ),
        (
            control,
            "[features]\ntesting = [\"virtax-cluster/from-rest\"]\n",
        ),
        (
            Path::new("Cargo.toml"),
            "[workspace.dependencies]\nvirtax-cluster = { path = \"cluster\", features = [\"from-rest\"] }\n",
        ),
    ];
    for (relative, text) in leaks {
        assert_eq!(
            dev_only_named_out_of_place(relative, &named(text)).len(),
            1,
            "not found: {}: {text}",
            relative.display()
        );
    }
    let fine = [
        (
            cluster,
            "[features]\ntelemetry = [\"dep:opentelemetry\"]\nfrom-rest = []\n\n[dev-dependencies]\nvirtax-cluster = { path = \".\", features = [\"from-rest\"] }\n",
        ),
        (
            control,
            "[dev-dependencies]\nvirtax-cluster = { workspace = true, features = [\"from-rest\", \"telemetry\"] }\n",
        ),
        (
            control,
            "[target.'cfg(unix)'.dev-dependencies]\nvirtax-cluster = { workspace = true, features = [\"from-rest\"] }\n",
        ),
        (control, "[dependencies]\n# features = [\"from-rest\"]\n"),
    ];
    for (relative, text) in fine {
        assert_eq!(
            dev_only_named_out_of_place(relative, &named(text)),
            Vec::<String>::new(),
            "{}: {text}",
            relative.display()
        );
    }
}
