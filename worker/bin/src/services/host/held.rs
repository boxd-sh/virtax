//! What the worker does with its own rights in a host service's directory,
//! each act by descriptor and following no link: the service's user owns
//! what is in `files/`, and may change any name there at any moment, so the
//! worker never goes there by a name that may have become a link.

use std::ffi::{CString, OsString};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

/// A directory held open: every act on what is in it goes through it.
pub(super) struct Held {
    fd: OwnedFd,
    path: PathBuf,
}

/// What a name in a held directory is, as it is, never through a link.
pub(super) struct Found {
    pub kind: libc::mode_t,
    pub uid: u32,
    /// The kernel's own types, which differ by architecture (a link count
    /// is 64 bits on x86-64, 32 on aarch64).
    pub links: libc::nlink_t,
    pub device: libc::dev_t,
    pub inode: libc::ino_t,
}

/// Which files with more than one link a tree's giving gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Links {
    /// None: the tree may be reached by others, who may link into it.
    None,
    /// Those whose every link lies in the tree: one only the worker could
    /// reach while it was made.
    Inside,
}

impl Found {
    pub fn is_dir(&self) -> bool {
        self.kind == libc::S_IFDIR
    }

    pub fn is_file(&self) -> bool {
        self.kind == libc::S_IFREG
    }
}

fn name(of: &std::ffi::OsStr) -> anyhow::Result<CString> {
    CString::new(of.as_bytes()).context("a name has no NUL")
}

fn checked(said: libc::c_int, what: impl FnOnce() -> String) -> anyhow::Result<()> {
    if said == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error()).with_context(what)
    }
}

const DIRECTORY: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

/// The worker's own user and group.
pub(super) fn own() -> (u32, u32) {
    // SAFETY: neither call can fail or touches memory.
    unsafe { (libc::geteuid(), libc::getegid()) }
}

impl Held {
    /// `path` itself, a directory, never a link to one.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let at = CString::new(path.as_os_str().as_bytes()).context("a path has no NUL")?;
        // SAFETY: the path is NUL-terminated and lives across the call.
        let fd = unsafe { libc::open(at.as_ptr(), DIRECTORY) };
        Self::from(fd, path.to_owned())
            .with_context(|| format!("{} cannot be opened", path.display()))
    }

    fn from(fd: RawFd, path: PathBuf) -> anyhow::Result<Self> {
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: the descriptor was just opened and is owned by nothing else.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { fd, path })
    }

    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// The directory `entry` in this one, never a link to one.
    pub fn sub(&self, entry: impl AsRef<std::ffi::OsStr>) -> anyhow::Result<Self> {
        let entry = entry.as_ref();
        let at = name(entry)?;
        // SAFETY: the name is NUL-terminated and lives across the call.
        let fd = unsafe { libc::openat(self.fd(), at.as_ptr(), DIRECTORY) };
        Self::from(fd, self.path.join(entry)).with_context(|| {
            format!(
                "{} cannot be opened as a directory",
                self.path.join(entry).display()
            )
        })
    }

    /// This directory as it is.
    pub fn found(&self) -> anyhow::Result<Found> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `stat` is a live buffer of the size the call writes.
        checked(unsafe { libc::fstat(self.fd(), stat.as_mut_ptr()) }, || {
            String::from("a directory cannot be looked at")
        })?;
        // SAFETY: fstat filled it.
        Ok(found(&unsafe { stat.assume_init() }))
    }

    /// What `entry` is, itself and not what a link names; none when there is
    /// no such name.
    pub fn found_at(&self, entry: &std::ffi::OsStr) -> anyhow::Result<Option<Found>> {
        let at = name(entry)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the name is NUL-terminated, `stat` a live buffer of its size.
        let said = unsafe {
            libc::fstatat(
                self.fd(),
                at.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if said != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(error).with_context(|| format!("{} cannot be looked at", entry.display()));
        }
        // SAFETY: fstatat filled it.
        Ok(Some(found(&unsafe { stat.assume_init() })))
    }

    /// The names in this directory, read through the descriptor itself.
    pub fn names(&self) -> anyhow::Result<Vec<OsString>> {
        // The descriptor's own entry in /proc is the open directory itself,
        // whatever its name has become.
        Ok(fs::read_dir(format!("/proc/self/fd/{}", self.fd()))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<_, _>>()?)
    }

    pub fn give(&self, uid: u32, gid: u32) -> anyhow::Result<()> {
        // SAFETY: a plain call on a descriptor this holds.
        checked(unsafe { libc::fchown(self.fd(), uid, gid) }, || {
            format!("a directory cannot be given to {uid}:{gid}")
        })
    }

    pub fn mode(&self, mode: libc::mode_t) -> anyhow::Result<()> {
        // SAFETY: a plain call on a descriptor this holds.
        checked(unsafe { libc::fchmod(self.fd(), mode) }, || {
            format!("a directory cannot be given the mode {mode:o}")
        })
    }

    /// Removes the name `entry`: a directory with all it holds.
    pub fn remove(&self, entry: &str) -> anyhow::Result<()> {
        let path = self.path.join(entry);
        let Some(found) = self.found_at(entry.as_ref())? else {
            return Ok(());
        };
        if found.is_dir() {
            // The standard library's removal opens each directory by
            // descriptor and follows no link; `path` is in a directory only
            // the worker can change.
            return fs::remove_dir_all(&path)
                .with_context(|| format!("{} cannot be removed", path.display()));
        }
        let at = name(entry.as_ref())?;
        // SAFETY: the name is NUL-terminated and lives across the call.
        checked(unsafe { libc::unlinkat(self.fd(), at.as_ptr(), 0) }, || {
            format!("{entry} cannot be removed")
        })
    }

    /// A directory `entry` of the worker's own here, `mode`, of `group`:
    /// whatever had the name before is removed first.
    pub fn own_directory(
        &self,
        entry: &str,
        mode: libc::mode_t,
        group: u32,
    ) -> anyhow::Result<Self> {
        let (uid, _) = own();
        if let Some(found) = self.found_at(entry.as_ref())?
            && !(found.is_dir() && found.uid == uid)
        {
            self.remove(entry)?;
        }
        if self.found_at(entry.as_ref())?.is_none() {
            let at = name(entry.as_ref())?;
            checked(
                // SAFETY: the name is NUL-terminated and lives across the call.
                unsafe { libc::mkdirat(self.fd(), at.as_ptr(), 0o700) },
                || format!("{entry} cannot be made"),
            )?;
        }
        let held = self.sub(entry)?;
        held.give(uid, group)?;
        held.mode(mode)?;
        Ok(held)
    }

    /// Keeps the file `entry` as the worker's own: a file the worker wrote
    /// and the service's user was given (a layout before) is taken back by
    /// the file itself; anything else under the name, a link above all, is
    /// removed.
    pub fn take_back_file(&self, entry: &str) -> anyhow::Result<()> {
        let (uid, gid) = own();
        let Some(found) = self.found_at(entry.as_ref())? else {
            return Ok(());
        };
        if found.is_file() && found.uid == uid && found.links == 1 {
            return Ok(());
        }
        if found.is_file() && found.links == 1 {
            let at = name(entry.as_ref())?;
            let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            // SAFETY: the name is NUL-terminated and lives across the call.
            let fd = unsafe { libc::openat(self.fd(), at.as_ptr(), flags) };
            if let Ok(file) = Self::from(fd, self.path.join(entry))
                && file
                    .found()
                    .is_ok_and(|now| now.is_file() && now.links == 1)
            {
                file.give(uid, gid)?;
                file.mode(0o600)?;
                return Ok(());
            }
        }
        tracing::warn!(
            entry,
            "a name the worker keeps in a host service's directory is no file of the worker's: it is removed"
        );
        self.remove(entry)
    }

    /// Gives what is in this directory, and below, to `uid`:`gid`, each by
    /// the descriptor of what was opened, never by a name: a directory by
    /// `openat(O_DIRECTORY|O_NOFOLLOW)` and `fchown`, anything else by
    /// `openat(O_PATH|O_NOFOLLOW)`, `fstat` of that descriptor and `fchownat`
    /// of it with `AT_EMPTY_PATH`, so what is given is what was looked at,
    /// whatever a name has become meanwhile. A link itself is given, never
    /// what it names. A file with more than one link is given only under
    /// `Links::Inside`, and only when every one of its links lies in this
    /// tree: one also linked from elsewhere is never given.
    pub fn give_below(&self, uid: u32, gid: u32, links: Links) -> anyhow::Result<()> {
        let mut inside = std::collections::BTreeMap::new();
        if links == Links::Inside {
            self.count_links(&mut inside)?;
        }
        self.give_tree(uid, gid, links, &inside)
    }

    fn count_links(
        &self,
        seen: &mut std::collections::BTreeMap<(libc::dev_t, libc::ino_t), libc::nlink_t>,
    ) -> anyhow::Result<()> {
        for entry in self.names()? {
            let Some(found) = self.found_at(&entry)? else {
                continue;
            };
            if found.is_dir() {
                if let Ok(below) = self.sub(&entry) {
                    below.count_links(seen)?;
                }
            } else if found.links > 1 {
                *seen.entry((found.device, found.inode)).or_default() += 1;
            }
        }
        Ok(())
    }

    fn give_tree(
        &self,
        uid: u32,
        gid: u32,
        links: Links,
        inside: &std::collections::BTreeMap<(libc::dev_t, libc::ino_t), libc::nlink_t>,
    ) -> anyhow::Result<()> {
        for entry in self.names()? {
            let Some(found) = self.found_at(&entry)? else {
                continue;
            };
            if found.is_dir() {
                let Ok(below) = self.sub(&entry) else {
                    continue;
                };
                below.give_tree(uid, gid, links, inside)?;
                below.give(uid, gid)?;
                continue;
            }
            let Ok(opened) = self.path_of(&entry) else {
                continue;
            };
            let found = opened.found()?;
            if found.is_dir() || found.uid == uid {
                continue;
            }
            let all_inside = links == Links::Inside
                && inside.get(&(found.device, found.inode)) == Some(&found.links);
            if found.links != 1 && !all_inside {
                tracing::warn!(
                    entry = %self.path.join(&entry).display(),
                    "a file also linked from elsewhere is not given to the host service's user"
                );
                continue;
            }
            opened.give_itself(uid, gid)?;
        }
        Ok(())
    }

    /// `entry` itself, whatever it is, a link included, held by an
    /// `O_PATH` descriptor that opens nothing.
    fn path_of(&self, entry: &std::ffi::OsStr) -> anyhow::Result<Self> {
        let at = name(entry)?;
        // SAFETY: the name is NUL-terminated and lives across the call.
        let fd = unsafe {
            libc::openat(
                self.fd(),
                at.as_ptr(),
                libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        Self::from(fd, self.path.join(entry))
    }

    /// Gives what this descriptor holds, whatever it is, to `uid`:`gid`.
    fn give_itself(&self, uid: u32, gid: u32) -> anyhow::Result<()> {
        // SAFETY: the empty name is NUL-terminated; AT_EMPTY_PATH acts on the
        // descriptor itself.
        checked(
            unsafe { libc::fchownat(self.fd(), c"".as_ptr(), uid, gid, libc::AT_EMPTY_PATH) },
            || format!("{} cannot be given to {uid}:{gid}", self.path.display()),
        )
    }

    /// Writes `bytes` as `entry`, the worker's own, of `group` with `mode`:
    /// a new file renamed over the name, so no link there is followed.
    pub fn write(
        &self,
        entry: &str,
        bytes: &[u8],
        mode: libc::mode_t,
        group: u32,
    ) -> anyhow::Result<()> {
        let making = format!(".{entry}.making");
        let at = name(making.as_ref())?;
        let into = name(entry.as_ref())?;
        // SAFETY: the name is NUL-terminated and lives across the call.
        unsafe { libc::unlinkat(self.fd(), at.as_ptr(), 0) };
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: the name is NUL-terminated and lives across the call.
        let fd = unsafe { libc::openat(self.fd(), at.as_ptr(), flags, 0o600) };
        let file = Self::from(fd, self.path.join(&making))
            .with_context(|| format!("{entry} cannot be written"))?;
        let mut written = fs::File::from(file.fd);
        std::io::Write::write_all(&mut written, bytes)?;
        let file = Self {
            fd: written.into(),
            path: self.path.join(&making),
        };
        file.give(own().0, group)?;
        file.mode(mode)?;
        // SAFETY: both names are NUL-terminated and live across the call.
        checked(
            unsafe { libc::renameat(self.fd(), at.as_ptr(), self.fd(), into.as_ptr()) },
            || format!("{entry} cannot be put in place"),
        )
    }

    /// Opens `entry` to append to, the worker's own, made when it is not
    /// there: never through a link.
    pub fn append(&self, entry: &str) -> anyhow::Result<fs::File> {
        let at = name(entry.as_ref())?;
        let flags = libc::O_WRONLY
            | libc::O_APPEND
            | libc::O_CREAT
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | libc::O_CLOEXEC;
        // SAFETY: the name is NUL-terminated and lives across the call.
        let fd = unsafe { libc::openat(self.fd(), at.as_ptr(), flags, 0o600) };
        let file = Self::from(fd, self.path.join(entry))
            .with_context(|| format!("{entry} cannot be opened"))?;
        if !file.found()?.is_file() {
            bail!("{entry} is no file");
        }
        // Only the worker writes the name itself; the service writes through
        // the descriptor it is handed.
        Ok(fs::File::from(file.fd))
    }

    /// Opens the file `relative`, resolved beneath this directory as the
    /// kernel would resolve it from here with no way above it: a link that
    /// leads outside, absolute or by `..`, is refused, not followed.
    pub fn open_beneath(&self, relative: &Path) -> anyhow::Result<Self> {
        let path = CString::new(relative.as_os_str().as_bytes()).context("a path has no NUL")?;
        // SAFETY: open_how is plain integers, for which all zeroes is valid.
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags =
            u64::try_from(libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
                .unwrap_or_default();
        how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_MAGICLINKS | libc::RESOLVE_NO_XDEV;
        // SAFETY: the path is NUL-terminated, `how` a live open_how of the
        // size given; the call answers a new descriptor or -1.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                self.fd(),
                path.as_ptr(),
                &raw const how,
                std::mem::size_of::<libc::open_how>(),
            )
        };
        let fd = RawFd::try_from(fd).unwrap_or(-1);
        Self::from(fd, self.path.join(relative)).with_context(|| {
            format!(
                "{} cannot be found inside the service's files",
                relative.display()
            )
        })
    }

    /// Sets the extended attribute `key` of the file this holds.
    pub fn set_attribute(&self, key: &std::ffi::CStr, value: &[u8]) -> anyhow::Result<()> {
        // SAFETY: the key is NUL-terminated, the value a live buffer of its
        // length.
        checked(
            unsafe {
                libc::fsetxattr(
                    self.fd(),
                    key.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            },
            || format!("{} cannot be set", key.to_string_lossy()),
        )
    }
}

fn found(stat: &libc::stat) -> Found {
    Found {
        kind: stat.st_mode & libc::S_IFMT,
        uid: stat.st_uid,
        links: stat.st_nlink,
        device: stat.st_dev,
        inode: stat.st_ino,
    }
}
