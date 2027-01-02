//! A vmm's log, bounded by size: what its machine does to itself never makes
//! its host write without end. The log is the file the vmm's stderr (and its
//! stdout, and its children's stderr) is: one open file, one offset. Past
//! [`MOST`], the file is kept aside at `<log>.1` by name and a new empty one
//! (0600, made anew, never through a link) takes its place and its
//! descriptors; where that cannot be, the file is cut back to nothing; so a vmm's
//! logs hold at most twice [`MOST`], and the last lines before its end are
//! always in its log or just before them in the one aside.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How large a vmm's log grows before it is kept aside and started again.
pub const MOST: u64 = 64 << 20;

/// The name of the part kept aside of the log at `log`.
pub fn aside(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// A log of at most `most` bytes, and as much aside, written through the
/// descriptor `fd`, the file at `path`.
pub struct Bounded {
    fd: i32,
    path: PathBuf,
    most: u64,
    written: Mutex<u64>,
}

thread_local! {
    static HOLDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Bounded {
    /// The vmm's stderr, bounded, when it is a regular file: none when it is
    /// not (a terminal, a pipe), as it is in a test.
    pub fn stderr() -> Option<Self> {
        let path = std::fs::read_link("/proc/self/fd/2").ok()?;
        Self::on(2, path, MOST)
    }

    /// The file `fd` is, at `path`, bounded at `most` bytes; none when it is
    /// not a regular file.
    pub fn on(fd: i32, path: PathBuf, most: u64) -> Option<Self> {
        // SAFETY: fd is open for as long as the process, and only borrowed here.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let stat = nix::sys::stat::fstat(borrowed).ok()?;
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
            return None;
        }
        Some(Self {
            fd,
            path,
            most,
            written: Mutex::new(u64::try_from(stat.st_size).unwrap_or(0)),
        })
    }

    fn held(&self) -> MutexGuard<'_, u64> {
        self.written.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `write` with no turn of the log under way: a panic's lines are
    /// written so, whole, in the log as it is.
    pub fn whole<T>(&self, write: impl FnOnce() -> T) -> T {
        if HOLDING.with(std::cell::Cell::get) {
            return write();
        }
        let _held = self.held();
        HOLDING.with(|holding| holding.set(true));
        let done = write();
        HOLDING.with(|holding| holding.set(false));
        done
    }

    fn size(&self) -> u64 {
        // SAFETY: fd is open for as long as the process, and only borrowed here.
        let borrowed = unsafe { BorrowedFd::borrow_raw(self.fd) };
        nix::sys::stat::fstat(borrowed)
            .map(|stat| u64::try_from(stat.st_size).unwrap_or(0))
            .unwrap_or(0)
    }

    /// Keeps what the log holds aside and starts it again from nothing: a
    /// new empty file is made at the name aside (anew, 0600, never through a
    /// link), the two names are swapped in one step (renameat2's
    /// RENAME_EXCHANGE: the full log is then aside, the empty file the log),
    /// and the vmm's descriptors of the log are set on the new file (dup2).
    /// Nothing is copied. Where any step fails, the log is cut back to
    /// nothing where it is instead ([`Self::cut`]): what it held is lost,
    /// and it stays bounded.
    fn turn(&self) -> io::Result<()> {
        let aside = aside(&self.path);
        match std::fs::remove_file(&aside) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let new = std::fs::OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&aside)?;
        let (log, kept) = (cstring(&self.path)?, cstring(&aside)?);
        // SAFETY: two NUL-ended paths, both alive for the call.
        let swapped = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                log.as_ptr(),
                libc::AT_FDCWD,
                kept.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        if swapped != 0 {
            let error = io::Error::last_os_error();
            let _ = std::fs::remove_file(&aside);
            return Err(error);
        }
        // The vmm's stdout, where it is the same file, follows its stderr.
        let same = |fd: i32| -> Option<(u64, u64)> {
            // SAFETY: only borrowed, and only while the call runs.
            let stat = nix::sys::stat::fstat(unsafe { BorrowedFd::borrow_raw(fd) }).ok()?;
            Some((stat.st_dev, stat.st_ino))
        };
        let this = same(self.fd);
        let mut onto = vec![self.fd];
        if self.fd != 1 && this.is_some() && same(1) == this {
            onto.push(1);
        }
        // The log as it was, kept so that a descriptor already set on the new
        // file is set back on it where a later one cannot be.
        // SAFETY: fd is open for as long as the process; F_DUPFD_CLOEXEC makes
        // a new one that no child spawned meanwhile inherits.
        let before = unsafe { libc::fcntl(self.fd, libc::F_DUPFD_CLOEXEC, 0) };
        if before < 0 {
            let error = io::Error::last_os_error();
            swapped_back(&log, &kept, &aside);
            return Err(error);
        }
        // SAFETY: before is a descriptor of this process's own, closed once.
        let before = unsafe { std::os::fd::OwnedFd::from_raw_fd(before) };
        for (done, fd) in onto.iter().enumerate() {
            // SAFETY: both descriptors are open; dup2 replaces fd in one step.
            if unsafe { libc::dup2(new.as_raw_fd(), *fd) } < 0 {
                let error = io::Error::last_os_error();
                // Each descriptor already set goes back on the log as it was.
                for back in &onto[..done] {
                    // SAFETY: as above.
                    unsafe { libc::dup2(before.as_raw_fd(), *back) };
                }
                swapped_back(&log, &kept, &aside);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Cuts the log back to nothing where it is: what a turn that cannot
    /// keep it aside does, so that the log is bounded all the same.
    fn cut(&self) -> io::Result<()> {
        // SAFETY: a second handle on fd, never closed: ManuallyDrop keeps it open.
        let log = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(self.fd) });
        log.set_len(0)?;
        // SAFETY: lseek takes an open descriptor and plain numbers.
        if unsafe { libc::lseek(self.fd, 0, libc::SEEK_SET) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Writes `bytes` of an event; the log turns only before an event's
    /// first bytes (`first`), so that no event is split between aside and
    /// the log.
    fn write_held(&self, written: &mut u64, bytes: &[u8], first: bool) -> io::Result<usize> {
        if first && *written + bytes.len() as u64 > self.most {
            // Children and panics write to the same file: its size is what counts.
            *written = self.size();
            if *written + bytes.len() as u64 > self.most && *written > 0 {
                if let Err(error) = self.turn() {
                    // Bounded all the same: cut back where it is, and said
                    // first thing in what the log holds from then on.
                    let cut = self.cut();
                    let said = match cut {
                        Ok(()) => format!(
                            "the vmm's log cannot be kept aside ({error}): what it held is cut\n"
                        ),
                        Err(cut) => format!(
                            "the vmm's log cannot be kept aside ({error}), nor cut ({cut})\n"
                        ),
                    };
                    let _ = nix::unistd::write(self.borrowed(), said.as_bytes());
                }
                *written = 0;
            }
        }
        let mut done = 0;
        while done < bytes.len() {
            match nix::unistd::write(self.borrowed(), &bytes[done..]) {
                Ok(0) => break,
                Ok(count) => done += count,
                Err(nix::errno::Errno::EINTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        *written += done as u64;
        Ok(bytes.len())
    }

    fn borrowed(&self) -> BorrowedFd<'_> {
        // SAFETY: fd is open for as long as the process, and only borrowed here.
        unsafe { BorrowedFd::borrow_raw(self.fd) }
    }
}

/// Swaps the log's name and the name aside back, a turn having swapped them
/// and then failed: the log's name is then the file its descriptors write,
/// and the empty file aside is taken away. Where the swap back fails too,
/// both are left: the file written is then the one at the name aside, which
/// the cut truncates where it is, and nothing the descriptors write is
/// unlinked from under them.
fn swapped_back(log: &std::ffi::CStr, kept: &std::ffi::CStr, aside: &Path) {
    // SAFETY: two NUL-ended paths, both alive for the call.
    let back = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            log.as_ptr(),
            libc::AT_FDCWD,
            kept.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if back == 0 {
        let _ = std::fs::remove_file(aside);
    }
}

fn cstring(path: &Path) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// One event's lines, written whole: no turn of the log comes between them.
pub struct Line<'a> {
    log: &'a Bounded,
    held: Option<MutexGuard<'a, u64>>,
    begun: bool,
}

impl Write for Line<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match &mut self.held {
            Some(written) => {
                let first = !self.begun;
                self.begun = true;
                self.log.write_held(written, bytes, first)
            }
            // Written from inside a panic's hook, which holds the log already.
            None => nix::unistd::write(self.log.borrowed(), bytes).map_err(Into::into),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Bounded {
    /// One event's writer.
    pub fn line(&self) -> Line<'_> {
        let held = (!HOLDING.with(std::cell::Cell::get)).then(|| self.held());
        Line {
            log: self,
            held,
            begun: false,
        }
    }
}

/// The vmm's bounded log, for `tracing`'s writer.
#[derive(Clone, Copy)]
pub struct VmmLog(pub &'static Bounded);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for VmmLog {
    type Writer = Line<'static>;

    fn make_writer(&'a self) -> Self::Writer {
        self.0.line()
    }
}

/// `log`, bounded for the whole process: a panic's lines are written with no
/// turn under way, so that the last lines before a vmm's end are whole.
pub fn for_the_vmm() -> Option<VmmLog> {
    let log: &'static Bounded = Box::leak(Box::new(Bounded::stderr()?));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| log.whole(|| before(info))));
    Some(VmmLog(log))
}

#[cfg(test)]
mod tests;
