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
    COORD, ClosePseudoConsole, CreatePseudoConsole, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    GetConsoleMode, GetStdHandle, HPCON, ResizePseudoConsole, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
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
const PARENT: &str = "VX_TEST_CONSOLE_PARENT";
const WORDS: &str = "\u{1f}";
const KILL: &str = "VX_TEST_CONSOLE_PARENT_KILLS";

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
        Self::start(api, words, columns, rows, None)
    }

    /// vx started by a parent in the same pseudo console, which says the console's modes before vx, while it runs and
    /// after it ends (as_a_console_parent).
    fn under_parent(api: Ipv4Addr, words: &[&str], columns: u16, rows: u16) -> Self {
        Self::start(api, words, columns, rows, Some(false))
    }

    /// As under_parent, with the parent killing vx outright once vx has changed the console's modes.
    fn under_killing_parent(api: Ipv4Addr, words: &[&str], columns: u16, rows: u16) -> Self {
        Self::start(api, words, columns, rows, Some(true))
    }

    fn start(api: Ipv4Addr, words: &[&str], columns: u16, rows: u16, parent: Option<bool>) -> Self {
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
        let mut line = if parent.is_some() {
            let this = std::env::current_exe().expect("this test's program");
            wide(format!(
                "\"{}\" --exact as_a_console_parent --nocapture --test-threads 1 --quiet",
                this.display()
            ))
        } else {
            let mut line = wide(format!("\"{CLI}\""));
            for word in words {
                line.extend(wide(format!(" \"{word}\"")));
            }
            line
        };
        line.push(0);
        let home = home();
        let mut given = vec![
            ("VIRTAX_API", OsString::from(api.to_string())),
            ("VIRTAX_API_KEY", "secret".into()),
            ("HOME", home.clone().into()),
            ("LOCALAPPDATA", home.into()),
            ("NO_COLOR", "1".into()),
        ];
        if let Some(kills) = parent {
            given.push((PARENT, words.join(WORDS).into()));
            if kills {
                given.push((KILL, "1".into()));
            }
        }
        let mut environment = environment(&given);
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

fn modes() -> (u32, u32) {
    let (mut input, mut output) = (0, 0);
    // SAFETY: the standard handles are this process's console's, and each mode is written to a live local
    unsafe {
        GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &raw mut input);
        GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &raw mut output);
    }
    (input, output)
}

/// Not a test of its own: the parent under_parent starts in the pseudo console, which starts vx there with the words
/// it is given and says the console's modes as <<before IN OUT>>, <<during IN OUT>> (the first that differ, while vx
/// runs) and <<after IN OUT>>, then <<ended CODE>>. Run as a test, without its variable, it does nothing.
#[test]
fn as_a_console_parent() {
    let Some(words) = std::env::var_os(PARENT) else {
        return;
    };
    let words = words.into_string().expect("words");
    let before = modes();
    println!("<<before {} {}>>", before.0, before.1);
    let mut vx = std::process::Command::new(CLI)
        .args(words.split(WORDS))
        .spawn()
        .expect("vx starts");
    let mut said = false;
    let status = loop {
        if let Some(status) = vx.try_wait().expect("vx's status") {
            break status;
        }
        let now = modes();
        if now != before && !said {
            println!("<<during {} {}>>", now.0, now.1);
            said = true;
            if std::env::var_os(KILL).is_some() {
                vx.kill().expect("vx is killed");
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let after = modes();
    println!("<<after {} {}>>", after.0, after.1);
    println!("<<ended {}>>", status.code().unwrap_or(-1));
}

impl Terminal {
    /// What the parent said as <<NAME …>>, once it has said it.
    fn said(&self, name: &str) -> Vec<i64> {
        let start = format!("<<{name} ");
        self.wait_for(start.as_bytes());
        let until = Instant::now() + WITHIN;
        loop {
            let shown = String::from_utf8_lossy(&self.shown()).into_owned();
            if let Some(at) = shown.find(&start)
                && let Some(end) = shown[at..].find(">>")
            {
                return shown[at + start.len()..at + end]
                    .split(' ')
                    .map(|word| word.parse().expect("a number"))
                    .collect();
            }
            assert!(Instant::now() < until, "<<{name}>> never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The console's modes the parent saw before vx and after it, which must be the same, and the code vx ended with.
    fn modes_kept(&self) -> i64 {
        let before = self.said("before");
        let after = self.said("after");
        println!("the console's modes (input, output): before {before:?}, after {after:?}");
        assert_eq!(
            before, after,
            "the console's modes after vx (input, output)"
        );
        self.said("ended")[0]
    }

    /// The modes vx put the console in while it ran: raw.
    fn raw_while_running(&self) {
        let during = self.said("during");
        println!("the console's modes (input, output) while vx runs: {during:?}");
        let (input, output) = (
            u32::try_from(during[0]).expect("a mode"),
            u32::try_from(during[1]).expect("a mode"),
        );
        assert_eq!(
            input & (ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
            0,
            "input {input:#x}"
        );
        assert_ne!(input & ENABLE_VIRTUAL_TERMINAL_INPUT, 0, "input {input:#x}");
        assert_ne!(
            output & ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            0,
            "output {output:#x}"
        );
    }
}

/// Between vx and the fake machine: a connection that can be cut, as a network that goes away cuts it.
async fn cut_off(api: Ipv4Addr, last: u8) -> (Ipv4Addr, tokio::sync::watch::Sender<bool>) {
    let at = Ipv4Addr::new(127, 79, 0, last);
    let listener = tokio::net::TcpListener::bind((at, 7400))
        .await
        .expect("a loopback address to listen on");
    let (cut, cutting) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let mut cut_here = cutting.clone();
        loop {
            let mut inbound = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((inbound, _)) => inbound,
                    Err(_) => return,
                },
                _ = cut_here.wait_for(|cut| *cut) => return,
            };
            let mut cutting = cutting.clone();
            tokio::spawn(async move {
                let Ok(mut outbound) = tokio::net::TcpStream::connect((api, 7400)).await else {
                    return;
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                    _ = cutting.wait_for(|cut| *cut) => {}
                }
            });
        }
    });
    (at, cut)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_console_s_modes_are_kept_when_vx_ends_as_the_command_does() {
    let (api, _) = serve(17).await;
    let mut terminal = Terminal::under_parent(api, &["machine", "exec", "m-1", "sh"], 80, 24);
    terminal.wait_for(b"$");
    terminal.raw_while_running();
    terminal.typed(b"x");
    assert_eq!(terminal.modes_kept(), 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_console_s_modes_are_kept_when_vx_leaves_on_ctrl_right_bracket() {
    let (api, _) = serve(18).await;
    let mut terminal = Terminal::under_parent(api, &["machine", "console", "m-1"], 80, 24);
    terminal.wait_for(b"login:");
    terminal.raw_while_running();
    terminal.typed(&[LEAVE]);
    assert_eq!(terminal.modes_kept(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_console_s_modes_are_kept_when_vx_loses_its_connection() {
    let (machine, _) = serve(19).await;
    let (api, cut) = cut_off(machine, 19).await;
    let terminal = Terminal::under_parent(api, &["machine", "exec", "m-1", "sh"], 80, 24);
    terminal.wait_for(b"$");
    terminal.raw_while_running();
    cut.send(true).expect("the cut");
    assert_ne!(terminal.modes_kept(), 0);
}

/// That the check above sees a console left raw: vx killed outright, with no way to put the modes back, leaves them as
/// it set them.
#[tokio::test(flavor = "multi_thread")]
async fn a_vx_killed_outright_leaves_the_console_raw_which_the_check_sees() {
    let (api, _) = serve(20).await;
    let terminal = Terminal::under_killing_parent(api, &["machine", "exec", "m-1", "sh"], 80, 24);
    let before = terminal.said("before");
    let during = terminal.said("during");
    let after = terminal.said("after");
    println!("killed: before {before:?}, while raw {during:?}, after {after:?}");
    assert_ne!(before, after);
    assert_eq!(during, after);
}
