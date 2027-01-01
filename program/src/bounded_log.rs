//! A vmm's log, bounded by size: what its machine does to itself never makes
//! its host write without end. The log is the file the vmm's stderr (and its
//! stdout, and its children's stderr) is: one open file, one offset. Past
//! [`MOST`], what the file holds is kept aside at `<log>.1` (0600, made anew,
//! never through a link), and the file starts again from nothing; so a vmm's
//! logs hold at most twice [`MOST`], and the last lines before its end are
//! always in its log or just before them in the one aside.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{BorrowedFd, FromRawFd};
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

    /// Keeps what the log holds aside and starts it again from nothing.
    fn turn(&self) -> io::Result<()> {
        let aside = aside(&self.path);
        match std::fs::remove_file(&aside) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut kept = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&aside)?;
        // SAFETY: a second handle on fd, never closed: ManuallyDrop keeps it open.
        let log = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(self.fd) });
        let mut at = 0_u64;
        let mut chunk = vec![0_u8; 1 << 20];
        loop {
            let read = std::os::unix::fs::FileExt::read_at(&*log, &mut chunk, at)?;
            if read == 0 {
                break;
            }
            kept.write_all(&chunk[..read])?;
            at += read as u64;
        }
        log.set_len(0)?;
        // SAFETY: lseek takes an open descriptor and plain numbers.
        if unsafe { libc::lseek(self.fd, 0, libc::SEEK_SET) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn write_held(&self, written: &mut u64, bytes: &[u8]) -> io::Result<usize> {
        if *written + bytes.len() as u64 > self.most {
            // Children and panics write to the same file: its size is what counts.
            *written = self.size();
            if *written + bytes.len() as u64 > self.most && *written > 0 {
                if let Err(error) = self.turn() {
                    // Said in the log itself, and tried again at the next
                    // bound: what is written is never lost for it.
                    let said = format!("the vmm's log cannot be kept aside: {error}\n");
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

/// One event's lines, written whole: no turn of the log comes between them.
pub struct Line<'a> {
    log: &'a Bounded,
    held: Option<MutexGuard<'a, u64>>,
}

impl Write for Line<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match &mut self.held {
            Some(written) => self.log.write_held(written, bytes),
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
        Line { log: self, held }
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
