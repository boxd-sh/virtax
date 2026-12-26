use std::ffi::{CString, c_char};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

pub struct Identity {
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<u32>,
}

pub enum Stdio {
    Pipes {
        input: OwnedFd,
        output: OwnedFd,
        errors: OwnedFd,
    },
    Terminal(OwnedFd),
    Logged {
        output: OwnedFd,
        errors: OwnedFd,
    },
}

pub struct Plan {
    pub program: CString,
    pub argv: Vec<CString>,
    pub envp: Vec<CString>,
    pub cwd: CString,
    pub identity: Identity,
    pub stdio: Stdio,
}

pub struct Started {
    pub pid: i32,
    pub pidfd: OwnedFd,
}

pub struct Joined {
    pub pid: i32,
    pub report: OwnedFd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Code(i32),
    Signal(i32),
}

impl Ending {
    pub fn of(status: i32) -> Self {
        if libc::WIFEXITED(status) {
            Self::Code(libc::WEXITSTATUS(status))
        } else if libc::WIFSIGNALED(status) {
            Self::Signal(libc::WTERMSIG(status))
        } else {
            Self::Code(status)
        }
    }

    pub fn status(self) -> i32 {
        match self {
            Self::Code(code) => (code & 0xff) << 8,
            Self::Signal(signal) => signal & 0x7f,
        }
    }

    pub fn failed(self) -> bool {
        self != Self::Code(0)
    }

    pub fn asked(self) -> Option<crate::disks::Off> {
        match self {
            Self::Signal(libc::SIGHUP) => Some(crate::disks::Off::Restart),
            Self::Signal(libc::SIGINT) => Some(crate::disks::Off::PowerOff),
            Self::Signal(_) | Self::Code(_) => None,
        }
    }
}

pub fn signal_name(signal: i32) -> String {
    nix::sys::signal::Signal::try_from(signal).map_or_else(
        |_| signal.to_string(),
        |known| known.as_str().trim_start_matches("SIG").to_lowercase(),
    )
}

const OPEN_FILES: libc::rlim_t = 65_535;

struct Prepared {
    program: *const c_char,
    argv: Vec<*const c_char>,
    envp: Vec<*const c_char>,
    cwd: *const c_char,
    uid: u32,
    gid: u32,
    groups: Vec<libc::gid_t>,
    stdio: [RawFd; 3],
    terminal: bool,
}

fn prepare(plan: &Plan, null: Option<&OwnedFd>) -> Prepared {
    let pointers = |strings: &[CString]| {
        strings
            .iter()
            .map(|string| string.as_ptr())
            .chain([std::ptr::null()])
            .collect::<Vec<_>>()
    };
    let (stdio, terminal) = match &plan.stdio {
        Stdio::Pipes {
            input,
            output,
            errors,
        } => (
            [input.as_raw_fd(), output.as_raw_fd(), errors.as_raw_fd()],
            false,
        ),
        Stdio::Terminal(terminal) => ([terminal.as_raw_fd(); 3], true),
        Stdio::Logged { output, errors } => (
            [
                null.map_or(-1, AsRawFd::as_raw_fd),
                output.as_raw_fd(),
                errors.as_raw_fd(),
            ],
            false,
        ),
    };
    Prepared {
        program: plan.program.as_ptr(),
        argv: pointers(&plan.argv),
        envp: pointers(&plan.envp),
        cwd: plan.cwd.as_ptr(),
        uid: plan.identity.uid,
        gid: plan.identity.gid,
        groups: plan.identity.groups.clone(),
        stdio,
        terminal,
    }
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: pipe2 fills both descriptors of the array.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe2 returned two new descriptors that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

fn null() -> io::Result<OwnedFd> {
    // SAFETY: opening a C string path.
    let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: open returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn read_number(from: &OwnedFd) -> io::Result<Option<i32>> {
    let mut bytes = [0u8; 4];
    let mut got = 0;
    while got < bytes.len() {
        let Some(rest) = bytes.get_mut(got..) else {
            break;
        };
        // SAFETY: reading into the rest of a local buffer.
        let read = unsafe { libc::read(from.as_raw_fd(), rest.as_mut_ptr().cast(), rest.len()) };
        match read {
            0 => return Ok(None),
            1.. => got += read.unsigned_abs(),
            _ => match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::Interrupted => {}
                error => return Err(error),
            },
        }
    }
    Ok(Some(i32::from_le_bytes(bytes)))
}

fn exec_failed(failed: Option<i32>) -> io::Result<()> {
    match failed {
        None => Ok(()),
        Some(errno) => Err(io::Error::from_raw_os_error(errno)),
    }
}

/// # Safety
///
/// Only called in a child just forked from this process, which then never returns here.
unsafe fn tell(to: RawFd, number: i32) {
    let bytes = number.to_le_bytes();
    // SAFETY: writing a local buffer to an open pipe.
    unsafe { libc::write(to, bytes.as_ptr().cast(), bytes.len()) };
}

/// # Safety
///
/// Only called in a child just forked from this process: it calls nothing that allocates or locks.
unsafe fn become_it(prepared: &Prepared, failures: RawFd) -> ! {
    // SAFETY: each call below is a system call on values prepared before the fork.
    unsafe {
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &raw const none, std::ptr::null_mut());
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        let files = libc::rlimit {
            rlim_cur: OPEN_FILES,
            rlim_max: OPEN_FILES,
        };
        libc::setrlimit(libc::RLIMIT_NOFILE, &raw const files);
        libc::setsid();
        for (to, from) in prepared.stdio.iter().enumerate() {
            if *from >= 0 {
                libc::dup2(*from, to as RawFd);
            }
        }
        if prepared.terminal {
            libc::ioctl(0, libc::TIOCSCTTY, 0);
        }
        libc::syscall(
            libc::SYS_close_range,
            3,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        );
        let failed = |failures: RawFd| -> ! {
            tell(failures, *libc::__errno_location());
            libc::_exit(127)
        };
        // glibc's set*id wrappers signal every thread it knows of and wait for them; after a raw
        // clone3 it still counts the parent's threads, so the system calls are made directly.
        let groups = libc::syscall(
            libc::SYS_setgroups,
            prepared.groups.len(),
            prepared.groups.as_ptr(),
        );
        if groups < 0 && libc::getuid() == 0 {
            failed(failures);
        }
        if libc::getgid() != prepared.gid
            && libc::syscall(
                libc::SYS_setresgid,
                prepared.gid,
                prepared.gid,
                prepared.gid,
            ) < 0
        {
            failed(failures);
        }
        if libc::getuid() != prepared.uid
            && libc::syscall(
                libc::SYS_setresuid,
                prepared.uid,
                prepared.uid,
                prepared.uid,
            ) < 0
        {
            failed(failures);
        }
        if libc::chdir(prepared.cwd) < 0 {
            failed(failures);
        }
        libc::execve(
            prepared.program,
            prepared.argv.as_ptr(),
            prepared.envp.as_ptr(),
        );
        failed(failures)
    }
}

pub fn command(plan: &Plan) -> io::Result<Started> {
    let null = null()?;
    let prepared = prepare(plan, Some(&null));
    let (failures, failing) = pipe()?;
    let mut pidfd: RawFd = -1;
    // SAFETY: clone_args is plain data, all zero is valid.
    let mut arguments: libc::clone_args = unsafe { std::mem::zeroed() };
    arguments.flags = (libc::CLONE_NEWPID | libc::CLONE_NEWNS | libc::CLONE_PIDFD) as u64;
    arguments.pidfd = (&raw mut pidfd).addr() as u64;
    arguments.exit_signal = libc::SIGCHLD as u64;
    // SAFETY: clone3 without CLONE_VM forks this process; the child below only makes system calls.
    let pid = unsafe {
        libc::syscall(
            libc::SYS_clone3,
            &raw mut arguments,
            std::mem::size_of::<libc::clone_args>(),
        )
    };
    match pid {
        0 => {
            // SAFETY: in the forked child, mounting the new process namespace's own /proc over the old.
            unsafe {
                libc::mount(
                    c"proc".as_ptr(),
                    c"/proc".as_ptr(),
                    c"proc".as_ptr(),
                    0,
                    std::ptr::null(),
                );
                become_it(&prepared, failing.as_raw_fd())
            }
        }
        1.. => {
            drop(failing);
            // SAFETY: clone3 wrote a new pidfd that nothing else owns.
            let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
            let pid = i32::try_from(pid).map_err(|_| io::Error::other("pid out of range"))?;
            exec_failed(read_number(&failures)?)?;
            Ok(Started { pid, pidfd })
        }
        _ => Err(io::Error::last_os_error()),
    }
}

/// # Safety
///
/// Only called in a child just forked from this process: it calls nothing that allocates or locks.
unsafe fn close_others(keep: &[RawFd]) {
    let mut from: libc::c_uint = 0;
    for kept in keep
        .iter()
        .filter_map(|kept| libc::c_uint::try_from(*kept).ok())
    {
        if kept > from {
            // SAFETY: closing descriptors this child does not need.
            unsafe { libc::syscall(libc::SYS_close_range, from, kept - 1, 0) };
        }
        from = from.max(kept.saturating_add(1));
    }
    // SAFETY: as above.
    unsafe { libc::syscall(libc::SYS_close_range, from, libc::c_uint::MAX, 0) };
}

/// # Safety
///
/// Only called in a child just forked from this process: it calls nothing that allocates or locks.
unsafe fn mounts_of_its_own() {
    // SAFETY: system calls on C string literals.
    unsafe {
        if libc::unshare(libc::CLONE_NEWNS) < 0 {
            return;
        }
        libc::mount(
            std::ptr::null(),
            c"/".as_ptr(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_SLAVE,
            std::ptr::null(),
        );
        libc::umount2(c"/proc".as_ptr(), libc::MNT_DETACH);
        libc::mount(
            c"proc".as_ptr(),
            c"/proc".as_ptr(),
            c"proc".as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            std::ptr::null(),
        );
    }
}

/// A command forked and on its way to its program: its pid is known, and whether its program could be started is
/// known once [`Starting::started`] returns, which waits for as long as the start takes.
pub struct Starting {
    pub pid: i32,
    pub pidfd: Option<OwnedFd>,
    report: OwnedFd,
    failures: OwnedFd,
}

impl Starting {
    /// Waits, holding no thread, until the command's program has started (its end of the pipe closes on exec) or
    /// failed to (it says why, then ends). Dropped before then, it lets go of both pipes and leaves the command to
    /// init's reaper, whenever it ends.
    pub async fn started(self) -> io::Result<Joined> {
        let failures = crate::channel::own(self.failures)?;
        let mut bytes = [0u8; 4];
        let mut got = 0;
        while let Some(rest) = bytes.get_mut(got..).filter(|rest| !rest.is_empty()) {
            match crate::channel::read(&failures, rest).await? {
                0 => break,
                read => got += read,
            }
        }
        match got {
            0 => Ok(Joined {
                pid: self.pid,
                report: self.report,
            }),
            4 => Err(io::Error::from_raw_os_error(i32::from_le_bytes(bytes))),
            _ => Err(io::Error::other("cannot start the command")),
        }
    }
}

pub fn join(plan: &Plan, world: Option<BorrowedFd<'_>>) -> io::Result<Starting> {
    let prepared = prepare(plan, None);
    let (failures, failing) = pipe()?;
    let (report, reporting) = pipe()?;
    let world = world.map_or(-1, |world| world.as_raw_fd());
    let mut keep = [
        0,
        1,
        2,
        prepared.stdio[0],
        prepared.stdio[1],
        prepared.stdio[2],
        failing.as_raw_fd(),
        reporting.as_raw_fd(),
        world,
    ];
    keep.sort_unstable();
    // SAFETY: forking; the child below only makes system calls.
    match unsafe { libc::fork() } {
        0 => {
            // SAFETY: in the forked intermediate child, only system calls on prepared values.
            unsafe {
                close_others(&keep);
                if world >= 0 {
                    if libc::setns(world, libc::CLONE_NEWPID | libc::CLONE_NEWNS) < 0 {
                        tell(failing.as_raw_fd(), *libc::__errno_location());
                        libc::_exit(127);
                    }
                    libc::chroot(c"/".as_ptr());
                    libc::chdir(c"/".as_ptr());
                }
                let pid = libc::fork();
                if pid == 0 {
                    if world >= 0 {
                        mounts_of_its_own();
                    }
                    become_it(&prepared, failing.as_raw_fd());
                }
                libc::close(failing.as_raw_fd());
                tell(reporting.as_raw_fd(), pid);
                if pid < 0 {
                    libc::_exit(1);
                }
                let mut status = 0;
                while libc::waitpid(pid, &raw mut status, 0) < 0
                    && *libc::__errno_location() == libc::EINTR
                {}
                tell(reporting.as_raw_fd(), status);
                libc::_exit(0)
            }
        }
        1.. => {
            drop((failing, reporting));
            let pid = read_number(&report)?
                .filter(|pid| *pid > 0)
                .ok_or_else(|| io::Error::other("cannot start the command"))?;
            // SAFETY: pidfd_open takes plain numbers and returns a new descriptor or -1.
            let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            let pidfd = RawFd::try_from(pidfd)
                .ok()
                .filter(|pidfd| *pidfd >= 0)
                // SAFETY: a descriptor pidfd_open just made, which nothing else owns.
                .map(|pidfd| unsafe { OwnedFd::from_raw_fd(pidfd) });
            Ok(Starting {
                pid,
                pidfd,
                report,
                failures,
            })
        }
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disks::Off;

    #[test]
    fn a_process_one_killed_by_hup_asked_to_restart_and_by_int_to_power_off() {
        assert_eq!(Ending::Signal(libc::SIGHUP).asked(), Some(Off::Restart));
        assert_eq!(Ending::Signal(libc::SIGINT).asked(), Some(Off::PowerOff));
        assert_eq!(Ending::Signal(libc::SIGTERM).asked(), None);
        assert_eq!(Ending::Code(libc::SIGHUP).asked(), None);
        assert_eq!(Ending::Code(0).asked(), None);
    }

    #[test]
    fn an_ending_reads_back_from_its_status() {
        for ending in [
            Ending::Code(0),
            Ending::Code(3),
            Ending::Code(127),
            Ending::Signal(libc::SIGKILL),
            Ending::Signal(libc::SIGHUP),
        ] {
            assert_eq!(Ending::of(ending.status()), ending);
        }
    }
}
