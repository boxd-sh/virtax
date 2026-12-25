//! What a machine is told of its files is the whole of them. At each telling
//! init writes every file it is told, and removes every file it wrote at an
//! earlier telling and is no longer told of, wherever it wrote it, while that
//! path still names the file it wrote. It never touches a file it did not
//! write.
//!
//! What init wrote is kept in a record of its own on the machine's root,
//! beside the files: it goes wherever they go (a move, init's own
//! replacement, a stop and a start of a machine whose root is kept), so a
//! file written by an earlier boot that this boot is not told of is removed
//! at its first telling. A file is known by its inode, the time it was
//! last written and its size as init left it: a program that replaced it or
//! wrote into it has made it its own, and it is left.
//!
//! A program that holds a removed or replaced file open reads what it opened
//! until it closes it: nothing takes an open file away.

use std::collections::BTreeSet;
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::path::Path;

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag};
use nix::sys::stat::{FileStat, Mode, SFlag};
use prost::Message;
use virtax_init_proto::init::File;

/// Init's own record of the files it wrote, on the machine's root.
pub const RECORD: &str = "/var/lib/virtax/written";

/// A file init wrote, as it left it.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Wrote {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(uint64, tag = "2")]
    pub inode: u64,
    #[prost(int64, tag = "3")]
    pub written: i64,
    #[prost(int64, tag = "4")]
    pub written_nanos: i64,
    #[prost(uint64, tag = "5")]
    pub size: u64,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Record {
    #[prost(message, repeated, tag = "1")]
    wrote: Vec<Wrote>,
}

impl Wrote {
    pub fn of(path: &str, stat: &FileStat) -> Self {
        Self {
            path: named(path),
            inode: stat.st_ino,
            written: stat.st_mtime,
            written_nanos: stat.st_mtime_nsec,
            size: u64::try_from(stat.st_size).unwrap_or(0),
        }
    }

    fn is(&self, stat: &FileStat) -> bool {
        SFlag::from_bits_truncate(stat.st_mode & SFlag::S_IFMT.bits()) == SFlag::S_IFREG
            && *self == Self::of(&self.path, stat)
    }
}

/// A file's path as it is compared: from the root, with no empty parts.
fn named(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    format!("/{}", parts.join("/"))
}

/// Tells the machine under `root` its files: `told`, the whole of them.
/// `earlier` is what init was told before in this boot, for a record that is
/// not there yet (an init from before records were kept); a file it names is
/// removed only while it holds exactly what init was told of it.
pub fn tell(root: &Path, told: &[File], earlier: &[File]) -> io::Result<()> {
    let recorded = match read(root) {
        Ok(recorded) => recorded,
        Err(error) => {
            tracing::warn!(%error, "init's record of the files it wrote cannot be read; it is begun again");
            Some(Vec::new())
        }
    };
    let told_paths: BTreeSet<String> = told.iter().map(|file| named(&file.path)).collect();
    if told_paths.contains(RECORD) {
        return Err(io::Error::other(format!(
            "{RECORD} is init's own and is not written as a machine's file"
        )));
    }
    let mut wrote = Vec::with_capacity(told.len());
    for file in told {
        wrote.push(crate::machine::write_file(root, file)?);
    }
    match recorded {
        Some(recorded) => {
            let leaving: Vec<Wrote> = recorded
                .into_iter()
                .filter(|wrote| !told_paths.contains(&wrote.path))
                .collect();
            // Recorded first with what is still to go, so that a telling cut
            // short leaves them known to the next.
            let mut known = wrote.clone();
            known.extend(leaving.iter().cloned());
            write(root, &known)?;
            for gone in &leaving {
                remove(root, &gone.path, |found, _| gone.is(found))?;
            }
        }
        None => {
            for gone in earlier
                .iter()
                .filter(|file| !told_paths.contains(&named(&file.path)))
            {
                remove(root, &named(&gone.path), |_, read| {
                    read == Some(gone.bytes.as_slice())
                })?;
            }
        }
    }
    write(root, &wrote)
}

fn top(root: &Path) -> io::Result<OwnedFd> {
    Ok(nix::fcntl::open(
        root,
        OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?)
}

/// Splits a path from the root into its directory and its name.
fn split(path: &str) -> (&[u8], &[u8]) {
    let path = path.trim_start_matches('/').as_bytes();
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (&path[..0], path),
    }
}

/// Removes the file at `path` while `ours` says it is the one init wrote
/// (from its status, and from its bytes when they were asked for); nothing
/// when it is gone already, or is another's now.
fn remove(
    root: &Path,
    path: &str,
    ours: impl Fn(&FileStat, Option<&[u8]>) -> bool,
) -> io::Result<()> {
    let (parent, name) = split(path);
    let directory = match crate::way::existing(&top(root)?, parent) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    // A staged copy a stop left beside it (its rename never kept) goes with
    // it, whether or not the file itself is there.
    clear_staged(&directory, name)?;
    let found = match nix::sys::stat::fstatat(&directory, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(found) => found,
        Err(Errno::ENOENT) => return Ok(()),
        Err(errno) => return Err(errno.into()),
    };
    let regular = SFlag::from_bits_truncate(found.st_mode & SFlag::S_IFMT.bits()) == SFlag::S_IFREG;
    let bytes = match regular {
        true => read_at(&directory, name).ok(),
        false => None,
    };
    if !regular || !ours(&found, bytes.as_deref()) {
        tracing::info!(
            path,
            "a file init wrote and is no longer told of is another's now: it is left"
        );
        return Ok(());
    }
    nix::unistd::unlinkat(&directory, name, nix::unistd::UnlinkatFlags::NoRemoveDir)?;
    synced(&directory)?;
    tracing::info!(path, "a file the machine is no longer told of is removed");
    Ok(())
}

fn read_at(directory: &OwnedFd, name: &[u8]) -> io::Result<Vec<u8>> {
    let mut opened = std::fs::File::from(nix::fcntl::openat(
        directory,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    let mut bytes = Vec::new();
    opened.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether `entry` is a name init stages `name` under: `.<name>.virtax-<n>`,
/// for the process number `n` of the init that wrote it.
fn staged_for(entry: &[u8], name: &[u8]) -> bool {
    let Some(rest) = entry
        .strip_prefix(b".")
        .and_then(|rest| rest.strip_prefix(name))
    else {
        return false;
    };
    rest.strip_prefix(b".virtax-")
        .is_some_and(|number| !number.is_empty() && number.iter().all(u8::is_ascii_digit))
}

/// Removes every staged copy of `name` in `directory`, by init's own pattern
/// (a copy a stop left when its rename was never kept, holding what was
/// written): only regular files, nothing else of that name.
pub fn clear_staged(directory: &OwnedFd, name: &[u8]) -> io::Result<()> {
    let listed = nix::fcntl::openat(
        directory,
        ".",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let mut entries = nix::dir::Dir::from_fd(listed)?;
    let staged: Vec<Vec<u8>> = entries
        .iter()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_bytes().to_vec())
        .filter(|entry| staged_for(entry, name))
        .collect();
    let mut cleared = false;
    for entry in &staged {
        let regular =
            nix::sys::stat::fstatat(directory, entry.as_slice(), AtFlags::AT_SYMLINK_NOFOLLOW)
                .is_ok_and(|found| {
                    SFlag::from_bits_truncate(found.st_mode & SFlag::S_IFMT.bits())
                        == SFlag::S_IFREG
                });
        if !regular {
            continue;
        }
        match nix::unistd::unlinkat(
            directory,
            entry.as_slice(),
            nix::unistd::UnlinkatFlags::NoRemoveDir,
        ) {
            Ok(()) => cleared = true,
            Err(Errno::ENOENT) => {}
            Err(errno) => return Err(errno.into()),
        }
    }
    if cleared {
        synced(directory)?;
    }
    Ok(())
}

/// Makes what was renamed or removed in `directory` last: a stop that comes
/// at once after leaves it as it is now.
pub fn synced(directory: &OwnedFd) -> io::Result<()> {
    let opened = nix::fcntl::openat(
        directory,
        ".",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    Ok(nix::unistd::fsync(&opened)?)
}

/// Init's record, or none when it has never written one here.
fn read(root: &Path) -> io::Result<Option<Vec<Wrote>>> {
    let (parent, name) = split(RECORD);
    let directory = match crate::way::existing(&top(root)?, parent) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match read_at(&directory, name) {
        Ok(bytes) => Record::decode(bytes.as_slice())
            .map(|record| Some(record.wrote))
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write(root: &Path, wrote: &[Wrote]) -> io::Result<()> {
    let record = Record {
        wrote: wrote.to_vec(),
    };
    crate::machine::write_file(
        root,
        &File {
            path: RECORD.to_owned(),
            bytes: record.encode_to_vec(),
            mode: Some(0o600),
            user: None,
        },
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests;
