use std::io::Read as _;
use std::path::Path;

use virtax_init_proto::init::File;

use super::{RECORD, tell};

fn file(path: &str, bytes: &[u8]) -> File {
    File {
        path: path.into(),
        bytes: bytes.to_vec(),
        mode: Some(0o400),
        user: None,
    }
}

fn at(root: &Path, path: &str) -> std::path::PathBuf {
    root.join(path.trim_start_matches('/'))
}

/// What a machine is told of its files is the whole of them: a file init
/// wrote and is no longer told of is gone at that telling, on tmpfs or on
/// disk alike; one told again holds its new value; one init never wrote is
/// left. The record does it, so it holds from one boot to the next.
#[test]
fn a_file_no_longer_told_is_removed_and_one_told_anew_holds_its_new_value() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(at(root.path(), "/etc")).unwrap();
    std::fs::write(at(root.path(), "/etc/theirs"), b"not init's").unwrap();
    tell(
        root.path(),
        &[
            file("/run/secrets/k1", b"VAL_1"),
            file("/etc/k1_disk", b"VAL_1"),
            file("/etc/kept", b"old"),
        ],
        &[],
    )
    .unwrap();
    // A telling with nothing of this boot's in memory: only the record knows.
    tell(root.path(), &[file("/etc/kept", b"new")], &[]).unwrap();
    for gone in ["/run/secrets/k1", "/etc/k1_disk"] {
        assert!(
            !at(root.path(), gone).exists(),
            "{gone} is no longer told, and still there"
        );
    }
    assert_eq!(std::fs::read(at(root.path(), "/etc/kept")).unwrap(), b"new");
    assert_eq!(
        std::fs::read(at(root.path(), "/etc/theirs")).unwrap(),
        b"not init's"
    );
    let left: Vec<_> = std::fs::read_dir(at(root.path(), "/etc"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(left, ["kept", "theirs"], "no staged name is left either");
}

/// A file init wrote that a program in the machine replaced, or wrote
/// into, is that program's now: it is left when init is no longer told of
/// it.
#[test]
fn a_file_a_program_replaced_or_wrote_into_is_left() {
    let root = tempfile::tempdir().unwrap();
    tell(
        root.path(),
        &[
            file("/etc/replaced", b"init's"),
            file("/etc/grown", b"init's"),
        ],
        &[],
    )
    .unwrap();
    std::fs::write(at(root.path(), "/etc/replaced.new"), b"a program's").unwrap();
    std::fs::rename(
        at(root.path(), "/etc/replaced.new"),
        at(root.path(), "/etc/replaced"),
    )
    .unwrap();
    let grown = at(root.path(), "/etc/grown");
    let mut permissions = std::fs::metadata(&grown).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o600);
    std::fs::set_permissions(&grown, permissions).unwrap();
    std::fs::write(&grown, b"init's, and more").unwrap();
    tell(root.path(), &[], &[]).unwrap();
    assert_eq!(
        std::fs::read(at(root.path(), "/etc/replaced")).unwrap(),
        b"a program's"
    );
    assert_eq!(std::fs::read(&grown).unwrap(), b"init's, and more");
}

/// With no record (an init from before records were kept handed over), a
/// file told earlier in this boot is removed only while it holds exactly
/// what init was told of it.
#[test]
fn with_no_record_a_file_told_earlier_is_removed_while_it_holds_what_init_wrote() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(at(root.path(), "/etc")).unwrap();
    std::fs::write(at(root.path(), "/etc/same"), b"VAL_1").unwrap();
    std::fs::write(at(root.path(), "/etc/changed"), b"a program's").unwrap();
    tell(
        root.path(),
        &[],
        &[file("/etc/same", b"VAL_1"), file("/etc/changed", b"VAL_1")],
    )
    .unwrap();
    assert!(!at(root.path(), "/etc/same").exists());
    assert_eq!(
        std::fs::read(at(root.path(), "/etc/changed")).unwrap(),
        b"a program's"
    );
}

/// A file to remove whose directory is gone is gone already: nothing is
/// made on the way to it.
#[test]
fn removing_a_file_makes_nothing_on_the_way() {
    let root = tempfile::tempdir().unwrap();
    tell(root.path(), &[file("/opt/app/secret", b"x")], &[]).unwrap();
    std::fs::remove_dir_all(at(root.path(), "/opt")).unwrap();
    tell(root.path(), &[], &[]).unwrap();
    assert!(!at(root.path(), "/opt").exists());
}

/// Init's record is its own: it is never written as a machine's file.
#[test]
fn the_record_is_not_a_machines_file() {
    let root = tempfile::tempdir().unwrap();
    let refused =
        tell(root.path(), &[file("/var/lib//virtax/written", b"x")], &[]).expect_err("refused");
    assert!(refused.to_string().contains(RECORD), "{refused}");
}

/// A program that holds a removed file open reads what it opened until it
/// closes it: nothing takes an open file away.
#[test]
fn a_program_that_holds_a_removed_file_open_reads_what_it_opened() {
    let root = tempfile::tempdir().unwrap();
    tell(root.path(), &[file("/run/secrets/k1", b"VAL_1")], &[]).unwrap();
    let mut held = std::fs::File::open(at(root.path(), "/run/secrets/k1")).unwrap();
    tell(root.path(), &[], &[]).unwrap();
    assert!(!at(root.path(), "/run/secrets/k1").exists());
    let mut read = Vec::new();
    held.read_to_end(&mut read).unwrap();
    assert_eq!(read, b"VAL_1");
}
