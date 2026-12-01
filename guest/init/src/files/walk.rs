use std::collections::VecDeque;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;

use nix::errno::Errno;
use nix::fcntl::{OFlag, OpenHow, ResolveFlag, openat2, readlinkat};
use nix::sys::stat::{FileStat, fstat};
use virtax_init_proto::files::{Entry, EntryType};

use super::failure::Failure;

const MOST_SYMLINKS: usize = 40;

#[derive(Debug, Clone)]
pub(crate) struct Given(Vec<u8>);

impl Given {
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self, Failure> {
        match bytes.is_empty() || bytes.contains(&0) {
            true => Err(Failure::BadPath),
            false => Ok(Self(bytes)),
        }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub(crate) fn absolute(&self, home: &[u8]) -> Vec<u8> {
        match self.0.first() {
            Some(b'/') => self.0.clone(),
            _ => [home, b"/", &self.0].concat(),
        }
    }

    pub(crate) fn name(&self) -> Vec<u8> {
        parts(&self.0)
            .last()
            .map_or_else(|| b"/".to_vec(), <[u8]>::to_vec)
    }

    pub(crate) fn child(&self, name: &[u8]) -> Self {
        match self.0.last() {
            Some(b'/') => Self([&self.0[..], name].concat()),
            _ => Self([&self.0[..], b"/", name].concat()),
        }
    }
}

pub(crate) fn parts(path: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    path.split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part<'a> {
    Here,
    Up,
    Name(&'a [u8]),
}

fn part(name: &[u8]) -> Part<'_> {
    match name {
        b"." => Part::Here,
        b".." => Part::Up,
        name => Part::Name(name),
    }
}

pub(crate) struct Leaf {
    pub(crate) parent: Vec<u8>,
    pub(crate) name: Vec<u8>,
}

pub(crate) fn leaf(absolute: &[u8]) -> Option<Leaf> {
    let mut all: Vec<&[u8]> = parts(absolute).collect();
    let last = all.pop()?;
    match part(last) {
        Part::Name(name) => Some(Leaf {
            parent: joined(&all),
            name: name.to_vec(),
        }),
        Part::Here | Part::Up => None,
    }
}

pub(crate) fn joined<T: AsRef<[u8]>>(parts: &[T]) -> Vec<u8> {
    let mut path = Vec::new();
    for part in parts {
        path.push(b'/');
        path.extend_from_slice(part.as_ref());
    }
    if path.is_empty() {
        path.push(b'/');
    }
    path
}

pub(crate) fn open(root: BorrowedFd<'_>, absolute: &[u8], flags: OFlag) -> nix::Result<OwnedFd> {
    openat2(
        root,
        absolute,
        OpenHow::new()
            .flags(flags | OFlag::O_CLOEXEC)
            .resolve(ResolveFlag::RESOLVE_IN_ROOT | ResolveFlag::RESOLVE_NO_MAGICLINKS),
    )
}

pub(crate) fn resolve(root: BorrowedFd<'_>, absolute: &[u8]) -> nix::Result<Vec<Vec<u8>>> {
    let mut done: Vec<Vec<u8>> = Vec::new();
    let mut known = 0;
    let mut todo: VecDeque<Vec<u8>> = parts(absolute).map(<[u8]>::to_vec).collect();
    let mut followed = 0;
    while let Some(next) = todo.pop_front() {
        match part(&next) {
            Part::Here => continue,
            Part::Up => {
                done.pop();
                known = known.min(done.len());
                continue;
            }
            Part::Name(_) => done.push(next),
        }
        if known + 1 != done.len() {
            continue;
        }
        let found = match open(root, &joined(&done), OFlag::O_PATH | OFlag::O_NOFOLLOW) {
            Ok(found) => found,
            Err(Errno::ENOENT | Errno::ENOTDIR) => continue,
            Err(errno) => return Err(errno),
        };
        match Type::of(&fstat(&found)?) {
            Type::Symlink => {
                followed += 1;
                if followed > MOST_SYMLINKS {
                    return Err(Errno::ELOOP);
                }
                let target = readlinkat(&found, "")?.into_vec();
                done.pop();
                if target.first() == Some(&b'/') {
                    done.clear();
                    known = 0;
                }
                for step in parts(&target).rev() {
                    todo.push_front(step.to_vec());
                }
            }
            Type::File | Type::Directory | Type::Other => known += 1,
        }
    }
    Ok(done)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    File,
    Directory,
    Symlink,
    Other,
}

impl Type {
    pub(crate) fn of(stat: &FileStat) -> Self {
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => Self::File,
            libc::S_IFDIR => Self::Directory,
            libc::S_IFLNK => Self::Symlink,
            _ => Self::Other,
        }
    }
}

impl From<Type> for EntryType {
    fn from(kind: Type) -> Self {
        match kind {
            Type::File => Self::File,
            Type::Directory => Self::Directory,
            Type::Symlink => Self::Symlink,
            Type::Other => Self::Other,
        }
    }
}

pub(crate) fn permissions(stat: &FileStat) -> u32 {
    stat.st_mode & 0o7777
}

pub(crate) fn entry(
    root: BorrowedFd<'_>,
    absolute: &[u8],
    path: Vec<u8>,
    name: Vec<u8>,
) -> nix::Result<Entry> {
    let own = open(root, absolute, OFlag::O_PATH | OFlag::O_NOFOLLOW)?;
    let stat = fstat(own.as_fd())?;
    let kind = Type::of(&stat);
    let (target, size, symlink) = match kind {
        Type::Symlink => {
            let link = readlinkat(own.as_fd(), "")?.into_vec();
            let resolved = open(root, absolute, OFlag::O_PATH).and_then(fstat).ok();
            (
                resolved.as_ref().map(Type::of),
                resolved.as_ref().unwrap_or(&stat).st_size,
                Some(link),
            )
        }
        Type::File | Type::Directory | Type::Other => (Some(kind), stat.st_size, None),
    };
    Ok(Entry {
        name,
        path,
        r#type: EntryType::from(kind).into(),
        target: target.map(|target| EntryType::from(target).into()),
        size: u64::try_from(size).unwrap_or(0),
        mode: permissions(&stat),
        modified: Some(prost_types::Timestamp {
            seconds: stat.st_mtime,
            nanos: i32::try_from(stat.st_mtime_nsec).unwrap_or(0),
        }),
        uid: stat.st_uid,
        gid: stat.st_gid,
        symlink,
    })
}
