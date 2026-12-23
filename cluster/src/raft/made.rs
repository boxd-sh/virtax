//! A fjall database is made whole beside its place and only then put there,
//! so that a node stopped at any instant of the making finds at its place
//! either nothing or a whole database. fjall makes a database in several
//! steps and refuses for good one it was stopped in the middle of.
//!
//! What a making leaves on disk, in order: fjall's create_new makes `lock`,
//! `keyspaces/`, the first journal `0.jnl` (its length set, nothing written
//! in it) and `version`, which it syncs, and then its own list of keyspaces,
//! `keyspaces/0`; the keyspaces the store asks for follow, each a
//! `keyspaces/N` holding `v0` and an empty `tables/`, then `current`, which
//! lsm-tree writes as a temporary `.tmp…` file beside it and renames. Files
//! written and then synced (`version`, `v0`) can be left empty or short, and
//! `0.jnl` empty or blank. Nothing is
//! written into the database before all of that is done and the open has
//! returned. So a directory holding only those, whatever subset of them, never
//! acknowledged a write and is removed and made again; a directory holding
//! anything else is never removed, and the node does not start until a person
//! has looked. A directory whose `version` holds all fjall writes there is
//! taken as made: one an older build made in place and was stopped in after
//! that fails at its open and holds the node the same way.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The file fjall 3 writes and syncs while it makes a database, before its
/// open returns: at the place, holding [`MADE_AS`], it says the making there
/// was finished.
const MADE: &str = "version";

/// What fjall 3 writes into [`MADE`]: a stop before its sync can leave the
/// file empty or short, which is not a finished making.
const MADE_AS: &[u8] = b"FJL\x03";

/// What a directory without fjall's version holds.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// Nothing but what a making stopped part way leaves (see the module).
    Unfinished,
    /// The first thing found beyond that, in words.
    More(String),
}

/// What is at a name a database is made at, or beside it, when no whole
/// database is there.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    Nothing,
    /// A directory holding nothing but what a making stopped part way leaves.
    Leftover,
    /// Anything else, in words that name it: it is never removed.
    Refused(String),
}

/// Makes sure a whole database is at `at`: when none is, `make` makes one in
/// a directory beside it, which is synced and renamed into place. Both names
/// are judged before anything is changed: a leftover of a stopped making is
/// set aside and removed; anything else refuses the start, and nothing is
/// removed. A whole database at `at` opens as it is, also behind a symbolic
/// link or on a mount point.
pub(crate) fn whole(at: &Path, make: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    if finished(at)? {
        return Ok(());
    }
    let (parent, making, lock) = beside(at)?;
    directories(&parent)?;
    let held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)?;
    held.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::Error::other(format!(
            "another start is making the database at {} ({} is held)",
            at.display(),
            lock.display()
        )),
        TryLockError::Error(error) => error,
    })?;
    if finished(at)? {
        return Ok(());
    }
    swept(at, &parent)?;
    let judged = [
        (at, judged(at, &parent)?),
        (making.as_path(), judged(&making, &parent)?),
    ];
    for (_, place) in &judged {
        if let Place::Refused(why) = place {
            return Err(io::Error::other(why.clone()));
        }
    }
    for (dir, place) in &judged {
        if *place == Place::Leftover {
            set_aside(dir, &parent)?;
        }
    }
    make(&making)?;
    synced(&making)?;
    fs::rename(&making, at)?;
    File::open(&parent)?.sync_all()
}

/// Whether fjall finished making the database at `at`: its version holds
/// all that fjall writes there.
pub(crate) fn finished(at: &Path) -> io::Result<bool> {
    match fs::read(at.join(MADE)) {
        Ok(held) => Ok(held == MADE_AS),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn judged(dir: &Path, parent: &Path) -> io::Result<Place> {
    let meta = match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Place::Nothing),
        meta => meta?,
    };
    let refused = |what: String| {
        Ok(Place::Refused(format!(
            "{} {what}: it is not opened and nothing is removed; a person must look at it",
            dir.display()
        )))
    };
    if meta.file_type().is_symlink() {
        return refused(format!(
            "is a symbolic link to {} with no whole database behind it, and a link is never removed",
            fs::read_link(dir)?.display()
        ));
    }
    if !meta.is_dir() {
        return refused("is a file where a database's directory belongs".into());
    }
    if another_file_system(&meta, parent)? {
        return refused(
            "is a mount point with no whole database in it; a database's place must be a directory inside its file system, not a mount point"
                .into(),
        );
    }
    match found(dir)? {
        Found::Unfinished => Ok(Place::Leftover),
        Found::More(what) => refused(format!(
            "has no fjall version file ({MADE}) but holds {what}, more than a making stopped part way leaves, so it may hold what this node said it kept"
        )),
    }
}

#[cfg(unix)]
fn another_file_system(meta: &fs::Metadata, parent: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(meta.dev() != fs::metadata(parent)?.dev())
}

/// A node's database is kept on Unix alone: vx and the installer, which are
/// built for Windows too, link this crate for its types and never open one.
#[cfg(not(unix))]
fn another_file_system(_: &fs::Metadata, _: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Removes what an earlier start set aside and was stopped before it had
/// removed, when it still holds nothing but what a stopped making leaves;
/// anything else of that name is left where it is, and said.
fn swept(at: &Path, parent: &Path) -> io::Result<()> {
    let Some(name) = at
        .file_name()
        .map(|name| format!("{}.unfinished-", name.to_string_lossy()))
    else {
        return Ok(());
    };
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with(&name) {
            continue;
        }
        let aside = entry.path();
        let leftover = entry.file_type()?.is_dir() && found(&aside)? == Found::Unfinished;
        if leftover {
            fs::remove_dir_all(&aside)?;
        } else {
            tracing::warn!(
                at = %aside.display(),
                "something set aside under a stopped making's name holds more than such a making leaves: it is left where it is"
            );
        }
    }
    Ok(())
}

/// Moves a leftover of a stopped making aside in one rename, so that a
/// refusal never comes after part of it is gone, then removes it.
fn set_aside(dir: &Path, parent: &Path) -> io::Result<()> {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let aside = parent.join(format!("{name}.unfinished-{stamp}"));
    fs::rename(dir, &aside)?;
    File::open(parent)?.sync_all()?;
    tracing::warn!(
        at = %dir.display(),
        "a database that fjall was stopped while making is removed and made again: it holds nothing written"
    );
    if let Err(error) = fs::remove_dir_all(&aside) {
        tracing::warn!(at = %aside.display(), %error, "a stopped making set aside could not be removed");
    }
    Ok(())
}

/// The directory a database for `at` is made in before it is put there.
pub(crate) fn making(at: &Path) -> io::Result<PathBuf> {
    beside(at).map(|(_, making, _)| making)
}

fn beside(at: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let name = at
        .file_name()
        .ok_or_else(|| io::Error::other(format!("{} names no directory", at.display())))?;
    let parent = at
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let named = |suffix: &str| {
        let mut named = name.to_owned();
        named.push(suffix);
        parent.join(named)
    };
    let (making, lock) = (named(".making"), named(".making.lock"));
    Ok((parent, making, lock))
}

/// Makes `dir` and every directory above it that is missing, each synced into
/// the directory it is in.
fn directories(dir: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut up = Some(dir);
    while let Some(at) = up.filter(|at| !at.as_os_str().is_empty()) {
        if at.try_exists()? {
            break;
        }
        missing.push(at.to_path_buf());
        up = at.parent();
    }
    fs::create_dir_all(dir)?;
    for made in missing.iter().rev() {
        if let Some(above) = made.parent().filter(|above| !above.as_os_str().is_empty()) {
            File::open(above)?.sync_all()?;
        }
    }
    Ok(())
}

fn found(dir: &Path) -> io::Result<Found> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type()?.is_dir();
        match (name.as_str(), is_dir) {
            ("lock" | MADE, false) => {}
            ("0.jnl", false) => {
                if !blank(&entry.path())? {
                    return Ok(Found::More("a journal with writes in it (0.jnl)".into()));
                }
            }
            ("keyspaces", true) => {
                if let Found::More(what) = keyspaces(&entry.path())? {
                    return Ok(Found::More(what));
                }
            }
            _ => return Ok(Found::More(name)),
        }
    }
    Ok(Found::Unfinished)
}

/// fjall's own list of keyspaces (keyspace 0) holds only their names; any
/// other keyspace must be at its first version, without a table.
fn keyspaces(dir: &Path) -> io::Result<Found> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() || !name.chars().all(|c| c.is_ascii_digit()) {
            return Ok(Found::More(format!("keyspaces/{name}")));
        }
        if name == "0" {
            continue;
        }
        for inner in fs::read_dir(entry.path())? {
            let inner = inner?;
            let file = inner.file_name().to_string_lossy().into_owned();
            let fits = match (file.as_str(), inner.file_type()?.is_dir()) {
                ("current" | "v0", false) => true,
                (temporary, false) if temporary.starts_with(".tmp") => true,
                ("tables", true) => fs::read_dir(inner.path())?.next().is_none(),
                _ => false,
            };
            if !fits {
                return Ok(Found::More(format!("keyspaces/{name}/{file}")));
            }
        }
    }
    Ok(Found::Unfinished)
}

/// Whether every byte of the file is zero, as fjall leaves a journal it made
/// and never wrote a batch in.
fn blank(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(true);
        }
        if buffer[..read].iter().any(|byte| *byte != 0) {
            return Ok(false);
        }
    }
}

/// Syncs every file and directory under `at`, `at` itself last.
fn synced(at: &Path) -> io::Result<()> {
    for entry in fs::read_dir(at)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            synced(&path)?;
        } else {
            File::open(&path)?.sync_all()?;
        }
    }
    File::open(at)?.sync_all()
}

#[cfg(test)]
mod tests;
