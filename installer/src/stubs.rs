//! Stand-in programs the installer's tests put on a PATH.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `text` to `path` as an executable from a short-lived child
/// process, so that this process never holds the file open for writing: a
/// file written here and then run could be refused as busy (ETXTBSY) while
/// a test running beside this one forks a child that still holds it.
pub fn executable(path: &Path, text: &str) {
    let mut writing = Command::new("sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("stub")
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh writes the stand-in");
    writing
        .stdin
        .take()
        .expect("the stand-in's text goes in")
        .write_all(text.as_bytes())
        .expect("the stand-in's text is written");
    assert!(
        writing.wait().expect("sh ends").success(),
        "the stand-in {} is written",
        path.display()
    );
}

/// Whether nobody but its owner may read or write `path`: on Unix its mode is
/// 0700 for a directory and 0600 for a file; on Windows its access list is
/// protected from its directory's and has one entry, which allows the person
/// running the test everything (a directory's may be two entries, one for it
/// and one that what it holds inherits, both the person's).
pub fn its_owner_s_alone(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::metadata(path).expect("there");
        let want = if meta.is_dir() { 0o700 } else { 0o600 };
        meta.permissions().mode() & 0o777 == want
    }
    #[cfg(windows)]
    {
        let (list, sid) = crate::alone::access_list(path).expect("its access list reads");
        let alone = list.strip_prefix("D:").and_then(|rest| {
            let (flags, entries) = rest.split_at(rest.find('(')?);
            let entries: Vec<&str> = entries
                .strip_prefix('(')?
                .strip_suffix(')')?
                .split(")(")
                .collect();
            Some(
                flags.contains('P')
                    && entries.iter().all(|entry| {
                        let fields: Vec<&str> = entry.split(';').collect();
                        fields.len() == 6
                            && fields[0] == "A"
                            && crate::alone::full_sid(fields[5]).is_ok_and(|full| full == sid)
                    }),
            )
        });
        if alone != Some(true) {
            eprintln!("{}: {list}, not {sid}'s alone", path.display());
        }
        alone == Some(true)
    }
}

/// A link at `link` to the directory `target`, which may not be there.
pub fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("the link is made");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).expect("the link is made");
}

/// Holds the lock a run of the installer takes on `dir`, as a run that stopped
/// part way would.
pub fn hold_the_lock_of(dir: &Path) -> std::fs::File {
    let held = crate::state::lockable(dir).expect("the lock opens");
    held.lock().expect("a run that stopped holds the lock");
    held
}

/// Says that a test is skipped on this machine: on standard error, and in the
/// file VIRTAX_CHECK_SKIPPED names, so that ./check says how many it skipped.
/// The line goes to the file in one write, whole: root tests run side by side,
/// and a line written in pieces would be cut into by another test's.
pub fn say_skipped(line: &str) {
    eprintln!("{line}");
    if let Ok(file) = std::env::var("VIRTAX_CHECK_SKIPPED") {
        said_skipped(Path::new(&file), line);
    }
}

/// Writes `line` to `file` in one write. Opened, never made: root may not make
/// a file of another user's in /tmp (protected_regular), and ./check makes it.
pub fn said_skipped(file: &Path, line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(file) {
        drop(file.write_all(format!("{line}\n").as_bytes()));
    }
}
