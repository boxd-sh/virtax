//! Unix only: a pseudo-terminal of its own (openpty) drives vx; Windows has its own test of the same (ConPTY).
#![cfg(unix)]

mod terminal_fake;

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nix::libc;
use nix::pty::{Winsize, openpty};
use nix::sys::termios::{self, LocalFlags, Termios};
use terminal_fake::{home, serve};

const CLI: &str = env!("CARGO_BIN_EXE_vx");
const LEAVE: u8 = 0x1d;
const WITHIN: Duration = Duration::from_secs(10);

struct Terminal {
    master: std::fs::File,
    /// Held open for as long as the terminal is, as the command's own ends of it are.
    _slave: OwnedFd,
    shown: Arc<Mutex<Vec<u8>>>,
    child: Child,
}

fn size(columns: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Terminal {
    fn open(api: Ipv4Addr, words: &[&str], columns: u16, rows: u16) -> Self {
        let pty = openpty(&size(columns, rows), None).expect("a pty");
        let end = |fd: &OwnedFd| Stdio::from(fd.try_clone().expect("the pty's end"));
        let mut command = Command::new(CLI);
        command
            .args(words)
            .env("VIRTAX_API", api.to_string())
            .env("VIRTAX_API_KEY", "secret")
            .env("HOME", home())
            .env("LOCALAPPDATA", home())
            .env("NO_COLOR", "1")
            .stdin(end(&pty.slave))
            .stdout(end(&pty.slave))
            .stderr(end(&pty.slave));
        // SAFETY: between fork and exec the closure only calls setsid and ioctl, which are
        // async-signal-safe, and touches no memory of the parent
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().expect("vx to start");
        let master = std::fs::File::from(pty.master);
        let shown = Arc::new(Mutex::new(Vec::new()));
        let mut reader = master.try_clone().expect("the pty's master");
        let into = Arc::clone(&shown);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(read @ 1..) = reader.read(&mut buffer) {
                into.lock()
                    .expect("shown")
                    .extend(buffer.get(..read).unwrap_or_default());
            }
        });
        Self {
            master,
            _slave: pty.slave,
            shown,
            child,
        }
    }

    /// The terminal's settings, read through its master, which shares them with the slave: macOS answers ENOTTY
    /// on the slave once the session that had it as its terminal has ended.
    fn settings(&self) -> Termios {
        termios::tcgetattr(&self.master).expect("the terminal's settings")
    }

    fn shown(&self) -> Vec<u8> {
        self.shown.lock().expect("shown").clone()
    }

    fn wait_for(&self, what: &[u8]) {
        let until = Instant::now() + WITHIN;
        while !self
            .shown()
            .windows(what.len())
            .any(|window| window == what)
        {
            assert!(
                Instant::now() < until,
                "{:?} never came; the terminal shows {:?}",
                String::from_utf8_lossy(what),
                String::from_utf8_lossy(&self.shown())
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_raw(&self) {
        let until = Instant::now() + WITHIN;
        while self.settings().local_flags.contains(LocalFlags::ECHO) {
            assert!(Instant::now() < until, "the terminal never went raw");
            std::thread::sleep(Duration::from_millis(20));
        }
        let raw = self.settings();
        assert!(!raw.local_flags.contains(LocalFlags::ICANON));
        assert!(!raw.local_flags.contains(LocalFlags::ISIG));
    }

    fn typed(&mut self, keys: &[u8]) {
        self.master.write_all(keys).expect("keys to be typed");
    }

    fn resize(&self, columns: u16, rows: u16) {
        let size = size(columns, rows);
        // SAFETY: TIOCSWINSZ reads one winsize from the pointer, which points at a live local
        let set =
            unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &raw const size) };
        assert_eq!(set, 0, "the terminal's size to be set");
    }

    fn exit(&mut self) -> Option<i32> {
        let until = Instant::now() + WITHIN;
        loop {
            if let Some(status) = self.child.try_wait().expect("vx's status") {
                return status.code();
            }
            assert!(Instant::now() < until, "vx never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn same(before: &Termios, after: &Termios) {
    assert_eq!(before.local_flags, after.local_flags);
    assert_eq!(before.input_flags, after.input_flags);
    assert_eq!(before.output_flags, after.output_flags);
    assert_eq!(before.control_flags, after.control_flags);
}

fn times(shown: &[u8], what: &[u8]) -> usize {
    shown
        .windows(what.len())
        .filter(|window| *window == what)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn console_sends_every_key_and_leaves_on_ctrl_right_bracket() {
    let (api, seen) = serve(1).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    let before = terminal.settings();
    terminal.wait_for(b"Connected to the console of the machine; press Ctrl-] to leave");
    terminal.wait_for(b"login: ");
    terminal.wait_for_raw();
    terminal.typed(b"root\x03\x04");
    terminal.wait_for(b"root\x03\x04");
    assert_eq!(times(&terminal.shown(), b"root"), 1);
    terminal.typed(&[LEAVE]);
    assert_eq!(terminal.exit(), Some(0));
    same(&before, &terminal.settings());
    assert_eq!(*seen.typed.lock().expect("typed"), b"root\x03\x04");
}

#[tokio::test(flavor = "multi_thread")]
async fn console_ends_when_the_machine_closes_it() {
    let (api, _) = serve(2).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    let before = terminal.settings();
    terminal.wait_for(b"login: ");
    terminal.wait_for_raw();
    terminal.typed(b"q");
    assert_eq!(terminal.exit(), Some(0));
    terminal.wait_for(b"The machine m-1 stopped, or its serial port closed");
    same(&before, &terminal.settings());
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_with_a_terminal_is_raw_sized_and_exits_as_the_command() {
    let (api, seen) = serve(3).await;
    let mut terminal = Terminal::open(api, &["machine", "exec", "m-1", "sh"], 100, 30);
    let before = terminal.settings();
    terminal.wait_for(b"$ ");
    terminal.wait_for_raw();
    assert_eq!(*seen.terminal.lock().expect("terminal"), Some((100, 30)));
    terminal.typed(b"ls\x03");
    terminal.wait_for(b"ls\x03");
    assert_eq!(times(&terminal.shown(), b"ls"), 1);
    terminal.resize(120, 40);
    terminal.wait_for(b"[120x40]");
    terminal.typed(b"x");
    assert_eq!(terminal.exit(), Some(7));
    same(&before, &terminal.settings());
    assert_eq!(*seen.typed.lock().expect("typed"), b"ls\x03");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_without_a_terminal_leaves_the_terminal_alone() {
    let (api, seen) = serve(4).await;
    let mut terminal = Terminal::open(
        api,
        &["machine", "exec", "m-1", "--no-terminal", "--input", "sh"],
        100,
        30,
    );
    let before = terminal.settings();
    terminal.wait_for(b"$ ");
    assert_eq!(*seen.terminal.lock().expect("terminal"), None);
    assert!(terminal.settings().local_flags.contains(LocalFlags::ECHO));
    terminal.typed(b"x\n");
    assert_eq!(terminal.exit(), Some(7));
    same(&before, &terminal.settings());
}

#[tokio::test(flavor = "multi_thread")]
async fn console_sends_the_keys_before_ctrl_right_bracket() {
    let (api, seen) = serve(5).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    terminal.wait_for(b"login: ");
    terminal.wait_for_raw();
    terminal.typed(b"exit\r\x1d");
    assert_eq!(terminal.exit(), Some(0));
    assert_eq!(*seen.typed.lock().expect("typed"), b"exit\r");
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_reaches_the_command_of_an_exec_without_a_terminal() {
    let (api, _) = serve(6).await;
    let mut terminal = Terminal::open(
        api,
        &["machine", "exec", "m-1", "--no-terminal", "--input", "sh"],
        80,
        24,
    );
    terminal.wait_for(b"$ ");
    terminal.typed(b"\x03");
    terminal.wait_for(
        format!(
            "[signal {}]",
            virtax_control_api::inside::Signal::Int as i32
        )
        .as_bytes(),
    );
    terminal.typed(b"x\n");
    assert_eq!(terminal.exit(), Some(7));
}
