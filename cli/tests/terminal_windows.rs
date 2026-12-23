//! Windows only: a pseudo console of its own (ConPTY) drives vx, as Windows Terminal does, with the fake machine the
//! Unix test drives through a pseudo-terminal. That the console is raw shows in what reaches the machine: keys without
//! Enter, and Ctrl-C as a key; without a terminal, Ctrl-C reaches the machine's command as its signal.
#![cfg(windows)]

mod terminal_fake;

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use terminal_fake::{home, serve};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, S_OK, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
    SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

const CLI: &str = env!("CARGO_BIN_EXE_vx");
const LEAVE: u8 = 0x1d;
const WITHIN: Duration = Duration::from_secs(10);

struct Terminal {
    console: HPCON,
    keys: File,
    shown: Arc<Mutex<Vec<u8>>>,
    process: HANDLE,
    attributes: Vec<u8>,
}

fn coord(columns: u16, rows: u16) -> COORD {
    COORD {
        X: i16::try_from(columns).expect("columns"),
        Y: i16::try_from(rows).expect("rows"),
    }
}

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().collect()
}

fn pipe() -> (HANDLE, HANDLE) {
    let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both pointers are to live locals the call writes the two ends into
    let made = unsafe { CreatePipe(&raw mut read, &raw mut write, std::ptr::null(), 0) };
    assert_ne!(made, 0, "a pipe");
    (read, write)
}

/// The environment vx starts with: this one's, with what the test gives it in place of the same names.
fn environment(given: &[(&str, OsString)]) -> Vec<u16> {
    let mut variables: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !given.iter().any(|(key, _)| name.eq_ignore_ascii_case(key)))
        .collect();
    variables.extend(
        given
            .iter()
            .map(|(key, value)| (OsString::from(key), value.clone())),
    );
    variables.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut block = Vec::new();
    for (name, value) in variables {
        block.extend(wide(&name));
        block.push(u16::from(b'='));
        block.extend(wide(&value));
        block.push(0);
    }
    block.push(0);
    block
}

impl Terminal {
    fn open(api: Ipv4Addr, words: &[&str], columns: u16, rows: u16) -> Self {
        // A program started in a process group of its own, as a runner starts each step, ignores Ctrl-C, and so does
        // all it starts; a terminal's programs do not. vx is started as a terminal starts it.
        // SAFETY: with no handler, the call only sets whether this process and what it starts ignore Ctrl-C
        unsafe { SetConsoleCtrlHandler(None, 0) };
        let (keys_read, keys_write) = pipe();
        let (shown_read, shown_write) = pipe();
        let mut console: HPCON = 0;
        // SAFETY: the two ends are open handles of pipes made above, and console is a live local
        let made = unsafe {
            CreatePseudoConsole(
                coord(columns, rows),
                keys_read,
                shown_write,
                0,
                &raw mut console,
            )
        };
        assert_eq!(made, S_OK, "a pseudo console");
        let mut size = 0;
        // SAFETY: asked with no list, the call only writes the size a list of one attribute needs
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &raw mut size) };
        let mut attributes = vec![0_u8; size];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = attributes.as_mut_ptr().cast();
        // SAFETY: list points at size bytes, as the call above asked for; the console's handle is passed as the value
        // itself, as PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE takes it, and outlives the process's start
        unsafe {
            assert_ne!(
                InitializeProcThreadAttributeList(list, 1, 0, &raw mut size),
                0
            );
            assert_ne!(
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    console as *const std::ffi::c_void,
                    std::mem::size_of::<HPCON>(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ),
                0
            );
        }
        let mut line = wide(format!("\"{CLI}\""));
        for word in words {
            line.extend(wide(format!(" \"{word}\"")));
        }
        line.push(0);
        let home = home();
        let mut environment = environment(&[
            ("VIRTAX_API", api.to_string().into()),
            ("VIRTAX_API_KEY", "secret".into()),
            ("HOME", home.clone().into()),
            ("LOCALAPPDATA", home.into()),
            ("NO_COLOR", "1".into()),
        ]);
        // SAFETY: STARTUPINFOEXW and PROCESS_INFORMATION are plain C structs, for which all zeros is a valid value
        let mut start: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        start.StartupInfo.cb =
            u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).expect("a size");
        start.lpAttributeList = list;
        // Standard handles of none, so that vx takes the pseudo console's and not the test's own, which a console
        // program is otherwise given when they are redirected, as cargo's are.
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        start.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        start.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        start.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        // SAFETY: as above
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the command line and the environment are NUL-ended UTF-16 the call may write into, the start's
        // attribute list is initialised above, and the process's information is a live local
        let started = unsafe {
            CreateProcessW(
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_mut_ptr().cast(),
                std::ptr::null(),
                &raw const start.StartupInfo,
                &raw mut process,
            )
        };
        assert_ne!(
            started,
            0,
            "vx to start: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: the pseudo console holds its own copies of these ends, and the thread's handle is not used
        unsafe {
            CloseHandle(keys_read);
            CloseHandle(shown_write);
            CloseHandle(process.hThread);
        }
        // SAFETY: each handle is an open end of a pipe made above, owned from here by the file alone
        let keys = unsafe { File::from_raw_handle(keys_write as RawHandle) };
        // SAFETY: as above
        let mut reader = unsafe { File::from_raw_handle(shown_read as RawHandle) };
        let shown = Arc::new(Mutex::new(Vec::new()));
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
            console,
            keys,
            shown,
            process: process.hProcess,
            attributes,
        }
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
                "{:?} never came; the console shows {:?}",
                String::from_utf8_lossy(what),
                String::from_utf8_lossy(&self.shown())
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn typed(&mut self, keys: &[u8]) {
        self.keys.write_all(keys).expect("keys to be typed");
    }

    fn resize(&self, columns: u16, rows: u16) {
        // SAFETY: the console is open until the terminal is dropped
        let resized = unsafe { ResizePseudoConsole(self.console, coord(columns, rows)) };
        assert_eq!(resized, S_OK, "the console's size to be set");
    }

    fn exit(&mut self) -> Option<i32> {
        let until = Instant::now() + WITHIN;
        // SAFETY: the process's handle is open until the terminal is dropped
        while unsafe { WaitForSingleObject(self.process, 20) } != WAIT_OBJECT_0 {
            assert!(Instant::now() < until, "vx never ended");
        }
        let mut code = 0;
        // SAFETY: as above, and code is a live local
        let got = unsafe { GetExitCodeProcess(self.process, &raw mut code) };
        assert_ne!(got, 0);
        i32::try_from(code).ok()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: each handle is open and dropped here once; the list was initialised in open
        unsafe {
            TerminateProcess(self.process, 1);
            CloseHandle(self.process);
            ClosePseudoConsole(self.console);
            DeleteProcThreadAttributeList(self.attributes.as_mut_ptr().cast());
        }
    }
}

fn times(shown: &[u8], what: &[u8]) -> usize {
    shown
        .windows(what.len())
        .filter(|window| *window == what)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn console_sends_every_key_and_leaves_on_ctrl_right_bracket() {
    let (api, seen) = serve(11).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    terminal.wait_for(b"Connected to the console of the machine; press Ctrl-] to leave");
    terminal.wait_for(b"login:");
    terminal.typed(b"root\x03\x04");
    let until = Instant::now() + WITHIN;
    while seen.typed.lock().expect("typed").len() < 6 {
        assert!(Instant::now() < until, "the keys never reached the machine");
        std::thread::sleep(Duration::from_millis(20));
    }
    terminal.typed(&[LEAVE]);
    assert_eq!(terminal.exit(), Some(0));
    assert_eq!(*seen.typed.lock().expect("typed"), b"root\x03\x04");
    assert_eq!(times(&terminal.shown(), b"root"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn console_ends_when_the_machine_closes_it() {
    let (api, _) = serve(12).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    terminal.wait_for(b"login:");
    terminal.typed(b"q");
    assert_eq!(terminal.exit(), Some(0));
    terminal.wait_for(b"The machine m-1 stopped, or its serial port closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_with_a_terminal_is_raw_sized_and_exits_as_the_command() {
    let (api, seen) = serve(13).await;
    let mut terminal = Terminal::open(api, &["machine", "exec", "m-1", "sh"], 100, 30);
    terminal.wait_for(b"$");
    assert_eq!(*seen.terminal.lock().expect("terminal"), Some((100, 30)));
    terminal.typed(b"ls\x03");
    terminal.wait_for(b"ls");
    terminal.resize(120, 40);
    terminal.wait_for(b"[120x40]");
    terminal.typed(b"x");
    assert_eq!(terminal.exit(), Some(7));
    assert_eq!(*seen.typed.lock().expect("typed"), b"ls\x03");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_without_a_terminal_leaves_the_console_alone() {
    let (api, seen) = serve(14).await;
    let mut terminal = Terminal::open(
        api,
        &["machine", "exec", "m-1", "--no-terminal", "--input", "sh"],
        100,
        30,
    );
    terminal.wait_for(b"$");
    assert_eq!(*seen.terminal.lock().expect("terminal"), None);
    terminal.typed(b"ab");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        seen.typed.lock().expect("typed").is_empty(),
        "keys before Enter reached the machine"
    );
    terminal.typed(b"\r");
    terminal.wait_for(b"ab");
    terminal.typed(b"x\r");
    assert_eq!(terminal.exit(), Some(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_reaches_the_command_of_an_exec_without_a_terminal() {
    let (api, _) = serve(15).await;
    let mut terminal = Terminal::open(
        api,
        &["machine", "exec", "m-1", "--no-terminal", "--input", "sh"],
        80,
        24,
    );
    terminal.wait_for(b"$");
    terminal.typed(b"\x03");
    terminal.wait_for(
        format!(
            "[signal {}]",
            virtax_control_api::inside::Signal::Int as i32
        )
        .as_bytes(),
    );
    terminal.typed(b"x\r");
    assert_eq!(terminal.exit(), Some(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn console_sends_the_keys_before_ctrl_right_bracket() {
    let (api, seen) = serve(16).await;
    let mut terminal = Terminal::open(api, &["machine", "console", "m-1"], 80, 24);
    terminal.wait_for(b"login:");
    terminal.typed(b"exit\r\x1d");
    assert_eq!(terminal.exit(), Some(0));
    assert_eq!(*seen.typed.lock().expect("typed"), b"exit\r");
}
