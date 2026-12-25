//! The way to a directory inside the machine, walked from its root by
//! descriptor, so that nothing anyone inside the machine puts on the way
//! leads a write elsewhere.

use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat, readlinkat};
use nix::sys::stat::{Mode, fstat, mkdirat};

/// How many links one way may follow.
const MOST_LINKS: usize = 40;

/// The mode of a directory made on the way.
const MADE: u32 = 0o755;

/// Whether only root can change what is in the directory: it is root's and
/// neither its group nor anyone else may write to it.
fn only_root_changes(directory: &OwnedFd) -> io::Result<bool> {
    let seen = fstat(directory)?;
    Ok(seen.st_uid == 0 && seen.st_mode & 0o022 == 0)
}

fn parts(path: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    path.split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
        .map(<[u8]>::to_vec)
}

fn untrusted(way: &[u8], at: &[u8]) -> io::Error {
    io::Error::other(format!(
        "the way to /{} cannot be trusted: {} is a link in a directory someone other than root can change",
        String::from_utf8_lossy(way.strip_prefix(b"/").unwrap_or(way)),
        String::from_utf8_lossy(at),
    ))
}

/// Opens the directory at `path` from `root`, making each one missing on the
/// way (root's, 0755). A link on the way is followed only where it sits in a
/// directory that only root can change; anywhere else the way cannot be
/// trusted and the walk stops. Nothing is ever looked up again by a name
/// once it is open, so a link put on the way after a step changes nothing.
pub(crate) fn directory(root: &OwnedFd, path: &[u8]) -> io::Result<OwnedFd> {
    walk(root, path, true)
}

/// As [`directory`], making nothing: a directory missing on the way is
/// NotFound.
pub(crate) fn existing(root: &OwnedFd, path: &[u8]) -> io::Result<OwnedFd> {
    walk(root, path, false)
}

fn walk(root: &OwnedFd, path: &[u8], make: bool) -> io::Result<OwnedFd> {
    let mut walked: Vec<(OwnedFd, Vec<u8>)> = vec![(root.try_clone()?, b"/".to_vec())];
    let mut left: VecDeque<Vec<u8>> = parts(path).collect();
    let mut links = 0;
    while let Some(part) = left.pop_front() {
        match part.as_slice() {
            b"." => continue,
            b".." => {
                if walked.len() > 1 {
                    walked.pop();
                }
                continue;
            }
            _ => {}
        }
        let (here, named) = walked
            .last()
            .map_or((None, Vec::new()), |(fd, named)| (Some(fd), named.clone()));
        let Some(here) = here else {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        };
        let mut at = named;
        if at.last() != Some(&b'/') {
            at.push(b'/');
        }
        at.extend_from_slice(&part);
        let step = || {
            openat(
                here,
                part.as_slice(),
                OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
        };
        let opened = match step() {
            Err(Errno::ENOENT) if make => {
                match mkdirat(here, part.as_slice(), Mode::from_bits_truncate(MADE)) {
                    Ok(()) | Err(Errno::EEXIST) => step(),
                    Err(errno) => Err(errno),
                }
            }
            opened => opened,
        };
        match opened {
            Ok(next) => walked.push((next, at)),
            Err(Errno::ENOTDIR | Errno::ELOOP) => {
                let target = match readlinkat(here, part.as_slice()) {
                    Ok(target) => target,
                    Err(Errno::EINVAL) => {
                        return Err(io::Error::other(format!(
                            "{} is not a directory",
                            String::from_utf8_lossy(&at)
                        )));
                    }
                    Err(errno) => return Err(errno.into()),
                };
                if !only_root_changes(here)? {
                    return Err(untrusted(path, &at));
                }
                links += 1;
                if links > MOST_LINKS {
                    return Err(Errno::ELOOP.into());
                }
                let target = std::os::unix::ffi::OsStrExt::as_bytes(target.as_os_str()).to_vec();
                if target.first() == Some(&b'/') {
                    walked.truncate(1);
                }
                for part in parts(&target).collect::<Vec<_>>().into_iter().rev() {
                    left.push_front(part);
                }
            }
            Err(errno) => return Err(errno.into()),
        }
    }
    walked
        .pop()
        .map(|(directory, _)| directory)
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}

#[cfg(test)]
mod tests;
