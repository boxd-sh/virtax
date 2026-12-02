#[path = "afresh.rs"]
mod afresh;

#[allow(dead_code)]
mod abi;
#[allow(dead_code)]
mod mount;

use std::ffi::{c_uint, c_void};
use std::os::fd::{AsFd, AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use abi::{Bytes, Ended, Loading, Run};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use nix::sys::socket::{
    AddressFamily, Backlog, SockFlag, SockType, UnixAddr, VsockAddr, bind, connect, listen, socket,
};
use signal_hook::consts::{SIGINT, SIGTERM};

const CHANNEL_PORT: u32 = 7410;
const CALM: Duration = Duration::from_secs(1);

enum Listen {
    Vsock(u32),
    Unix(PathBuf),
}

struct Options {
    library: String,
    assets: PathBuf,
    listen: Listen,
}

struct Loaded {
    name: String,
    run: Run,
}

struct Context {
    assets: PathBuf,
    pending: Mutex<Option<Loaded>>,
    handoff: Mutex<Vec<u8>>,
}

fn main() -> ExitCode {
    console();
    virtax_program::logs();
    let options = match options() {
        Ok(options) => options,
        Err(problem) => {
            tracing::error!("{problem}");
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            tracing::error!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn options() -> Result<Options, String> {
    let usage = "usage: virtax-init --library NAME [--assets DIR] [--unix PATH]";
    let mut library = None;
    let mut assets = PathBuf::from("/");
    let mut listen = Listen::Vsock(CHANNEL_PORT);
    let mut arguments = std::env::args_os().skip(1);
    while let Some(flag) = arguments.next() {
        let value = arguments.next().ok_or(usage)?;
        match flag.as_bytes() {
            b"--library" => library = Some(value.to_string_lossy().into_owned()),
            b"--assets" => assets = PathBuf::from(value),
            b"--unix" => listen = Listen::Unix(PathBuf::from(value)),
            _ => return Err(usage.to_owned()),
        }
    }
    Ok(Options {
        library: library.ok_or(usage)?,
        assets,
        listen,
    })
}

fn run(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let listener = channel(&options.listen)?;
    knock(&options.listen);
    let (stop, stopping) = nix::unistd::pipe()?;
    let stopped = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&stopped))?;
        signal_hook::low_level::pipe::register(signal, stopping.try_clone()?)?;
    }
    let mut current = load(&options.assets, &options.library)
        .map_err(|loading| format!("cannot start library {}: {loading:?}", options.library))?;
    let mut handoff = Vec::new();
    loop {
        let context = Context {
            assets: options.assets.clone(),
            pending: Mutex::new(None),
            handoff: Mutex::new(Vec::new()),
        };
        let root = abi::Root {
            listener: listener.as_raw_fd(),
            stop: stop.as_raw_fd(),
            library: Bytes::of(current.name.as_bytes()),
            handoff: Bytes::of(&handoff),
            context: (&raw const context).cast_mut().cast::<c_void>(),
            replace,
            hand_off,
        };
        tracing::info!(library = %current.name, "starting the library");
        let started = Instant::now();
        // SAFETY: `root` and all it points to outlive the call, and the entry has the `Run` signature.
        let ended = Ended::from_code(unsafe { (current.run)(&raw const root) });
        handoff = take(&context.handoff);
        match (ended, take(&context.pending)) {
            (Ended::Replace, Some(next)) => {
                tracing::info!(from = %current.name, to = %next.name, "replacing the library");
                current = next;
            }
            _ if stopped.load(Ordering::Relaxed) => return Ok(()),
            _ => {
                tracing::warn!(library = %current.name, "the library ended; starting it again");
                if let Some(wait) = CALM.checked_sub(started.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
        }
    }
}

fn take<T: Default>(kept: &Mutex<T>) -> T {
    std::mem::take(&mut *kept.lock().unwrap_or_else(PoisonError::into_inner))
}

unsafe extern "C" fn replace(context: *mut c_void, name: Bytes) -> c_uint {
    // SAFETY: `context` is the `Context` the root passed, alive while the library runs.
    let context = unsafe { &*context.cast_const().cast::<Context>() };
    // SAFETY: the library passes a name it holds for the length of the call.
    let name = String::from_utf8_lossy(unsafe { name.read() }).into_owned();
    match load(&context.assets, &name) {
        Ok(loaded) => {
            *context
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(loaded);
            Loading::Loaded.code()
        }
        Err(loading) => {
            tracing::warn!(library = %name, ?loading, "cannot load the library");
            loading.code()
        }
    }
}

unsafe extern "C" fn hand_off(context: *mut c_void, handoff: Bytes) {
    // SAFETY: `context` is the `Context` the root passed, alive while the library runs.
    let context = unsafe { &*context.cast_const().cast::<Context>() };
    // SAFETY: the library passes bytes it holds for the length of the call.
    let handoff = unsafe { handoff.read() }.to_vec();
    *context
        .handoff
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = handoff;
}

fn load(assets: &Path, name: &str) -> Result<Loaded, Loading> {
    let plain = !name.is_empty() && name != "." && name != ".." && !name.contains('/');
    let find = || {
        ["virtax/init", "init"]
            .iter()
            .map(|directory| assets.join(directory).join(name))
            .find(|path| plain && path.is_file())
    };
    let path = match find() {
        Some(path) => path,
        None if plain => {
            let directory = ["virtax/init", "init"]
                .iter()
                .map(|directory| assets.join(directory))
                .find(|directory| directory.is_dir())
                .unwrap_or_else(|| assets.to_path_buf());
            afresh::look_again(&directory, || find().is_some());
            find().ok_or(Loading::NoSuchLibrary)?
        }
        None => return Err(Loading::NoSuchLibrary),
    };
    // SAFETY: a library on the assets is one of virtax's own init libraries, whose initialisers have no preconditions.
    let library =
        unsafe { Library::open(Some(&path), RTLD_NOW | RTLD_LOCAL | libc::RTLD_NODELETE) }
            .map_err(|error| {
                tracing::warn!(%error, "cannot load the library");
                Loading::NotALibrary
            })?;
    // SAFETY: an init library exports its entry point with the `Run` signature.
    let run = unsafe { library.get::<Run>(abi::ENTRY) }
        .map(|entry| *entry)
        .map_err(|error| {
            tracing::warn!(%error, "the library has no entry point");
            Loading::NotALibrary
        })?;
    std::mem::forget(library);
    Ok(Loaded {
        name: name.to_owned(),
        run,
    })
}

fn channel(at: &Listen) -> nix::Result<OwnedFd> {
    let family = match at {
        Listen::Vsock(_) => AddressFamily::Vsock,
        Listen::Unix(_) => AddressFamily::Unix,
    };
    let channel = socket(family, SockType::Stream, SockFlag::SOCK_CLOEXEC, None)?;
    match at {
        Listen::Vsock(port) => bind(
            channel.as_raw_fd(),
            &VsockAddr::new(nix::libc::VMADDR_CID_ANY, *port),
        )?,
        Listen::Unix(path) => {
            let _ = std::fs::remove_file(path);
            bind(channel.as_raw_fd(), &UnixAddr::new(path)?)?;
        }
    }
    listen(&channel, Backlog::MAXCONN)?;
    Ok(channel)
}

/// Says to the host that init listens, so that the vmm connects at once and
/// does not wait to try again: a connection to the host's end of the vsock,
/// which nothing there accepts. It is made apart, and whatever comes of it
/// is let be.
fn knock(at: &Listen) {
    let Listen::Vsock(port) = *at else {
        return;
    };
    let knocking = std::thread::Builder::new()
        .name("knock".into())
        .spawn(move || {
            if let Ok(knock) = socket(
                AddressFamily::Vsock,
                SockType::Stream,
                SockFlag::SOCK_CLOEXEC,
                None,
            ) {
                let _ = connect(
                    knock.as_raw_fd(),
                    &VsockAddr::new(nix::libc::VMADDR_CID_HOST, port),
                );
            }
        });
    if let Err(error) = knocking {
        tracing::warn!("cannot say to the host that init listens: {error}");
    }
}

fn console() {
    // SAFETY: F_GETFD only asks whether descriptor 2 is open.
    if unsafe { libc::fcntl(2, libc::F_GETFD) } >= 0 {
        return;
    }
    let Ok(devices) = mount::detached("devtmpfs") else {
        return;
    };
    let Ok(console) = mount::open_at(devices.as_fd(), c"console", libc::O_RDWR | libc::O_NOCTTY)
    else {
        return;
    };
    let console = console.into_raw_fd();
    for descriptor in (0..3).filter(|descriptor| *descriptor != console) {
        // SAFETY: duplicating an open descriptor onto a standard one, which is closed.
        unsafe { libc::dup2(console, descriptor) };
    }
    if console > 2 {
        // SAFETY: `console` is open, owned here, and duplicated onto the standard descriptors.
        unsafe { libc::close(console) };
    }
}
